# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Switch quality through the native controls against Rust or pinned Jellyfin."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import tempfile

from movie_srt import android_session, android_wire, image_text
from smoke import (
    ROOT, SIGNAL, WORK, cleanup_on_signal, create_accounts, fixture, listen_port,
    resume_position, rust_server, signal_item, until, upstream,
)
from flow_desktop import Candidate, wait_for

START = "/sessions/playing"
PROGRESS = START + "/progress"
STOP = START + "/stopped"
ENCODINGS = "/videos/activeencodings"
LOW = 720_000
POS = 95_000
BEFORE = "INITIAL QUALITY CAPTION"
AFTER = "REPLACEMENT QUALITY CAPTION"


def make_media(media):
    fixture.make_assets(media)
    folder = media / "Movies/Signal (2024)"
    fixture.render(
        "-f", "lavfi", "-i", "testsrc2=s=640x360:r=15",
        "-f", "lavfi", "-i", "sine=frequency=220:sample_rate=48000",
        "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
        "-map", "0:v", "-map", "1:a", "-map", "2:a", "-t", "306",
        "-vf", "drawbox=y=ih-72:w=iw:h=72:color=black:t=fill",
        "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2", "-pix_fmt", "yuv420p",
        "-g", "30", "-b:v", "1800k", "-minrate", "1800k", "-maxrate", "1800k", "-bufsize", "3600k",
        "-x264-params", "nal-hrd=cbr", "-c:a", "aac", "-metadata:s:a:0", "language=eng",
        "-metadata:s:a:1", "language=fra", "-metadata:s:a:1", "handler_name=French Alternate",
        "-disposition:a:0", "default", "-disposition:a:1", "0",
        "-movflags", "+faststart", str(folder / "Signal (2024).mp4"),
    )
    (folder / "Signal (2024).eng.srt").write_text(
        f"1\n00:01:34,000 --> 00:01:41,000\n{BEFORE}\n\n"
        f"2\n00:01:44,000 --> 00:02:30,000\n{AFTER}\n\n"
    )


class Rejection:
    mode = None
    session = None

    def __call__(self, request):
        path = request["path"].lower()
        if self.mode == "offer" and (request.get("playback_request") or {}).get("MaxStreamingBitrate") == LOW:
            return 503
        if self.mode == "media" and self.session == request.get("session") and path.endswith(".m3u8"):
            return 404
        return None


