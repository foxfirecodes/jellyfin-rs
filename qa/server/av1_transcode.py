# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Run stock Chromium Web on AV1 or VP9 Direct Play and the quality switch to H.264."""

import argparse
from fractions import Fraction
from hashlib import file_digest
import json
from pathlib import Path
import re
import subprocess
import tempfile
from urllib.parse import parse_qs, urljoin, urlsplit
from urllib.request import Request, urlopen
import uuid

from audio_conversion import (
    cancel_held_worker, decoded_audio, ffmpeg_wrapper, job_log, measure_sync, opus_pre_skip, probe, read_offers, sample,
)
from dual_transcode import reference_jobs
from high_framerate import CadenceTrace, decoded_markers
from library_scan import stop
from long_remux import click_resume, frame, seek
from main10 import STREAMS, planes, quality
from remux import HLS, delete, media_urls, negotiate, read, scratch_empty
from scaling import dimensions, item_id
from smoke import (
    ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, fixture, listen_port,
    resume_position, rust_server, until, upstream, web_login,
)
from video_transcode import audio_packets, verify_work

TITLE = "Parallax"
RUNTIME = 306
RATE = 24
OPUS_FRAME_MS = 20
WIDTH, HEIGHT = 1920, 1080
FORWARD, BACKWARD = .74, .28
COLORS = ("black", "0x808080", "white", "0xbc4935", "0x4599b2", "0x7045b5")
COLOR_FIELDS = ("color_range", "color_space", "color_transfer", "color_primaries")
BT709_LIMITED = ["tv", "bt709", "bt709", "bt709"]


def make_source(scratch, media, args):
    fixture.make_assets(media)
    folder = media / "Movies" / args.title
    folder.mkdir()
    source = folder / f"{args.title}.{args.container}"
    # Keep an exact frame clock for the short loop. WebM's millisecond clock
    # can shorten the loop by one tick on each repetition.
    loop = scratch / "picture.mp4"
    filters = ["scale=1920:1080:flags=neighbor", "noise=alls=16:allf=t+u:all_seed=251",
               "drawbox=w=48:h=48:color=black:t=fill",
               "drawbox=w=48:h=48:color=white:t=fill:enable='lt(mod(t,2),0.5)'"]
    for bit in range(4):
        box = f"drawbox=x={bit * 96}:y=96:w=96:h=48:color="
        filters.extend((box + "black:t=fill", box + f"white:t=fill:enable='mod(floor(n/{1 << bit}),2)'"))
    for i, color in enumerate(COLORS):
        filters.append(f"drawbox=x={i * 320 + 64}:y=460:w=192:h=160:color={color}:t=fill")
    tags = ("-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709")
    encoder = ("-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "7") if args.vp9 else (
        "-c:v", "libaom-av1", "-cpu-used", "8")
    sound = ("-c:a", "libopus", "-b:a", "128k", "-vbr", "off", "-frame_duration", str(OPUS_FRAME_MS)) if args.vp9 else (
        "-c:a", "aac", "-b:a", "192k")
    fixture.render("-f", "lavfi", "-i", f"testsrc2=s=160x90:r={RATE}", "-frames:v", "96", "-vf", ",".join(filters),
                   "-filter_threads", "2", *encoder, "-row-mt", "1", "-threads:v", "4",
                   "-pix_fmt", "yuv420p", "-lag-in-frames", "0", "-auto-alt-ref", "0", "-g", "48",
                   "-b:v", "5M", "-minrate", "5M", "-maxrate", "5M", "-bufsize", "10M", *tags, str(loop))
    fixture.render("-stream_loop", "-1", "-i", str(loop), "-f", "lavfi", "-i",
                   r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000",
                   "-t", str(RUNTIME), "-map", "0:v", "-map", "1:a", "-c:v", "copy", *tags,
                   *sound, "-ac", "2", str(source))
    (folder / "movie.nfo").write_text(f"<movie><title>{args.title}</title><lockdata>true</lockdata></movie>")
    return source, loop


