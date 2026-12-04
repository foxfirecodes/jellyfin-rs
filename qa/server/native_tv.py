# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Exercise TV browsing and Media3 with D-pad input on a disposable TV guest."""

import argparse
from contextlib import ExitStack
from io import BytesIO
import json
from pathlib import Path
import re
import tempfile
import time
from urllib.parse import urlsplit

from PIL import Image
from media_segments import INTRO, sidecar
from movie_srt import image_text
from native_offline_download import verify_adb_pid
from native_quick_connect import android_offer, enter_tv_text
from radeon_sustain import adb_server
from smoke import ROOT, SIGNAL, WORK, cleanup_on_signal, create_accounts, fixture, listen_port, rust_server, until
from syncplay_network import Network
from trickplay import LENGTH, movie, primary
import android

INTRO_END_MS = 26_000
KEY_SEEK_MS = 10_000


def dpad(device, direction, count=1):
    for _ in range(count):
        device.key("KEYCODE_DPAD_" + direction)
        time.sleep(.12)


def wait_text(device, text, timeout=15):
    expected = " ".join(re.findall(r"[A-Z]+", text.upper()))

    def visible():
        screen = device.image()
        if expected in image_text(screen):
            return True
        image = Image.open(BytesIO(screen))
        width, height = image.size
        for left, top, right, bottom in (
            (.235, .165, .475, .88), (.025, .129, .215, .32), (.435, .48, .64, .91),
            (.035, .36, .165, .445),
        ):
            crop = image.crop((width * left, height * top, width * right, height * bottom))
            cropped = BytesIO()
            crop.save(cropped, format="PNG")
            if expected in image_text(cropped.getvalue()):
                return True
        return False

    until(f"The TV did not show {text}", visible, timeout)


def focused(device):
    return next((node.get("content-desc") or node.get("text") for node in device.nodes()
                 if node.get("focused") == "true"), None)


def focus(device, key, name, limit=6):
    for _ in range(limit):
        if focused(device) == name:
            return
        dpad(device, key)
    assert focused(device) == name, (key, name, focused(device))


def account(device, row, expected):
    dpad(device, "UP")
    dpad(device, "CENTER")
    wait_text(device, "Playback settings")
    dpad(device, "DOWN", row)
    dpad(device, "CENTER")
    wait_text(device, expected)
    device.key("KEYCODE_BACK")


def sign_in(device, server, port):
    assert "android.software.leanback" in device.shell("pm", "list", "features")
    code = android_offer(device, f"http://127.0.0.1:{port}", True)
    assert server.call(f"/QuickConnect/Authorize?code={code}", method="POST")
    wait_text(device, "My Media", 30)


def replay(device, server, port, network):
    sign_in(device, server, port)
    account(device, 0, "No receivers are online")
    account(device, 1, "No downloaded videos")
    account(device, 2, "Preferred audio language")
    account(device, 6, "Current account")
    print("D-pad opened Play To, downloads, playback preferences and saved servers.", flush=True)

    dpad(device, "RIGHT")
    dpad(device, "CENTER")
    wait_text(device, "Libraries")
    wait_text(device, "Movies")
    dpad(device, "CENTER")
    wait_text(device, "Browse options")
    dpad(device, "CENTER")
    wait_text(device, "Close")
    # The fixture has one movie, so Shuffle All is disabled on this page.
    dpad(device, "RIGHT", 2)
    dpad(device, "CENTER")
    wait_text(device, "Genre")
    device.key("KEYCODE_BACK")
    device.key("KEYCODE_BACK")
    device.key("KEYCODE_BACK")
    wait_text(device, "My Media")

    print("D-pad reached the movie library and genre facets.", flush=True)
    dpad(device, "RIGHT", 3)
    dpad(device, "CENTER")
    device.control("Movies, shows, episodes", widget="android.widget.EditText")
    enter_tv_text(device, SIGNAL)
    until("The movie hint did not arrive", lambda: any(
        (node.get("text") or "").startswith("Signal") and
        node.get("class") == "android.widget.Button" for node in device.nodes()))
    dpad(device, "DOWN")
    assert (focused(device) or "").startswith("Signal"), focused(device)
    dpad(device, "CENTER")
    wait_text(device, "Mark played")
    print("The selected search hint opened the movie and its watch actions.", flush=True)
    dpad(device, "DOWN", 2)
    dpad(device, "RIGHT")
    dpad(device, "CENTER")
    wait_text(device, "Cast & crew")
    wait_text(device, "QA Dispatcher")
    device.key("KEYCODE_BACK")
    dpad(device, "UP", 2)
    dpad(device, "CENTER")

    playback(device, network)


