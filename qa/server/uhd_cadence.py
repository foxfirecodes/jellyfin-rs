# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay high-cadence Main10 SDR with stock Web and measure browser-delivered fragments."""

import argparse
from fractions import Fraction
from hashlib import file_digest
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time
from urllib.parse import parse_qs, urlencode, urljoin, urlsplit
import uuid

from audio_conversion import cancel_held_worker, decoded_audio, ffmpeg_wrapper, job_log, probe, read_offers, sample
from dual_transcode import reference_jobs
from high_framerate import CadenceTrace, FORWARD, BACKWARD, MODES, SOURCE_RATE, capped_profile, measure_clip, reset_progress
from library_scan import stop
from long_remux import click_resume, frame, seek
from main10 import STREAMS, quality, vaapi_trace
from remux import HLS, delete, media_urls, negotiate, read, scratch_empty
from scaling import dimensions, item_id
from smoke import (ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, fixture, listen_port,
                   resume_position, rust_server, until, upstream, web_login)
from video_transcode import audio_packets, verify_work

TITLE = "Traverse"
SHORT = "Overpass"
RUNTIME = 306
COLOR_FIELDS = ("color_range", "color_space", "color_transfer", "color_primaries")
BT709_LIMITED = ["tv", "bt709", "bt709", "bt709"]


def make_source(scratch, media, title, rate, duration):
    folder = media / "Movies" / title
    folder.mkdir(parents=True)
    source = folder / f"{title}.mkv"
    loop = scratch / f"{title}-loop.mp4"
    frames = 240
    period = float(frames / rate)
    tags = ("-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709")
    # Four bits are enough to detect dropped and repeated source pictures. The loop
    # length is a multiple of 16, and the audio pulse restarts on its exact clock.
    markers = ["drawbox=w=4:h=4:color=black:t=fill",
               "drawbox=w=4:h=4:color=white:t=fill:enable='lt(t,0.5)+between(t,2,2.5)'"]
    for bit in range(4):
        box = f"drawbox=x={bit * 8}:y=8:w=8:h=4:color="
        markers.extend((box + "black:t=fill", box + f"white:t=fill:enable='mod(floor(n/{1 << bit}),2)'"))
    fixture.render("-f", "lavfi", "-i", f"testsrc2=s=160x90:r={rate}", "-frames:v", str(frames),
                   "-vf", ",".join(markers + ["scale=3840:2160:flags=neighbor", "format=yuv420p10le"]),
                   "-filter_threads", "2", "-c:v", "libx265", "-preset", "ultrafast", *tags,
                   "-x265-params", "pools=3:frame-threads=2:bframes=0:keyint=120:min-keyint=120:scenecut=0:"
                   "bitrate=14000:vbv-maxrate=14000:vbv-bufsize=14000:strict-cbr=1:hrd=1:"
                   "open-gop=0:colorprim=bt709:transfer=bt709:colormatrix=bt709:range=limited:log-level=error",
                   str(loop))
    clock = rf"mod(t\,{period:g})"
    tone = rf"aevalsrc=0.22*sin(2*PI*880*t)*(lt({clock}\,0.5)+between({clock}\,2\,2.5)):s=48000"
    fixture.render("-stream_loop", "-1", "-i", str(loop), "-f", "lavfi", "-i", tone,
                   "-t", str(duration), "-map", "0:v", "-map", "1:a", "-c:v", "copy", *tags,
                   "-c:a", "aac", "-ac", "2", "-b:a", "192k", str(source))
    (folder / "movie.nfo").write_text(f"<movie><title>{title}</title><lockdata>true</lockdata></movie>")
    return source


def describe_source(source, rate):
    video, audio = probe(source, "-show_entries", STREAMS)["streams"]
    assert (video["codec_name"], video["profile"], video["width"], video["height"], video["pix_fmt"]) == (
        "hevc", "Main 10", 3840, 2160, "yuv420p10le"), video
    assert abs(float(Fraction(video["avg_frame_rate"]) - rate)) < .002, video
    assert [video[key] for key in COLOR_FIELDS] == BT709_LIMITED, video
    with source.open("rb") as data:
        digest = file_digest(data, "sha256").hexdigest()
    return {"video": video, "audio": audio, "sha256": digest, "bytes": source.stat().st_size}