def check_switch(client, trace, server, item, rejection, *, pinned, failures):
    def rows(path):
        return [r for r in trace if r["path"].lower() == path and r["status"] < 400]

    def report(path, method, *, previous=None):
        return until(f"{path} did not report {method}", lambda: next(
            (r for r in reversed(rows(path)) if r.get("method") == method
             and (previous is None or r["previous"] == previous)), None), timeout=40)

    started = report(START, "DirectPlay")
    if isinstance(client, Android):
        client.pause_and_seek(91_000)
        client.position(paused=True, near=91_000)
        client.select_tracks()
        client.play()
        client.check_caption(BEFORE)
        client.device.dispatch("pause")
    else:
        client.pause_and_seek()
        client.select_tracks()
    before = client.position(paused=True, near=POS)
    if failures:
        rejection.mode = "offer"
        client.quality("720 kbps")
        until("PlaybackInfo rejection did not reach the player", lambda: any(
            r["status"] == 503 and r.get("playback_request") for r in trace))
        client.position(paused=True, near=before)
        assert not any(r["method"] != "DirectPlay" for r in rows(PROGRESS))
        rejection.mode = None

    client.quality("720 kbps")
    hls = report(PROGRESS, "Transcode", previous=started["session"])
    paused = client.position(paused=True, near=before)
    active_cue = client.caption_visible(BEFORE) if isinstance(client, Android) else None
    capped = next(r for r in trace if r.get("session") == hls["session"] and r.get("playback_request"))
    cap_request = capped["playback_request"]
    assert cap_request["MaxStreamingBitrate"] == LOW, cap_request
    assert cap_request["MediaSourceId"].replace("-", "").lower() == item.replace("-", "").lower()
    assert cap_request["AudioStreamIndex"] == client.audio, cap_request
    assert abs(hls["ticks"] // 10_000 - paused) < 2_000 and hls["paused"], hls
    client.play()
    client.position(paused=False, near=paused)
    client.check_caption(AFTER)
    client.quality("Original")
    direct = report(PROGRESS, "DirectPlay", previous=hls["session"])
    assert not direct["paused"], direct
    assert direct["ticks"] >= hls["ticks"] and direct["session"] != started["session"], direct
    original = next(r["playback_request"] for r in trace
                    if r.get("session") == direct["session"] and r.get("playback_request"))
    assert original["AudioStreamIndex"] == client.audio, original
    assert abs(direct["ticks"] - original["StartTimeTicks"]) < 30_000_000, direct
    assert any(r["session"] == hls["session"] for r in rows(ENCODINGS))

    if failures:
        # The second capped offer succeeds, but its media fails before playback can commit.
        rejection.mode = "media"
        client.pause_and_seek()
        recovery_position = client.position(paused=True, near=POS)
        client.quality("720 kbps")
        failed = until("No replacement media failure was observed", lambda: next(
            (r for r in trace if r["status"] == 404 and r.get("session") == rejection.session
             and r["path"].endswith(".m3u8")), None), timeout=40)
        until("The failed offer was not retired", lambda: any(
            r["session"] == failed["session"] for r in rows(ENCODINGS)), timeout=45)
        client.position(paused=True, near=recovery_position)
        assert all(r["session"] != failed["session"] for r in rows(PROGRESS))
        rejection.mode = None
        offers = len(trace)
        client.quality("Auto")
        until("The restored player did not negotiate Auto", lambda: any(
            r.get("playback_request") and r["playback_request"]["MaxStreamingBitrate"] is None
            for r in trace[offers:]))
        client.position(paused=True, near=recovery_position)

    client.stop()
    stopped = report(STOP, "DirectPlay", previous=hls["session"])
    assert len(rows(START)) == len(rows(STOP)) == 1
    assert stopped["session"] == direct["session"], stopped
    until("Final playhead did not reach Continue Watching",
          lambda: abs(resume_position(server, item) - stopped["ticks"]) <= 10_000)
    data = server.call(f"/Items/{item}")["UserData"]
    assert data["PlayCount"] == 1, data
    print(f"Direct → HLS paused at {paused} ms → Direct playing; final resume {stopped['ticks'] // 10_000} ms", flush=True)
    if active_cue is not None:
        print(f"Android rendered both cue starts. The already active cue was visible after the paused handoff: {active_cue}", flush=True)
    if not pinned:
        check_report_order(server, item)


def check_report_order(server, item):
    def offer():
        return server.call(f"/Items/{item}/PlaybackInfo")["PlaySessionId"]

    def report(path, session, seconds, previous=None):
        server.call(path, {"ItemId": item, "MediaSourceId": item, "PositionTicks": seconds * 10_000_000,
                           "PlaySessionId": session, "PreviousPlaySessionId": previous,
                           "PlayMethod": "DirectPlay"})

    old, new = offer(), offer()
    report(START, old, 0)
    report(PROGRESS, new, 120, old)
    report(PROGRESS, old, 55, offer())
    report(STOP, old, 60)
    assert resume_position(server, item) == 1_200_000_000
    report(STOP, new, 125, old)
    data = server.call(f"/Items/{item}")["UserData"]
    assert (data["PlaybackPositionTicks"], data["PlayCount"]) == (1_250_000_000, 2), data


class Desktop:
    def __init__(self, player, audio, *, from_library=False):
        self.player, self.audio = player, audio
        wait_for(player.snapshot, lambda s: s["screen"] == "home" and s["ready"], "Desktop Home")
        if from_library:
            self.click("Movies", group="header")
        self.click(SIGNAL)
        self.click("Play")

    def click(self, label, *, group=None):
        def control():
            return next((r for r in (self.player.snapshot() or {}).get("controls", [])
                         if r["name"] == label and r["enabled"] and r["point"]
                         and (group is None or r["group"] == group)), None)
        self.player.act("click", wait_for(control, bool, label, timeout=15))

    def show_controls(self):
        window = self.player.window
        window.xdo("mousemove", "--window", window.window, 550, 840, "sleep", .12,
                   "mousemove", "--window", window.window, 850, 840)

    def position(self, *, paused, near=None):
        def read():
            snapshot = self.player.snapshot() or {}
            playback = snapshot.get("playback")
            if playback and snapshot["ready"] and playback["paused"] == paused:
                ms = playback["position_ms"]
                return ms if near is None or abs(ms - near) < 2_000 else None
        return until(f"Desktop playhead near {near} ms (paused={paused})", read, timeout=43)

    def pause_and_seek(self):
        if not (self.player.snapshot() or {}).get("playback", {}).get("paused"):
            self.show_controls()
            self.click("Pause")
        self.position(paused=True)
        self.show_controls()
        seek = wait_for(lambda: next((r for r in self.player.snapshot()["controls"]
                                     if r["name"] == "Seek" and r["point"]), None), bool, "Seek")
        left, top, width, height = seek["bounds"]
        window = self.player.window
        window.pointer((left + width * POS / 306_000, top + height / 2))
        window.xdo("click", 1)

    def select_tracks(self):
        self.show_controls()
        self.click("Audio")
        snapshot = wait_for(self.player.snapshot, lambda snap: any(
            r["group"] == "Audio" for r in snap["controls"]), "audio menu")
        names = [control["name"] for control in snapshot["controls"] if control["group"] == "Audio"]
        alternate = next((name for name in names if track_language(name, "French", "fr", "fra", "fre")), None)
        assert alternate, names
        self.click(alternate, group="Audio")
        self.click("Subtitles")
        until("Subtitle menu did not open", lambda: any(
            row["group"] == "Subtitles" for row in self.player.snapshot()["controls"]))
        label = next(row["name"] for row in self.player.snapshot()["controls"]
                     if row["group"] == "Subtitles" and row["name"] != "Off")
        self.click(label, group="Subtitles")

    def check_caption(self, expected):
        until("The selected caption was absent after the quality change", lambda:
              expected in image_text(self.player.screenshot()), timeout=18)

    def quality(self, choice):
        self.show_controls()
        self.click("Settings")
        self.click("Quality", group="Settings")
        self.click(choice, group="Quality")

    def play(self):
        self.show_controls()
        self.click("Play")

    def stop(self):
        self.show_controls()
        self.click("Back")


class Android:
    def __init__(self, device, audio):
        self.device, self.audio = device, audio
        device.open(SIGNAL)

    def position(self, *, paused, near=None):
        def read():
            state, ms, title = self.device.media()
            if title == SIGNAL and state == ("PAUSED" if paused else "PLAYING"):
                return ms if near is None or abs(ms - near) < 2_000 else None
        return until(f"Android playhead near {near} ms (paused={paused})", read, timeout=43)

    def pause_and_seek(self, position=POS):
        self.device.dispatch("pause")
        left, top, right, bottom = self.device.bounds(self.device.show_player_control("Seek"))
        inset = round(11 * 420 / 160)
        if abs(self.device.media()[1] - position) < 15_000:
            self.device.tap(round(left + inset + (right - left - 2 * inset) * .5), (top + bottom) // 2)
            self.position(paused=True, near=153_000)
        self.device.tap(round(left + inset + (right - left - 2 * inset) * position / 306_000),
                        (top + bottom) // 2)

    def select_tracks(self):
        # Media3 can expose a container language code or the generic Track label.
        # The wire assertion checks the alternate's actual source index.
        for menu in ("Audio tracks", "Subtitles"):
            self.device.click(self.device.show_player_control(menu))
            def tracks():
                rows = [row for row in self.device.nodes()
                        if row.get("class") == "android.widget.CheckedTextView"]
                return rows if len(rows) == 2 else None
            self.device.click(until(f"{menu} did not offer two choices", tracks)[1])

    def caption_visible(self, expected):
        return (self.device.find(expected) is not None
                or expected in image_text(self.device.capture("quality-caption")))

    def check_caption(self, expected):
        try:
            until(f"Android did not render {expected}", lambda: self.caption_visible(expected), timeout=18)
        except AssertionError:
            self.device.dispatch("pause")
            self.device.click(self.device.show_player_control("Subtitles"))
            print([(node.get("text"), node.get("checked")) for node in self.device.nodes()
                   if node.get("class") == "android.widget.CheckedTextView"], flush=True)
            raise

    def quality(self, choice):
        playing = self.device.media()[0] == "PLAYING"
        # Keep the controls visible while UIAutomator finds the option, then restore
        # the intent before making the selection in the open menu.
        if playing:
            self.device.dispatch("pause")
        self.device.click(self.device.show_player_control("Quality"))
        option = self.device.control(choice)
        if playing:
            self.device.dispatch("play")
        self.device.click(option)

    def play(self):
        self.device.dispatch("play")

    def stop(self):
        if self.device.media()[0] == "PAUSED":
            self.device.click(self.device.show_player_control("Back"))
        else:
            self.device.key("KEYCODE_BACK")


def track_language(label, title, *codes):
    return bool(label and (title in label or label.casefold() in codes))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pinned", action="store_true")
    parser.add_argument("--failures", action="store_true")
    parser.add_argument("--native", type=Path, default=ROOT / "target/debug/jellyfin-rs")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--evidence", type=Path)
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    with (cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="native-quality-", dir=WORK) as scratch,
          ExitStack() as stack):
        work = Path(scratch)
        media = work / "media"
        make_media(media)
        if args.pinned:
            server, _ = stack.enter_context(upstream(work, media, prepared=True))
        else:
            create_accounts(args.server, work / "data", admin=True)
            server = stack.enter_context(rust_server(args.server, listen_port(), work / "data",
                                                      media / "Movies", None, work))
        server.sign_in()
        item = signal_item(server)["Id"]
        source = server.call(f"/Items/{item}?fields=MediaStreams")["MediaStreams"]
        audio = [s["Index"] for s in source if s["Type"] == "Audio"][1]
        rejection = Rejection()
        trace = []

        def reject(request):
            if rejection.mode == "media":
                rejection.session = next((r["session"] for r in reversed(trace)
                    if (r.get("playback_request") or {}).get("MaxStreamingBitrate") == LOW
                    and r.get("session")), None)
            return rejection(request)

        if args.apk:
            import android
            from radeon_sustain import adb_server
            android.PORT = 5642 if args.pinned else 5640
            android.SERIAL = f"emulator-{android.PORT}"
            stack.enter_context(adb_server(work))
            device = stack.enter_context(android.emulator(work))
            trace = stack.enter_context(android_session(android, args.apk.resolve(), device, server, work,
                                                        capture_playback=True, reject=reject))
            client = Android(device, audio)
        else:
            port = stack.enter_context(android_wire(server.origin, trace, capture_playback=True, reject=reject))
            player = Candidate(stack, args.native, work, (1280, 900), f"http://127.0.0.1:{port}", profile=work / "profile")
            client = Desktop(player, audio)
        try:
            check_switch(client, trace, server, item, rejection, pinned=args.pinned, failures=args.failures)
        except Exception:
            print([(r["path"], r["status"], r.get("method"), r.get("session"), r.get("ticks"))
                   for r in trace if r["path"].lower().startswith(START)
                   or r["path"].lower().endswith(("/playbackinfo", "/master.m3u8", "/stream", ENCODINGS))], flush=True)
            if not args.apk:
                snapshot = player.snapshot()
                print(snapshot["screen"], snapshot["playback"],
                      [r["name"] for r in snapshot["controls"] if r["point"]], flush=True)
            if args.evidence:
                args.evidence.mkdir(parents=True, exist_ok=True)
                (args.evidence / "wire.json").write_text(json.dumps(trace, indent=2))
                for name in ("rust-server.log", "candidate.log", "candidate-state.json"):
                    if (work / name).exists():
                        (args.evidence / name).write_bytes((work / name).read_bytes())
                if args.apk:
                    shot = device.capture("quality-failure")
                    (args.evidence / shot.name).write_bytes(shot.read_bytes())
                    (args.evidence / "controls.txt").write_text(
                        "\n".join(str(node.attrib) for node in device.nodes()))
                    (args.evidence / "player.log").write_bytes(
                        device.adb("logcat", "-d", "-s", "JellyfinMedia3:I", check=False))
            raise


if __name__ == "__main__":
    main()
