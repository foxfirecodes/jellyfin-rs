# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Switch profiles through native controls with two disposable servers."""

import argparse
from contextlib import ExitStack
import io
import json
from pathlib import Path
import subprocess
import tempfile
import time
from urllib.parse import urlsplit

from PIL import Image

from native_quick_connect import Desktop as DesktopUi
from movie_srt import android_session, android_wire, image_text
from native_offline_download import open_movie, private_files, request, verify_adb_pid, wait_text
from native_playback_preferences import Android as AndroidUi, ocr_lines
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, cleanup_on_signal, create_accounts, fixture,
    listen_port, rust_server, until, upstream,
)

OTHER = "other-server-user"


def profiles(data):
    directory = data["accounts"]
    return [(server["address"], row) for server in directory["servers"] for row in server["profiles"]]


def profile(data, name):
    result, = [row for _, row in profiles(data) if row["name"] == name]
    return result


def active(data, name, address):
    selected = data["accounts"]["current"]
    return any(row["key"] == selected and row["name"] == name and row["token"]
               and url.rstrip("/") == address.rstrip("/") for url, row in profiles(data))


def authenticated(server, token):
    connection = fixture.Server(urlsplit(server.origin).port)
    connection.auth = fixture.AUTH + f', Token="{token}"'
    return connection


class Desktop:
    def __init__(self, stack, binary, work):
        self.app = None
        self.stack, self.binary, self.work = stack, binary, work
        self.profile = work / "desktop"
        self.restart()

    def restart(self):
        if self.app is not None:
            self.window.close()
        self.window = self.stack.enter_context(ExitStack())
        self.app = DesktopUi(self.window, self.binary, self.work, self.profile, "saved-accounts")

    def settings(self):
        file = next(self.profile.rglob("settings.json"), None)
        return json.loads(file.read_bytes()) if file else {"accounts": {"current": None, "servers": []}}

    def home(self):
        self.app.home()

    def click(self, label):
        self.app.click(label)

    def directory(self):
        self.click("Account")
        self.click("Saved servers")

    def login(self, address, name, password):
        for label, value in (("Server address", address), ("Username", name), ("Password", password)):
            field = self.app.control(label)
            self.app.window.act("click", field)
            self.app.window.xdo("key", "ctrl+a", "type", "--clearmodifiers", "--", value)
        self.click("Connect")


