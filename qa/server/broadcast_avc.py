# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay a completed interlaced AVC/AC-3 recording in stock Web."""

import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile
import uuid

from audio_conversion import cancel_held_worker, ffmpeg_wrapper, job_log, probe, read_offers, sample
from deinterlace import (ORIGIN, RATE, RUNTIME, check_video_clock, field_loop, hardware_trace, measure_picture,
                         osd_time, playback_offer, recording_worker_reads, source_evidence)
from dual_transcode import reference_jobs
from eac3_downmix import CHANNELS, measure_stereo_mix, pcm, tones
from high_framerate import CadenceTrace
from library_scan import stop
from long_remux import click_resume, seek
from remux import read, scratch_empty
from scaling import item_id
from smoke import (ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, fixture, listen_port,
                   resume_position, rust_server, until, upstream, web_login)

TITLE = "Switchyard"


def make_recording(work, media):
    folder = media / "Movies" / TITLE
    folder.mkdir()
    source = folder / f"{TITLE}.ts"
    loop = field_loop(work, TITLE, "top", "-c:v", "libx264", "-preset", "veryfast", "-profile:v", "high",
                      "-level:v", "4.1", "-flags", "+ilme+ildct", "-b:v", "6000k", "-maxrate:v", "8000k",
                      "-bufsize:v", "8000k", "-x264-params", "tff=1:keyint=30:min-keyint=30:scenecut=0:open-gop=0")
    signals = []
    for channel, (frequency, level) in CHANNELS.items():
        gate = r"*lt(mod(t\,2.002)\,0.5005)" if channel == "FC" else ""
        signals.append(f"{level}*sin(2*PI*{frequency}*t){gate}")
    fixture.render("-copyts", "-stream_loop", "-1", "-i", str(loop), "-f", "lavfi", "-i",
                   "aevalsrc=" + "|".join(signals) + ":s=48000:c=5.1(side)",
                   "-t", str(RUNTIME), "-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy",
                   "-c:a", "ac3", "-b:a", "448k", "-metadata:s:a:0", "language=eng",
                   "-mpegts_copyts", "1", "-muxdelay", "0", "-output_ts_offset", str(ORIGIN),
                   "-metadata", f"service_name={TITLE}", "-f", "mpegts", str(source))
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><lockdata>true</lockdata></movie>")
    return source


def describe_recording(source):
    result = source_evidence(source, codec="h264")
    timing = probe(source, "-show_format", "-show_programs", "-show_entries",
                   "format=format_name,start_time,duration:program=program_id,nb_streams,pcr_pid:"
                   "stream=index,codec_name,id,start_time,time_base,channel_layout,channels,sample_rate")
    program, = timing["programs"]
    _, audio = timing["streams"]
    assert program["nb_streams"] == 2 and timing["format"]["format_name"] == "mpegts"
    assert abs(float(timing["format"]["start_time"]) - ORIGIN) < .1
    assert abs(float(timing["format"]["duration"]) - RUNTIME) < .25, timing["format"]
    assert (audio["codec_name"], audio["channel_layout"], audio["channels"], audio["sample_rate"]) == (
        "ac3", "5.1(side)", 6, "48000"), audio
    frequencies = {name: value[0] for name, value in CHANNELS.items()}
    levels = {}
    for (name, (_, expected)), channel in zip(CHANNELS.items(), pcm(source, 0, 6, "-t", "1")):
        level = tones(channel, 8000, 9600, frequencies)
        assert abs(level[name] - expected) < .025 and max(level, key=level.get) == name, (name, level)
        assert all(value < .005 for label, value in level.items() if label != name), (name, level)
        levels[name] = level[name]
    return result | {"transport": timing, "channel_frequencies": frequencies, "source_levels": levels}