def player_replay(device, server, port, network):
    sign_in(device, server, port)
    dpad(device, "CENTER")
    wait_text(device, "Browse options")
    dpad(device, "DOWN")
    dpad(device, "CENTER")
    wait_text(device, "Mark played")
    dpad(device, "CENTER")
    playback(device, network)


def thumbnail(device, track, position, color, name):
    left, top, right, _ = track
    x = round(left + (right - left) * position / (LENGTH * 1000))
    channel = {"green": 1, "blue": 2}[color]

    def displayed():
        screenshot = device.image()
        frame = Image.open(BytesIO(screenshot)).convert("RGB")
        # The overlay dims the playing video. The thumbnail paints the bright source pixels.
        for offset in (-30, 30):
            for height in (74, 106):
                dot = frame.getpixel((x + offset, top - height))
                behind = frame.getpixel((x + 160, top - height))
                if not primary(dot, color) or dot[channel] < behind[channel] + 35:
                    return None
        return screenshot

    screenshot = until(f"The TV did not show a bright {color} trickplay thumbnail", displayed, 4)
    (device.path / f"{name}.png").write_bytes(screenshot)


def transport_highlight(device):
    screenshot = device.image()
    frame = Image.open(BytesIO(screenshot)).convert("RGB")
    x, y = frame.width // 2, frame.height // 2
    button = frame.getpixel((x - 38, y))
    background = frame.getpixel((x - 100, y))
    # Sample the focus fill outside the glyph against the flat fixture video.
    if sum(foreground - ambient for foreground, ambient in zip(button, background)) > 65:
        return screenshot
    return None


