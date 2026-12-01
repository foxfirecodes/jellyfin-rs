# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay deinterlacing of a true 1080i MPEG-2 movie or MPEG-TS recording in stock Web."""

import argparse
from collections import Counter
from fractions import Fraction
from hashlib import file_digest
import json
from pathlib import Path
import re
import subprocess
import tempfile
from urllib.parse import urljoin
from urllib.request import Request, urlopen
import uuid

from audio_conversion import cancel_held_worker, ffmpeg, ffmpeg_wrapper, job_log, measure_sync, probe, read_offers, sample
from dual_transcode import reference_jobs
from high_framerate import CadenceTrace
from library_scan import stop
from long_remux import click_resume, seek
from remux import HLS, delete, media_urls, negotiate, read, scratch_empty
from scaling import item_id
from smoke import (ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, fixture, listen_port,
                   resume_position, rust_server, until, upstream, web_login)
from video_transcode import audio_packets

TITLE = "Fieldline"
RECORDING = "Aircheck"
BOTTOM = "Underpass"
MULTIPROGRAM = "Twocast"
FIELD_RATE = Fraction(60000, 1001)
RATE = FIELD_RATE / 2
RUNTIME = 300.3
FIELDS = 120
SIZE = (1920, 1080)
ORIGIN = 37.25


def field_loop(scratch, title, order, *encoder):
    loop = scratch / f"{title}.mp4"
    # The moving edge and the seven-bit ID change every field. Weave pairs of
    # separate 59.94 fps pictures, preserving their different capture times.
    luma = ("if(lt(X,4)*lt(Y,4),if(lt(N,30),235,32),"
            "if(lt(X,56)*between(Y,75,105),32+200*mod(floor(N/pow(2,floor(X/8))),2),"
            "if(between(Y,40,139)*gte(X,64)*lt(X,72+3*mod(N,60)),220,44)))")
    filters = (f"geq=lum='{luma}':cb=128:cr=128,scale=1920:1080:flags=neighbor,"
               f"tinterlace=mode=interleave_{order}")
    fixture.render("-f", "lavfi", "-i", f"nullsrc=s=320x180:r={FIELD_RATE}", "-vf", filters,
                   "-frames:v", str(FIELDS // 2), "-pix_fmt", "yuv420p", "-filter_threads", "2", "-threads:v", "2",
                   *encoder,
                   "-video_track_timescale", "60000", str(loop))
    return loop


def make_movie(scratch, media, title, *, order="top", runtime=RUNTIME):
    folder = media / "Movies" / title
    folder.mkdir()
    movie = folder / f"{title}.mkv"
    loop = field_loop(scratch, title, order, "-c:v", "mpeg2video", "-flags", "+ilme+ildct", "-g", "30", "-bf", "2",
                      "-b:v", "10M")
    fixture.render("-stream_loop", "-1", "-i", str(loop), "-f", "lavfi", "-i",
                   r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2.002)\,0.5005):s=48000",
                   "-t", str(runtime), "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "aac", "-ac", "2",
                   "-metadata:s:a:0", "language=eng", str(movie))
    (folder / "movie.nfo").write_text(f"<movie><title>{title}</title><lockdata>true</lockdata></movie>")
    return movie


def make_recording(scratch, media):
    movie = make_movie(scratch, media, RECORDING)
    recording = movie.with_suffix(".ts")
    fixture.render("-copyts", "-i", str(movie), "-map", "0:v:0", "-map", "0:a:0", "-c", "copy",
                   "-mpegts_copyts", "1", "-muxdelay", "0", "-output_ts_offset", str(ORIGIN),
                   "-metadata", "service_name=Aircheck", "-f", "mpegts", str(recording))
    movie.unlink()
    return recording


