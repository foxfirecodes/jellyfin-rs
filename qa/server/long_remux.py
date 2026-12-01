# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay startup, deep seeks, and restart resume for a long copy-only stream."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import tempfile
import uuid
from urllib.parse import urlsplit

from remux import TITLE, Trace, relay, scratch_empty
from smoke import (
    ROOT, WORK, chromium, cleanup_on_signal, create_accounts, fixture,
    listen_port, resume_position, rust_server, until, upstream, web_login,
)

RUNTIME = 2520
SEEK_FORWARD = .74
SEEK_BACK = .28


def make_assets(media):
    fixture.make_assets(media)
    folder = media / "Movies" / TITLE
    folder.mkdir()
    source = folder / f"{TITLE}.flv"
    fixture.render("-f", "lavfi", "-i", "testsrc2=s=160x90:r=12",
                   "-f", "lavfi", "-i", "sine=frequency=220:sample_rate=48000",
                   "-t", str(RUNTIME), "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2",
                   "-pix_fmt", "yuv420p", "-g", "71", "-sc_threshold", "0",
                   "-force_key_frames", "expr:gte(t,n_forced*17)", "-c:a", "aac",
                   "-flvflags", "add_keyframe_index", str(source))
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><year>2024</year><lockdata>true</lockdata></movie>")
    return source


def snapshot_upstream(container):
    lines = fixture.execute("docker", "exec", container, "find", "/cache/transcodes",
                            "-maxdepth", "1", "-type", "f", "-printf", "%f\t%s\n",
                            capture_output=True).stdout.splitlines()
    files = {name: int(size) for line in lines for name, size in [line.split("\t")]}
    jobs = []
    logs = fixture.execute("docker", "exec", container, "ls", "-1", "/config/log",
                           capture_output=True).stdout.splitlines()
    for name in logs:
        if not name.startswith("FFmpeg.Remux"):
            continue
        log = fixture.execute("docker", "exec", container, "cat", f"/config/log/{name}",
                              capture_output=True).stdout
        command = next((line for line in log.splitlines() if line.startswith("/usr/lib/jellyfin-ffmpeg/ffmpeg ")), "")
        if f"/{TITLE}.flv" not in command:
            continue
        get = lambda option: next(iter(re.findall(rf"(?:^|\s)-{option}\s+(\S+)", command)), None)
        jobs.append({"job": name, "input_seek": get("ss"), "first_segment": get("start_number"),
                     "segment_seconds": get("hls_time"), "copy_video": "-codec:v:0 copy" in command,
                     "copy_audio": "-codec:a:0 copy" in command})
    return {"files": len(files), "bytes": sum(files.values()), "jobs": jobs}


class MeasuredTrace(Trace):
    def __init__(self, *args):
        super().__init__(*args)
        self.fragments = {}
        self.delivered = {}

    def observe(self, message):
        super().observe(message)
        params = message.get("params", {})
        if message.get("method") == "Network.responseReceived":
            response = params["response"]
            path = urlsplit(response["url"]).path
            if response["url"].startswith(self.origin + "/") and "/hls1/main/" in path and response["status"] == 200:
                headers = {key.lower(): value for key, value in response["headers"].items()}
                self.fragments[params["requestId"]] = (int(Path(path).stem), headers.get("content-length"))
        if message.get("method") == "Network.loadingFinished" and params["requestId"] in self.fragments:
            ordinal, length = self.fragments.pop(params["requestId"])
            size = int(length) if length is not None else int(params["encodedDataLength"])
            self.delivered[ordinal] = max(self.delivered.get(ordinal, 0), size)


def frame(browser, target):
    def presented():
        return browser.js("""
            (() => {
                const video = document.querySelector('video');
                if (!video) return;
                if (!video.qaFrameObserver) {
                    video.qaFrameObserver = true;
                    const observe = (_, view) => {
                        video.qaPresented = {seconds: video.currentTime, media_time: view.mediaTime,
                            decoded_frames: video.getVideoPlaybackQuality().totalVideoFrames};
                        video.requestVideoFrameCallback(observe);
                    };
                    video.requestVideoFrameCallback(observe);
                }
                return !video.paused && video.readyState >= 2 ? video.qaPresented : null;
            })()
        """)
    def near_target():
        result = presented()
        if (result and result["decoded_frames"] > 0 and abs(result["seconds"] - target) < 12
                and abs(result["seconds"] - result["media_time"]) < 1):
            return result
    return until(f"Browser did not present a frame near {target:.1f}s", near_target, 30)