def describe_source(source, loop, args):
    video, audio = probe(source, "-show_entries", STREAMS)["streams"]
    assert (video["codec_name"], video["profile"], video["width"], video["height"], video["pix_fmt"],
            Fraction(video["avg_frame_rate"])) == (
                args.codec, "Profile 0" if args.vp9 else "Main", WIDTH, HEIGHT, "yuv420p", RATE), video
    assert [video.get(key) for key in COLOR_FIELDS] == BT709_LIMITED, video
    assert audio["codec_name"] == ("opus" if args.vp9 else "aac") and audio["channels"] == 2, audio
    if not args.vp9:
        assert audio["profile"] == "LC", audio
    assert source.stat().st_size * 8 / RUNTIME > 1_500_000, source.stat()
    with source.open("rb") as data:
        digest = file_digest(data, "sha256").hexdigest()
    result = {"video": video, "audio": audio, "sha256": digest, "bytes": source.stat().st_size,
              "patches": planes(loop, WIDTH, HEIGHT, 8)}
    if args.vp9:
        result["opus_pre_skip"] = opus_pre_skip(source)
        packets = probe(source, "-select_streams", "v:0", "-show_packets", "-show_entries",
                        "packet=pts_time,flags")["packets"]
        keyframes = [float(packet["pts_time"]) for packet in packets if packet["flags"].startswith("K")]
        error = max(abs(pts - keyframes[0] - 2 * number) for number, pts in enumerate(keyframes))
        assert error <= .0011, (keyframes[:4], keyframes[-4:], error)
        result["video_keyframe_clock_error_ms"] = error * 1000
    return result


def measure_clip(clips, name, source, audio):
    clip = clips / f"{name}.mp4"
    video, sound = probe(clip, "-show_entries", STREAMS)["streams"]
    assert (video["codec_name"], video["pix_fmt"], video["bits_per_raw_sample"]) == ("h264", "yuv420p", "8"), video
    assert (sound["sample_rate"], sound["channels"]) == ("48000", 2), sound
    if sound["codec_name"] == "aac":
        assert sound["profile"] == "LC", sound
    else:
        assert sound["codec_name"] == source["audio"]["codec_name"] == "opus", sound
    assert [video.get(key) for key in COLOR_FIELDS] == BT709_LIMITED, video
    width, height = video["width"], video["height"]
    assert (width, height) == (1280, 720), video
    assert abs(float(Fraction(video["avg_frame_rate"])) - RATE) < .05, video
    patches = planes(clip, width, height, 8)
    error = max(abs(a - b) for patch, original in zip(patches, source["patches"]) for a, b in zip(patch, original))
    assert error <= 12, (patches, source["patches"])

    fragments, markers = [], []
    for number in range(2):
        part = clips / f"{name}-{number}.mp4"
        packets = probe(part, "-select_streams", "v", "-show_packets", "-show_entries",
                        "packet=flags,pts_time,dts")["packets"]
        assert packets[0]["flags"].startswith("K") and all(a["dts"] < b["dts"] for a, b in zip(packets, packets[1:]))
        times = sorted(float(p["pts_time"]) for p in packets)
        decoded = decoded_markers(part, width=width)
        assert len(decoded) == len(times) > 2, (len(decoded), len(times))
        assert all(abs((b - a) - 1 / RATE) < .002 for a, b in zip(times, times[1:])), times[:5]
        markers.extend(decoded)
        fragments.append({"first_pts": times[0], "last_pts": times[-1], "frames": len(times)})
    join = fragments[1]["first_pts"] - fragments[0]["last_pts"]
    assert abs(join - 1 / RATE) < .002, (clip, join)
    steps = [(later - earlier) % 16 for earlier, later in zip(markers, markers[1:])]
    assert set(steps) == {1}, (clip, {key: steps.count(key) for key in set(steps)})
    packets = audio_packets(clip)
    hashes = [p["data_hash"] for p in packets]
    copied = any(audio[i:i + len(hashes)] == hashes for i, digest in enumerate(audio) if digest == hashes[0])
    assert copied == (sound["codec_name"] == source["audio"]["codec_name"]), (clip, sound)
    gaps = [b["dts"] - a["dts"] - a["duration"] for a, b in zip(packets, packets[1:])]
    assert gaps and max(map(abs, gaps)) <= 96, (clip, sorted(set(gaps)))
    decoded, *_ = probe(clip, "-select_streams", "a:0", "-read_intervals", "%+#3", "-show_frames",
                         "-show_entries", "frame=best_effort_timestamp_time,nb_samples")["frames"]
    first_audio_pts = float(decoded["best_effort_timestamp_time"])
    result = {"video": video, "audio": sound, "patches": patches, "patch_error_max_8bit": error,
            "fragments": fragments, "video_join_ms": round(join * 1000, 3),
            "consecutive_motion_markers": len(markers), "copied_audio_packets": len(hashes) if copied else 0,
            "first_audio_packet_pts": float(packets[0]["pts_time"]), "first_decoded_audio_frame": decoded,
            "audio_pts_gaps_samples": sorted(set(gaps))} | measure_sync(clip, first_audio_pts, min_flashes=2)
    if sound["codec_name"] == "opus":
        result["opus_pre_skip"] = pre_skip = opus_pre_skip(clip)
        rate = int(sound["sample_rate"])
        assert pre_skip == source["opus_pre_skip"] == 312
        # WebM's millisecond clock can round the first packet duration.
        assert decoded["nb_samples"] == rate * OPUS_FRAME_MS // 1000 - pre_skip, result
        assert abs(first_audio_pts - result["first_audio_packet_pts"] - pre_skip / rate) < .001, result
        assert max(map(abs, result["tone_minus_flash_ms"])) <= 10, result
    return result


