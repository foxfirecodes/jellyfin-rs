# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Exercise private Android downloads with a synthetic movie and no server connection."""

import argparse
from contextlib import ExitStack
import gzip
import io
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import tarfile
import tempfile
from threading import Event
import time
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

from PIL import Image

from movie_srt import android_session, image_text
from native_playback_preferences import Android, crop_text, ocr_lines
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, cleanup_on_signal, create_accounts,
    fixture, listen_port, render_assets, rust_server, signal_item, until, upstream,
)

CAPTION = "OFFLINE SIGNAL CAPTION"
SEEK = 89_000


def request(server, path, *, status=200, method="GET", byte_range=None):
    headers = {"Authorization": server.auth}
    if byte_range:
        headers["Range"] = byte_range
    try:
        with urlopen(Request(server.origin + path, headers=headers, method=method), timeout=8) as response:
            assert response.status == status, response.status
            return response.headers, response.read()
    except HTTPError as error:
        assert error.code == status, error.code


def policy_and_file(server, port, movie, media):
    owner = server.call("/Users/Me")
    user = owner["Id"]
    assert owner["Policy"]["EnableContentDownloading"] is False
    visitor = fixture.Server(port)
    visitor_id = visitor.sign_in(OBSERVER, OBSERVER_PASSWORD)
    assert visitor.call("/Users/Me")["Policy"]["EnableContentDownloading"] is False
    newcomer = server.call("/Users/New", {"Name": "new-download-viewer", "Password": "synthetic-new"})
    assert newcomer["Policy"]["EnableContentDownloading"] is True
    route = f"/Items/{movie}/Download"
    request(fixture.Server(port), route, status=401)
    request(server, route, status=403)
    route_policy = f"/Users/{user}/Policy"
    server.call(route_policy, {"EnableContentDownloading": True, "EnableCollectionManagement": True})
    server.call(route_policy, {"EnableContentDownloading": False})
    assert server.call("/Users/Me")["Policy"]["EnableCollectionManagement"] is True
    request(server, route, status=403)
    server.call(route_policy, {"EnableContentDownloading": True})
    assert server.call(f"/Items/{movie}")["CanDownload"] is True
    headers, _ = request(server, route, method="HEAD")
    assert headers["Content-Disposition"].startswith("attachment")
    assert headers.get_filename() == media.name
    assert int(headers["Content-Length"]) == media.stat().st_size
    headers, prefix = request(server, route, status=206, byte_range="bytes=0-255")
    with media.open("rb") as file:
        assert prefix == file.read(256)
    assert headers["Content-Range"].startswith("bytes 0-255/")
    episode = server.call("/Items?Recursive=true&IncludeItemTypes=Episode")["Items"][0]
    assert episode["CanDownload"] is True
    request(server, f"/Items/{episode['Id']}/Download", method="HEAD")
    visitor_policy = f"/Users/{visitor_id}/Policy"
    server.call(visitor_policy, {"EnableContentDownloading": True, "EnableAllFolders": False, "EnabledFolders": []})
    request(visitor, route, status=404)
    server.call(visitor_policy, {"EnableAllFolders": True})
    print("Migrated and new account policies, current library permissions, attachment HEAD and ranges passed.",
          flush=True)


