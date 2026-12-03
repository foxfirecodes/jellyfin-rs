# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Run Quick Connect through native and stock Web controls on an isolated server."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import re
import tempfile
import time
from urllib.parse import urlsplit

from quick_connect import isolated_server, web_approve, web_offer
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, fixture, until, web_login,
)
import android
from flow_desktop import DISPLAY_SIZE, X11, wait_for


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
    assert settings["username"] == OBSERVER
    assert settings["access_token"] not in viewer.auth
    client = fixture.Server(urlsplit(server.origin).port)
    client.auth = fixture.AUTH + f', Token="{settings["access_token"]}"'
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


def android_settings(device):
    value = device.shell("run-as", android.PACKAGE, "cat", "files/settings.json", check=False)
    return json.loads(value) if value else None


def android_replay(args, work, evidence, server, viewer, approver):
    run = evidence / "phone"
    run.mkdir()
    android.PORT = args.emulator_port
    android.SERIAL = f"emulator-{android.PORT}"
    android.ADB = [android.SDK / "platform-tools/adb", "-s", android.SERIAL]
    port = urlsplit(server.origin).port
    with android.emulator(run) as device:
        device.adb("install", args.phone)
        device.adb("reverse", f"tcp:{port}", f"tcp:{port}")
        try:
            device.launch_portrait()
            time.sleep(1.2)
            device.tap(432, 733)
            enter_android(device, "Server address", server.origin)
            device.click(device.control("Use Quick Connect", widget="android.widget.Button"))

            def displayed_code():
                return next((node.get("text") for node in device.nodes()
                             if re.fullmatch(r"[0-9]{6}", node.get("text") or "")), None)

            code = until("Android did not display a Quick Connect code", displayed_code)
            device.capture("code")
            web_approve(approver, code)
            settings = until("Android did not save its Quick Connect session", lambda: android_settings(device))
            assert_viewer(server, settings, viewer)
            device.shell("am", "force-stop", android.PACKAGE)
            device.launch_portrait()
            time.sleep(2)
            with ExitStack() as stack:
                app = Desktop(stack, args.desktop, run, work / "from-phone", "desktop")
                app.window.type_into(app.control("Server address"), server.origin)
                code = app.offer()
                device.tap(793, 128)
                device.capture("account")
                device.tap(675, 255)
                enter_android(device, "Six-digit code", code)
                device.capture("approve")
                device.click(device.control("Authorize", widget="android.widget.Button"))
                app.home()
                settings_path = next((work / "from-phone").rglob("settings.json"))
                assert_viewer(server, json.loads(settings_path.read_bytes()), viewer)
        finally:
            device.capture("last")
            device.adb("reverse", "--remove", f"tcp:{port}", check=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--desktop", type=Path, default=ROOT / "target/release/jellyfin-rs")
    parser.add_argument("--phone", type=Path)
    parser.add_argument("--emulator-port", type=int, default=5580)
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--pinned", action="store_true")
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), ExitStack() as stack:
        work = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=WORK, prefix="native-quick-connect-")))
        server, viewer = stack.enter_context(isolated_server(args.binary, args.pinned, work, evidence))
        approver = stack.enter_context(chromium("chromium", work, evidence, server.origin))
        web_login(approver, server, OBSERVER, OBSERVER_PASSWORD)
        requester_dir = evidence / "web-requester"
        requester_dir.mkdir()
        requester = stack.enter_context(chromium("chromium", work, requester_dir, server.origin))
        desktop_replay(args, work, evidence, server, viewer, approver, requester)
        print("Desktop ↔ stock Web passed, including cancel and restored session", flush=True)
        if args.phone:
            android_replay(args, work, evidence, server, viewer, approver)
            print("Stock Web → Android → Desktop passed, including restored Android session", flush=True)


if __name__ == "__main__":
    main()
