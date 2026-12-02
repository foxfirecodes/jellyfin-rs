# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Replay an Android Media3 viewer and stock Web on the Rust SyncPlay server."""

import argparse
from contextlib import ExitStack
from csv import DictReader
from hashlib import file_digest
from io import BytesIO
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time
from urllib.parse import urlsplit

from PIL import Image, ImageOps

from syncplay import GROUP, SyncTrace, control, menu, mouse, position
from growing_ts import stage_web
from movie_srt import image_text
from radeon_sustain import adb_server
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal,
    create_accounts, listen_port, render_assets, rust_server, signal_item, until, web_login,
)
from syncplay_network import Network
import android

SECOND = "Beacon"


def visible_text(device, scratch, name):
    # The Android browse surface draws its egui controls onto one canvas.
    screenshot = scratch / "android-ui.png"
    screenshot.write_bytes(device.image())
    with Image.open(screenshot) as frame:
        frame.convert("L").point(lambda level: 0 if level > 100 else 255).save(screenshot)
    tsv = subprocess.check_output(["tesseract", screenshot, "stdout", "--psm", "11", "tsv"],
                                  text=True, stderr=subprocess.DEVNULL)
    lines = {}
    for word in DictReader(tsv.splitlines(), delimiter="\t"):
        if word["text"].strip():
            line = tuple(word[field] for field in ("block_num", "par_num", "line_num"))
            lines.setdefault(line, []).append(word)
    for words in lines.values():
        if name.casefold() in " ".join(w["text"] for w in words).casefold():
            left = min(int(w["left"]) for w in words)
            right = max(int(w["left"]) + int(w["width"]) for w in words)
            top = min(int(w["top"]) for w in words)
            bottom = max(int(w["top"]) + int(w["height"]) for w in words)
            return (left + right) // 2, (top + bottom) // 2
    return None


def rendered_seconds(screenshot):
    # testsrc2 burns the clock into the upper left of the frame. SyncPlay
    # does not publish the foreground player's clock through MediaSession.
    with Image.open(BytesIO(screenshot)) as frame:
        clock = frame.crop((2, 620, 276, 661)).convert("RGB")
    mask = Image.new("L", clock.size)
    mask.putdata([0 if r > 88 and g > 64 and b < g * .65 else 255
                  for r, g, b in clock.get_flattened_data()])
    data = BytesIO()
    ImageOps.expand(mask.resize((clock.width * 3, clock.height * 3)), border=12, fill=255).save(data, format="PNG")
    for mode in ("7", "13"):
        result = subprocess.check_output(
            ["tesseract", "stdin", "stdout", "--psm", mode, "-c", "tessedit_char_whitelist=0123456789:."],
            input=data.getvalue(), stderr=subprocess.DEVNULL,
        ).decode().strip()
        match = re.fullmatch(r"(\d{2}):?(\d{2}):?(\d{2})\.?(\d{3})", result)
        if match:
            hours, minutes, seconds, millis = map(int, match.groups())
            if hours == 0 and minutes < 6 and seconds < 60:
                return minutes * 60 + seconds + millis / 1000
    return None