def restore_old_archives(server, binary, work):
    backup = server.call("/Backup/Create", {"Metadata": False, "Subtitles": False, "Trickplay": False})
    _, payload = request(server, "/Backup/Download?" + urlencode({"path": backup["Path"]}))
    with tarfile.open(fileobj=io.BytesIO(payload)) as current:
        manifest = json.load(current.extractfile("manifest.json"))
        database = current.extractfile("server.db").read()
    for version in (9, 10):
        source = work / f"schema-{version}.db"
        source.write_bytes(database)
        with sqlite3.connect(source) as db:
            db.execute("ALTER TABLE users DROP COLUMN download")
            if version == 9:
                db.executescript("DROP TABLE media_list_shares; DROP TABLE media_lists; "
                                 "ALTER TABLE users DROP COLUMN collection_management;")
            db.execute(f"PRAGMA user_version = {version}")
        archive = work / f"schema-{version}.tar.gz"
        with gzip.open(archive, "wb") as output:
            for name, content in (("manifest.json", json.dumps({**manifest, "DatabaseSchema": version}).encode()),
                                  ("server.db", source.read_bytes())):
                entry = tarfile.TarInfo(name)
                entry.size = len(content)
                output.write(entry.tobuf(format=tarfile.USTAR_FORMAT))
                output.write(content)
                output.write(bytes(-len(content) % 512))
            output.write(bytes(1024))
        dest = work / f"restore-{version}"
        subprocess.run([binary, "restore", "--archive", archive, "--data", dest], check=True,
                       stdout=subprocess.DEVNULL)
        with sqlite3.connect(dest / "server.db") as db:
            assert db.execute("PRAGMA user_version").fetchone() == (11,)
            assert db.execute("SELECT DISTINCT download FROM users").fetchall() == [(0,)]


def verify_adb_pid(android, work):
    port = android.ADB[2]
    listener = subprocess.check_output(["ss", "-Hltnp", "sport", "=", f":{port}"], text=True)
    match = re.search(r'"adb",pid=(\d+),', listener)
    assert match, listener
    environ = Path(f"/proc/{match[1]}/environ").read_bytes().split(b"\0")
    assert os.fsencode(f"ANDROID_ADB_LOG_PATH={work / 'adb.log'}") in environ


def wait_text(device, text, timeout=15):
    until(f"Android did not show {text}", lambda: text.upper() in image_text(device.image()), timeout)


def caption_is_visible(device):
    # The synthetic video's saturated color bars are brighter than the caption shadow.
    frame = Image.open(io.BytesIO(device.image())).crop((137, 1010, 727, 1092))
    white_caption = frame.convert("L").point(lambda value: 0 if value > 239 else 255)
    data = io.BytesIO()
    white_caption.save(data, format="PNG")
    result = subprocess.run(["tesseract", "stdin", "stdout", "--psm", "7"],
                            input=data.getvalue(), capture_output=True, check=True)
    return CAPTION in result.stdout.decode().upper()


def private_files(android, device, name):
    return device.shell("run-as", android.PACKAGE, "find", "files/downloads-v1", "-name", name,
                        check=False).splitlines()


def open_movie(ui):
    ui.text_click("Movies")
    ui.text_click("Signal")
    until("The movie details did not show More",
          lambda: crop_text(ui.image(), (392, 1381, 529, 1455)) == "more")