def recording_timing(scratch, source):
    metadata = probe(source, "-show_format", "-show_programs", "-show_entries",
                     "format=format_name,start_time,duration:program=program_id,nb_streams,pcr_pid:stream=index,codec_name,id,start_time,time_base")
    program, = metadata["programs"]
    origin = float(metadata["format"]["start_time"])
    assert program["nb_streams"] == 2 and metadata["format"]["format_name"] == "mpegts"
    assert abs(origin - ORIGIN) < .1 and abs(float(metadata["format"]["duration"]) - RUNTIME) < .1, metadata
    # Remux ADTS to MP4 to compare the raw AAC payload rather than the transport framing.
    canonical_audio = scratch / "original.m4a"
    fixture.render("-copyts", "-i", str(source), "-map", "0:a:0", "-c:a", "copy", str(canonical_audio))
    timing = audio_packets(canonical_audio)
    assert abs(float(timing[0]["pts_time"]) - origin) < .05, timing[0]
    return metadata, timing


def make_multiprogram(source):
    recording = source.parent.parent / f"{MULTIPROGRAM}.ts"
    fixture.render("-i", str(source), "-t", "4", "-map", "0:v:0", "-map", "0:a:0", "-map", "0:v:0", "-c", "copy",
                   "-program", "program_num=1:st=0:st=1", "-program", "program_num=2:st=2", "-f", "mpegts", str(recording))
    assert len(probe(recording, "-show_programs", "-show_entries", "program=program_id")["programs"]) == 2


def check_recording_api(server, item, recording):
    assert not server.call(f"/Items?recursive=true&searchTerm={MULTIPROGRAM}")["Items"]
    direct = {"Type": "Video", "Container": "ts", "VideoCodec": "mpeg2video", "AudioCodec": "aac"}
    response = negotiate(server, item, DeviceProfile={"DirectPlayProfiles": [direct]})
    source, = response["MediaSources"]
    assert source["SupportsDirectPlay"]
    static = f"{server.origin}/Videos/{item}/stream.ts?Static=true&MediaSourceId={item}"
    expect_status(401, urlopen, static)
    request = Request(static, headers={"Authorization": server.auth, "Range": "bytes=188-375"})
    with urlopen(request, timeout=8) as response, recording.open("rb") as original:
        original.seek(188)
        assert response.status == 206 and response.headers.get_content_type() == "video/mp2t"
        assert response.read() == original.read(188)
    return {"multiprogram_excluded": True, "authenticated_range": [188, 375], "mime": "video/mp2t"}


def picture_rows(clip, *, first=None):
    width, height = SIZE
    frames = ("-frames:v", str(first)) if first else ()
    pixels = ffmpeg(clip, "-an", *frames, "-vf", f"crop={width}:8:0:{height // 2},scale=320:8:flags=area,format=gray",
                    "-fps_mode", "passthrough", "-enc_time_base", "1:90000", "-f", "rawvideo")
    assert len(pixels) % (320 * 8) == 0 and pixels
    result = []
    for at in range(0, len(pixels), 320 * 8):
        rows = [pixels[offset:offset + 320] for offset in range(at, at + 320 * 8, 320)]
        ids = [sum(1 << bit for bit in range(7) if row[4 + 8 * bit] > 128) for row in rows]
        edges = [max((x for x in range(65, 254) if row[x] > 145), default=64) for row in rows]
        result.append((ids, edges))
    return result


def source_evidence(source, *, top=True, codec="mpeg2video"):
    video, audio = probe(source, "-show_entries", "stream=codec_name,profile,width,height,field_order,avg_frame_rate")["streams"]
    assert video["codec_name"] == codec and video["field_order"] in ("tt", "tb", "bb", "bt"), video
    assert Fraction(video["avg_frame_rate"]) == RATE and (video["width"], video["height"]) == SIZE, video
    frame_metadata = probe(source, "-select_streams", "v", "-read_intervals", "%+#12", "-show_frames", "-show_entries",
                           "frame=interlaced_frame,top_field_first")["frames"]
    assert frame_metadata and all(row["interlaced_frame"] and row["top_field_first"] == top for row in frame_metadata), frame_metadata
    picture = picture_rows(source, first=6)
    for n, (ids, edges) in enumerate(picture):
        assert ids[::2] == [2*n + (not top)] * 4 and ids[1::2] == [2*n + top] * 4, picture
        assert max(edges) - min(edges) >= 2, edges
    with source.open("rb") as file:
        sha256 = file_digest(file, "sha256").hexdigest()
    return {"video": video, "audio": audio, "fields": frame_metadata, "decoded_source_rows": picture,
            "bytes": source.stat().st_size, "sha256": sha256}