def replay(args, work, evidence, server, device):
    server.sign_in()
    signal = signal_item(server)["Id"]
    beacon, = server.call(f"/Items?Recursive=true&IncludeItemTypes=Movie&SearchTerm={SECOND}")["Items"]
    samples = []
    last = {}

    def group():
        return next((g for g in server.call("/SyncPlay/List") if g["GroupName"] == GROUP), None)

    with ExitStack() as stack:
        browser = stack.enter_context(chromium(args.chromium, work, evidence, server.origin, browser_type=SyncTrace))
        proxy = Network(stack, urlsplit(server.origin).port, 0)
        port = urlsplit(proxy.origin).port
        device.adb("reverse", f"tcp:{port}", f"tcp:{port}")
        stack.callback(device.adb, "reverse", "--remove", f"tcp:{port}", check=False)
        device.adb("install", args.apk)
        stack.callback(device.shell, "am", "force-stop", android.PACKAGE, check=False)
        device.adb("logcat", "-c")
        web_login(browser, server)
        browser.open_movie(signal, SIGNAL)
        menu(browser)
        control(browser, "Create a new group", within="#app-sync-play-menu")
        record = {"group_id": until("Web group was not created", group)["GroupId"]}

        def checkpoint(label, title, item, paused, low, high):
            started = time.monotonic()
            previous = None

            def sample():
                nonlocal previous
                screenshot = device.image()
                web = position(browser)
                native = rendered_seconds(screenshot)
                current_group = group()
                last.update(label=label, android_seconds=native, web=web,
                            group=current_group and current_group["State"])
                if not web or not current_group or native is None:
                    return None
                recent = [e["Data"]["Data"] for e in browser.sync if e.get("Data", {}).get("Type") == "PlayQueue"]
                if not recent or recent[-1]["Playlist"][recent[-1]["PlayingItemIndex"]]["ItemId"] != item:
                    return None
                if (current_group["State"] != ("Paused" if paused else "Playing")
                        or web["paused"] != paused or not low <= native <= high
                        or not low <= web["seconds"] <= high or abs(web["seconds"] - native) > 1.5):
                    return None
                now = time.monotonic()
                if previous is None:
                    previous = native, web, now
                    return None
                first, first_web, earlier = previous
                if paused and (native != first or abs(web["seconds"] - first_web["seconds"]) > .05):
                    previous = native, web, now
                    return None
                if now - earlier < .45 or (not paused and (native - first < .25 or web["frames"] <= first_web["frames"])):
                    return None
                (evidence / f"android-checkpoint-{len(samples) + 1}.png").write_bytes(screenshot)
                return {
                    "label": label, "title": title, "group": current_group["State"],
                    "android_seconds": native, "web": web, "elapsed_seconds": now - started,
                    "previous_android_seconds": first, "previous_web": first_web,
                }

            observed = until(label, sample, timeout=28)
            samples.append(observed)
            print(observed, flush=True)
            return observed

        def android_has_video():
            return any(node.get("class") == "android.view.SurfaceView" for node in device.nodes())

        def pause_web():
            mouse(browser)
            browser.click(".btnPause")
            until("Both players did not pause", lambda: group()["State"] == "Paused")

        try:
            device.login(port, lambda: until("Android Home did not appear", lambda:
                         "MY MEDIA" in image_text(device.capture("android-home")), timeout=20),
                         username=OBSERVER, password=OBSERVER_PASSWORD)
            device.tap(650, 125)
            device.tap(*until("Android join action was not visible", lambda: visible_text(device, work, "Join")))

            until("Android did not join the Web group", lambda: OBSERVER in group()["Participants"])

            browser.click(".btnPlayOrResume, .btnPlay")
            checkpoint("Web starts Media3", SIGNAL, signal, False, .4, 22)
            # An accessibility dump can outlast the playing overlay's timeout.
            # Tap the video edge, then the centered toggle once the overlay opens.
            time.sleep(2.6)
            device.tap(288, 888)
            time.sleep(.45)
            device.capture("android-pause-control")
            device.tap(432, 856)
            checkpoint("Android pauses both players", SIGNAL, signal, True, .4, 28)
            mouse(browser)
            browser.click(".osdPositionSlider", fraction=.34)
            held = checkpoint("Both players seek while paused", SIGNAL, signal, True, 115, 132)
            device.capture("paused-before-reconnect")

            proxy.set_socket(False)
            until("Android did not detach its player when the control socket closed",
                  lambda: not android_has_video())
            time.sleep(1)
            peer = position(browser)
            assert group()["State"] == "Paused" and peer["paused"] and abs(peer["seconds"] - held["web"]["seconds"]) < .15
            proxy.set_socket(True)
            restored = checkpoint("Android reopens the paused group at the held position", SIGNAL, signal, True, 115, 132)
            assert group()["GroupId"] == record["group_id"] and OBSERVER in group()["Participants"]
            assert abs(restored["android_seconds"] - held["android_seconds"]) < .5
            device.capture("paused-after-reconnect")

            device.click(device.show_player_control("Play"))
            checkpoint("Android resumes both after reconnect", SIGNAL, signal, False, 115, 142)
            pause_web()
            device.click(device.show_player_control("SyncPlay"))
            device.click(device.control("Stop group playback"))
            until("Group Stop did not clear the browser and Android players", lambda:
                  position(browser) is None and not android_has_video())

            beacon_title = visible_text(device, work, SECOND)
            if beacon_title is None:
                device.shell("input", "swipe", "790", "1450", "790", "765", "400")
                beacon_title = until("Android did not display the Beacon card",
                                     lambda: visible_text(device, work, SECOND))
            device.capture("beacon-card")
            # The observed portrait Home card puts Play near its lower right.
            x, y = beacon_title
            device.tap(x + 84, y - 111)
            checkpoint("Android starts Web on Beacon", SECOND, beacon["Id"], False, .4, 23)

            pause_web()
            device.control(f"{SECOND} (2024)")
            device.capture("android-beacon-paused")
            device.click(device.show_player_control("SyncPlay"))
            device.click(device.control("Leave group"))
            until("Android did not leave", lambda: group() is not None and OBSERVER not in group()["Participants"])
            menu(browser)
            control(browser, "Leave group")
            until("Last leave did not remove the group", lambda: group() is None)
            record["left"] = True
        finally:
            device.capture("android-last")
            logs = device.adb("logcat", "-d", "-v", "brief", "JellyfinMedia3:I", "CCodec:I",
                              "ExoPlayerImplInternal:E", "*:S", check=False).decode()
            (evidence / "mediacodec.log").write_text(re.sub(r"https?://\S+", "<media URL>", logs))
            (evidence / "positions.json").write_text(json.dumps(record | {
                "checkpoints": samples, "last_probe": last,
            }, indent=2) + "\n")
            (evidence / "wire.json").write_text(json.dumps(browser.sync, indent=2) + "\n")
            (evidence / "relay.json").write_text(json.dumps(proxy.events, indent=2) + "\n")
            (evidence / "android-controls.json").write_text(json.dumps([
                (n.get("text"), n.get("content-desc"), n.get("class"), n.get("bounds"))
                for n in device.nodes() if n.get("package") == android.PACKAGE
            ], indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apk", type=Path, required=True)
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    args.apk = args.apk.resolve(strict=True)
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="syncplay-android-") as scratch:
        work = Path(scratch)
        media = work / "media"
        signal = render_assets(media, False)
        (media / "Movies" / f"{SECOND} (2024).mp4").hardlink_to(signal)
        web = stage_web(work)
        data = work / "db"
        create_accounts(args.binary, data, admin=True)
        android.WORK = work / "emulator"
        with adb_server(work), android.emulator(evidence) as device:
            with args.apk.open("rb") as apk:
                info = {"apk_revision": android.apk_build(args.apk), "apk_sha256": file_digest(apk, "sha256").hexdigest()}
            info["device"] = {prop: device.shell("getprop", prop).strip() for prop in
                              ("ro.build.fingerprint", "ro.product.cpu.abi", "ro.build.version.sdk")}
            (evidence / "build.json").write_text(json.dumps(info, indent=2) + "\n")
            with rust_server(args.binary, listen_port(), data, media / "Movies", web, evidence) as server:
                replay(args, work, evidence, server, device)


if __name__ == "__main__":
    main()