def replay(android, device, gate, release, fail_next, trace, evidence):
    ui = Android(device)

    def account():
        device.tap(784, 125)

    def switch_account(username, password):
        account()
        ui.text_click("Sign out")
        until("The signed-out screen did not offer sign-in",
              lambda: crop_text(device.image(), (333, 696, 530, 771)) == "connect")
        device.tap(432, 733)

        def form():
            fields = [node for node in device.nodes() if node.get("class") == "android.widget.EditText"]
            if len(fields) == 3:
                return sorted(fields, key=lambda node: device.bounds(node)[1])

        # The sign-out form keeps the server address and the previous username.
        for index, value in ((1, username), (2, password)):
            device.click(until("The sign-in form did not open", form)[index])
            time.sleep(.35)
            device.shell("input", "keycombination", "KEYCODE_CTRL_LEFT", "KEYCODE_A")
            device.text(value)
        device.click(device.control("Connect", widget="android.widget.Button"))
        wait_text(device, "MY MEDIA", 30)

    open_movie(ui)
    device.tap(460, 1416)
    wait_text(device, "DOWNLOAD FOR OFFLINE PLAYBACK")
    ui.text_click("Download for offline playback")
    wait_text(device, "DOWNLOADS")
    assert gate.wait(12), "The original video request did not start"

    def partial_video():
        for path in private_files(android, device, "video"):
            if "/incomplete/" in path:
                size = device.shell("run-as", android.PACKAGE, "stat", "-c", "%s", path, check=False).strip()
                if size.isdigit() and int(size) > 0:
                    return path

    until("No partial video was written", partial_video)
    shelf, = private_files(android, device, "entries.json")

    def state():
        entry, = json.loads(device.shell("run-as", android.PACKAGE, "cat", shelf))
        return entry["state"]

    ui.text_click("Cancel")
    until("The shelf did not mark the transfer cancelled", lambda: state() == "Cancelled")
    until("Cancellation retained the partial file", lambda: not partial_video())
    release.set()
    fail_next.set()
    ui.text_click("Retry")
    until("The shelf did not mark the rejected request failed",
          lambda: isinstance(state(), dict) and "Failed" in state())
    assert not partial_video()
    ui.text_click("Retry")
    until("The retry did not finish", lambda: isinstance(state(), dict) and "Ready" in state(), 40)
    until("No committed local video", lambda: any("/incomplete/" not in path
                                                   for path in private_files(android, device, "video")))
    assert private_files(android, device, "artwork")
    assert any("/subtitles/" in row["path"].casefold() and row["status"] == 200 for row in trace)
    assert any("/download" in row["path"].casefold() and row["status"] == 200 for row in trace)
    (evidence / "downloads.png").write_bytes(device.image())
    print("Original download, cancellation, partial cleanup, retry and captured artwork/sidecar passed.", flush=True)

    reverse = device.adb("reverse", "--list").decode().split()
    pair = next(value for value in reverse if value.startswith("tcp:"))
    retry_bounds = (193, 882, 671, 956)

    def resume_button():
        return crop_text(device.image(), (228, 342, 565, 415)).startswith("resume at")

    def play_offline(resume=False):
        until("The shelf did not offer playback", resume_button if resume else
              lambda: crop_text(device.image(), (228, 342, 336, 415)) == "play")
        device.tap(280, 380)

    def offline_restart():
        ui.restart()
        until("The disconnected account did not offer a reconnect",
              lambda: crop_text(device.image(), retry_bounds) == "retry saved session", 25)
        ui.text_click("Downloads")

    device.adb("reverse", "--remove", pair)
    offline_restart()
    play_offline()
    until("Downloaded Signal did not play on Media3", lambda: device.playing("Signal"), 20)
    ui.seek(SEEK, 360_000)
    until("Offline seek did not land", lambda: abs(device.media()[1] - SEEK) < 3500)
    subtitles = device.show_player_control("Subtitles")
    controls = {node.get("content-desc") for node in device.nodes()}
    assert controls.isdisjoint({"Play queue", "SyncPlay", "Next track", "Previous track", "Chapters"}), controls
    device.click(subtitles)
    until("Downloaded English subtitle was not offered",
          lambda: crop_text(device.image(), (207, 918, 737, 987)).startswith("english - subrip"))
    device.tap(430, 975)
    ui.play()
    until("Android did not render the downloaded SRT", lambda: caption_is_visible(device), 16)
    print("Downloaded video played and rendered its SRT with the server disconnected.", flush=True)
    ui.pause()
    expected_ms = device.media()[1]
    ui.stop()
    until("The offline player did not close", ui.closed)
    until("The shelf did not show a resume position", resume_button)

    offline_restart()
    play_offline(resume=True)
    until("Offline resume lost the local position", lambda:
          device.playing("Signal") and abs(device.media()[1] - expected_ms) < 5000, 20)
    ui.stop()
    until("The resumed player did not close", ui.closed)
    device.adb("reverse", pair, pair)
    ui.text_click("Back")
    until("The reconnect screen did not return",
          lambda: crop_text(device.image(), retry_bounds) == "retry saved session")
    device.tap(432, 919)
    wait_text(device, "MY MEDIA", 30)
    print("Local resume survived process restart and the saved session reconnected.", flush=True)
    switch_account(OBSERVER, OBSERVER_PASSWORD)
    account()
    ui.text_click("Downloads")
    wait_text(device, "NO DOWNLOADED VIDEOS")
    assert private_files(android, device, "video"), "Signing out removed the first account's files"
    ui.text_click("Back")
    wait_text(device, "MY MEDIA")
    switch_account(fixture.USER, fixture.PASSWORD)
    account()
    ui.text_click("Downloads")
    play_offline(resume=True)
    until("The original account could not open its retained video", lambda: device.playing("Signal"), 20)
    ui.stop()
    until("The retained player did not close", ui.closed)

    def delete_button():
        for line in ocr_lines(device.image()):
            for word in line:
                if word["text"].casefold() == "delete":
                    return (int(word["left"]) + int(word["width"]) // 2,
                            int(word["top"]) + int(word["height"]) // 2)

    device.tap(*until("The shelf did not offer deletion", delete_button))
    wait_text(device, "NO DOWNLOADED VIDEOS")
    assert not private_files(android, device, "video")
    assert not any(row["path"].lower().startswith("/sessions/playing") for row in trace)
    assert not any(row["path"].casefold().endswith("/playbackinfo")
                   or "/trickplay/" in row["path"].casefold()
                   or row["path"].casefold().startswith("/mediasegments/") for row in trace)
    print("Disconnected restart, local SRT and resume, account isolation, and deletion passed.",
          flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--pinned", action="store_true")
    parser.add_argument("--emulator-port", type=int, default=5572)
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    args.evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with (cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="offline-") as scratch,
          ExitStack() as stack):
        work = Path(scratch)
        media = work / "media"
        movie_file = render_assets(media, False)
        movie_file.with_suffix(".eng.srt").write_text(f"1\n00:01:31,000 --> 00:02:05,000\n{CAPTION}\n")
        movie_file.with_name(movie_file.name + ".segments.json").write_text(
            '[{"Type":"Intro","StartTicks":0,"EndTicks":120000000}]')
        if args.pinned:
            server, port = stack.enter_context(upstream(work, media, prepared=True))
            server.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
        else:
            binary = ROOT / "target/debug/jellyfin-server"
            data = work / "data"
            create_accounts(binary, data, admin=True)
            with sqlite3.connect(data / "server.db") as db:
                db.executescript("ALTER TABLE users DROP COLUMN download; PRAGMA user_version = 10;")
            port = listen_port()
            server = stack.enter_context(rust_server(binary, port, data, media / "Movies", None,
                                                       work, shows=media / "Shows"))
        server.sign_in()
        movie = signal_item(server)["Id"]
        if not args.pinned:
            policy_and_file(server, port, movie, movie_file)
            assert server.call(f"/Items/{movie}/PlaybackInfo")["MediaSources"][0]["HasSegments"]
        if not args.apk:
            if not args.pinned:
                restore_old_archives(server, binary, work)
                print("Restored schema 9 and 10 archives with downloads disabled.", flush=True)
            return

        import android
        from radeon_sustain import adb_server
        android.PORT = args.emulator_port
        android.SERIAL = f"emulator-{android.PORT}"
        stack.enter_context(adb_server(work))
        verify_adb_pid(android, work)
        device = stack.enter_context(android.emulator(work, verify_pid=True))
        gate, release, fail_next = Event(), Event(), Event()

        def on_chunk():
            gate.set()
            release.wait(20)

        def reject(row):
            if row["path"].casefold().endswith("/download") and fail_next.is_set():
                fail_next.clear()
                return 503

        trace = stack.enter_context(android_session(android, args.apk.resolve(), device, server, work,
                                                    on_download_chunk=on_chunk, reject=reject))
        try:
            device.shell("run-as", android.PACKAGE, "id")
            replay(android, device, gate, release, fail_next, trace, args.evidence)
        except Exception:
            (args.evidence / "failure.png").write_bytes(device.image())
            (args.evidence / "wire.json").write_text(json.dumps(trace, indent=2))
            raise
        finally:
            release.set()


if __name__ == "__main__":
    main()
