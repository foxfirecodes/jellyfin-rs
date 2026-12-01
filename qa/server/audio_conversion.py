# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay H.264 copy with DTS-to-AAC audio conversion in stock Jellyfin Web."""

import argparse
from array import array
from bisect import bisect_right
from hashlib import sha256
from http.client import HTTPConnection
import json
import math
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import tempfile
from urllib.parse import parse_qs, urlsplit
import uuid

from long_remux import MeasuredTrace, click_resume, frame, seek
from remux import HLS, delete, media_urls, negotiate, read, scratch_empty
from smoke import (
    ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, fixture, listen_port,
    resume_position, rust_server, until, upstream, web_login,
)

TITLE = "Pulse"
RUNTIME = 900
SAMPLE_RATE = 48000
FORWARD, BACKWARD = .74, .28


def make_assets(media):
    fixture.make_assets(media)
    folder = media / "Movies" / TITLE
    folder.mkdir()
    source = folder / f"{TITLE}.mkv"
    # A white square and an 880 Hz tone rise together every two seconds. The alternate track plays 330 Hz.
    fixture.render(
        "-f", "lavfi", "-i", "testsrc2=s=160x90:r=12",
        "-f", "lavfi", "-i", r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000",
        "-f", "lavfi", "-i", "sine=frequency=330:sample_rate=48000", "-t", str(RUNTIME),
        "-map", "0:v", "-map", "1:a", "-map", "2:a",
        "-vf", "drawbox=w=32:h=32:color=black:t=fill,drawbox=w=32:h=32:color=white:t=fill:enable='lt(mod(t,2),0.5)'",
        "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2", "-pix_fmt", "yuv420p",
        "-g", "72", "-sc_threshold", "0", "-force_key_frames", "expr:gte(t,n_forced*17)",
        "-c:a:0", "dca", "-strict", "-2", "-b:a:0", "384k", "-ac:a:0", "2", "-c:a:1", "aac",
        "-disposition:a:0", "default", "-disposition:a:1", "0", str(source),
    )
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><year>2024</year><lockdata>true</lockdata></movie>")
    return source


def item_id(server):
    item, = server.call(f"/Items?recursive=true&includeItemTypes=Movie&searchTerm={TITLE}")["Items"]
    assert item["Name"] == TITLE
    return item["Id"]


def ffmpeg(path, *args):
    return subprocess.check_output(["ffmpeg", "-v", "error", "-nostdin", "-i", str(path), *args, "-"])


def probe(path, *args):
    return json.loads(subprocess.check_output(["ffprobe", "-v", "error", *args, "-of", "json", str(path)]))


def opus_pre_skip(path):
    stream, = probe(path, "-select_streams", "a:0", "-show_entries", "stream=extradata", "-show_data")["streams"]
    lines = stream["extradata"].strip().splitlines()
    header = bytes.fromhex("".join(line.partition(": ")[2].split("  ")[0] for line in lines))
    assert header.startswith(b"OpusHead") and len(header) >= 19, (path, header)
    return int.from_bytes(header[10:12], "little")


def video_slices(path):
    stream = ffmpeg(path, "-map", "0:v", "-c", "copy", "-bsf:v", "h264_mp4toannexb", "-f", "h264")
    nals = re.split(rb"\x00\x00(?:\x00)?\x01", stream)
    return [sha256(nal.rstrip(b"\0")).hexdigest() for nal in nals if nal and nal[0] & 31 in (1, 5)]


def rising_edges(points, values):
    return [t for i, t in enumerate(points) if i and values[i] and not values[i - 1]]


def amplitude(samples, frequency):
    phase = 2 * math.pi * frequency / SAMPLE_RATE
    real = sum(sample * math.cos(phase * i) for i, sample in enumerate(samples))
    imag = sum(sample * math.sin(phase * i) for i, sample in enumerate(samples))
    return 2 * math.hypot(real, imag) / len(samples)