def active_checkpoint(browser, evidence, name, target, activity):
    record = frame(browser, target)
    record["packaging"] = activity()
    record["fragments_delivered"] = dict(browser.delivered)
    browser.snap(evidence / f"{name}.png")
    return record


def seek(browser, fraction):
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=525, y=790)
    browser.click(".osdPositionSlider", fraction=fraction)


def click_resume(browser, item):
    card = f"""[...document.querySelectorAll('.card[data-id="{item}"]')].find(card =>
        card.checkVisibility() && card.closest('.verticalSection')
        ?.querySelector('h2')?.textContent.trim() === 'Continue Watching')"""
    point = until("Relay did not appear in Continue Watching", lambda: browser.js(f"""
        (() => {{
            const card = {card};
            if (!card) return null;
            card.scrollIntoView({{block:'center'}});
            const rect = card.getBoundingClientRect();
            return [rect.x + rect.width / 2, rect.y + rect.height / 3];
        }})()
    """))
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=point[0], y=point[1])
    browser.select(f"({card})?.querySelector('button[data-action=resume]')")


def replay(executable, profile, evidence, server, item, activity, saved=0, *, seek_on_resume=False):
    evidence.mkdir(parents=True)
    with chromium(executable, profile, evidence, server.origin, browser_type=MeasuredTrace) as browser:
        web_login(browser, server)
        if saved:
            click_resume(browser, item)
        else:
            browser.open_movie(item, TITLE)
            browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        initial = active_checkpoint(browser, evidence, "first-frame", saved / 10_000_000, activity)
        if saved:
            assert abs(initial["seconds"] - saved / 10_000_000) < 5
        else:
            assert initial["seconds"] < 5
        result = {"first_frame": initial}
        variants = [request for name, request in browser.playlists if name == "main.m3u8"]
        manifest = browser.response_body(variants[-1])
        lengths = [float(match) for match in re.findall(r"#EXTINF:([\d.]+),", manifest)]
        result["playlist"] = {"segments": len(lengths), "min_duration": min(lengths), "max_duration": max(lengths),
                              "first_durations": lengths[:12], "total": sum(lengths)}
        if not saved or seek_on_resume:
            seek(browser, SEEK_FORWARD)
            result["forward_seek"] = active_checkpoint(browser, evidence, "forward-seek",
                                                       RUNTIME * SEEK_FORWARD, activity)
            seek(browser, SEEK_BACK)
            result["backward_seek"] = active_checkpoint(browser, evidence, "backward-seek",
                                                        RUNTIME * SEEK_BACK, activity)
        browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=550, y=790)
        browser.click_point(38, 24)
        until("Stock Web did not stop", lambda: browser.js("true") and any(
            entry["path"] == "/Sessions/Playing/Stopped" and entry.get("status") == 204
            for entry in browser.network))
        stop, = [report for report in browser.reports if report["path"] == "/Sessions/Playing/Stopped"]
        assert stop["PlayMethod"] == "Transcode"
        result["play_session"] = stop["PlaySessionId"]
        result["stopped_ticks"] = resume_position(server, item)
        assert result["stopped_ticks"] == stop["PositionTicks"]
        assert abs(result["stopped_ticks"] / 10_000_000 - RUNTIME * SEEK_BACK) < 15
        result["media_requests"] = [request["path"] for request in browser.media_requests]
        result["post_stop"] = activity()
        return result


def paired_replay(args, scratch, media, evidence, result):
    container = "jellyfin-rs-long-hls-" + uuid.uuid4().hex[:8]
    with upstream(scratch, media, container=container) as (server, web):
        item = relay(server)["Id"]
        activity = lambda: snapshot_upstream(container)
        first = replay(args.browser, scratch / "upstream-initial", evidence / "upstream/seek", server, item, activity)
        fixture.execute("docker", "restart", container, stdout=fixture.subprocess.DEVNULL)
        server.wait_until_ready()
        assert resume_position(server, item) == first["stopped_ticks"]
        restored = replay(args.browser, scratch / "upstream-resumed", evidence / "upstream/resume",
                          server, item, activity, first["stopped_ticks"])
        result["upstream"] = {"seek": first, "resume": restored}
        print("Pinned stock Web → upstream long remux replay passed", flush=True)
        if not args.reference_only:
            result["rust"] = rust_replay(args, scratch, media, web, evidence, result["source_bytes"])
            print("Pinned stock Web → Rust on-demand HLS startup, two deep seeks, stop and restart resume passed", flush=True)


