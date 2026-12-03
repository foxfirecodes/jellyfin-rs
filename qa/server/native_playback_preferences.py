# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Save native playback preferences and replay track, resume and queue behavior."""

import argparse
from collections import defaultdict
from contextlib import ExitStack
import csv
import io
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time

from PIL import Image, ImageOps

from movie_srt import android_session, android_wire, image_text
from native_quality import BEFORE, POS, START, STOP, PROGRESS, make_media
from smoke import (
    ROOT, SIGNAL, WORK, cleanup_on_signal, create_accounts, fixture, listen_port,
    resume_position, rust_server, signal_item, until, upstream,
)
from flow_desktop import Candidate

EPISODE_MS = 28_000
AUTOPLAY = "EnableNextEpisodeAutoPlay"
QUALITY = "Default video quality on this device"
SETTINGS = "Playback settings"
AUDIO = "Preferred audio language"
SUBTITLES = "Preferred subtitle language"
AUDIO_DEFAULT = "Prefer the file’s default audio track"
NEXT = "Play next episode automatically"


def prepare(media):
    make_media(media)
    folder = media / "Movies/Signal (2024)"
    movie = folder / "Signal (2024).mp4"
    temp = folder / "tagged.mp4"
    fixture.render("-i", str(movie), "-map", "0", "-c", "copy", "-metadata:s:a:1", "language=ara",
                   "-metadata:s:a:1", "handler_name=Arabic Alternate", "-movflags", "+faststart", str(temp))
    temp.replace(movie)
    (folder / "Signal (2024).eng.srt").rename(folder / "Signal (2024).ara.srt")
    (folder / "Signal (2024).eng.srt").write_text(
        "1\n00:01:34,000 --> 00:01:55,000\nOTHER CAPTION\n")
    season = media / "Shows/Night Shift/Season 01"
    for index in range(1, 4):
        fixture.render("-f", "lavfi", "-i", "testsrc2=s=320x180:r=12",
                       "-f", "lavfi", "-i", "sine=frequency=220:sample_rate=48000",
                       "-t", str(EPISODE_MS // 1000), "-c:v", "libx264", "-preset", "ultrafast",
                       "-threads", "2", "-pix_fmt", "yuv420p", "-c:a", "aac", "-movflags", "+faststart",
                       str(season / f"Night Shift S01E{index:02}.mp4"))


class Desktop:
    def __init__(self, stack, work, origin):
        self.stack, self.work, self.origin = stack, work, origin
        self.boot()

    def boot(self):
        self.desktop = self.stack.enter_context(ExitStack())
        (self.work / "candidate-state.json").unlink(missing_ok=True)
        self.player = Candidate(self.desktop, ROOT / "target/debug/jellyfin-rs", self.work, (1280, 900),
                                self.origin, profile=self.work / "profile")

    def restart(self):
        self.desktop.close()
        self.boot()

    def match(self, name, group=None):
        return next((row for row in (self.player.snapshot() or {}).get("controls", [])
                     if (row["name"] == name or name == "Resume" and row["name"].startswith("Resume at "))
                     and row["point"] and row["enabled"]
                     and (group is None or row["group"] == group)), None)

    def click(self, label, group=None):
        self.player.act("click", until(f"Desktop control missing: {label}", lambda: self.match(label, group)))

    def settings(self):
        self.click("Account", "header")
        self.click(SETTINGS)

    def choose(self, field, choice):
        self.click(field, SETTINGS)
        if not self.match(choice, field):
            for _ in range(30):
                rows = until("Menu did not show any options", lambda: [
                    row for row in self.player.snapshot()["controls"]
                    if row["group"] == field and row["point"]
                ])
                self.player.window.pointer(rows[len(rows) // 2]["point"])
                self.player.window.xdo("click", 5, "sleep", .12)
                if self.match(choice, field):
                    break
        self.click(choice, field)

    def checkbox(self, field):
        self.click(field, SETTINGS)

    def save(self):
        self.click("Save", SETTINGS)
        until("Playback settings did not close", lambda: not self.match("Cancel", SETTINGS))

    def open(self, title, resume=False):
        if title == SIGNAL:
            self.click("Home", "header")
            self.click(SIGNAL)
        else:
            for label, group in (("Shows", "header"), ("Night Shift", None),
                                 ("Season 1", "Seasons"), ("Arrival", None)):
                self.click(label, group)
        self.click("Resume" if resume else "Play", None if title == SIGNAL else "Details actions")

    def show_controls(self):
        self.player.window.pointer((550, 840))
        self.player.window.pointer((850, 840))

    def sample(self):
        playback = (self.player.snapshot() or {}).get("playback") or {}
        return playback.get("position_ms", -1), playback.get("paused")

    def pause(self):
        self.show_controls()
        if self.sample()[1] is False:
            self.click("Pause")
        until("Desktop did not pause", lambda: self.sample()[1] is True)

    def seek(self, position, duration):
        self.pause()
        left, top, width, height = until("Seek missing", lambda: self.match("Seek"))["bounds"]
        self.player.window.pointer((left + width * position / duration, top + height / 2))
        self.player.window.xdo("click", 1)

    def subtitle_off(self):
        self.show_controls()
        self.click("Subtitles")
        self.click("Off", "Subtitles")

    def quality(self, label):
        self.show_controls()
        self.click("Settings")
        self.click("Quality", "Settings")
        self.click(label, "Quality")

    def stop(self):
        self.show_controls()
        self.click("Back", "header")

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


def ocr_lines(image):
    result = subprocess.run(["tesseract", "stdin", "stdout", "--psm", "11", "tsv"],
                            input=image, capture_output=True, check=True)
    lines = defaultdict(list)
    for row in csv.DictReader(io.StringIO(result.stdout.decode()), delimiter="\t"):
        if row["level"] == "5" and row["text"].strip():
            key = tuple(row[field] for field in ("page_num", "block_num", "par_num", "line_num"))
            lines[key].append(row)
    return lines.values()


def crop_text(image, bounds):
    frame = Image.open(io.BytesIO(image)).crop(bounds)
    frame = ImageOps.autocontrast(ImageOps.grayscale(frame))
    data = io.BytesIO()
    frame.save(data, format="PNG")
    result = subprocess.run(["tesseract", "stdin", "stdout", "--psm", "7"],
                            input=data.getvalue(), capture_output=True, check=True)
    return result.stdout.decode().strip().casefold()


class Android:
    def __init__(self, device):
        self.device = device

    def text_point(self, label, *, below=0, image=None):
        words = re.findall(r"\w+", label.casefold())
        for line in ocr_lines(image if image is not None else self.image()):
            tokens = [(word, row) for row in line for word in re.findall(r"\w+", row["text"].casefold())]
            flat = [word for word, _ in tokens]
            offsets = range(len(tokens)) if len(words) > 1 else range(1)
            for offset in offsets:
                if flat[offset:offset + len(words)] != words:
                    continue
                if len(words) == 1 and label != "Resume" and flat != words:
                    continue
                match = [row for _, row in tokens[offset:offset + len(words)]]
                left = min(int(row["left"]) for row in match)
                right = max(int(row["left"]) + int(row["width"]) for row in match)
                top = min(int(row["top"]) for row in match)
                bottom = max(int(row["top"]) + int(row["height"]) for row in match)
                return (left + right) // 2, (top + bottom) // 2 + below
        return None

    def text_click(self, label, *, below=0):
        self.device.tap(*self.settled_point(label, below=below))

    def settled_point(self, label, *, below=0):
        previous = None

        def stable():
            nonlocal previous
            point = self.text_point(label, below=below)
            old, previous = previous, point
            if point and old and all(abs(a - b) < 12 for a, b in zip(old, point)):
                return point

        return until(f"Android settings label missing or moving: {label}", stable)

    def restart(self):
        import android
        self.device.shell("am", "force-stop", android.PACKAGE)
        self.device.launch_portrait()

    def settings(self):
        until("Player window still covers browsing", self.closed)
        width, _ = self.device.size()
        self.device.tap(round(width * .92), 125)
        self.text_click(SETTINGS)

    def selected(self, field, choice):
        image = self.image()
        if (label := self.text_point(field, image=image)) is None:
            return False
        width, _ = self.device.size()
        return crop_text(image, (45, label[1] + 48, width - 45, label[1] + 124)) == choice.casefold()

    def choose(self, field, choice):
        x, y = self.settled_point(field, below=90)
        self.device.tap(x, y)
        until(f"Android chooser did not open: {field}",
              lambda: self.text_point(SETTINGS) is None and self.text_point(field))
        (self.device.path / "preference-choices.png").write_bytes(self.image())
        width, height = self.device.size()
        top, bottom = round(height * .32), round(height * .70)
        for _ in range(12):
            if (point := self.text_point(choice)) is not None:
                self.device.tap(*point)
                until(f"Android chooser did not close: {field}", lambda: self.text_point(SETTINGS))
                until(f"Android did not select {choice}", lambda: self.selected(field, choice))
                return
            self.device.shell("input", "swipe", width // 2, bottom, width // 2, top, 750)
            time.sleep(.35)
        raise AssertionError(f"Android menu {field} did not show {choice}")

    def checkbox(self, field):
        self.text_click(field)

    def save(self):
        def button():
            image = self.image()
            if (field := self.text_point(QUALITY, image=image)) is not None:
                y = field[1] + 232
                if crop_text(image, (45, y - 45, 185, y + 45)) == "save":
                    return (115, y)

        self.device.tap(*until("Android settings Save button missing", button))
        until("Playback settings did not close", lambda: self.text_point(SETTINGS) is None)

    def open(self, title, resume=False):
        if resume:
            self.device.open(title, wait_for_playback=False)
            if self.sample()[0] < 0 and self.text_point("Resume"):
                self.text_click("Resume")
        else:
            self.device.open(title)

    def sample(self):
        state, ms, _ = self.device.media()
        return ms, state == "PAUSED"

    def pause(self):
        self.device.dispatch("pause")

    def seek(self, position, duration):
        self.pause()
        x0, y0, x1, y1 = self.device.bounds(self.device.show_player_control("Seek"))
        inset = round(11 * 420 / 160)
        self.device.tap(round(x0 + inset + (x1 - x0 - 2 * inset) * position / duration), (y0 + y1) // 2)

    def subtitle_off(self):
        self.device.click(self.device.show_player_control("Subtitles"))
        self.device.click(self.device.control("Off"))

    def quality(self, label):
        self.device.click(self.device.show_player_control("Quality"))
        self.device.click(self.device.control(label))

    def stop(self):
        self.device.key("KEYCODE_BACK")

    def next(self):
        self.pause()
        self.device.click(self.device.show_player_control("Next track"))

    def play(self):
        self.device.dispatch("play")

    def closed(self):
        return not self.device.player_dialog()

    def image(self):
        return self.device.image()


def normalize(id):
    return id.replace("-", "").lower()


def configure(viewer, **fields):
    config = viewer.call("/Users/Me")["Configuration"]
    config.update(fields)
    viewer.call("/Users/Configuration", config)


def check(client, trace, server, movie, episodes, evidence):
    def offered(after, item, cap=None):
        return until("PlaybackInfo did not negotiate the expected default", lambda: next(
            (row for row in trace[after:] if row["path"].lower().endswith("/playbackinfo")
             and normalize(row["path"].split("/")[-2]) == normalize(item)
             and row.get("playback_request") and row["playback_request"]["MaxStreamingBitrate"] == cap
             and row["status"] < 400), None), timeout=25)

    def reported(after, item, path=START, method=None):
        return until(f"Missing playback report {path}", lambda: next(
            (row for row in trace[after:] if row["path"].lower() == path and row.get("item")
             and normalize(row["item"]) == normalize(item) and row["status"] < 400
             and (method is None or row["method"] == method)), None), timeout=30)

    config = server.call("/Users/Me")["Configuration"]
    client.settings()
    client.choose(AUDIO, "Arabic")
    client.checkbox(AUDIO_DEFAULT)
    client.choose(SUBTITLES, "Arabic")
    client.choose("Subtitle mode", "Always show subtitles")
    client.checkbox(NEXT)
    if evidence:
        (evidence / "settings.png").write_bytes(client.image())
    client.save()
    saved = server.call("/Users/Me")["Configuration"]
    assert saved["AudioLanguagePreference"] == "ara" and saved["SubtitleLanguagePreference"] == "ara", saved
    assert saved["PlayDefaultAudioTrack"] is False and saved["SubtitleMode"] == "Always" and saved[AUTOPLAY] is False, saved
    changed = {"AudioLanguagePreference", "SubtitleLanguagePreference", "PlayDefaultAudioTrack", "SubtitleMode", AUTOPLAY}
    assert all(saved[key] == value for key, value in config.items() if key not in changed), saved
    print("Viewer settings saved and untouched fields preserved.", flush=True)

    before = len(trace)
    client.open(SIGNAL)
    started = reported(before, movie, method="DirectPlay")
    defaults = offered(before, movie)["defaults"][0]
    assert defaults["audio"] is not None and defaults["subtitle"] is not None, defaults
    tracks = server.call(f"/Items/{movie}?fields=MediaStreams")["MediaStreams"]
    assert all(any(row["Index"] == index and row["Language"] == "ara" for row in tracks)
               for index in defaults.values()), (defaults, tracks)
    client.seek(POS - 2500, 306_000)
    until("Seek did not settle", lambda: abs(client.sample()[0] - (POS - 2500)) < 3000)
    client.play()
    until("The preferred subtitle did not render", lambda: BEFORE in image_text(client.image()), timeout=14)
    client.pause()
    client.subtitle_off()
    configure(server, AudioLanguagePreference="eng", SubtitleLanguagePreference="eng")
    before = len(trace)
    client.quality("720 kbps")
    request = offered(before, movie, 720_000)["playback_request"]
    assert request["AudioStreamIndex"] == defaults["audio"] and request["SubtitleStreamIndex"] == -1, request
    handoff = reported(before, movie, PROGRESS, "Transcode")
    assert handoff["paused"] and handoff["ticks"] > 50_000 * 10_000, handoff
    client.stop()
    stopped = reported(before, movie, STOP)
    assert stopped["session"] != started["session"]
    assert abs(resume_position(server, movie) - stopped["ticks"]) <= 10_000
    print("Offered track defaults rendered and the explicit Off choice survived a quality handoff.", flush=True)

    client.settings()
    client.choose(QUALITY, "720 kbps")
    client.save()
    client.restart()
    before = len(trace)
    client.open(SIGNAL, resume=True)
    cap = offered(before, movie, 720_000)["playback_request"]
    assert abs(cap["StartTimeTicks"] - stopped["ticks"]) < 30_000_000, cap
    reported(before, movie, method="Transcode")
    client.stop()
    reported(before, movie, STOP)

    arrival, departure = episodes["Arrival"], episodes["Departure"]
    before = len(trace)
    client.open("Arrival")
    reported(before, arrival)
    client.seek(EPISODE_MS - 2500, EPISODE_MS)
    until("Episode seek did not settle", lambda: client.sample()[0] > EPISODE_MS - 6000)
    client.play()
    reported(before, arrival, STOP)
    until("Autoplay Off did not close the finished episode", client.closed)
    assert not any(row.get("item") and normalize(row["item"]) == normalize(departure)
                   for row in trace[before:])

    before = len(trace)
    client.open("Arrival")
    reported(before, arrival)
    client.next()
    reported(before, departure)
    client.stop()
    reported(before, departure, STOP)
    client.settings()
    client.checkbox(NEXT)
    client.save()
    assert server.call("/Users/Me")["Configuration"][AUTOPLAY] is True

    before = len(trace)
    client.open("Arrival")
    reported(before, arrival)
    client.seek(EPISODE_MS - 2500, EPISODE_MS)
    until("Episode seek did not settle", lambda: client.sample()[0] > EPISODE_MS - 6000)
    client.play()
    reported(before, departure)
    print("Saved languages, subtitle mode, autoplay Off/On, manual Next, and default quality on Resume passed.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pinned", action="store_true")
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--emulator-port", type=int, default=5578)
    parser.add_argument("--evidence", type=Path)
    args = parser.parse_args()
    if args.evidence:
        args.evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with (cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="playback-preferences-") as scratch,
          ExitStack() as stack):
        work = Path(scratch)
        media = work / "media"
        prepare(media)
        if args.pinned:
            server, _ = stack.enter_context(upstream(work, media, prepared=True))
        else:
            binary = ROOT / "target/debug/jellyfin-server"
            create_accounts(binary, work / "data")
            server = stack.enter_context(rust_server(binary, listen_port(), work / "data",
                                                       media / "Movies", None, work, shows=media / "Shows"))
        server.sign_in()
        configure(server, AudioLanguagePreference="", SubtitleLanguagePreference="", SubtitleMode="Default",
                  PlayDefaultAudioTrack=True, RememberSubtitleSelections=False, **{AUTOPLAY: True})
        movie = signal_item(server)["Id"]
        episodes = {row["Name"]: row["Id"] for row in server.call(
            "/Items?Recursive=true&IncludeItemTypes=Episode")["Items"]}
        trace = []
        if args.apk:
            import android
            from radeon_sustain import adb_server
            android.PORT = args.emulator_port
            android.SERIAL = f"emulator-{android.PORT}"
            stack.enter_context(adb_server(work))
            device = stack.enter_context(android.emulator(work))
            trace = stack.enter_context(android_session(android, args.apk.resolve(), device, server, work,
                                                        capture_playback=True))
            client = Android(device)
        else:
            port = stack.enter_context(android_wire(server.origin, trace, capture_playback=True))
            client = Desktop(stack, work, f"http://127.0.0.1:{port}")
        try:
            check(client, trace, server, movie, episodes, args.evidence)
        except Exception:
            if args.evidence:
                (args.evidence / "wire.json").write_text(json.dumps(trace, indent=2) + "\n")
                (args.evidence / "failure.png").write_bytes(client.image())
                for name in ("candidate-state.json", "candidate.log", "rust-server.log", "emulator.log",
                             "preference-choices.png"):
                    if (work / name).exists():
                        (args.evidence / name).write_bytes((work / name).read_bytes())
            raise


if __name__ == "__main__":
    main()
