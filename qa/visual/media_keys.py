# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Exercise Linux MPRIS transport while the desktop client is unfocused."""

import argparse
from contextlib import ExitStack
import os
from pathlib import Path
import subprocess
import sys
from tempfile import mkdtemp

import fixture
from cleanup import cleanup_on_signal
from flow import checkpoint, select
from flow_desktop import Candidate, wait_for
from visual import QAError, checked_output


def bus_environment(client):
    main, windows = client.window_inventory()
    pid = next(window["pid"] for window in windows if window["id"] == main)
    entries = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
    address = next(entry.partition(b"=")[2] for entry in entries
                   if entry.startswith(b"DBUS_SESSION_BUS_ADDRESS="))
    return {**os.environ, "DBUS_SESSION_BUS_ADDRESS": os.fsdecode(address)}


def replay(stack, client, run):
    bus = bus_environment(client)

    def playerctl(*args):
        output = subprocess.run(["playerctl", "--player=jellyfin_rs", *args], env=bus,
                                capture_output=True, text=True, timeout=5)
        return output.stdout.strip() if output.returncode == 0 else None

    def playback(title, paused):
        return checkpoint(client, {"id": title, "screen": "playback", "title": title, "paused": paused})

    home = checkpoint(client, {"id": "home", "screen": "home"})
    wait_for(lambda: playerctl("status"), lambda status: status == "Stopped", "idle MPRIS service")
    playerctl("play")
    client.act("click", select(home, {"name": "Search", "group": "header"}))
    client.window.xdo("type", "--clearmodifiers", "--delay", 28, "--", "Arrival")
    client.window.xdo("key", "Return")
    results = checkpoint(client, {"id": "search", "screen": "browse",
                                  "present": [{"name": "Arrival", "role": "card"}]})
    client.act("click", select(results, {"name": "Arrival", "role": "card"}))
    details = checkpoint(client, {"id": "episode", "screen": "details", "title": "Arrival",
                                  "present": [{"name": "Play", "role": "button"}]})
    client.act("click", select(details, {"name": "Play", "role": "button"}))
    first = "Night Shift - S1:E1 - Arrival"
    second = "Night Shift - S1:E2 - Departure"
    playback(first, False)

    focus_title = "QA Media Keys Focus"
    with (run / "focus.log").open("wb") as log:
        focus = subprocess.Popen(["xmessage", "-title", focus_title, "-center", "QA focus target"],
                                 env=client.window.env, stdout=log, stderr=subprocess.STDOUT)
    stack.callback(focus.wait)
    stack.callback(focus.terminate)
    window = wait_for(lambda: client.window.find_window(f"^{focus_title}$"), bool, "focus target")
    client.window.xdo("windowactivate", "--sync", window)

    def check_focus():
        active = checked_output(["xdotool", "getactivewindow"], env=client.window.env)
        if int(active) != int(window):
            raise QAError("The media-key replay requires Jellyfin to stay unfocused")

    def transport(command, title, status):
        check_focus()
        subprocess.run(["playerctl", "--player=jellyfin_rs", command], env=bus,
                       check=True, timeout=5)
        playback(title, status == "Paused")
        wait_for(lambda: playerctl("status"), lambda actual: actual == status, f"MPRIS {status}")
        wait_for(lambda: playerctl("metadata", "title"), lambda actual: actual == title, f"MPRIS {title}")

    transport("play-pause", first, "Paused")
    transport("play", first, "Playing")
    transport("pause", first, "Paused")
    transport("play-pause", first, "Playing")
    transport("next", second, "Playing")
    transport("previous", first, "Playing")
    subprocess.run(["playerctl", "--player=jellyfin_rs", "stop"], env=bus, check=True, timeout=5)
    checkpoint(client, {"id": "stopped", "screen": "details", "title": "Arrival"})
    wait_for(lambda: playerctl("status"), lambda status: status == "Stopped", "stopped MPRIS service")
    if playerctl("metadata", "title"):
        raise QAError("MPRIS reported a title after playback stopped")
    check_focus()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", type=Path, default=fixture.ROOT / "target/release/jellyfin-rs")
    parser.add_argument("--port", type=int, default=18106)
    args = parser.parse_args()
    work = fixture.ROOT / "target/visual/media-keys"
    work.mkdir(parents=True, exist_ok=True)
    run = Path(mkdtemp(prefix="run-", dir=work))
    container = fixture.CONTAINER + "-media-keys"
    try:
        if fixture.container_info(container):
            raise QAError("Another media-key replay is using the fixture")
        with ExitStack() as stack:
            stack.callback(lambda: fixture.container_info(container)
                           and fixture.execute("docker", "stop", container, stdout=subprocess.DEVNULL))
            fixture.start(args.port, container=container, media=work / "media")
            origin = f"http://127.0.0.1:{args.port}"
            client = Candidate(stack, args.candidate.resolve(), run, (1280, 900), origin)
            replay(stack, client, run)
    except (QAError, RuntimeError, OSError, subprocess.SubprocessError) as error:
        print(f"Media keys: {error}. Evidence: {run}", file=sys.stderr)
        return 1
    print(f"MPRIS transport and metadata passed while Jellyfin was unfocused. Evidence: {run}")
    return 0


if __name__ == "__main__":
    with cleanup_on_signal():
        sys.exit(main())