def rust_replay(args, scratch, media, web, evidence, source_bytes):
    binary = args.server.resolve()
    port = listen_port()
    data = scratch / "db"
    create_accounts(binary, data)
    wrapper = scratch / "bin"
    wrapper.mkdir()
    commands = scratch / "fragment-jobs.jsonl"
    ffmpeg = shutil.which("ffmpeg")
    assert ffmpeg
    executable = wrapper / "ffmpeg"
    executable.write_text(f"""#!/usr/bin/env python3
import json, os, sys
if '-i' in sys.argv:
    def value(option, kind):
        return kind(sys.argv[sys.argv.index(option) + 1]) if option in sys.argv else None
    with open({str(commands)!r}, 'a') as log:
        log.write(json.dumps({{'input_seek': value('-ss', float), 'cut_end': value('-to', float),
                              'codec': value('-c', str), 'muxer': value('-f', str)}}) + '\\n')
os.execv({ffmpeg!r}, [{ffmpeg!r}, *sys.argv[1:]])
""")
    executable.chmod(0o700)
    env = {**os.environ, "PATH": str(wrapper) + os.pathsep + os.environ["PATH"]}

    def activity():
        files = [file for file in data.glob("remux-*/**/*") if file.is_file()]
        sizes = []
        for file in files:
            try:
                sizes.append(file.stat().st_size)
            except FileNotFoundError:
                pass
        jobs = [json.loads(line) for line in commands.read_text().splitlines()] if commands.exists() else []
        return {"files": len(sizes), "bytes": sum(sizes), "jobs": jobs}

    def start():
        return rust_server(binary, port, data, media / "Movies", web, evidence, env=env)

    with start() as server:
        server.sign_in()
        auth = server.auth
        item = relay(server)["Id"]
        first = replay(args.browser, scratch / "rust-initial", evidence / "rust/seek", server, item, activity)
        until("Stopped Web session left fragment scratch", lambda: scratch_empty(data))
    assert not list(data.glob("remux-*"))
    with start() as server:
        server.auth = auth
        assert relay(server)["Id"] == item and resume_position(server, item) == first["stopped_ticks"]
        restored = replay(args.browser, scratch / "rust-resumed", evidence / "rust/resume", server,
                          item, activity, first["stopped_ticks"])
        until("Stopped resumed session left fragment scratch", lambda: scratch_empty(data))
    assert not list(data.glob("remux-*"))

    playlist = first["playlist"]
    assert abs(playlist["total"] - RUNTIME) < .2
    assert len(set(playlist["first_durations"])) > 1 and playlist["segments"] > 200
    # These assertions bound work by media ranges and asset size, regardless of wall-clock speed.
    stage = first["first_frame"]
    initial_jobs = len(stage["packaging"]["jobs"])
    assert 0 < initial_jobs < playlist["segments"] // 10
    stages = (first["first_frame"], first["forward_seek"], first["backward_seek"], restored["first_frame"])
    for before, stage in zip(stages, stages[1:]):
        jobs = stage["packaging"]["jobs"]
        new = jobs[len(before["packaging"]["jobs"]):]
        assert any(job["input_seek"] is not None and abs(job["input_seek"] - stage["seconds"]) < 20
                   for job in new), stage
    for stage in stages:
        assert any(ordinal >= 0 for ordinal in stage["fragments_delivered"])
        assert stage["packaging"]["bytes"] + sum(stage["fragments_delivered"].values()) < source_bytes // 10
    for job in restored["post_stop"]["jobs"]:
        seek = job["input_seek"] or 0
        assert job["codec"] == "copy" and job["muxer"] == "hls"
        assert job["cut_end"] is not None and 0 < job["cut_end"] - seek < 20
        assert any(abs(seek - stage["seconds"]) < 45 for stage in stages)
    return {"seek": first, "resume": restored, "scratch_empty_after_stop_and_shutdown": True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--reference-only", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="long-remux-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="long-remux-scratch-", dir=WORK) as temporary:
            scratch = Path(temporary)
            media = scratch / "media"
            source = make_assets(media)
            result["source_bytes"] = source.stat().st_size
            paired_replay(args, scratch, media, evidence, result)
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