def visit(args, scratch, evidence, server, item, source, result, *, saved=0, pinned=False):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=CadenceTrace) as browser:
        web_login(browser, server)
        if saved:
            click_resume(browser, item)
        else:
            browser.open_movie(item, TITLE)
            browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        checkpoints = result["checkpoints"] = {}

        def checkpoint(name, target):
            point = sample(browser, evidence, clips, name, target, save_parts=True, read_media=browser.fragment_body)
            point["osd"] = osd_time(browser)
            checkpoints[name] = point

        try:
            checkpoint("first-frame", saved / 10_000_000)
            result.update(offer=read_offers(browser)[-1], constraints=browser.constraints, overrides=browser.overrides)
            offer = result["offer"]
            assert not browser.overrides and offer["container"] == "ts" and not offer["direct_play"] and offer["hls"] == "hls", offer
            assert offer["audio_index"] == 1 and [track["Codec"] for track in offer["streams"]] == ["h264", "ac3"], offer
            options = offer["url_options"]
            assert "InterlacedVideoNotSupported" in options["TranscodeReasons"].split(","), options
            assert options["TranscodingMaxAudioChannels"] == "2" and abs(float(options["MaxFramerate"]) - float(RATE)) < .001, options
            raw, = json.loads(browser.response_body(browser.offers[-1]))["MediaSources"]
            result["runtime_ticks"] = raw["RunTimeTicks"]
            video, audio = raw["MediaStreams"]
            assert video["IsInterlaced"] and audio["Channels"] == 6, (video, audio)
            manifest = browser.response_body(list(browser.variants)[-1])
            result["playlist_seconds"] = sum(map(float, re.findall(r"#EXTINF:([\d.]+)", manifest)))
            if not saved:
                for name, fraction in (("forward-seek", .74), ("backward-seek", .28)):
                    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
                    seek(browser, fraction)
                    checkpoint(name, RUNTIME * fraction)
            browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
            report = result["stop"] = stop(browser)
            assert report["method"] == "Transcode" and report["position_ticks"] == resume_position(server, item), report
        finally:
            result["requests"] = browser.media_requests

    format_info = source["transport"]["format"]
    origin, duration = float(format_info["start_time"]), float(format_info["duration"])
    picture_start = float(source["transport"]["streams"][0]["start_time"])
    timebase = {"duration": duration, "video_start_relative": picture_start - origin}
    assert abs(result["runtime_ticks"] / 10_000_000 - duration) < .1, result["runtime_ticks"]
    assert abs(result["playlist_seconds"] - duration) < .25, result["playlist_seconds"]
    targets = {"first-frame": saved / 10_000_000, "forward-seek": RUNTIME * .74, "backward-seek": RUNTIME * .28}
    for name, point in checkpoints.items():
        point["media"] = measure_picture(clips, name)
        check_video_clock(point, targets[name], timebase, origin if pinned else 0)
        point["media"].update(measure_stereo_mix(
            clips / f"{name}.mp4", clips / f"{name}-1.mp4", source, exact_join=not pinned,
            flash_filter="crop=12:12:6:6,scale=1:1,format=gray"))


def movie_details(server, item):
    details = server.call(f"/Items/{item}")
    assert (details["Id"], details["Name"], details["Type"], details["Container"]) == (item, TITLE, "Movie", "ts")
    return {key: details[key] for key in ("Id", "Name", "Type", "RunTimeTicks", "Container")}


def replay_reference(args, scratch, media, evidence, source, result):
    container = "jellyfin-rs-broadcast-avc-" + uuid.uuid4().hex[:8]
    with upstream(scratch, media, container=container) as (server, web):
        item = item_id(server, TITLE)
        result["item"] = movie_details(server, item)
        try:
            first = result.setdefault("seek", {})
            visit(args, scratch / "pinned-first", evidence / "seek", server, item, source, first, pinned=True)
            saved = first["stop"]["position_ticks"]
            fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
            server.wait_until_ready()
            assert saved > 0 and item_id(server, TITLE) == item and resume_position(server, item) == saved
            visit(args, scratch / "pinned-resume", evidence / "resume", server, item, source,
                  result.setdefault("resume", {}), saved=saved, pinned=True)
        finally:
            result["ffmpeg"] = reference_jobs(container, TITLE, extension="ts")
        assert result["ffmpeg"] and all(
            "yadif=0:-1:0" in job["command"] and "libfdk_aac" in job["command"] and
            any("(h264 (native) -> h264 (libx264))" in row for row in job["mapping"]) and
            any("(ac3 (native) -> aac (libfdk_aac))" in row for row in job["mapping"]) for job in result["ffmpeg"])
        print("Pinned Web at Auto passed playback, seeks, downmix and restart resume", flush=True)
    return web