def visit(args, scratch, evidence, server, source, audio, result, *, saved=0):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    item = item_id(server, args.title)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=CadenceTrace) as browser:
        web_login(browser, server)
        if saved:
            click_resume(browser, item)
        else:
            browser.open_movie(item, args.title)
            browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        try:
            target = saved / 10_000_000
            result["initial"] = frame(browser, target)
            result["initial_offer"] = read_offers(browser)[-1]
            assert result["initial_offer"]["direct_play"] and result["initial_offer"]["transcoding"], result["initial_offer"]
            assert dimensions(browser) == [WIDTH, HEIGHT]
            result["initial"]["decoded_audio_bytes"] = until(
                "Initial Direct Play had no decoded audio", lambda: decoded_audio(browser))
            until("No static source byte range", lambda: browser.js("true") and any(
                r["path"].lower().endswith(f"/stream.{args.container}") and r.get("status") == 206 for r in browser.network))
            browser.snap(evidence / "direct.png")
            result["quality_menu"] = quality(browser, evidence, args.quality)
            result["offer"] = read_offers(browser)[-1]
            assert result["offer"]["hls"] == "hls" and not result["offer"]["direct_play"], result["offer"]
            assert result["offer"]["url_options"]["TranscodeReasons"] == "ContainerBitrateExceedsLimit", result["offer"]
            assert browser.constraints[-1]["request_bitrate"] == 1_500_000, browser.constraints
            points = result["checkpoints"] = {"first-frame": sample(
                browser, evidence, clips, "first", target, save_parts=True, read_media=browser.fragment_body)}
            assert abs(points["first-frame"]["seconds"] - target) < 8, points
            result["quality_dimensions"] = dimensions(browser)
            assert result["quality_dimensions"] == [1280, 720], result
            if not saved:
                for name, fraction in (("forward", FORWARD), ("backward", BACKWARD)):
                    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
                    seek(browser, fraction)
                    points[name] = sample(browser, evidence, clips, name, RUNTIME * fraction,
                                          save_parts=True, read_media=browser.fragment_body)
            report = result["stop"] = stop(browser)
            result["saved_ticks"] = resume_position(server, item)
            assert result["saved_ticks"] == report["position_ticks"] and report["method"] == "Transcode", report
        finally:
            result.update(constraints=browser.constraints, requests=browser.media_requests, reports=browser.network)
    for name, point in points.items():
        media = point["media"] = measure_clip(clips, "first" if name == "first-frame" else name, source, audio)
        assert media["audio"]["codec_name"] == ("opus" if args.vp9 else "aac"), media


