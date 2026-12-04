# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Run Quick Connect through native and stock Web controls on an isolated server."""

import argparse
from contextlib import ExitStack
import csv
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time
from urllib.parse import urlsplit

from quick_connect import isolated_server, web_approve, web_offer
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, fixture, until, web_login,
)
import android
from flow_desktop import DISPLAY_SIZE, X11, wait_for
from native_offline_download import verify_adb_pid
from radeon_sustain import adb_server


class Desktop:
    def __init__(self, stack, binary, evidence, profile, name):
        self.probe = evidence / f"{name}.json"
        self.window = X11(stack, [binary], evidence / f"{name}.log", "^Jellyfin Rust$", DISPLAY_SIZE, {
            "JELLYFIN_QA_CONFIG_HOME": str(profile),
            "JELLYFIN_QA_SNAPSHOT": str(self.probe),
        })

    def snapshot(self):
        try:
            return json.loads(self.probe.read_bytes())
        except FileNotFoundError:
            return None

    def control(self, name):
        def find():
            return next((entry for entry in (self.snapshot() or {}).get("controls", [])
                         if entry["name"] == name and entry["point"] and entry["enabled"]), None)
        return until(f"Desktop control missing: {name}", find)

    def click(self, name):
        self.window.act("click", self.control(name))

    def offer(self):
        self.click("Use Quick Connect")
        return until("Desktop did not display a code", lambda: next(
            (entry["name"] for entry in (self.snapshot() or {}).get("controls", [])
             if entry["group"] == "quick-connect" and re.fullmatch(r"[0-9]{6}", entry["name"])), None))

    def home(self):
        wait_for(self.snapshot, lambda s: s["screen"] == "home" and s["ready"], "Desktop Home")

    def approve(self, code):
        self.click("Account")
        self.click("Quick Connect")
        self.window.type_into(self.control("Quick Connect code"), code)
        self.click("Authorize")
        self.click("Done")


def assert_viewer(server, settings, viewer):
    directory = settings["accounts"]
    profile, = [profile for entry in directory["servers"] for profile in entry["profiles"]
                if profile["key"] == directory["current"]]
    assert profile["name"] == OBSERVER
    assert profile["token"] not in viewer.auth
    client = fixture.Server(urlsplit(server.origin).port)
    client.auth = fixture.AUTH + f', Token="{profile["token"]}"'
    assert client.call("/Users/Me")["Id"] == viewer.call("/Users/Me")["Id"]
    assert {item["Name"] for item in client.call("/UserViews")["Items"]} == {"Shows"}


def desktop_replay(args, work, evidence, server, viewer, approver, requester):
    profile = work / "desktop"
    with ExitStack() as stack:
        app = Desktop(stack, args.desktop, evidence, profile, "desktop")
        app.window.type_into(app.control("Server address"), server.origin)
        abandoned = app.offer()
        app.click("Cancel")
        web_approve(approver, abandoned)
        time.sleep(2.5)
        assert app.snapshot()["screen"] == "login"
        code = app.offer()
        (evidence / "desktop-code.png").write_bytes(app.window.screenshot())
        web_approve(approver, code)
        app.home()
        assert_viewer(server, json.loads(next(profile.rglob("settings.json")).read_bytes()), viewer)
        app.approve(web_offer(requester, server.origin))
        until("Stock Web did not finish native-approved sign-in", lambda: web_has_shows(requester))
    with ExitStack() as stack:
        Desktop(stack, args.desktop, evidence, profile, "desktop-restart").home()


def web_has_shows(browser):
    return browser.js("""[...document.querySelectorAll('a')].some(e =>
        e.checkVisibility() && e.textContent.trim() === 'Shows')""")


def enter_android(device, label, value):
    device.click(device.control(label, widget="android.widget.EditText"))
    device.text(value)