def replay_rust(args, scratch, media, web, evidence, source, result, *, device=None):
    scratch.mkdir()
    evidence.mkdir()
    binary, data, port = args.server.resolve(), scratch / "db", listen_port()
    create_accounts(binary, data)
    logs = scratch / "logs"
    env, jobs, hold = ffmpeg_wrapper(scratch, encoder_option="-c:v", debug_logs=logs, debug_jobs=True)
    serve_args = ("--vaapi-device", str(device)) if device else ()

    def start():
        return rust_server(binary, port, data, media / "Movies", web, evidence, env=env, serve_args=serve_args)

    with start() as server:
        server.sign_in()
        auth, item = server.auth, item_id(server, TITLE)
        result["item"] = movie_details(server, item)
        visit(args, scratch / "first", evidence / "seek", server, item, source, result.setdefault("seek", {}))
        until("Web Stop left temporary fragments", lambda: scratch_empty(data))
    assert not list(data.glob("remux-*"))
    with start() as server:
        server.auth = auth
        saved = result["seek"]["stop"]["position_ticks"]
        assert saved > 0 and item_id(server, TITLE) == item and resume_position(server, item) == saved
        visit(args, scratch / "resumed", evidence / "resume", server, item, source,
              result.setdefault("resume", {}), saved=saved)
        until("Web resume Stop left temporary fragments", lambda: scratch_empty(data))
        result["web_jobs"] = web_jobs = job_log(jobs)
        encoder = "h264_vaapi" if device else "libx264"
        assert web_jobs and all(job["trim"].startswith("yadif=0:-1:0,trim=") and job["video"] == encoder
                                and job["audio"] == "aac" and job["streams"] == ["0:0", "0:1"]
                                and job["audio_filter"].startswith("volume=2,aresample=")
                                and job["hwaccel"] is None for job in web_jobs), web_jobs
        spans = [(float(job["seek"] or 0), float(job["end"])) for job in web_jobs]
        result["max_worker_window_seconds"] = max(end - start for start, end in spans)
        assert result["max_worker_window_seconds"] <= 8.1, spans
        result["source_reads"] = recording_worker_reads(web_jobs, logs, source["bytes"])
        if device:
            result["hardware_trace"] = hardware_trace(logs / f"{web_jobs[0]['pid']}.log", codec="h264")

        play, playlist, _, parts = playback_offer(server, TITLE)
        before = len(job_log(jobs))

        def running(pid):
            path = logs / f"{pid}.log"
            return path.exists() and re.search("Issuing encode for pic" if device else r"frame=\s*[1-9]\d*",
                                               path.read_text(errors="replace"))

        cancel_held_worker(server, port, data, play, parts[len(parts) // 2], jobs, hold, running=running)
        result["cancelled_worker"], = job_log(jobs)[before:]
        expect_status(404, read, playlist)
    assert not list(data.glob("remux-*"))
    print(f"Rust Web at Auto passed playback, seeks, downmix, restart resume and cancellation ({encoder})", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    parser.add_argument("--vaapi-device", type=Path)
    parser.add_argument("--vaapi-only", action="store_true")
    args = parser.parse_args()
    if args.vaapi_only and (not args.vaapi_device or args.reference_only):
        parser.error("--vaapi-only requires a Rust run and --vaapi-device")
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="broadcast-avc-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="broadcast-avc-scratch-", dir=WORK) as directory:
            scratch = Path(directory)
            media = scratch / "media"
            fixture.make_assets(media)
            source = make_recording(scratch, media)
            info = result["source"] = describe_recording(source)
            if args.rust_only:
                with upstream(scratch, media) as (_, web):
                    pass
            else:
                web = replay_reference(args, scratch, media, evidence / "pinned", info, result.setdefault("pinned", {}))
            if not args.reference_only and not args.vaapi_only:
                replay_rust(args, scratch / "software", media, web, evidence / "software", info,
                            result.setdefault("software", {}))
            if not args.reference_only and args.vaapi_device:
                replay_rust(args, scratch / "vaapi", media, web, evidence / "vaapi", info,
                            result.setdefault("vaapi", {}), device=args.vaapi_device.resolve())
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