def check_aac_only(server, item, scratch, source, audio):
    # An explicit HTTP-only client profile that lacks Opus in fMP4.
    profile = {"DirectPlayProfiles": [{"Type": "Video", "Container": "webm", "VideoCodec": "vp9", "AudioCodec": "opus"}],
               "TranscodingProfiles": [{**HLS, "VideoCodec": "h264", "AudioCodec": "aac"}]}
    reply = negotiate(server, item, DeviceProfile=profile, MaxStreamingBitrate=1_500_000, AudioStreamIndex=1)
    entry, = reply["MediaSources"]
    assert not entry["SupportsDirectPlay"] and entry["TranscodingContainer"] == "mp4", entry
    master = urljoin(server.origin, entry["TranscodingUrl"])
    query = parse_qs(urlsplit(master).query)
    assert query["AudioCodec"] == ["aac"] and query["AudioStreamIndex"] == ["1"], query
    manifest = urljoin(master, read(master).decode().splitlines()[-1])
    init, parts = media_urls(manifest, read(manifest).decode())
    header = read(init)
    # Capture a deep pair. This exercises decoder pre-roll with AAC output on each server.
    start = len(parts) // 2
    fragments = [read(part) for part in parts[start:start + 2]]
    scratch.mkdir()
    (scratch / "encoded.mp4").write_bytes(header + b"".join(fragments))
    for i, fragment in enumerate(fragments):
        (scratch / f"encoded-{i}.mp4").write_bytes(header + fragment)
    result = measure_clip(scratch, "encoded", source, audio)
    assert result["audio"]["codec_name"] == "aac" and not result["copied_audio_packets"], result
    return result | {"audio_index": 1, "play_session": reply["PlaySessionId"], "device": query.get("DeviceId", [None])[0]}


def check_direct_bytes(server, item, path):
    url = f"{server.origin}/Videos/{item}/stream.webm?Static=true&MediaSourceId={item}"
    with path.open("rb") as source:
        source.seek(4096)
        expected = source.read(128)
    with urlopen(Request(url, headers={"Authorization": server.auth, "Range": "bytes=4096-4223"}), timeout=10) as response:
        assert response.status == 206 and response.headers.get_content_type() == "video/webm", response.headers
        assert response.headers["Content-Range"] == f"bytes 4096-4223/{path.stat().st_size}"
        assert response.read() == expected
    return {"first_byte": 4096, "matching_bytes": len(expected), "content_type": "video/webm"}


def hardware_stages(path):
    lines = path.read_text(errors="replace").splitlines()
    patterns = ("VAAPI driver:", "Format vaapi chosen by get_format", "Filter input: vaapi, 1920x1080",
                "Filter frame from surface", "Filter output: vaapi, 1280x720", "Input surface format is nv12",
                "VAEntrypointEncSlice", "Issuing encode for pic")
    return [next(line for line in lines if pattern in line) for pattern in patterns]