def measure_picture(clips, name):
    clip = clips / f"{name}.mp4"
    video, = probe(clip, "-select_streams", "v:0", "-show_entries",
                   "stream=codec_name,profile,level,width,height,field_order,avg_frame_rate")["streams"]
    assert (video["codec_name"], video["width"], video["height"], video["field_order"]) == ("h264", *SIZE, "progressive"), video
    assert abs(float(Fraction(video["avg_frame_rate"])) - float(RATE)) < .08, video
    parts, markers, edge_spreads, edge_errors = [], [], [], []
    for n in range(2):
        part = clips / f"{name}-{n}.mp4"
        packets = probe(part, "-select_streams", "v", "-show_packets", "-show_entries", "packet=flags,pts_time,dts")["packets"]
        assert packets[0]["flags"].startswith("K") and all(a["dts"] < b["dts"] for a, b in zip(packets, packets[1:]))
        pts = sorted(float(row["pts_time"]) for row in packets)
        rows = picture_rows(part)
        assert len(rows) == len(pts) > 2
        for ids, edges in rows:
            marker = Counter(ids).most_common(1)[0][0]
            markers.append(marker)
            edge_spreads.append(max(edges) - min(edges))
            edge_errors.append(max(abs(edge - (71 + 3 * (marker % 60))) for edge in edges))
        parts.append({"first_pts": pts[0], "last_pts": pts[-1], "frames": len(pts), "first_field_id": markers[-len(pts)],
                      "pts_steps_us": dict(Counter(round((b - a) * 1_000_000) for a, b in zip(pts, pts[1:])))})
    join = round((parts[1]["first_pts"] - parts[0]["last_pts"]) * 1_000_000)
    steps = Counter((b - a) % FIELDS for a, b in zip(markers, markers[1:]))
    interval = 1_000_000 / float(RATE)
    assert abs(join - interval) <= 1100, (clip, join)
    assert all(abs(step - interval) <= 1100 for row in parts for step in row["pts_steps_us"]), parts
    assert steps == {2: len(markers) - 1} and all(marker % 2 == 0 for marker in markers), (clip, markers[:20], steps)
    # On the retained field the source edge moves three analysis pixels per field.
    assert max(edge_spreads) < 3 and max(edge_errors) < 3, (clip, Counter(edge_spreads), Counter(edge_errors))
    return {"video": video, "parts": parts, "field_id_steps": dict(steps), "first_field_ids": markers[:12],
            "edge_spread_pixels": dict(Counter(edge_spreads)), "max_edge_error_pixels": max(edge_errors), "video_join_step_us": join}


def measure_clip(clips, name, source_audio, *, recording=None):
    clip = clips / f"{name}.mp4"
    picture = measure_picture(clips, name)
    audio, = probe(clip, "-select_streams", "a:0", "-show_entries", "stream=codec_name,profile,channels,sample_rate")["streams"]
    assert (audio["codec_name"], audio["profile"], audio["sample_rate"], audio["channels"]) == ("aac", "LC", "48000", 2), audio
    packets = audio_packets(clip)
    hashes = [packet["data_hash"] for packet in packets]
    match = next((i for i, digest in enumerate(source_audio)
                  if digest == hashes[0] and source_audio[i:i + len(hashes)] == hashes), None)
    assert match is not None, (clip, "AAC packets do not match the source")
    gaps = Counter(b["dts"] - a["dts"] - a["duration"] for a, b in zip(packets, packets[1:]))
    assert gaps and max(map(abs, gaps)) <= 96, gaps
    result = picture | {"audio": audio,
            "copied_aac_packets": len(hashes), "audio_pts_gaps_samples": dict(gaps)} | measure_sync(clip, float(packets[0]["pts_time"]), min_flashes=2)
    if recording:
        source_pts = float(recording["audio"][match]["pts_time"])
        output_pts = float(packets[0]["pts_time"])
        result["first_audio_clock"] = {"original_pts": source_pts, "relative_pts": source_pts - recording["origin"],
                                       "delivered_pts": output_pts}
    return result


