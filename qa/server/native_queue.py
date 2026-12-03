# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Replay the native Play queue with synthetic episodes on Rust or pinned Jellyfin."""

import argparse
from contextlib import ExitStack, contextmanager
import json
from pathlib import Path
import tempfile
from threading import Event

from movie_srt import android_session, android_wire
from smoke import (
    ROOT, WORK, cleanup_on_signal, create_accounts, fixture, listen_port,
    resume_position, rust_server, until, upstream,
)
from flow_desktop import Candidate

TITLE = "Play queue"
EPISODES = ("Arrival", "Departure", "Return")
LABELS = {title: f"Night Shift - S1:E{index} - {title}" for index, title in enumerate(EPISODES, 1)}
START = "/sessions/playing"
STOP = START + "/stopped"
LENGTH = 308_000
SEEK = 62_000


def make_media(media):
    fixture.make_assets(media)
    season = media / "Shows/Night Shift/Season 01"
    for index in range(1, 4):
        fixture.render(
            "-f", "lavfi", "-i", "testsrc2=s=320x180:r=10",
            "-f", "lavfi", "-i", f"sine=frequency={200 * index}:sample_rate=48000",
            "-t", str(LENGTH // 1000), "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2",
            "-pix_fmt", "yuv420p", "-c:a", "aac", "-movflags", "+faststart",
            str(season / f"Night Shift S01E{index:02}.mp4"),
        )


class StopGate:
    def __init__(self):
        self.requested = Event()
        self.release = Event()
        self.holding = False

    @contextmanager
    def hold(self):
        self.holding = True
        self.requested.clear()
        self.release.clear()
        try:
            yield
        finally:
            self.holding = False
            self.release.set()

    def __call__(self, request):
        if self.holding and request["path"].lower() == STOP:
            self.requested.set()
            self.release.wait(timeout=12)


class Desktop:
    def __init__(self, player):
        self.player = player
        for label, group in (("Shows", "header"), ("Night Shift", None),
                             ("Season 1", "Seasons"), ("Arrival", None), ("Play", "Details actions")):
            self.click(label, group)

    def control(self, label, group=None):
        return next((row for row in (self.player.snapshot() or {}).get("controls", [])
                     if row["name"] == label and row["enabled"] and row["point"]
                     and (group is None or row["group"] == group)), None)

    def click(self, label, group=None):
        self.player.act("click", until(f"Missing Desktop control {label}", lambda: self.control(label, group)))

    def show_controls(self):
        self.player.window.pointer((560, 840))
        self.player.window.pointer((820, 840))

    def open_queue(self):
        self.show_controls()
        self.click(TITLE, "header")

    def action(self, label):
        self.click(label, TITLE)

    def rows(self):
        return [row["name"] for row in (self.player.snapshot() or {}).get("controls", [])
                if row["group"] == TITLE
                and row["name"].removeprefix("Now playing · ").removeprefix("Loading · ") in LABELS.values()]

    def paused_at(self):
        snapshot = self.player.snapshot() or {}
        playback = snapshot.get("playback")
        return playback["position_ms"] if playback and playback["paused"] else None

    def seek(self, position):
        self.show_controls()
        if self.paused_at() is None:
            self.click("Pause")
        seek = until("Desktop seek bar hidden", lambda: self.control("Seek"))
        left, top, width, height = seek["bounds"]
        self.player.window.pointer((left + width * position / LENGTH, top + height / 2))
        self.player.window.xdo("click", 1)

    def close_queue(self):
        self.action("Close queue")

    def next(self):
        self.show_controls()
        self.click("Skip to next")

    def play(self):
        self.show_controls()
        self.click("Play")

    def closed(self):
        return (self.player.snapshot() or {}).get("screen") == "details"

    def image(self):
        return self.player.screenshot()


class Android:
    def __init__(self, device):
        self.device = device
        device.open("Arrival")

    def open_queue(self):
        if self.device.media()[0] == "PLAYING":
            self.device.dispatch("pause")
        self.device.click(self.device.show_player_control(TITLE))

    def action(self, label):
        self.device.click(self.device.control(label))

    def rows(self):
        return [text for row in self.device.nodes() if (text := row.get("text", ""))
                .removeprefix("Now playing · ").removeprefix("Loading · ") in LABELS.values()]

    def paused_at(self):
        state, position, _ = self.device.media()
        return position if state == "PAUSED" else None

    def seek(self, position):
        self.device.dispatch("pause")
        x0, y0, x1, y1 = self.device.bounds(self.device.show_player_control("Seek"))
        inset = round(11 * 420 / 160)
        self.device.tap(round(x0 + inset + (x1 - x0 - 2 * inset) * position / LENGTH), (y0 + y1) // 2)

    def close_queue(self):
        self.device.key("KEYCODE_BACK")

    def next(self):
        if self.device.media()[0] == "PLAYING":
            self.device.dispatch("pause")
        self.device.click(self.device.show_player_control("Next track"))

    def play(self):
        self.device.dispatch("play")

    def closed(self):
        return not self.device.player_dialog()

    def image(self):
        return self.device.image()


def check_queue(client, trace, gate, server, episodes, evidence):
    def starts():
        return [row["item"].replace("-", "").lower() for row in trace
                if row["path"].lower() == START and row["status"] < 400]

    def expect_starts(*titles):
        expected = [episodes[title].replace("-", "").lower() for title in titles]
        try:
            until(f"Wrong playback starts, expected {titles}", lambda: starts() == expected, timeout=28)
        except AssertionError:
            print("Observed playback starts:", starts(), flush=True)
            raise

    def order(*titles, current):
        expected = [("Now playing · " if title == current else "") + LABELS[title] for title in titles]
        until(f"Unexpected queue order, expected {expected}", lambda: client.rows() == expected)

    expect_starts("Arrival")
    client.seek(SEEK)
    position = until("Seek did not settle paused",
                     lambda: ms if (ms := client.paused_at()) is not None and abs(ms - SEEK) < 6000 else None)
    client.open_queue()
    order(*EPISODES, current="Arrival")
    if evidence:
        (evidence / "queue.png").write_bytes(client.image())
    client.action("Shuffle: Off")
    order("Arrival", "Return", "Departure", current="Arrival")
    client.action("Move down " + LABELS["Arrival"])
    order("Return", "Arrival", "Departure", current="Arrival")
    client.action("Shuffle: On")
    order(*EPISODES, current="Arrival")
    client.action("Move up " + LABELS["Return"])
    order("Arrival", "Return", "Departure", current="Arrival")
    assert abs(client.paused_at() - position) < 500
    assert len(starts()) == 1
    client.close_queue()

    if isinstance(client, Android):
        client.device.fullscreen()
        player_window = client.device.player_dialog()
        assert player_window and client.device.landscape()
    client.open_queue()
    order("Arrival", "Return", "Departure", current="Arrival")
    if evidence and isinstance(client, Android):
        (evidence / "queue-fullscreen.png").write_bytes(client.image())
    with gate.hold():
        client.action(LABELS["Return"])
        assert gate.requested.wait(8), "Outgoing stop report did not reach the gate"
        if isinstance(client, Desktop):
            # Replace the destination while the outgoing stop is still in flight.
            client.open_queue()
            client.action(LABELS["Departure"])
        else:
            until("Queue dismiss did not return to the original player window",
                  lambda: client.device.player_dialog() == player_window, 3)
        assert len(starts()) == 1
    selected = "Departure" if isinstance(client, Desktop) else "Return"
    expect_starts("Arrival", selected)
    stored = resume_position(server, episodes["Arrival"])
    assert abs(stored // 10_000 - position) < 1500, stored
    if isinstance(client, Android):
        assert client.device.player_dialog() == player_window and client.device.landscape()

    client.open_queue()
    client.action("Repeat: Off")
    client.close_queue()
    client.next()
    expect_starts("Arrival", selected, selected)

    client.open_queue()
    client.action("Remove " + LABELS["Arrival"])
    order("Return", "Departure", current=selected)
    client.action("Repeat: One")
    client.close_queue()

    client.next()
    if isinstance(client, Android):
        expect_starts("Arrival", selected, selected, "Departure")
        client.next()
    prior = ["Arrival", selected, selected, "Departure", "Return"] if isinstance(client, Android) \
        else ["Arrival", selected, selected, "Return"]
    expect_starts(*prior)

    client.open_queue()
    client.action("Repeat: All")
    client.close_queue()
    for last in (False, True):
        client.seek(LENGTH - 2500)
        until("Seek did not settle near the episode end", lambda: (client.paused_at() or 0) > LENGTH - 7000)
        client.play()
        if not last:
            expect_starts(*prior, "Departure")
    until("Repeat Off did not close playback at the end of the queue", client.closed, 25)
    assert len(starts()) == len(prior) + 1
    print(f"{type(client).__name__} queue edits, shuffle restoration, resume and repeat passed.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pinned", action="store_true")
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--evidence", type=Path)
    args = parser.parse_args()
    if args.evidence:
        args.evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with (cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="native-queue-") as scratch,
          ExitStack() as stack):
        work = Path(scratch)
        media = work / "media"
        make_media(media)
        if args.pinned:
            server, _ = stack.enter_context(upstream(work, media, prepared=True))
        else:
            binary = ROOT / "target/debug/jellyfin-server"
            create_accounts(binary, work / "data")
            server = stack.enter_context(rust_server(binary, listen_port(), work / "data",
                                                       media / "Movies", None, work, shows=media / "Shows"))
        server.sign_in()
        configuration = server.call("/Users/Me")["Configuration"]
        configuration["EnableNextEpisodeAutoPlay"] = True
        server.call("/Users/Configuration", configuration)
        episodes = {row["Name"]: row["Id"] for row in server.call(
            "/Items?Recursive=true&IncludeItemTypes=Episode")["Items"]}
        gate = StopGate()
        trace = []
        try:
            if args.apk:
                import android
                from radeon_sustain import adb_server
                android.PORT = 5660 if args.pinned else 5658
                android.SERIAL = f"emulator-{android.PORT}"
                stack.enter_context(adb_server(work))
                device = stack.enter_context(android.emulator(work))
                trace = stack.enter_context(android_session(android, args.apk.resolve(), device, server, work,
                                                            capture_playback=True, reject=gate))
                client = Android(device)
            else:
                port = stack.enter_context(android_wire(server.origin, trace, capture_playback=True, reject=gate))
                player = Candidate(stack, ROOT / "target/debug/jellyfin-rs", work, (1280, 900),
                                   f"http://127.0.0.1:{port}", profile=work / "profile")
                client = Desktop(player)
            check_queue(client, trace, gate, server, episodes, args.evidence)
        except Exception:
            if args.evidence:
                import shutil
                (args.evidence / "wire.json").write_text(json.dumps(trace, indent=2) + "\n")
                for name in ("candidate-state.json", "candidate.log", "rust-server.log", "emulator.log"):
                    if (work / name).exists():
                        shutil.copyfile(work / name, args.evidence / name)
                if args.apk and "device" in locals():
                    shutil.copyfile(device.capture("queue-failure"), args.evidence / "android.png")
                    (args.evidence / "android-ui.txt").write_text(
                        "\n".join(str(node.attrib) for node in device.nodes()))
            raise


if __name__ == "__main__":
    main()