def replay_rust(args, scratch, media, web, evidence, source, audio, result, *, device=None):
    scratch.mkdir()
    evidence.mkdir()
    binary, port, data = args.server.resolve(), listen_port(), scratch / "db"
    create_accounts(binary, data)
    logs = scratch / "ffmpeg-logs"
    env, jobs, hold = ffmpeg_wrapper(scratch, encoder_option="-c:v", debug_logs=logs)
    serve_args = ("--vaapi-device", device) if device else ()

    def start():
        return rust_server(binary, port, data, media / "Movies", web, evidence, env=env, serve_args=serve_args)

    def offer(server, item, **options):
        if args.vp9:
            options.setdefault("DeviceProfile", {"TranscodingProfiles": [{**HLS, "AudioCodec": "opus,aac"}]})
        response = negotiate(server, item, MaxStreamingBitrate=1_500_000, **options)
        entry, = response["MediaSources"]
        master = urljoin(server.origin, entry["TranscodingUrl"])
        manifest = urljoin(master, read(master).decode().splitlines()[-1])
        init, parts = media_urls(manifest, read(manifest).decode())
        return response["PlaySessionId"], manifest, init, parts

    with start() as server:
        server.sign_in()
        auth = server.auth
        visit(args, scratch / "first", evidence / "seek", server, source, audio, result.setdefault("seek", {}))
        until("Web Stop left worker scratch", lambda: scratch_empty(data))
    assert not list(data.glob("remux-*"))
    result["initial_jobs"] = initial = job_log(jobs)
    with start() as server:
        server.auth = auth
        item = item_id(server, args.title)
        saved = result["seek"]["saved_ticks"]
        assert saved > 0 and resume_position(server, item) == saved
        visit(args, scratch / "resumed", evidence / "resume", server, source, audio, result.setdefault("resume", {}), saved=saved)
        until("Web resume Stop left worker scratch", lambda: scratch_empty(data))
        result["resumed_jobs"] = resumed = job_log(jobs)[len(initial):]
        if device:
            prefix = ",scale_vaapi=w=1280:h=720:format=nv12:"
            assert all(job["hwaccel"] == "vaapi" and job["device"] == str(device)
                       and job["decoder"] == args.codec and prefix in job["trim"] for job in initial + resumed)
            def normalize(entries):
                return [job | {"trim": job["trim"].split(prefix)[0] + ",scale=1280:720"} for job in entries]
            result["hardware_stages"] = {
                stage: hardware_stages(logs / f"{entry['pid']}.log")
                for stage, entry in (("initial", initial[0]), ("resumed", resumed[0]))
            }
        else:
            properties = ",setparams=range=tv:colorspace=bt709:color_primaries=bt709:color_trc=bt709"
            decoders = ("vp9",) if args.vp9 else ("libdav1d", "libaom-av1")
            assert all(job["hwaccel"] is None and job["decoder"] in decoders
                       and properties in job["trim"] for job in initial + resumed)

            def normalize(entries):
                return [job | {"trim": job["trim"].replace(properties, "")} for job in entries]
        verify_work(normalize(initial), normalize(resumed), result["seek"], result["resume"],
                    scale="1280:720", video="h264_vaapi" if device else "libx264")
        result["total_worker_windows_seconds"] = sum(float(job["end"]) - float(job["seek"] or 0)
                                                     for job in initial + resumed)
        assert result["total_worker_windows_seconds"] < RUNTIME

        play, playlist, _, parts = offer(server, item)
        before = len(job_log(jobs))

        def running(pid):
            path = logs / f"{pid}.log"
            return path.exists() and re.search(
                "Issuing encode for pic" if device else r"frame=\s*[1-9]\d*", path.read_text(errors="replace"))

        cancel_held_worker(server, port, data, play, parts[len(parts) // 2], jobs, hold, running=running)
        expect_status(404, read, playlist)
        result["cancelled_worker"], = job_log(jobs)[before:]
        if device:
            result["hardware_stages"]["cancelled"] = hardware_stages(logs / f"{result['cancelled_worker']['pid']}.log")
            audio_codecs = "opus,aac" if args.vp9 else "aac"
            profile = {"TranscodingProfiles": [{**HLS, "AudioCodec": audio_codecs}], "CodecProfiles": [{
                "Type": "Video", "Codec": "h264",
                "Conditions": [{"Property": "VideoFramerate", "Condition": "LessThanEqual", "Value": "12"}],
            }]}
            play, _, init, parts = offer(server, item, DeviceProfile=profile)
            clip = scratch / "capped.mp4"
            clip.write_bytes(read(init) + read(parts[0]))
            video, audio_stream = probe(clip, "-show_entries", STREAMS)["streams"]
            job = job_log(jobs)[-1]
            assert (job["hwaccel"], job["video"], job["audio"]) == (None, "libx264", "copy") and job["trim"].startswith("fps=12,")
            assert video["codec_name"] == "h264" and Fraction(video["avg_frame_rate"]) == 12, video
            assert audio_stream["codec_name"] == ("opus" if args.vp9 else "aac"), audio_stream
            delete(server, play)
            until("Capped job left worker scratch", lambda: scratch_empty(data))
            result["http_capped_fallback"] = {"job": job, "video": video, "audio": audio_stream}
        if args.vp9:
            path = media / "Movies" / args.title / f"{args.title}.{args.container}"
            result["http_static_range"] = check_direct_bytes(server, item, path)
            before = len(job_log(jobs))
            tested = result["http_aac_only"] = check_aac_only(server, item, scratch / "aac-only", source, audio)
            delete(server, tested["play_session"])
            until("AAC-only job left worker scratch", lambda: scratch_empty(data))
            tested["jobs"] = aac_jobs = job_log(jobs)[before:]
            assert aac_jobs and all(job["audio"] == "aac" and job["decoder"] == "vp9"
                                    and job["streams"] == ["0:0", "0:1"] for job in aac_jobs), aac_jobs
    assert not list(data.glob("remux-*"))
    print(f"Stock Web → Rust {args.codec.upper()} {'VA-API' if device else 'software'} playback, seeks, restart resume and cancellation passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--vaapi-device", type=Path, help="Also replay the same source through VA-API")
    parser.add_argument("--vaapi-only", action="store_true", help="Skip the Rust software Web replay")
    parser.add_argument("--vp9", action="store_true", help="Replay an SDR VP9 Profile 0 / Opus WebM")
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    if args.vaapi_only and (not args.vaapi_device or args.reference_only):
        parser.error("--vaapi-only requires --vaapi-device and a Rust replay")
    args.quality = "1.5 Mbps"
    args.title = "Tessera" if args.vp9 else TITLE
    args.container = "webm" if args.vp9 else "mkv"
    args.codec = "vp9" if args.vp9 else "av1"
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix=f"{args.codec}-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix=f"{args.codec}-scratch-", dir=WORK) as name:
            scratch = Path(name)
            media = scratch / "media"
            source, loop = make_source(scratch, media, args)
            result["source"] = info = describe_source(source, loop, args)
            audio = [packet["data_hash"] for packet in audio_packets(source)]
            container = f"jellyfin-rs-{args.codec}-" + uuid.uuid4().hex[:8]
            with upstream(scratch, media, container=container) as (server, web):
                if not args.rust_only:
                    item = item_id(server, args.title)
                    reference = result["pinned"] = {"seek": {}, "resume": {}}
                    try:
                        visit(args, scratch / "first", evidence / "pinned/seek", server, info, audio, reference["seek"])
                        saved = reference["seek"]["saved_ticks"]
                        fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
                        server.wait_until_ready()
                        assert saved > 0 and resume_position(server, item) == saved
                        visit(args, scratch / "resumed", evidence / "pinned/resume", server, info, audio,
                              reference["resume"], saved=saved)
                        if args.vp9:
                            reference["http_static_range"] = check_direct_bytes(server, item, source)
                            reference["http_aac_only"] = check_aac_only(server, item, scratch / "pinned-aac", info, audio)
                    finally:
                        reference["ffmpeg"] = reference_jobs(container, args.title, extension=args.container)
                    print(f"Pinned Web {args.codec.upper()} Direct Play, H.264 switch, seeks and restart resume passed", flush=True)
            if not args.reference_only:
                if not args.vaapi_only:
                    replay_rust(args, scratch / "software", media, web, evidence / "rust", info, audio,
                                result.setdefault("rust", {}))
                    (evidence / "software-complete.json").write_text(json.dumps(result, indent=2) + "\n")
                if args.vaapi_device:
                    replay_rust(args, scratch / "vaapi", media, web, evidence / "vaapi", info, audio,
                                result.setdefault("vaapi", {}), device=args.vaapi_device.resolve())
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