def osd_time(browser):
    return browser.js("[...document.querySelectorAll('.osdPositionText, .osdDurationText')].slice(-2).map(e=>e.textContent.trim())")


def check_recording_clock(point, target, recording, *, preserve_origin):
    audio = point["media"]["first_audio_clock"]
    offset = audio["delivered_pts"] - audio["relative_pts"]
    assert abs(offset - (recording["origin"] if preserve_origin else 0)) < .001, audio
    check_video_clock(point, target, recording, offset)


def check_video_clock(point, target, recording, offset):
    def seconds(text):
        return sum(int(value) * 60**i for i, value in enumerate(reversed(text.lstrip("-").split(":"))))

    playhead = point["seconds"]
    elapsed, remaining = map(seconds, point["osd"])
    assert abs(playhead - target) <= 2 and abs(elapsed - playhead) <= 3, point
    assert abs(elapsed + remaining - recording["duration"]) < 2, point
    media = point["media"]
    first, last = media["parts"]
    assert first["first_pts"] - offset - .1 <= playhead <= last["last_pts"] - offset + .1, point
    for part in media["parts"]:
        relative = part["first_pts"] - offset
        frame = round((relative - recording["video_start_relative"]) * float(RATE))
        assert part["first_field_id"] == (2 * frame) % FIELDS, (part, frame)
    media["clock_offset"] = offset
    media["first_picture_relative_pts"] = first["first_pts"] - offset


def visit(args, scratch, evidence, server, item, source_audio, result, *, saved=0, preserve_origin=False):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=CadenceTrace) as browser:
        web_login(browser, server)
        if saved:
            click_resume(browser, item)
        else:
            browser.open_movie(item, args.title)
            browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        checkpoints = result["checkpoints"] = {}
        try:
            checkpoints["first-frame"] = sample(browser, evidence, clips, "first-frame", saved / 10_000_000,
                                                save_parts=True, read_media=browser.fragment_body)
            assert abs(checkpoints["first-frame"]["seconds"] - saved / 10_000_000) < 5
            result.update(offer=read_offers(browser)[-1], constraints=browser.constraints, overrides=browser.overrides)
            offer = result["offer"]
            assert not browser.overrides and not offer["direct_play"] and offer["hls"] == "hls", offer
            reasons = offer["url_options"]["TranscodeReasons"].split(",")
            assert reasons == ["VideoCodecNotSupported"] or (
                args.transport_stream and "VideoCodecNotSupported" in reasons), offer
            assert abs(float(offer["url_options"]["MaxFramerate"]) - float(RATE)) < .001, offer
            raw, = json.loads(browser.response_body(browser.offers[-1]))["MediaSources"]
            result["wire_interlaced"] = next(track["IsInterlaced"] for track in raw["MediaStreams"] if track["Type"] == "Video")
            assert result["wire_interlaced"] is True
            result["runtime_ticks"] = raw["RunTimeTicks"]
            if args.transport_stream:
                checkpoints["first-frame"]["osd"] = osd_time(browser)
                manifest = browser.response_body(list(browser.variants)[-1])
                result["playlist_seconds"] = sum(map(float, re.findall(r"#EXTINF:([\d.]+)", manifest)))
            if not saved:
                for name, fraction in (("forward-seek", .74), ("backward-seek", .28)):
                    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
                    seek(browser, fraction)
                    checkpoints[name] = sample(browser, evidence, clips, name, RUNTIME * fraction,
                                               save_parts=True, read_media=browser.fragment_body)
                    if args.transport_stream:
                        checkpoints[name]["osd"] = osd_time(browser)
            browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
            report = stop(browser)
            ticks = resume_position(server, item)
            assert report["method"] == "Transcode" and ticks == report["position_ticks"], report
            result["stopped_ticks"] = ticks
        finally:
            result["requests"] = browser.media_requests
    for name, point in checkpoints.items():
        point["media"] = measure_clip(clips, name, source_audio, recording=args.recording_timing)
    if recording := args.recording_timing:
        assert abs(result["runtime_ticks"] / 10_000_000 - recording["duration"]) < .1, result["runtime_ticks"]
        assert abs(result["playlist_seconds"] - recording["duration"]) < .1, result["playlist_seconds"]
        targets = {"first-frame": saved / 10_000_000, "forward-seek": RUNTIME * .74, "backward-seek": RUNTIME * .28}
        for name, point in checkpoints.items():
            check_recording_clock(point, targets[name], recording, preserve_origin=preserve_origin)