def text_positions(device):
    result = subprocess.check_output(["tesseract", "stdin", "stdout", "--psm", "11", "tsv"],
                                     input=device.image(), stderr=subprocess.DEVNULL, timeout=8)
    lines = {}
    for word in csv.DictReader(result.decode().splitlines(), delimiter="\t"):
        if word["text"].strip():
            key = tuple(word[field] for field in ("block_num", "par_num", "line_num"))
            lines.setdefault(key, []).append(word)
    return {" ".join(word["text"] for word in line).casefold(): (
        sum(int(word["left"]) + int(word["width"]) // 2 for word in line) // len(line),
        sum(int(word["top"]) + int(word["height"]) // 2 for word in line) // len(line),
    ) for line in lines.values()}


def android_home(device):
    def restricted():
        labels = text_positions(device)
        if any(label.startswith("recently added in shows") for label in labels):
            return labels
        return None

    labels = until("Android did not open the restricted Home page", restricted)
    assert "movies" not in labels


def focused(device, name):
    return any(node.get("focused") == "true"
               and (node.get("text") or "").casefold() == name.casefold() for node in device.nodes())


def enter_tv_text(device, value):
    def keyboard_visible():
        return "mInputShown=true" in device.shell("dumpsys", "input_method")

    def close_keyboard():
        device.key("KEYCODE_BACK")
        until("TV keyboard did not close", lambda: not keyboard_visible())

    device.key("KEYCODE_DPAD_CENTER")
    until("TV keyboard did not open", keyboard_visible)
    close_keyboard()
    device.text(value)
    device.control(value, widget="android.widget.EditText")
    if keyboard_visible():
        close_keyboard()


def tv_move(device, key, label):
    device.key(f"KEYCODE_DPAD_{key}")
    until(f"The TV remote did not focus {label}", lambda: focused(device, label))


def displayed_android_code(device):
    return next((node.get("text") for node in device.nodes()
                 if re.fullmatch(r"[0-9]{6}", node.get("text") or "")), None)


def android_offer(device, origin, tv):
    if tv:
        device.resume()
        until("TV sign-in did not render", lambda: "connect to jellyfin" in text_positions(device))
        device.key("KEYCODE_DPAD_CENTER")
        device.control("Use Quick Connect", widget="android.widget.Button")
        enter_tv_text(device, origin)
        for key, label in (("DOWN", "Username"), ("DOWN", "Password"), ("DOWN", "Connect"),
                           ("LEFT", "Cancel"), ("LEFT", "Use Quick Connect")):
            tv_move(device, key, label)
        device.key("KEYCODE_DPAD_CENTER")
    else:
        device.launch_portrait()
        time.sleep(1.2)
        device.tap(432, 733)
        enter_android(device, "Server address", origin)
        device.click(device.control("Use Quick Connect", widget="android.widget.Button"))
    return until("Android did not display a Quick Connect code", lambda: displayed_android_code(device))


def rotate_phone_offer(device, code):
    device.shell("wm", "user-rotation", "lock", 1)
    try:
        until("Phone did not rotate with the Quick Connect dialog open", device.landscape)
        until("Quick Connect code changed on rotation", lambda: displayed_android_code(device) == code)
        device.capture("landscape-code")
    finally:
        device.shell("wm", "user-rotation", "lock", 0)
    until("Phone did not return to portrait", lambda: not device.landscape())


def android_approve(device, code, tv):
    if tv:
        device.key("KEYCODE_DPAD_UP")
        for _ in range(6):
            device.key("KEYCODE_DPAD_RIGHT")
        device.capture("remote-quick-connect")
        device.key("KEYCODE_DPAD_CENTER")
        device.control("Six-digit code", widget="android.widget.EditText")
        enter_tv_text(device, code)
        tv_move(device, "DOWN", "Authorize")
        device.capture("approve")
        device.key("KEYCODE_DPAD_CENTER")
    else:
        device.tap(793, 128)
        point = until("Android account menu did not show Quick Connect",
                      lambda: text_positions(device).get("quick connect"))
        device.tap(*point)
        enter_android(device, "Six-digit code", code)
        device.capture("approve")
        device.click(device.control("Authorize", widget="android.widget.Button"))


def android_replay(args, work, evidence, server, viewer, approver):
    tv = args.tv is not None
    run = evidence / ("tv" if tv else "phone")
    run.mkdir()
    android.PORT = args.emulator_port
    android.SERIAL = f"emulator-{android.PORT}"
    port = urlsplit(server.origin).port
    with ExitStack() as guest:
        guest.enter_context(adb_server(run))
        verify_adb_pid(android, run)
        device = guest.enter_context(android.emulator(run, tv_image=args.tv_image, verify_pid=True))
        device.adb("install", args.tv if tv else args.phone)
        device.adb("reverse", f"tcp:{port}", f"tcp:{port}")
        try:
            code = android_offer(device, server.origin, tv)
            device.capture("code")
            if not tv:
                rotate_phone_offer(device, code)
            web_approve(approver, code)
            android_home(device)
            device.shell("am", "force-stop", android.PACKAGE)
            device.resume()
            android_home(device)
            device.capture("restored-home")
            with ExitStack() as stack:
                profile = work / "android-approved-desktop"
                app = Desktop(stack, args.desktop, run, profile, "desktop")
                app.window.type_into(app.control("Server address"), server.origin)
                code = app.offer()
                android_approve(device, code, tv)
                app.home()
                settings_path = next(profile.rglob("settings.json"))
                assert_viewer(server, json.loads(settings_path.read_bytes()), viewer)
        finally:
            device.capture("last")
            device.adb("reverse", "--remove", f"tcp:{port}", check=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--desktop", type=Path, default=ROOT / "target/release/jellyfin-rs")
    device = parser.add_mutually_exclusive_group()
    device.add_argument("--phone", type=Path)
    device.add_argument("--tv", type=Path)
    parser.add_argument("--tv-image", type=Path, help="Installed Android TV x86_64 system image directory")
    parser.add_argument("--android-only", action="store_true", help="Skip the separate desktop and Web replay")
    parser.add_argument("--emulator-port", type=int, default=5580)
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--pinned", action="store_true")
    args = parser.parse_args()
    if bool(args.tv) != bool(args.tv_image):
        parser.error("--tv and --tv-image are required together")
    if args.android_only and not (args.phone or args.tv):
        parser.error("--android-only needs --phone or --tv")
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), ExitStack() as stack:
        work = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=WORK, prefix="native-quick-connect-")))
        alias = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="jfconnect-"))) / "run"
        alias.symlink_to(work, target_is_directory=True)
        server, viewer = stack.enter_context(isolated_server(args.binary, args.pinned, work, evidence))
        approver = stack.enter_context(chromium("chromium", alias, evidence, server.origin, temporary=alias))
        web_login(approver, server, OBSERVER, OBSERVER_PASSWORD)
        if not args.android_only:
            requester_dir = evidence / "web-requester"
            requester_dir.mkdir()
            requester = stack.enter_context(chromium("chromium", alias, requester_dir, server.origin,
                                                    temporary=alias))
            desktop_replay(args, work, evidence, server, viewer, approver, requester)
            print("Desktop ↔ stock Web passed, including cancel and restored session", flush=True)
        if args.phone or args.tv:
            android_replay(args, work, evidence, server, viewer, approver)
            platform = "Android TV" if args.tv else "Android"
            print(f"Stock Web → {platform} → Desktop passed, including restored session", flush=True)


if __name__ == "__main__":
    main()