def playback(device, network):
    until("TV did not begin the movie", lambda: device.playing(SIGNAL), 25)
    initial = until("The ready player did not highlight its central transport", lambda: transport_highlight(device), 3)
    (device.path / "ready-transport.png").write_bytes(initial)
    # Back hides the OSD. The next directional key only reveals it and restores focus.
    device.key("KEYCODE_BACK")
    until("Back did not hide the playing transport", lambda: not transport_highlight(device), 2)
    dpad(device, "UP")
    restored = until("The wake key did not restore focus to Pause", lambda: transport_highlight(device), 2)
    (device.path / "restored-transport.png").write_bytes(restored)
    dpad(device, "CENTER")
    until("D-pad Pause did not hold the video", lambda: device.media()[0] == "PAUSED")
    assert focused(device) == "Play", "Paused transport lost focus"
    focus(device, "DOWN", "Skip intro", limit=2)
    dpad(device, "CENTER")
    until("Skip intro did not seek and stay paused", lambda: (state := device.media())[0] == "PAUSED"
          and abs(state[1] - INTRO_END_MS) < 1000)

    focus(device, "DOWN", "Seek", limit=3)
    track = device.bounds(device.control("Seek"))
    before = len(network.events)
    device.key("KEYCODE_DPAD_RIGHT")
    try:
        thumbnail(device, track, INTRO_END_MS + KEY_SEEK_MS, "blue", "cold-right-preview")
    finally:
        tiles = {row["connection"] for row in network.events[before:]
                 if row.get("method") == "GET" and re.search(r"/trickplay/\d+/\d+\.jpg$",
                    row.get("path", ""), re.I)}
        served = [row for row in network.events[before:] if row.get("status") == 200
                  and row.get("connection") in tiles]
        print(f"First remote seek requested {len(tiles)} trickplay tile connections and received "
              f"{len(served)} successful replies.", flush=True)
    assert served, "The TV never received a trickplay tile from Rust"
    until("The TV timeline did not seek while paused", lambda: (state := device.media())[0] == "PAUSED"
          and abs(state[1] - INTRO_END_MS - KEY_SEEK_MS) < 1000)
    device.key("KEYCODE_DPAD_LEFT")
    thumbnail(device, track, INTRO_END_MS, "green", "cached-left-preview")
    until("Left did not return to the intro boundary", lambda: (state := device.media())[0] == "PAUSED"
          and abs(state[1] - INTRO_END_MS) < 1000)
    focus(device, "DOWN", "Audio tracks", limit=3)
    focus(device, "RIGHT", "Quality")
    dpad(device, "CENTER")
    device.control("Original")
    device.key("KEYCODE_BACK")
    until("Quality did not restore focus to its control", lambda: focused(device) == "Quality")

    focus(device, "UP", "Play", limit=3)
    dpad(device, "UP")
    focus(device, "RIGHT", "Play queue", limit=3)
    dpad(device, "CENTER")
    device.control("Repeat: Off")
    device.control("Shuffle: Off")
    device.key("KEYCODE_BACK")
    focus(device, "RIGHT", "Chapters", limit=2)
    dpad(device, "CENTER")
    device.control("00:30   Platform")
    # Android focuses the list itself. Directional keys select its rows.
    dpad(device, "DOWN", 3)
    dpad(device, "CENTER")
    until("Chapter selection did not seek and stay paused", lambda: (state := device.media())[0] == "PAUSED"
          and abs(state[1] - 30_000) < 1000)

    device.key("KEYCODE_BACK")
    assert device.media()[0] == "PAUSED"
    device.key("KEYCODE_BACK")
    wait_text(device, "Add favorite")
    print("Paused segment skip and chapter jump, two rendered trickplay thumbnails, Quality, queue and Back passed.",
          flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apk", type=Path, required=True)
    parser.add_argument("--tv-image", type=Path, required=True)
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--player-only", action="store_true", help="Replay TV Media3 and trickplay without the menu checks")
    parser.add_argument("--emulator-port", type=int, default=5572)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="native-tv-") as scratch, ExitStack() as stack:
        work = Path(scratch)
        media = work / "media"
        fixture.make_assets(media)
        source = next((media / "Movies").rglob("Signal*.mp4"))
        movie(source, work, colors=("red", "lime", "blue"), starts=(0, 10, 30))
        sidecar(source).write_text(json.dumps([INTRO | {"EndTicks": INTRO_END_MS * 10_000}]))
        nfo = source.parent / "movie.nfo"
        nfo.write_text(nfo.read_text().replace("</movie>",
            "<genre>Drama</genre><actor><name>QA Dispatcher</name><role>Dispatcher</role></actor></movie>"))
        binary = ROOT / "target/debug/jellyfin-server"
        data = work / "server"
        create_accounts(binary, data, admin=True)
        server = stack.enter_context(rust_server(binary, listen_port(), data, media / "Movies", None,
                                                 evidence, shows=media / "Shows"))
        server.sign_in()
        network = Network(stack, urlsplit(server.origin).port, 0, trace=True)
        port = urlsplit(network.origin).port
        android.PORT = args.emulator_port
        android.SERIAL = f"emulator-{android.PORT}"
        stack.enter_context(adb_server(evidence))
        verify_adb_pid(android, evidence)
        device = stack.enter_context(android.emulator(evidence, tv_image=args.tv_image, verify_pid=True))
        device.adb("install", args.apk.resolve())
        device.adb("reverse", f"tcp:{port}", f"tcp:{port}")
        try:
            (player_replay if args.player_only else replay)(device, server, port, network)
        finally:
            device.capture("last")
            device.adb("reverse", "--remove", f"tcp:{port}", check=False)


if __name__ == "__main__":
    main()