def visit(args, scratch, evidence, server, audio, result, *, cap=None, saved=0, rust=False):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    item = item_id(server, TITLE)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=CadenceTrace) as browser:
        if cap:
            browser.override_rate(cap)
        web_login(browser, server)
        if saved:
            click_resume(browser, item)
        else:
            browser.open_movie(item, TITLE)
            browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        until("No PlaybackInfo response", lambda: browser.js("true") and browser.offers)
        result["initial_offer"] = read_offers(browser)[-1]
        try:
            result["initial_frame"] = frame(browser, saved / 10_000_000)
            result["initial_dimensions"] = dimensions(browser)
            until("Playback did not start with audio", lambda: decoded_audio(browser) > 0)
            result["quality_choices"] = quality(browser, evidence, args.quality)
            offer = result["offer"] = read_offers(browser)[-1]
            assert not offer["direct_play"] and not offer["direct_stream"] and offer["hls"] == "hls", offer
            assert bool(browser.overrides) == bool(cap)
            assert not any(item["Property"] == "VideoFramerate" for request in browser.constraints
                           for codec in request["codec_profiles"] for item in codec["Conditions"]), browser.constraints
            assert browser.constraints[-1]["request_bitrate"] == 10_000_000, browser.constraints
            options = offer["url_options"]
            assert abs(float(options["MaxFramerate"]) - (cap or float(SOURCE_RATE))) < .001, options
            assert "aac" in options["AudioCodec"].split(","), options
            assert "VideoCodecNotSupported" in options["TranscodeReasons"].split(","), options
            checks = result["checkpoints"] = {}
            checks["first-frame"] = sample(browser, evidence, clips, "first-frame", saved / 10_000_000,
                                           save_parts=True, read_media=browser.fragment_body)
            result["quality_dimensions"] = dimensions(browser)
            assert result["quality_dimensions"] == [1920, 1080], result
            assert abs(checks["first-frame"]["seconds"] - saved / 10_000_000) < 8, checks
            if not saved:
                result["continuous"] = continuous_playback(browser)
                for name, fraction in (("forward-seek", FORWARD), ("backward-seek", BACKWARD)):
                    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
                    seek(browser, fraction)
                    checks[name] = sample(browser, evidence, clips, name, RUNTIME * fraction,
                                          save_parts=True, read_media=browser.fragment_body)
            browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
            report = result["stop"] = stop(browser)
            ticks = result["stopped_ticks"] = resume_position(server, item)
            assert report["method"] == "Transcode" and report["position_ticks"] == ticks, (report, ticks)
            assert abs(ticks / 10_000_000 - RUNTIME * BACKWARD) < 15, ticks
        finally:
            result.update(constraints=browser.constraints, overrides=browser.overrides,
                          requests=browser.media_requests, reports=browser.reports)
    for name, point in checks.items():
        point["media"] = check_clip(clips, name, audio, cap=cap, rust=rust)
    (evidence / "measurements.json").write_text(json.dumps(result, indent=2) + "\n")


def check_clip(clips, name, audio, *, cap, rust, rate=SOURCE_RATE):
    result = measure_clip(clips, name, audio, cap=cap, rust=rust, source_rate=rate)
    video, _ = probe(clips / f"{name}.mp4", "-show_entries", STREAMS)["streams"]
    assert video["pix_fmt"] == "yuv420p" and video["bits_per_raw_sample"] == "8", video
    assert [video[key] for key in COLOR_FIELDS] == BT709_LIMITED, video
    result["video"] = video
    return result


def continuous_playback(browser):
    # Observe multiple HLS requests without touching the player. Dropped Chromium
    # frames and a stalled media clock distinguish rendering from delivery limits.
    expression = """(() => {
        const v = document.querySelector('video');
        const q = v.getVideoPlaybackQuality();
        if (!v.qaCadence) {
            v.qaCadence = {waiting: 0, stalled: 0};
            for (const type of ['waiting', 'stalled']) {
                v.addEventListener(type, () => v.qaCadence[type]++);
            }
        }
        return {wall: performance.now() / 1000, media: v.currentTime, decoded: q.totalVideoFrames,
                dropped: q.droppedVideoFrames, audio_bytes: v.webkitAudioDecodedByteCount,
                paused: v.paused, ready: v.readyState, ...v.qaCadence};
    })()"""
    first = browser.js(expression)
    delivered_before = set(browser.fragment_bodies)
    last = first
    min_ready = first["ready"]
    while last["wall"] - first["wall"] < 18:
        time.sleep(.25)
        last = browser.js(expression)
        min_ready = min(min_ready, last["ready"])
    elapsed = last["wall"] - first["wall"]
    delta = {k: last[k] - first[k] for k in ("media", "decoded", "dropped", "audio_bytes", "waiting", "stalled")}
    assert not last["paused"] and delta["decoded"] > 0 and delta["audio_bytes"] > 0, (first, last)
    return {"first": first, "last": last, "delta": delta, "wall_seconds": elapsed, "min_ready_state": min_ready,
            "fragments_received_during_sample": sum(part >= 0 for part, _ in browser.fragment_bodies.keys() - delivered_before),
            "media_seconds_per_wall_second": delta["media"] / elapsed,
            "non_dropped_frames_per_wall_second": (delta["decoded"] - delta["dropped"]) / elapsed}