def measure_media(clip, source_slices, *, exact_join):
    encoded = probe(clip, "-show_packets", "-show_entries",
                    "stream=index,codec_name,profile,channels,sample_rate:packet=stream_index,pts_time,dts,duration")
    video, audio = encoded["streams"]
    assert video["codec_name"] == "h264" and audio["codec_name"] == "aac" and audio["profile"] == "LC"
    assert audio["channels"] == 2 and int(audio["sample_rate"]) == SAMPLE_RATE
    video_bits = video_slices(clip)
    # Upstream can insert parameter sets when copying. Compare every coded picture's slice instead.
    assert video_bits and any(source_slices[i:i + len(video_bits)] == video_bits
                              for i, bits in enumerate(source_slices) if bits == video_bits[0]), clip
    audio_packets = [packet for packet in encoded["packets"] if packet["stream_index"] == audio["index"]]
    packet_gaps = [b["dts"] - a["dts"] - a["duration"] for a, b in zip(audio_packets, audio_packets[1:])]
    if exact_join:
        assert packet_gaps and set(packet_gaps) == {0}, packet_gaps

    return {
        "matching_h264_slices": len(video_bits), "audio_codec": audio, "aac_packets": len(audio_packets),
        "audio_packet_gap_samples": sorted(set(packet_gaps)),
    } | measure_sync(clip, float(audio_packets[0]["pts_time"]), min_flashes=3)