class Android:
    def __init__(self, android, device):
        self.android, self.device = android, device
        self.ui = AndroidUi(device)

    def restart(self):
        self.ui.restart()

    def settings(self):
        path, = self.device.shell("run-as", self.android.PACKAGE, "find", "files",
                                  "-name", "settings.json").splitlines()
        return json.loads(self.device.shell("run-as", self.android.PACKAGE, "cat", path))

    def home(self):
        wait_text(self.device, "MY MEDIA", 30)

    def click(self, label):
        if label == "Account":
            self.device.tap(784, 125)
            return

        def point():
            screenshot = self.device.image()
            if label != fixture.USER and (position := self.ui.text_point(label, image=screenshot)):
                return position
            frame = Image.open(io.BytesIO(screenshot)).convert("L")
            clean = io.BytesIO()
            frame.point(lambda value: 0 if value > 133 else 255).save(clean, format="PNG")
            if label != fixture.USER:
                return self.ui.text_point(label, image=clean.getvalue())
            # Keep the hyphen so the username cannot match the stock server's "Visual QA" label.
            for line in ocr_lines(clean.getvalue()):
                for word in line:
                    if word["text"].casefold() in (label, "visual-ga"):
                        return (int(word["left"]) + int(word["width"]) // 2,
                                int(word["top"]) + int(word["height"]) // 2)

        self.device.tap(*until(f"Android did not show {label}", point))

    def directory(self):
        self.click("Account")
        self.click("Saved servers")

    def login(self, address, name, password):
        def fields():
            edits = [node for node in self.device.nodes() if node.get("class") == "android.widget.EditText"]
            if len(edits) == 3:
                return sorted(edits, key=lambda node: self.device.bounds(node)[1])

        for index, value in enumerate((address, name, password)):
            self.device.click(until("Android sign-in fields did not appear", fields)[index])
            time.sleep(.35)
            self.device.shell("input", "keycombination", "KEYCODE_CTRL_LEFT", "KEYCODE_A")
            self.device.text(value)
        self.device.click(self.device.control("Connect", widget="android.widget.Button"))


def verify(app, name, address):
    until(f"{name} did not become active", lambda: active(app.settings(), name, address), 35)
    app.home()


def add_viewer(app, first):
    app.directory()
    app.click("Add account")
    app.login(first, OBSERVER, OBSERVER_PASSWORD)
    verify(app, OBSERVER, first)


def rejected(server, token):
    try:
        request(authenticated(server, token), "/Users/Me", status=401)
        return True
    except AssertionError:
        return False


def remaining_switches(app, first, second, a, b):
    app.directory()
    app.click("Add server")
    app.login(second, OTHER, fixture.PASSWORD)
    verify(app, OTHER, second)
    first_token = profile(app.settings(), fixture.USER)["token"]
    second_token = profile(app.settings(), OTHER)["token"]
    assert authenticated(b, second_token).call("/Users/Me")["Name"] == OTHER
    assert authenticated(a, first_token).call("/Users/Me")["Name"] == fixture.USER
    app.directory()
    app.click(fixture.USER)
    verify(app, fixture.USER, first)
    app.restart()
    verify(app, fixture.USER, first)
    assert profile(app.settings(), fixture.USER)["token"] == first_token

    viewer_token = profile(app.settings(), OBSERVER)["token"]
    request(authenticated(a, viewer_token), "/Sessions/Logout", status=204, method="POST")
    app.directory()
    app.click(OBSERVER)
    until("The rejected token was retained", lambda: profile(app.settings(), OBSERVER)["token"] is None)
    assert active(app.settings(), fixture.USER, first)
    app.click(OBSERVER)
    app.login(first, OBSERVER, OBSERVER_PASSWORD)
    verify(app, OBSERVER, first)
    viewer_token = profile(app.settings(), OBSERVER)["token"]
    app.click("Account")
    app.click("Sign out")
    until("Sign-out retained the credential", lambda: profile(app.settings(), OBSERVER)["token"] is None)
    until("Signed-out token still works", lambda: rejected(a, viewer_token), 25)
    assert authenticated(a, first_token).call("/Users/Me")["Name"] == fixture.USER
    assert authenticated(b, second_token).call("/Users/Me")["Name"] == OTHER
    assert fixture.PASSWORD not in json.dumps(app.settings())
    print("Two servers and two viewers switched, restored, expired and signed out independently.", flush=True)


def android_shelf(app, first, guest_port):
    device = app.device
    open_movie(app.ui)
    device.tap(460, 1416)
    app.click("Download for offline playback")
    until("No committed offline movie was saved", lambda: any(
        "/incomplete/" not in path for path in private_files(app.android, device, "video")), 35)
    app.click("Back")
    wait_text(device, "SIGNAL")
    add_viewer(app, first)

    device.adb("reverse", "--remove", guest_port)
    app.restart()
    wait_text(device, "COULD NOT RESTORE", 30)
    app.click("Downloads")
    wait_text(device, "NO DOWNLOADED VIDEOS")
    assert private_files(app.android, device, "video")
    app.click("Back")
    app.click("Saved servers")
    app.click(fixture.USER)
    until("The disconnected switch did not report its connection failure",
          lambda: "COULD NOT RESTORE" in image_text(device.image()), 25)
    assert active(app.settings(), OBSERVER, first)
    app.click("Close")
    app.click("Downloads")
    wait_text(device, "NO DOWNLOADED VIDEOS")
    app.click("Back")
    device.adb("reverse", guest_port, guest_port)
    app.click("Saved servers")
    app.click(fixture.USER)
    verify(app, fixture.USER, first)
    app.click("Account")
    app.click("Downloads")
    wait_text(device, "DOWNLOADED")
    app.click("Back")
    app.home()
    print("Android isolated the retained download during a disconnected restart and switch.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--desktop", type=Path)
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--pinned", action="store_true")
    parser.add_argument("--emulator-port", type=int, default=5572)
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    assert args.desktop or args.apk
    args.evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="saved-accounts-") as tmp, ExitStack() as stack:
        work = Path(tmp)
        media = work / "media"
        fixture.make_assets(media)
        binary = ROOT / "target/debug/jellyfin-server"
        if args.pinned:
            first, _ = stack.enter_context(upstream(work, media, prepared=True))
            first.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
        else:
            data = work / "first"
            create_accounts(binary, data, admin=True)
            first = stack.enter_context(rust_server(binary, listen_port(), data, media / "Movies",
                                                    None, work, shows=media / "Shows"))
        data = work / "second"
        subprocess.run([binary, "add-user", "--admin", "--data", data, OTHER], input=fixture.PASSWORD + "\n",
                       text=True, check=True, stdout=subprocess.DEVNULL)
        second = stack.enter_context(rust_server(binary, listen_port(), data, media / "Movies", None, work))

        if args.desktop:
            with ExitStack() as desktop:
                app = Desktop(desktop, args.desktop.resolve(), args.evidence.resolve())
                app.login(first.origin, fixture.USER, fixture.PASSWORD)
                verify(app, fixture.USER, first.origin)
                add_viewer(app, first.origin)
                remaining_switches(app, first.origin, second.origin, first, second)
        if args.apk:
            import android
            from radeon_sustain import adb_server
            android.PORT = args.emulator_port
            android.SERIAL = f"emulator-{android.PORT}"
            stack.enter_context(adb_server(work))
            verify_adb_pid(android, work)
            device = stack.enter_context(android.emulator(work, verify_pid=True))
            with android_session(android, args.apk.resolve(), device, first, args.evidence):
                port = next(value for value in device.adb("reverse", "--list").decode().split()
                            if value.startswith("tcp:"))
                first_origin = f"http://127.0.0.1:{port.removeprefix('tcp:')}"
                proxy = stack.enter_context(android_wire(second.origin, []))
                device.adb("reverse", f"tcp:{proxy}", f"tcp:{proxy}")
                app = Android(android, device)
                verify(app, fixture.USER, first_origin)
                android_shelf(app, first_origin, port)
                remaining_switches(app, first_origin, f"http://127.0.0.1:{proxy}", first, second)


if __name__ == "__main__":
    main()
