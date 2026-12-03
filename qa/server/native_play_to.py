# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Play a synthetic movie from Rust Desktop to Rust Android over Jellyfin sessions."""

import argparse
from contextlib import ExitStack
from pathlib import Path
import tempfile
from urllib.parse import urlencode, urlsplit

from native_saved_accounts import Android, Desktop, authenticated, profile, verify
from native_offline_download import request, verify_adb_pid
from native_playback_preferences import crop_text
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, cleanup_on_signal, create_accounts,
    listen_port, render_assets, rust_server, signal_item, until, upstream,
)


def session_rows(viewer, user):
    return viewer.call("/Sessions?" + urlencode({"ControllableByUserId": user}))


def play_route(session, movie, command="PlayNow"):
    return f"/Sessions/{session}/Playing?" + urlencode({"itemIds": movie, "playCommand": command})


def open_picker(app):
    app.click("Account")
    app.click("Play To")


def picker_control(app, name):
    control = until(f"Play To did not show {name}", lambda: next(
        (entry for entry in (app.app.snapshot() or {}).get("controls", [])
         if entry["group"] == "Play To" and entry["name"] == name and
         entry["point"] and entry["enabled"]), None))
    app.app.window.act("click", control)


def replay(app, receiver, server, movie, *, pinned):
    viewer_token = profile(app.settings(), OBSERVER)["token"]
    viewer = authenticated(server, viewer_token)
    user = viewer.call("/Users/Me")["Id"]

    def online_receiver():
        return next((row for row in session_rows(viewer, user)
                     if row.get("DeviceName") == "android" and row.get("SupportsRemoteControl")), None)

    target = until("Android did not advertise a live remote receiver", online_receiver, 35)
    target_id = target["Id"]
    assert "Video" in target["PlayableMediaTypes"]
    if not pinned:
        unrelated = server.call("/Users/Me")["Id"]
        assert not any(row["Id"] == target_id for row in session_rows(server, unrelated))
        request(server, "/Sessions?" + urlencode({"ControllableByUserId": user}), status=403)
        request(server, play_route(target_id, movie), status=404, method="POST")
        request(viewer, play_route("0" * 32, movie), status=404, method="POST")
        request(viewer, play_route(target_id, movie, "PlayNext"), status=400, method="POST")

    open_picker(app)
    app.click("android")
    app.click("Signal")
    app.click("Play")
    until("Android did not play the controller's movie", lambda: receiver.device.playing("Signal"), 30)
    until("The server did not report named playback for the receiver",
          lambda: (row := online_receiver()) and row.get("NowPlayingItem", {}).get("Name") == "Signal")
    open_picker(app)
    picker_control(app, "Pause")
    until("The receiver did not pause", lambda: receiver.device.media()[0] == "PAUSED")
    picker_control(app, "Seek receiver")

    def seek_reached_center():
        state, position, _ = receiver.device.media()
        return state == "PAUSED" and 165_000 <= position <= 195_000

    try:
        until("The remote seek did not reach the center of the movie while paused",
              seek_reached_center, 25)
    except AssertionError:
        print("Receiver after seek:", receiver.device.media(), flush=True)
        target = online_receiver() or {}
        print("Reported after seek:", target.get("PlayState"), flush=True)
        raise
    picker_control(app, "Play")
    until("The receiver did not resume", lambda: receiver.device.playing("Signal"))
    picker_control(app, "Stop")
    until("The receiver did not close playback", receiver.ui.closed)
    until("The receiver did not clear its reported playback",
          lambda: (row := online_receiver()) is not None and not row.get("NowPlayingItem"))

    if not pinned:
        server.call(f"/Users/{user}/Policy", {"EnableAllFolders": False, "EnabledFolders": []})
        request(viewer, play_route(target_id, movie), status=404, method="POST")
        server.call(f"/Users/{user}/Policy", {"EnableAllFolders": True})
    receiver.device.shell("am", "force-stop", receiver.android.PACKAGE)
    until("The disconnected receiver stayed selectable", lambda: online_receiver() is None, 30)
    if not pinned:
        request(viewer, play_route(target_id, movie), status=404, method="POST")
    print("Desktop → Android Play Now, Pause, Seek, Play, Stop and receiver disconnect passed.", flush=True)
    if not pinned:
        print("Denied other viewers and arbitrary, inaccessible, unsupported and disconnected targets.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--desktop", type=Path, required=True)
    parser.add_argument("--apk", type=Path, required=True)
    parser.add_argument("--pinned", action="store_true")
    parser.add_argument("--emulator-port", type=int, default=5572)
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)

    import android
    from radeon_sustain import adb_server

    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="play-to-") as scratch, ExitStack() as stack:
        work = Path(scratch)
        media = work / "media"
        render_assets(media, False)
        binary = ROOT / "target/debug/jellyfin-server"
        if args.pinned:
            server, _ = stack.enter_context(upstream(work, media, prepared=True))
            server.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
        else:
            data = work / "server"
            create_accounts(binary, data, admin=True)
            server = stack.enter_context(rust_server(binary, listen_port(), data, media / "Movies", None,
                                                     evidence, shows=media / "Shows"))
            server.sign_in()
        movie = signal_item(server)["Id"]
        port = urlsplit(server.origin).port
        android.PORT = args.emulator_port
        android.SERIAL = f"emulator-{android.PORT}"
        stack.enter_context(adb_server(work))
        verify_adb_pid(android, work)
        device = stack.enter_context(android.emulator(work, verify_pid=True))
        device.path = evidence
        device.reset_portrait()
        device.adb("install", args.apk.resolve())
        device.adb("reverse", f"tcp:{port}", f"tcp:{port}")

        try:
            device.launch_portrait()
            until("Android did not offer Connect",
                  lambda: crop_text(device.image(), (333, 696, 530, 771)) == "connect", 35)
            device.tap(432, 733)
            receiver = Android(android, device)
            receiver.login(f"http://127.0.0.1:{port}", OBSERVER, OBSERVER_PASSWORD)
            receiver.home()
            controller = Desktop(stack, args.desktop.resolve(), evidence)
            controller.login(server.origin, OBSERVER, OBSERVER_PASSWORD)
            verify(controller, OBSERVER, server.origin)
            replay(controller, receiver, server, movie, pinned=args.pinned)
        except Exception:
            device.capture("play-to-android")
            if "controller" in locals():
                (evidence / "play-to-desktop.png").write_bytes(controller.app.window.screenshot())
            raise
        finally:
            device.adb("reverse", "--remove", f"tcp:{port}", check=False)


if __name__ == "__main__":
    main()