def measure_sync(clip, first_audio_pts, *, min_flashes, flash_threshold=200):
    video_frames = probe(clip, "-select_streams", "v", "-show_frames", "-show_entries",
                         "frame=best_effort_timestamp_time")["frames"]
    video_times = [float(value["best_effort_timestamp_time"]) for value in video_frames]
    pixels = ffmpeg(clip, "-map", "0:v", "-vf", "crop=16:16:8:8,scale=1:1,format=gray",
                    "-fps_mode", "passthrough", "-enc_time_base", "1:90000", "-f", "rawvideo")
    assert len(video_times) == len(pixels)
    flashes = rising_edges(video_times, [pixel > flash_threshold for pixel in pixels])

    samples = array("f")
    samples.frombytes(ffmpeg(clip, "-map", "0:a", "-ac", "1", "-ar", str(SAMPLE_RATE), "-f", "f32le"))
    audio_start = first_audio_pts
    block = SAMPLE_RATE // 100
    # A fragment pair can end on the first picture of a flash. Count events
    # only inside the decoded audio window, with room for a complete sample block.
    audio_end = audio_start + len(samples) / SAMPLE_RATE
    flashes = [flash for flash in flashes if audio_start <= flash < audio_end - block / SAMPLE_RATE]
    assert len(flashes) >= min_flashes, flashes
    blocks = range(0, len(samples) - block + 1, block)
    sounding = [max(abs(value) for value in samples[i:i + block]) > .04 for i in blocks]
    tones = rising_edges([audio_start + i / SAMPLE_RATE for i in blocks], sounding)
    offsets = []
    for flash in flashes:
        match = min(tones, key=lambda tone: abs(tone - flash))
        offsets.append(round((match - flash) * 1000, 2))
    assert max(map(abs, offsets)) < 120, (clip, offsets, flashes, tones)
    starts_at = round((tones[len(tones) // 2] - audio_start + .08) * SAMPLE_RATE)
    snippet = samples[starts_at:starts_at + SAMPLE_RATE // 10]
    default, alternate = amplitude(snippet, 880), amplitude(snippet, 330)
    assert default > .04 and default > 10 * alternate, (default, alternate)
    return {
        "video_sample_range_seconds": [video_times[0], video_times[-1]],
        "tone_minus_flash_ms": offsets, "tone_880_amplitude": default, "tone_330_amplitude": alternate,
    }


class AudioTrace(MeasuredTrace):
    def __init__(self, *args):
        super().__init__(*args)
        self.variants = {}
        self.fragment_urls = {}
        self.mkv_audio_codecs = []
        self.mkv_video_codecs = []

    def observe(self, message):
        super().observe(message)
        if message.get("method") == "Network.requestWillBeSent":
            request = message["params"]["request"]
            if urlsplit(request["url"]).path.lower().endswith("/playbackinfo") and request.get("postData"):
                device = json.loads(request["postData"])["DeviceProfile"]
                mkv = [entry for entry in device["DirectPlayProfiles"]
                       if entry["Type"] == "Video" and "mkv" in entry.get("Container", "").split(",")]
                self.mkv_audio_codecs = [entry.get("AudioCodec", "").split(",") for entry in mkv]
                self.mkv_video_codecs = [entry.get("VideoCodec", "").split(",") for entry in mkv]
        if message.get("method") != "Network.responseReceived":
            return
        params = message["params"]
        response = params["response"]
        url = response["url"]
        if not url.startswith(self.origin + "/") or response["status"] != 200:
            return
        path = urlsplit(url).path
        if path.endswith("/main.m3u8"):
            self.variants[params["requestId"]] = url
        if "/hls1/main/" in path:
            self.fragment_urls[int(Path(path).stem)] = url


def read_offers(browser):
    offers = []
    for identifier in browser.offers.copy():
        for source in json.loads(browser.response_body(identifier))["MediaSources"]:
            url = urlsplit(source.get("TranscodingUrl") or "")
            query = parse_qs(url.query)
            options = {key: values[0] for key, values in query.items() if key in (
                "AudioCodec", "VideoCodec", "AudioStreamIndex", "AudioBitrate", "TranscodeReasons",
                "TranscodingMaxAudioChannels", "VideoBitrate", "MaxFramerate", "MaxWidth", "MaxHeight", "Level", "h264-level",
            )}
            offers.append({
                "container": source["Container"], "direct_play": source["SupportsDirectPlay"],
                "direct_stream": source["SupportsDirectStream"], "transcoding": source["SupportsTranscoding"],
                "hls": source.get("TranscodingSubProtocol"), "target_container": source.get("TranscodingContainer"),
                "audio_index": source["DefaultAudioStreamIndex"], "url_options": options,
                "streams": [{key: track.get(key) for key in ("Index", "Codec", "Type", "IsDefault")}
                            for track in source["MediaStreams"]],
            })
    return offers


def visit_offer(browser, saved):
    offer = read_offers(browser)[-1]
    assert (offer["container"], offer["direct_play"], offer["direct_stream"], offer["transcoding"],
            offer["hls"], offer["target_container"], offer["audio_index"]) == ("mkv", False, False, True, "hls", "mp4", 1)
    assert offer["url_options"]["AudioStreamIndex"] == "1"
    assert "aac" in offer["url_options"]["AudioCodec"].split(",")
    assert offer["url_options"]["TranscodeReasons"] == "AudioCodecNotSupported"
    requested = {"1", 1, None} if saved else {"1", 1}
    assert any(request["options"]["AudioStreamIndex"] in requested and
               request["options"]["AllowAudioStreamCopy"] is None for request in browser.negotiation), browser.negotiation
    assert browser.mkv_audio_codecs and all("dts" not in codecs for codecs in browser.mkv_audio_codecs)
    assert [x["Codec"] for x in offer["streams"]] == ["h264", "dts", "aac"]
    return offer


def decoded_audio(browser):
    return browser.js("""
        (() => {
            const video = document.querySelector('video');
            return video && !video.paused && !video.muted && video.volume > 0
                ? video.webkitAudioDecodedByteCount : 0;
        })()
    """)


def sample(browser, evidence, clips, name, target, *, save_parts=False, read_media=read):
    point = frame(browser, target)
    before = decoded_audio(browser)
    after = until("Chromium did not decode advancing audio on an unmuted element",
                  lambda: value if (value := decoded_audio(browser)) > before else None, 20)
    point["decoded_audio_bytes_before"], point["decoded_audio_bytes_after"] = before, after
    browser.snap(evidence / f"{name}.png")

    receipt = list(browser.variants)[-1]
    manifest = browser.response_body(receipt)
    init, parts = media_urls(browser.variants[receipt], manifest)
    ends = []
    for length in map(float, re.findall(r"#EXTINF:([\d.]+),", manifest)):
        ends.append((ends[-1] if ends else 0) + length)
    ordinal = min(bisect_right(ends, point["seconds"]), len(parts) - 2)
    until("Web did not fetch a fragment near the playhead", lambda: browser.js("true") and
          any(abs(part - ordinal) <= 1 for part in browser.delivered if part >= 0))
    # Use the browser's manifest to save two adjacent media payloads for offline analysis.
    clip = clips / f"{name}.mp4"
    header = read_media(init)
    fragments = [read_media(url) for url in parts[ordinal:ordinal + 2]]
    clip.write_bytes(header + b"".join(fragments))
    if save_parts:
        for i, fragment in enumerate(fragments):
            (clips / f"{name}-{i}.mp4").write_bytes(header + fragment)
    point["fragment_ordinals"] = [ordinal, ordinal + 1]
    point["fragments_requested_by_web"] = sorted(browser.fragment_urls)
    return point


def visit(args, scratch, evidence, server, item, source_slices, *, exact_join, saved=0):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=AudioTrace) as browser:
        web_login(browser, server)
        if saved:
            click_resume(browser, item)
        else:
            browser.open_movie(item, TITLE)
            browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        checkpoints = {"first-frame": sample(browser, evidence, clips, "first-frame", saved / 10_000_000)}
        assert abs(checkpoints["first-frame"]["seconds"] - saved / 10_000_000) < 5
        result = {"offer": visit_offer(browser, saved), "profile": browser.negotiation,
                  "mkv_direct_play_audio_codecs": browser.mkv_audio_codecs}
        if not saved:
            for name, fraction in [("forward-seek", FORWARD), ("backward-seek", BACKWARD)]:
                seek(browser, fraction)
                checkpoints[name] = sample(browser, evidence, clips, name, RUNTIME * fraction)
        browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=550, y=790)
        browser.click_point(38, 24)
        until("Stock Web did not stop", lambda: browser.js("true") and any(
            entry["path"] == "/Sessions/Playing/Stopped" and entry.get("status") == 204
            for entry in browser.network))
        stop, = [report for report in browser.reports if report["path"] == "/Sessions/Playing/Stopped"]
        ticks = resume_position(server, item)
        assert stop["PlayMethod"] == "Transcode" and stop["PositionTicks"] == ticks
        assert abs(ticks / 10_000_000 - RUNTIME * BACKWARD) < 15
        result.update({"stopped_ticks": ticks, "reported_method": stop["PlayMethod"],
                       "requests": browser.media_requests})
    for name, point in checkpoints.items():
        point["media"] = measure_media(clips / f"{name}.mp4", source_slices, exact_join=exact_join)
        left, right = point["media"]["video_sample_range_seconds"]
        assert left - 1 <= point["seconds"] <= right + 1, point
    return result | {"checkpoints": checkpoints}


def reference_jobs(container):
    logs = fixture.execute("docker", "exec", container, "ls", "-1", "/config/log",
                           capture_output=True).stdout.splitlines()
    result = []
    for name in logs:
        if not name.startswith("FFmpeg."):
            continue
        log = fixture.execute("docker", "exec", container, "cat", f"/config/log/{name}",
                              capture_output=True).stdout
        if f"/{TITLE}.mkv" not in log:
            continue
        mapping = [line.strip() for line in log.splitlines() if re.match(r"  Stream #\d+:\d+ ->", line)]
        assert len(mapping) == 2 and "(copy)" in mapping[0] and "(dts" in mapping[1] and "-> aac (" in mapping[1]
        result.append({"log": name, "mapping": mapping})
    assert result
    return result


def ffmpeg_wrapper(scratch, *, encoder_option="-c:a", debug_logs=None, debug_jobs=False, ffmpeg_path=None,
                   benchmark=False):
    wrapper = scratch / "bin"
    wrapper.mkdir()
    jobs = scratch / "audio-jobs.jsonl"
    hold = scratch / "hold-conversion"
    ffmpeg_path = ffmpeg_path or shutil.which("ffmpeg")
    assert ffmpeg_path
    ffmpeg_path = os.fspath(ffmpeg_path)
    if debug_logs:
        debug_logs.mkdir()
    program = wrapper / "ffmpeg"
    program.write_text(f"""#!/usr/bin/env python3
import json, os, signal, sys, time
from pathlib import Path
if {encoder_option!r} in sys.argv and 'lavfi' not in sys.argv:
    def arg(key, args=sys.argv):
        return args[args.index(key) + 1] if key in args else None
    first_input = sys.argv.index('-i')
    decoder = next((sys.argv[i+1] for i, value in enumerate(sys.argv[:first_input])
                    if value.startswith('-c:')), None)
    with open({str(jobs)!r}, 'a') as log:
        log.write(json.dumps({{'pid': os.getpid(), 'started_ns': time.monotonic_ns(),
            'audio': arg('-c:a') or arg('-c'),
            'video': arg('-c:v', sys.argv[first_input+1:]) or arg('-c'), 'decoder': decoder,
            'maxrate': arg('-maxrate:v'), 'trim': arg('-vf'), 'graph': arg('-filter_complex'),
            'filter_threads': arg('-filter_threads'),
            'subtitle': arg('-c:s'), 'audio_filter': arg('-af'),
            'streams': [sys.argv[i+1] for i, value in enumerate(sys.argv) if value == '-map'],
            'seek': arg('-ss'), 'end': arg('-to'), 'level': arg('-level:v'), 'hwaccel': arg('-hwaccel'),
            'device': arg('-hwaccel_device')}}) + '\\n')
    debug_dir = {str(debug_logs) if debug_logs else None!r}
    hardware = arg('-hwaccel') == 'vaapi' or 'h264_vaapi' in sys.argv
    held = Path({str(hold)!r}).exists()
    debug = hardware or {debug_jobs!r}
    if debug_dir and (debug or held or {benchmark!r}):
        sys.argv[sys.argv.index('-v') + 1] = 'info' if {benchmark!r} else 'debug' if debug else 'verbose'
        with open(Path(debug_dir) / f'{{os.getpid()}}.log', 'w') as trace:
            os.dup2(trace.fileno(), 2)
    if {benchmark!r}:
        sys.argv[1:1] = ['-benchmark', '-stats', '-stats_period', '1']
    if held:
        if debug_dir:
            sys.argv.insert(sys.argv.index('-i'), '-re')
            if not hardware:
                sys.argv[1:1] = ['-stats', '-stats_period', '0.1']
        else:
            os.kill(os.getpid(), signal.SIGSTOP)
os.execv({ffmpeg_path!r}, [{ffmpeg_path!r}, *sys.argv[1:]])
""")
    program.chmod(0o700)
    return {**os.environ, "PATH": str(wrapper) + os.pathsep + os.environ["PATH"]}, jobs, hold


def job_log(path):
    return [json.loads(line) for line in path.read_text().splitlines() if line] if path.exists() else []


def check_conversion_cancel(server, port, data, item, jobs, hold):
    for options in (
        {"AllowVideoStreamCopy": False}, {"EnableTranscoding": False},
        {"DeviceProfile": {"TranscodingProfiles": [{**HLS, "AudioCodec": "opus"}]}},
    ):
        assert negotiate(server, item, **options)["ErrorCode"] == "NoCompatibleStream"
    alternate = negotiate(server, item, AudioStreamIndex=2)
    separate, = alternate["MediaSources"]
    assert parse_qs(urlsplit(separate["TranscodingUrl"]).query)["AudioCodec"] == ["copy"]
    delete(server, alternate["PlaySessionId"])
    response = negotiate(server, item, AllowAudioStreamCopy=False)
    converted, = response["MediaSources"]
    master = server.origin + converted["TranscodingUrl"]
    manifest = master.rsplit("/", 1)[0] + "/" + read(master).decode().splitlines()[-1]
    _, fragments = media_urls(manifest, read(manifest).decode())

    cancel_held_worker(server, port, data, response["PlaySessionId"], fragments[len(fragments) // 2], jobs, hold)
    expect_status(404, read, manifest)


def cancel_held_worker(server, port, data, play, fragment, jobs, hold, *, running=None):
    launched = len(job_log(jobs))
    hold.touch()
    latest = urlsplit(fragment)
    connection = HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        connection.request("GET", f"{latest.path}?{latest.query}")
        pid = until("Conversion worker was never started", lambda: next(
            (job["pid"] for job in job_log(jobs)[launched:]), None))
        if running:
            until("Worker did not begin encoding", lambda: running(pid))
        delete(server, play)
        assert connection.getresponse().status == 404
        until("Cancellation left the FFmpeg worker running", lambda: not Path(f"/proc/{pid}").exists())
        until("Cancellation left temporary output", lambda: scratch_empty(data))
    finally:
        connection.close()
        hold.unlink()


def paired(args, scratch, media, evidence, source_slices, results):
    container = "jellyfin-rs-audio-" + uuid.uuid4().hex[:8]
    with upstream(scratch, media, container=container) as (server, web):
        item = item_id(server)
        first = visit(args, scratch / "upstream-first", evidence / "upstream/seek", server, item,
                      source_slices, exact_join=False)
        results["upstream"] = {"seek": first, "ffmpeg": reference_jobs(container)}
        fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
        server.wait_until_ready()
        assert resume_position(server, item) == first["stopped_ticks"]
        resumed = visit(args, scratch / "upstream-resumed", evidence / "upstream/resume", server, item,
                        source_slices, exact_join=False, saved=first["stopped_ticks"])
        results["upstream"].update(resume=resumed, ffmpeg=reference_jobs(container))
        print("Stock Web → pinned upstream audio conversion, two deep seeks, and durable resume passed", flush=True)
        if args.reference_only:
            return

        binary = args.server.resolve()
        port, data = listen_port(), scratch / "db"
        create_accounts(binary, data)
        env, jobs, hold = ffmpeg_wrapper(scratch)
        with rust_server(binary, port, data, media / "Movies", web, evidence, env=env) as server:
            server.sign_in()
            auth, item = server.auth, item_id(server)
            first = visit(args, scratch / "rust-first", evidence / "rust/seek", server, item,
                          source_slices, exact_join=True)
            results["rust"] = {"seek": first}
            until("Rust Web stop left conversion scratch", lambda: scratch_empty(data))
        assert not list(data.glob("remux-*"))
        with rust_server(binary, port, data, media / "Movies", web, evidence, env=env) as server:
            server.auth = auth
            assert item_id(server) == item and resume_position(server, item) == first["stopped_ticks"]
            resumed = visit(args, scratch / "rust-resumed", evidence / "rust/resume", server, item,
                            source_slices, exact_join=True, saved=first["stopped_ticks"])
            until("Rust Web stop left conversion scratch", lambda: scratch_empty(data))
            browser_jobs = job_log(jobs)
            for position in (RUNTIME * FORWARD, RUNTIME * BACKWARD):
                assert any(job["seek"] and abs(float(job["seek"]) - position) < 20 for job in browser_jobs)
            for job in browser_jobs:
                assert (job["audio"], job["video"], job["streams"]) == ("aac", "copy", ["0:0", "0:1"])
                assert job["end"] and 0 < float(job["end"]) - float(job["seek"] or 0) < 20
            check_conversion_cancel(server, port, data, item, jobs, hold)
        assert not list(data.glob("remux-*"))
        results["rust"].update(resume=resumed, ffmpeg=browser_jobs, cancelled_conversion=True)
        print("Stock Web → Rust audio conversion, two deep seeks, durable resume, and cleanup passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--reference-only", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="audio-conversion-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    results = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="audio-conversion-scratch-", dir=WORK) as temporary:
            scratch = Path(temporary)
            media = scratch / "media"
            source = make_assets(media)
            streams = probe(source, "-show_entries", "stream=codec_name,index,channels")["streams"]
            assert [stream["codec_name"] for stream in streams] == ["h264", "dts", "aac"]
            results["source"] = {"duration": RUNTIME, "streams": streams, "bytes": source.stat().st_size}
            paired(args, scratch, media, evidence, video_slices(source), results)
    finally:
        (evidence / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