def hls_offer(server, item, cap=None):
    profile = {"TranscodingProfiles": [{**HLS, "VideoCodec": "h264"}]}
    if cap:
        profile = capped_profile(profile, cap)
    info = negotiate(server, item, DeviceProfile=profile, MaxStreamingBitrate=10_000_000)
    source, = info["MediaSources"]
    stream = urljoin(server.origin, source["TranscodingUrl"])
    main = urljoin(stream, read(stream).decode().splitlines()[-1])
    init, parts = media_urls(main, read(main).decode())
    return info["PlaySessionId"], main, init, parts


def check_50(server, short, scratch, *, rust=False):
    scratch.mkdir()
    audio = [packet["data_hash"] for packet in audio_packets(short)]
    results = {}
    item = item_id(server, SHORT)
    for mode, cap in (("retained-50", None), ("injected-25", 25)):
        play, main, init, parts = hls_offer(server, item, cap)
        header = read(init)
        fragments = [read(url) for url in parts[:2]]
        for number, fragment in enumerate(fragments):
            (scratch / f"{mode}-{number}.mp4").write_bytes(header + fragment)
        (scratch / f"{mode}.mp4").write_bytes(header + b"".join(fragments))
        results[mode] = check_clip(scratch, mode, audio, cap=cap, rust=rust, rate=50)
        if rust:
            delete(server, play)
        else:
            query = parse_qs(urlsplit(main).query)
            params = urlencode({"DeviceId": query["DeviceId"][0], "PlaySessionId": play})
            server.call(f"/Videos/ActiveEncodings?{params}", method="DELETE")
    return results


def replay_reference(args, scratch, media, short, evidence, audio, result):
    container = "jellyfin-rs-uhd-cadence-" + uuid.uuid4().hex[:8]
    with upstream(scratch, media, container=container) as (server, web):
        item = item_id(server, TITLE)
        try:
            for name, cap in args.modes.items():
                reset_progress(server, item)
                stage = result[name] = {"seek": {}, "resume": {}}
                visit(args, scratch / name, evidence / name / "seek", server, audio, stage["seek"], cap=cap)
                saved = stage["seek"]["stopped_ticks"]
                fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
                server.wait_until_ready()
                assert resume_position(server, item) == saved
                visit(args, scratch / (name + "-resume"), evidence / name / "resume", server, audio,
                      stage["resume"], saved=saved, cap=cap)
                print(f"Pinned Web UHD {name}: software playback, seek and restart resume passed", flush=True)
            result["50fps_http"] = check_50(server, short, scratch / "50fps")
        finally:
            result["ffmpeg"] = reference_jobs(container, TITLE)
    return web