def reference(args, scratch, media, evidence, source_audio, result):
    container = "jellyfin-rs-deinterlace-" + uuid.uuid4().hex[:8]
    with upstream(scratch, media, container=container) as (server, web):
        item = item_id(server, args.title)
        encoding = server.call("/System/Configuration/encoding")
        result["encoding"] = {key: encoding[key] for key in (
            "DeinterlaceMethod", "DeinterlaceDoubleRate", "HardwareAccelerationType",
        )}
        assert result["encoding"] == {"DeinterlaceMethod": "yadif", "DeinterlaceDoubleRate": False,
                                      "HardwareAccelerationType": "none"}, result["encoding"]
        try:
            details = server.call(f"/Items/{item}")
            result["item"] = {key: details.get(key) for key in ("Id", "Name", "Type", "RunTimeTicks", "Container")}
            first = result.setdefault("seek", {})
            visit(args, scratch / "pinned-first", evidence / "seek", server, item, source_audio, first, preserve_origin=True)
            saved = first["stopped_ticks"]
            fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
            server.wait_until_ready()
            assert saved > 0 and item == item_id(server, args.title) and resume_position(server, item) == saved
            visit(args, scratch / "pinned-resume", evidence / "resume", server, item, source_audio,
                  result.setdefault("resume", {}), saved=saved, preserve_origin=True)
        finally:
            result["ffmpeg"] = reference_jobs(container, args.title, extension="ts" if args.transport_stream else "mkv")
        assert result["ffmpeg"] and all("yadif=0:-1:0" in job["command"] for job in result["ffmpeg"])
        print("Pinned Web deinterlacing, seeks and restart resume passed", flush=True)
    return web


def playback_offer(server, title):
    item = item_id(server, title)
    profile = {"DirectPlayProfiles": [{"Type": "Video", "Container": "mkv", "VideoCodec": "h264", "AudioCodec": "aac"}],
               "TranscodingProfiles": [{**HLS, "VideoCodec": "h264"}],
               "CodecProfiles": [{"Type": "Video", "Codec": "h264", "Conditions": [
                   {"Property": "IsInterlaced", "Condition": "NotEquals", "Value": "true", "IsRequired": True}]}]}
    response = negotiate(server, item, DeviceProfile=profile)
    source, = response["MediaSources"]
    master = urljoin(server.origin, source["TranscodingUrl"])
    playlist = urljoin(master, read(master).decode().splitlines()[-1])
    init, parts = media_urls(playlist, read(playlist).decode())
    return response["PlaySessionId"], playlist, init, parts