def confirm_cancel(server, source, port, data, jobs, hold, debug, *, cap, hardware):
    item = item_id(server, TITLE)
    test_profile = {"DirectPlayProfiles": [{"Type": "Video", "Container": "mkv", "VideoCodec": "hevc", "AudioCodec": "aac"}]}
    started = len(job_log(jobs))
    offer, = negotiate(server, item, DeviceProfile=test_profile)["MediaSources"]
    assert offer["SupportsDirectPlay"] and offer["MediaStreams"][0]["BitDepth"] == 10, offer
    url = f"{server.origin}/Videos/{item}/stream.mkv?Static=true&MediaSourceId={item}"
    with source.open("rb") as original:
        assert read(url, Range="bytes=0-127", Authorization=server.auth) == original.read(128)
    assert len(job_log(jobs)) == started

    play, main, _, parts = hls_offer(server, item, cap)
    started = len(job_log(jobs))
    progress_pattern = re.compile(r"Issuing encode for pic" if hardware else r"frame=\s*[1-9]\d*")

    def encoding(pid):
        log = debug / f"{pid}.log"
        return log.is_file() and progress_pattern.search(log.read_text(errors="replace"))

    cancel_held_worker(server, port, data, play, parts[len(parts) // 2], jobs, hold, running=encoding)
    expect_status(404, read, main)
    cancelled, = job_log(jobs)[started:]
    log = (debug / f"{cancelled['pid']}.log").read_text(errors="replace")
    progress = next(line.strip() for line in log.splitlines() if progress_pattern.search(line))
    return {"direct_original_bytes": 128, "direct_encoder_jobs": 0, "cancelled": cancelled, "worker_progress": progress}


def replay_rust(args, scratch, source, short, web, evidence, audio, result, *, device=None):
    scratch.mkdir()
    evidence.mkdir()
    binary, port = args.server.resolve(), listen_port()
    debug = scratch / "ffmpeg-debug"
    env, jobs, hold = ffmpeg_wrapper(scratch, encoder_option="-c:v", debug_logs=debug)
    for mode, cap in args.modes.items():
        stage = result[mode] = {"seek": {}, "resume": {}}
        data = scratch / f"db-{mode}"
        create_accounts(binary, data)
        hardware = device is not None and cap is None

        def start():
            serve_args = ("--vaapi-device", device) if device else ()
            return rust_server(binary, port, data, source.parent.parent, web, evidence, env=env, serve_args=serve_args)

        initial_start = len(job_log(jobs))
        with start() as server:
            server.sign_in()
            auth = server.auth
            visit(args, scratch / mode, evidence / mode / "seek", server, audio, stage["seek"], cap=cap, rust=True)
            until("Web stop left temporary UHD fragments", lambda: scratch_empty(data))
        assert not list(data.glob("remux-*"))
        stage["initial_jobs"] = initial = job_log(jobs)[initial_start:]
        with start() as server:
            server.auth = auth
            saved = stage["seek"]["stopped_ticks"]
            assert resume_position(server, item_id(server, TITLE)) == saved
            visit(args, scratch / (mode + "-resume"), evidence / mode / "resume", server, audio,
                  stage["resume"], cap=cap, saved=saved, rust=True)
            until("Web resume stop left temporary UHD fragments", lambda: scratch_empty(data))
            stage["resumed_jobs"] = resumed = job_log(jobs)[initial_start + len(initial):]
            tail = ",scale=1920:1080,format=yuv420p"
            if hardware:
                tail = (",scale_vaapi=w=1920:h=1080:format=nv12:out_color_matrix=bt709:"
                        "out_range=tv:out_color_primaries=bt709:out_color_transfer=bt709")
            assert all(job["trim"].endswith(tail) and job["hwaccel"] == ("vaapi" if hardware else None)
                       for job in initial + resumed), initial + resumed

            def trims(entries):
                return [entry | {"trim": entry["trim"].removesuffix(tail) + ",scale=1920:1080"} for entry in entries]

            checkpoints = stage["seek"]["checkpoints"] | {"continuous-end": {"seconds": stage["seek"]["continuous"]["last"]["media"]}}
            verify_work(trims(initial), trims(resumed), {"checkpoints": checkpoints}, stage["resume"],
                        scale="1920:1080", fps=cap, video="h264_vaapi" if hardware else "libx264")
            stage["http"] = confirm_cancel(server, source, port, data, jobs, hold, debug, cap=cap, hardware=hardware)
            if hardware:
                stage["hardware_stages"] = [vaapi_trace(debug, job) for job in (initial[0], resumed[0], stage["http"]["cancelled"])]
            if mode == next(iter(args.modes)):
                first = len(job_log(jobs))
                result["50fps_http"] = check_50(server, short, scratch / "50fps", rust=True)
                result["50fps_jobs"] = job_log(jobs)[first:]
            assert scratch_empty(data)
        assert not list(data.glob("remux-*"))
        print(f"Rust Web UHD {mode} ({'VA-API' if hardware else 'software'}): seek, restart resume and cancellation passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--mode", choices=MODES)
    parser.add_argument("--vaapi-device", type=Path)
    parser.add_argument("--vaapi-only", action="store_true", help="Skip the separate software-server replay")
    parser.add_argument("--media", type=Path, help="Reuse this harness's synthetic Movies directory and fixtures")
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    if args.vaapi_only and not args.vaapi_device:
        parser.error("--vaapi-only requires --vaapi-device")
    args.modes = {args.mode: MODES[args.mode]} if args.mode else MODES
    args.quality = "10 Mbps"
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="uhd-cadence-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="uhd-cadence-scratch-", dir=WORK) as name:
            scratch = Path(name)
            media = args.media.resolve() if args.media else scratch / "media"
            if args.media:
                source = media / "Movies" / TITLE / f"{TITLE}.mkv"
                short = media / "Movies" / SHORT / f"{SHORT}.mkv"
            else:
                fixture.make_assets(media)
                source = make_source(scratch, media, TITLE, SOURCE_RATE, RUNTIME)
                short = make_source(scratch, media, SHORT, 50, 24)
            result["source"] = describe_source(source, SOURCE_RATE)
            result["short_source"] = describe_source(short, 50)
            audio = [packet["data_hash"] for packet in audio_packets(source)]
            if args.rust_only:
                with upstream(scratch, media) as (_, web):
                    pass
            else:
                web = replay_reference(args, scratch, media, short, evidence / "upstream", audio, result.setdefault("upstream", {}))
            if not args.reference_only:
                if not args.vaapi_only:
                    replay_rust(args, scratch / "software", source, short, web, evidence / "rust",
                                audio, result.setdefault("rust", {}))
                if args.vaapi_device:
                    replay_rust(args, scratch / "vaapi", source, short, web, evidence / "vaapi",
                                audio, result.setdefault("vaapi", {}), device=args.vaapi_device.resolve())
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