def check_bottom(server, scratch, bottom):
    play, _, init, parts = playback_offer(server, BOTTOM)
    head = read(init)
    fragments = [read(part) for part in parts[1:3]]
    (scratch / "bottom.mp4").write_bytes(head + b"".join(fragments))
    for n, segment in enumerate(fragments):
        (scratch / f"bottom-{n}.mp4").write_bytes(head + segment)
    audio = [p["data_hash"] for p in audio_packets(bottom)]
    result = measure_clip(scratch, "bottom", audio)
    delete(server, play)
    return result


def hardware_trace(path, *, codec="mpeg2video"):
    log = path.read_text(errors="replace").splitlines()
    return [next(row for row in log if text in row) for text in (
        f"{codec} (native) -> h264 (h264_vaapi)", "Parsed_yadif_", "Parsed_hwupload_",
        "VAEntrypointEncSlice", "Issuing encode for pic",
    )]


def recording_worker_reads(jobs, logs, total_bytes):
    reads = []
    for job in jobs:
        path = logs / f"{job['pid']}.log"
        # A superseded request can stop the worker before FFmpeg prints its final I/O totals.
        stats = re.findall(r"Statistics: (\d+) bytes read, (\d+) seeks", path.read_text(errors="replace")) if path.exists() else []
        if stats:
            assert len(stats) == 1, stats
            size, seeks = map(int, stats[0])
            reads.append({"seek_seconds": float(job["seek"] or 0), "bytes_read": size, "seeks": seeks})
    for target in (RUNTIME * .74, RUNTIME * .28):
        nearby = [row for row in reads if abs(row["seek_seconds"] - target) < 9]
        assert nearby and all(row["seeks"] > 0 and row["bytes_read"] < total_bytes // 4 for row in nearby), nearby
    return reads


def replay_rust(args, scratch, media, web, evidence, audio, bottom, result, *, device=None):
    scratch.mkdir()
    evidence.mkdir()
    binary, data, port = args.server.resolve(), scratch / "db", listen_port()
    create_accounts(binary, data)
    logs = scratch / "logs"
    env, jobs, hold = ffmpeg_wrapper(scratch, encoder_option="-c:v", debug_logs=logs, debug_jobs=args.transport_stream)
    serve_args = ("--vaapi-device", str(device)) if device else ()
    recording = media / "Movies" / args.title / f"{args.title}.ts" if args.transport_stream else None

    def start():
        return rust_server(binary, port, data, media / "Movies", web, evidence, env=env, serve_args=serve_args)

    with start() as server:
        server.sign_in()
        auth, item = server.auth, item_id(server, args.title)
        if recording and not device:
            result["http"] = check_recording_api(server, item, recording)
        details = server.call(f"/Items/{item}")
        result["item"] = {key: details.get(key) for key in ("Id", "Name", "Type", "RunTimeTicks", "Container")}
        visit(args, scratch / "first", evidence / "seek", server, item, audio, result.setdefault("seek", {}))
        until("Web Stop left temporary fragments", lambda: scratch_empty(data))
    assert not list(data.glob("remux-*"))
    with start() as server:
        server.auth = auth
        saved = result["seek"]["stopped_ticks"]
        assert saved > 0 and item == item_id(server, args.title) and resume_position(server, item) == saved
        visit(args, scratch / "resumed", evidence / "resume", server, item, audio, result.setdefault("resume", {}), saved=saved)
        until("Web resume Stop left temporary fragments", lambda: scratch_empty(data))
        result["web_jobs"] = web_jobs = job_log(jobs)
        encoder = "h264_vaapi" if device else "libx264"
        assert web_jobs and all(job["trim"].startswith("yadif=0:-1:0,trim=") and job["video"] == encoder
                                and job["audio"] == "copy" and job["hwaccel"] is None for job in web_jobs), web_jobs
        spans = [(float(job["seek"] or 0), float(job["end"])) for job in web_jobs]
        max_span = result["max_worker_window_seconds"] = max(end - start for start, end in spans)
        result["total_worker_window_seconds"] = sum(end - start for start, end in spans)
        assert max_span <= 8.1 and result["total_worker_window_seconds"] < RUNTIME, spans
        for point in (RUNTIME * .74, RUNTIME * .28):
            assert any(abs(start - point) < 9 for start, _ in spans), spans
        if recording:
            result["source_reads"] = recording_worker_reads(web_jobs, logs, recording.stat().st_size)
        if device:
            result["hardware_trace"] = hardware_trace(logs / f"{web_jobs[0]['pid']}.log")
        elif bottom:
            result["bottom_http"] = check_bottom(server, scratch, bottom)
            until("BFF Stop left temporary fragments", lambda: scratch_empty(data))

        play, playlist, _, parts = playback_offer(server, args.title)
        before = len(job_log(jobs))

        def running(pid):
            path = logs / f"{pid}.log"
            return path.exists() and re.search("Issuing encode for pic" if device else r"frame=\s*[1-9]\d*",
                                               path.read_text(errors="replace"))

        cancel_held_worker(server, port, data, play, parts[len(parts) // 2], jobs, hold, running=running)
        result["cancelled_worker"], = job_log(jobs)[before:]
        expect_status(404, read, playlist)
    assert not list(data.glob("remux-*"))
    print(f"Rust Web {'CPU + VA-API encode' if device else 'software'} deinterlacing, seeks, restart resume and cancellation passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    parser.add_argument("--vaapi-device", type=Path)
    parser.add_argument("--vaapi-only", action="store_true")
    parser.add_argument("--transport-stream", action="store_true", help="Use a completed single-program MPEG-TS recording")
    args = parser.parse_args()
    args.title = RECORDING if args.transport_stream else TITLE
    args.recording_timing = None
    if args.vaapi_only and (not args.vaapi_device or args.reference_only):
        parser.error("--vaapi-only requires a Rust run and --vaapi-device")
    WORK.mkdir(parents=True, exist_ok=True)
    prefix = "mpegts" if args.transport_stream else "deinterlace"
    evidence = Path(tempfile.mkdtemp(prefix=f"{prefix}-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix=f"{prefix}-scratch-", dir=WORK) as directory:
            scratch = Path(directory)
            media = scratch / "media"
            fixture.make_assets(media)
            source = make_recording(scratch, media) if args.transport_stream else make_movie(scratch, media, TITLE)
            result["source"] = source_evidence(source)
            if args.transport_stream:
                metadata, packets = recording_timing(scratch, source)
                result["source"]["transport"] = metadata
                origin = float(metadata["format"]["start_time"])
                video, = (track for track in metadata["streams"] if track["codec_name"] == "mpeg2video")
                args.recording_timing = {"audio": packets, "origin": origin, "duration": float(metadata["format"]["duration"]),
                                         "video_start_relative": float(video["start_time"]) - origin}
            else:
                packets = audio_packets(source)
            audio = [packet["data_hash"] for packet in packets]
            bottom = None
            if not args.reference_only and not args.vaapi_only and not args.transport_stream:
                bottom = make_movie(scratch, media, BOTTOM, order="bottom", runtime=32.032)
                result["bottom_source"] = source_evidence(bottom, top=False)
            if args.rust_only:
                with upstream(scratch, media) as (_, web):
                    pass
            else:
                web = reference(args, scratch, media, evidence / "pinned", audio, result.setdefault("pinned", {}))
            if args.transport_stream and not args.reference_only:
                make_multiprogram(source)
            if not args.reference_only and not args.vaapi_only:
                replay_rust(args, scratch / "software", media, web, evidence / "software", audio, bottom,
                            result.setdefault("software", {}))
            if not args.reference_only and args.vaapi_device:
                replay_rust(args, scratch / "vaapi", media, web, evidence / "vaapi", audio, None,
                            result.setdefault("vaapi", {}), device=args.vaapi_device.resolve())
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
