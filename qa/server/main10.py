# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Compare 4K Main10 SDR playback and scaling on pinned Jellyfin and Rust."""

import argparse
from fractions import Fraction
from hashlib import file_digest
import json
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import parse_qs, urlencode, urljoin, urlsplit
import uuid

from audio_conversion import (
    cancel_held_worker, decoded_audio, ffmpeg, ffmpeg_wrapper, job_log, measure_sync,
    opus_pre_skip, probe, read_offers, sample, video_slices,
)
from dual_transcode import reference_jobs
from high_framerate import CadenceTrace
from library_scan import stop
from long_remux import click_resume, frame, seek
from remux import HLS, delete, media_urls, negotiate, read, scratch_empty
from scaling import dimensions, item_id
from smoke import (
    ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, fixture, listen_port,
    resume_position, rust_server, until, upstream, web_login,
)
from video_transcode import audio_packets, verify_work

TITLE = "Prism"
RUNTIME = 306
FORWARD, BACKWARD = .74, .28
PATCHES = [(64, 512, 512), (502, 512, 512), (940, 512, 512),
           (252, 408, 960), (692, 168, 104), (128, 960, 472)]
STREAMS = "stream=codec_name,profile,width,height,level,pix_fmt,avg_frame_rate,color_range,color_space,color_transfer,color_primaries,bits_per_raw_sample,sample_aspect_ratio,channels,sample_rate"


def make_assets(scratch, media):
    fixture.make_assets(media)
    folder = media / "Movies" / TITLE
    folder.mkdir()
    source = folder / f"{TITLE}.mkv"
    patch_loop = scratch / "patch-loop.mp4"

    def row(channel):
        expr = str(PATCHES[-1][channel])
        for i in reversed(range(len(PATCHES) - 1)):
            expr = f"if(lt(X*6/W,{i + 1}),{PATCHES[i][channel]},{expr})"
        return expr

    # Patches start at known limited-range Y'CbCr code values. Draw the sync marker in luma only.
    luma = f"if(lt(X/W,0.04)*lt(Y/H,0.08),if(lt(mod(T,2),0.5),940,64),{row(0)})"
    tags = ("-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709")
    fixture.render("-f", "lavfi", "-i", "nullsrc=s=288x162:r=24", "-t", "6", "-filter_threads", "2", "-vf",
                   f"format=yuv420p10le,geq=lum='{luma}':cb='{row(1)}':cr='{row(2)}',scale=3840:2160:flags=neighbor",
                   "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le", *tags,
                   "-x265-params", "pools=2:frame-threads=2:bframes=0:keyint=48:min-keyint=48:scenecut=0:open-gop=0:"
                   "colorprim=bt709:transfer=bt709:colormatrix=bt709:range=limited:log-level=error",
                   str(patch_loop))
    fixture.render("-stream_loop", "-1", "-i", str(patch_loop), "-f", "lavfi", "-i",
                   r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000", "-t", str(RUNTIME),
                   "-map", "0:v", "-map", "1:a", "-c:v", "copy", *tags, "-c:a", "aac", "-ac", "2", "-b:a", "192k", str(source))
    fixture.render("-i", str(patch_loop), "-c:v", "copy", "-bsf:v",
                   "hevc_metadata=colour_primaries=9:transfer_characteristics=18:matrix_coefficients=9",
                   "-color_primaries", "bt2020", "-color_trc", "arib-std-b67", "-colorspace", "bt2020nc",
                   str(media / "Movies" / "Spectral.mkv"))
    signal = media / "Movies" / "Signal (2024)" / "Signal (2024).mp4"
    fixture.render("-i", str(signal), "-f", "lavfi", "-i", "sine=frequency=220:sample_rate=48000",
                   "-t", "12", "-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy", "-c:a", "aac", "-ac", "2",
                   str(media / "Movies" / "Mirror.flv"))
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><lockdata>true</lockdata></movie>")
    return source, patch_loop


def planes(path, width, height, bits):
    pixel_format = "yuv420p10le" if bits == 10 else "yuv420p"
    data = ffmpeg(path, "-map", "0:v:0", "-frames:v", "1", "-pix_fmt", pixel_format, "-f", "rawvideo")
    stride = 2 if bits == 10 else 1
    luma_size = width * height
    locations = [int(width * (2 * i + 1) / 12) for i in range(6)]

    def sample_plane(index, offset, chroma=False):
        step = 2 if chroma else 1
        position = offset + (height // (2 * step)) * (width // step) + locations[index] // step
        return int.from_bytes(data[position * stride:(position + 1) * stride], "little")

    assert len(data) == luma_size * 3 * stride // 2
    return [[sample_plane(i, 0), sample_plane(i, luma_size, True),
             sample_plane(i, luma_size * 5 // 4, True)] for i in range(6)]


def measure_media(clips, name, source_audio, *, rust, color_range="tv", audio_codec="aac"):
    clip = clips / f"{name}.mp4"
    streams = probe(clip, "-show_entries", STREAMS)["streams"]
    video, audio = streams
    assert (video["codec_name"], video["profile"], video["width"], video["height"],
            video["sample_aspect_ratio"], video["bits_per_raw_sample"]) == (
                "h264", "High", 1920, 1080, "1:1", "8"), video
    assert video["pix_fmt"] in (("yuv420p", "yuvj420p") if color_range == "pc" else ("yuv420p",)), video
    assert abs(float(Fraction(video["avg_frame_rate"])) - 24) < .05, video
    assert video["level"] == (40 if rust else 51), video
    assert [video.get(key) for key in ("color_range", "color_space", "color_transfer", "color_primaries")] == [
        color_range, "bt709", "bt709", "bt709"], video
    assert (audio["codec_name"], audio["sample_rate"], audio["channels"]) == (audio_codec, "48000", 2), audio
    if audio_codec == "aac":
        assert audio["profile"] == "LC", audio
    descriptors = []
    for i in range(2):
        path = clips / f"{name}-{i}.mp4"
        packets = probe(path, "-select_streams", "v", "-show_packets", "-count_frames", "-show_entries",
                        "packet=flags,pts_time,dts:stream=nb_read_frames")
        samples = packets["packets"]
        assert samples[0]["flags"].startswith("K") and int(packets["streams"][0]["nb_read_frames"]) == len(samples)
        assert all(a["dts"] < b["dts"] for a, b in zip(samples, samples[1:])), path
        descriptors.append({"frames": len(samples), "first_pts": float(samples[0]["pts_time"]),
                            "last_pts": max(float(p["pts_time"]) for p in samples)})
    packets = audio_packets(clip)
    hashes = [p["data_hash"] for p in packets]
    assert any(source_audio[i:i + len(hashes)] == hashes for i, digest in enumerate(source_audio)
               if digest == hashes[0]), (clip, len(hashes))
    gaps = [b["dts"] - a["dts"] - a["duration"] for a, b in zip(packets, packets[1:])]
    assert gaps and max(map(abs, gaps)) <= 96, (clip, sorted(set(gaps)))
    join = descriptors[1]["first_pts"] - descriptors[0]["last_pts"]
    assert abs(join - 1 / 24) < .003, (clip, join)
    result = {"video": video, "audio": audio, "independent_fragments": descriptors,
              "video_join_step_ms": round(join * 1000, 3), f"{audio_codec}_packets_copied": len(hashes),
              "audio_pts_gaps_samples": sorted(set(gaps))}
    audio_start = float(packets[0]["pts_time"])
    if audio_codec == "opus":
        decoded = probe(clip, "-select_streams", "a:0", "-read_intervals", "%+#3", "-show_frames",
                        "-show_entries", "frame=best_effort_timestamp_time,nb_samples")["frames"][0]
        result.update(opus_pre_skip=opus_pre_skip(clip), first_decoded_audio_frame=decoded,
                      first_audio_packet_pts=audio_start)
        audio_start = float(decoded["best_effort_timestamp_time"])
        assert decoded["nb_samples"] == 960 - result["opus_pre_skip"], result
        assert abs(audio_start - result["first_audio_packet_pts"] - result["opus_pre_skip"] / 48000) < .001, result
    return result | measure_sync(clip, audio_start, min_flashes=2)


def measure_clip(clips, name, source, *, rust):
    result = measure_media(clips, name, source["audio_hashes"], rust=rust)
    video = result["video"]
    clip = clips / f"{name}.mp4"
    patches = planes(clip, video["width"], video["height"], 8)
    error = [[round(actual - ref / 4, 2) for actual, ref in zip(patch, baseline)]
             for patch, baseline in zip(patches, source["patches"])]
    assert max(abs(value) for patch in error for value in patch) <= 5, (clip, patches, error)
    return result | {"patches": patches, "patch_error_8bit": error}


def quality(browser, evidence, label):
    before = len(browser.variants)
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=460)
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=540, y=790)
    browser.click(".btnVideoOsdSettings")
    browser.select("[...document.querySelectorAll('button')].find(e=>e.checkVisibility() && e.innerText.startsWith('Quality'))")
    def visible_choices():
        labels = browser.js("[...document.querySelectorAll('button')].filter(e=>e.checkVisibility()).map(e=>e.innerText.trim()).filter(x=>x.includes('Mbps'))")
        return labels if label in labels else None

    labels = until(f"Quality menu did not show {label}", visible_choices)
    browser.snap(evidence / "quality-menu.png")
    browser.click("button", text=label)
    until("Quality control did not replace HLS", lambda: browser.js("true") and len(browser.variants) > before, 30)
    return labels


def visit(args, source, scratch, evidence, server, result, *, saved=0, rust=False, title=TITLE, measure=measure_clip,
          audio_codec="aac"):
    evidence.mkdir(parents=True)
    item = item_id(server, title)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=CadenceTrace) as browser:
        web_login(browser, server)
        if saved:
            click_resume(browser, item)
        else:
            browser.open_movie(item, title)
            browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        until("Missing initial offer", lambda: browser.js("true") and browser.offers)
        result["initial_offer"] = read_offers(browser)[-1]
        try:
            result["initial_frame"] = frame(browser, saved / 10_000_000)
            result["initial_dimensions"] = dimensions(browser)
            result["initial_decoded_audio_bytes"] = until(
                "Initial playback did not settle", lambda: (browser.time() or 0) > 1 and decoded_audio(browser))
            if result["initial_offer"]["direct_play"]:
                result["initial_range_response"] = until(
                    "No static source byte range",
                    lambda: browser.js("true") and next(
                        (entry for entry in browser.network if entry.get("status") == 206
                         and "/stream." in entry["path"].lower()), None))
                browser.snap(evidence / "direct.png")
            if args.quality:
                result["quality_menu"] = quality(browser, evidence, args.quality)
                assert browser.constraints[-1]["request_bitrate"] == 8_000_000, browser.constraints
            offer = result["offer"] = read_offers(browser)[-1]
            assert not offer["direct_play"] and not offer["direct_stream"] and offer["transcoding"] and offer["hls"] == "hls", offer
            assert offer["url_options"]["MaxFramerate"] == "24" and audio_codec in offer["url_options"]["AudioCodec"].split(","), offer
            assert "MaxWidth" not in offer["url_options"] and "MaxHeight" not in offer["url_options"], offer
            checkpoints = result["checkpoints"] = {"first-frame": sample(
                browser, evidence, clips, "first-frame", saved / 10_000_000, save_parts=True, read_media=browser.fragment_body)}
            point = checkpoints["first-frame"]
            point["dimensions"] = dimensions(browser)
            assert point["dimensions"] == [1920, 1080], point
            assert abs(point["seconds"] - saved / 10_000_000) < 8, point
            if not saved:
                for name, fraction in (("forward-seek", FORWARD), ("backward-seek", BACKWARD)):
                    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
                    seek(browser, fraction)
                    checkpoints[name] = sample(browser, evidence, clips, name, RUNTIME * fraction,
                                               save_parts=True, read_media=browser.fragment_body)
            browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=460)
            report = result["stop"] = stop(browser)
            ticks = result["stopped_ticks"] = resume_position(server, item)
            assert report["method"] == "Transcode" and ticks == report["position_ticks"], (report, ticks)
            assert abs(ticks / 10_000_000 - RUNTIME * BACKWARD) < 15, ticks
        finally:
            result.update(constraints=browser.constraints, requests=browser.media_requests, reports=browser.reports)
    for name, point in checkpoints.items():
        point["media"] = measure(clips, name, source, rust=rust)


def http_checks(server, media, scratch, *, rust=False, cancel=None, debug_logs=None):
    scratch.mkdir()
    profile = {"DirectPlayProfiles": [{"Type": "Video", "Container": "mp4,mkv", "VideoCodec": "h264", "AudioCodec": "aac"}],
               "TranscodingProfiles": [{**HLS, "VideoCodec": "h264"}]}
    item = item_id(server, TITLE)
    result = {}
    for budget, width in ((1_500_000, 1280), (3_000_000, 1920), (4_000_000, 1280), (6_000_000, 1920), (8_000_000, 1920)):
        info = negotiate(server, item, MaxStreamingBitrate=budget, DeviceProfile=profile)
        source, = info["MediaSources"]
        master = urljoin(server.origin, source["TranscodingUrl"])
        query = parse_qs(urlsplit(master).query)

        def fetch(url):
            return read(url, Authorization=server.auth)

        main = urljoin(master, fetch(master).decode().splitlines()[-1])
        init, parts = media_urls(main, fetch(main).decode())
        clip = scratch / "output.mp4"
        clip.write_bytes(fetch(init) + fetch(parts[0]))
        video, _ = probe(clip, "-show_entries", STREAMS)["streams"]
        assert (video["width"], video["height"]) == (width, width * 9 // 16), (budget, video)
        result[str(budget)] = {"video": video, "video_bitrate": query["VideoBitrate"][0]}
        play = info["PlaySessionId"]
        if rust:
            if cancel and budget == 8_000_000:
                port, data, jobs, hold = cancel

                def encoding_started(pid):
                    log = debug_logs / f"{pid}.log"
                    return log.is_file() and "Issuing encode for pic" in log.read_text(errors="replace")

                cancel_held_worker(server, port, data, play, parts[len(parts) // 2], jobs, hold,
                                   running=encoding_started if debug_logs else None)
                expect_status(404, fetch, main)
                result["cancelled_worker"] = job_log(jobs)[-1]
            else:
                delete(server, play)
        else:
            query = urlencode({"DeviceId": query["DeviceId"][0], "PlaySessionId": play})
            server.call(f"/Videos/ActiveEncodings?{query}", method="DELETE")
    if rust:
        jobs_before = len(job_log(cancel[2])) if cancel else 0
        capable = {**profile, "DirectPlayProfiles": [{"Type": "Video", "Container": "mkv", "VideoCodec": "hevc", "AudioCodec": "aac"}]}
        direct, = negotiate(server, item, DeviceProfile=capable)["MediaSources"]
        assert direct["SupportsDirectPlay"] and direct["MediaStreams"][0]["BitDepth"] == 10, direct
        stream = f"{server.origin}/Videos/{item}/stream.mkv?Static=true&MediaSourceId={item}"
        with (media / "Movies" / TITLE / f"{TITLE}.mkv").open("rb") as original:
            assert read(stream, Range="bytes=0-127", Authorization=server.auth) == original.read(128)
        hlg = item_id(server, "Spectral")
        assert negotiate(server, hlg, DeviceProfile=profile)["ErrorCode"] == "NoCompatibleStream"
        copy = negotiate(server, item_id(server, "Mirror"), DeviceProfile=profile)
        source, = copy["MediaSources"]
        master = urljoin(server.origin, source["TranscodingUrl"])
        main = urljoin(master, fetch(master).decode().splitlines()[-1])
        init, parts = media_urls(main, fetch(main).decode())
        clip = scratch / "copy.mp4"
        clip.write_bytes(fetch(init) + fetch(parts[0]))
        original = media / "Movies" / "Mirror.flv"
        video = video_slices(clip)
        assert video and video == video_slices(original)[:len(video)]
        audio = [p["data_hash"] for p in audio_packets(clip)]
        assert audio and audio == [p["data_hash"] for p in audio_packets(original)][:len(audio)]
        if cancel:
            assert len(job_log(cancel[2])) == jobs_before
        delete(server, copy["PlaySessionId"])
        result.update(main10_direct_play_bytes=128, hlg_input_rejected=True,
                      copy_path={"video_slices": len(video), "aac_packets": len(audio), "encoding_jobs": 0})
        if cancel and not debug_logs:
            result["quality_handoff"] = check_quality_handoff(server, cancel[0], item, profile)
    return result


def check_quality_handoff(server, port, item, profile):
    def initialized_offer(host):
        response = negotiate(host, item, DeviceProfile=profile, MaxStreamingBitrate=8_000_000)
        source, = response["MediaSources"]
        master = urljoin(host.origin, source["TranscodingUrl"])
        main = urljoin(master, read(master).decode().splitlines()[-1])
        init, _ = media_urls(main, read(main).decode())
        assert read(init)
        return response["PlaySessionId"]

    def report(host, path, play, position):
        host.call("/Sessions/Playing" + path, {"ItemId": item, "MediaSourceId": item, "PlaySessionId": play,
                                              "PositionTicks": position, "PlayMethod": "Transcode"})

    old, replacement = initialized_offer(server), initialized_offer(server)
    report(server, "", old, 0)
    report(server, "/Progress", old, 750_000_000)
    report(server, "/Progress", replacement, 800_000_000)
    assert resume_position(server, item) == 750_000_000
    delete(server, old)
    other = fixture.Server(port)
    other.sign_in()
    foreign = initialized_offer(other)
    report(other, "/Progress", foreign, 1_200_000_000)
    assert resume_position(server, item) == 750_000_000
    delete(other, foreign)
    report(server, "/Progress", replacement, 800_000_000)
    report(server, "/Progress", old, 1_200_000_000)
    assert resume_position(server, item) == 800_000_000
    delete(server, replacement)
    report(server, "/Stopped", replacement, 850_000_000)
    report(server, "/Progress", replacement, 1_200_000_000)
    assert resume_position(server, item) == 850_000_000
    return {"same_token_replacement_position_ticks": 850_000_000, "foreign_and_stale_progress_ignored": True}


def vaapi_trace(logs, job, *, input_size=(3840, 2160)):
    log = (logs / f"{job['pid']}.log").read_text(errors="replace")
    width, height = input_size
    scale = () if input_size == (1920, 1080) else (
        f"Filter input: vaapi, {width}x{height}", "Filter frame from surface", "Filter output: vaapi, 1920x1080")
    patterns = (
        "VAAPI driver: ", "Format vaapi chosen by get_format", "Picked p010le",
        *scale,
        "Input surface format is nv12", "VAProfileH264High", "VAEntrypointEncSlice", "Issuing encode for pic",
    )
    return [next(line for line in log.splitlines() if text in line) for text in patterns]


def replay_rust(args, source, scratch, media, web, evidence, result, *, device=None):
    scratch.mkdir(exist_ok=True)
    evidence.mkdir(exist_ok=True)
    binary, port, data = args.server.resolve(), listen_port(), scratch / "db"
    create_accounts(binary, data)
    debug_logs = scratch / "debug-ffmpeg" if device else None
    env, jobs, hold = ffmpeg_wrapper(scratch, encoder_option="-c:v", debug_logs=debug_logs)
    serve_args = ("--vaapi-device", device) if device else ()

    def start():
        return rust_server(binary, port, data, media / "Movies", web, evidence, env=env, serve_args=serve_args)

    with start() as server:
        server.sign_in()
        auth = server.auth
        visit(args, source, scratch / "rust-first", evidence / "seek", server, result.setdefault("seek", {}), rust=True)
        until("Web stop left worker scratch", lambda: scratch_empty(data))
    assert not list(data.glob("remux-*"))
    result["initial_jobs"] = initial = job_log(jobs)
    with start() as server:
        server.auth = auth
        saved = result["seek"]["stopped_ticks"]
        assert resume_position(server, item_id(server, TITLE)) == saved
        visit(args, source, scratch / "rust-resume", evidence / "resume", server,
              result.setdefault("resume", {}), saved=saved, rust=True)
        until("Web resume stop left worker scratch", lambda: scratch_empty(data))
        result["resumed_jobs"] = resumed = job_log(jobs)[len(initial):]
        if device:
            vaapi_scale = ",scale_vaapi=w=1920:h=1080:format=nv12:out_color_matrix=bt709:out_range=tv:out_color_primaries=bt709:out_color_transfer=bt709"
            assert all(job["hwaccel"] == "vaapi" and job["device"] == str(device) and job["trim"].endswith(vaapi_scale)
                       for job in initial + resumed)
            def filters(entries):
                return [entry | {"trim": entry["trim"].removesuffix(vaapi_scale) + ",scale=1920:1080"} for entry in entries]
            result["hardware_stages"] = {"initial": vaapi_trace(debug_logs, initial[0]), "resume": vaapi_trace(debug_logs, resumed[0])}
        else:
            def filters(entries):
                return [entry | {"trim": entry["trim"].removesuffix(",format=yuv420p")} for entry in entries]
        verify_work(filters(initial), filters(resumed), result["seek"], result["resume"], scale="1920:1080",
                    video="h264_vaapi" if device else "libx264")
        result["http"] = http_checks(server, media, scratch / "rust-http", rust=True,
                                     cancel=(port, data, jobs, hold), debug_logs=debug_logs)
        if device:
            result["hardware_stages"]["cancelled_while_encoding"] = vaapi_trace(debug_logs, result["http"]["cancelled_worker"])
    assert not list(data.glob("remux-*"))
    print(f"Stock Web → Rust 4K Main10 {'VA-API' if device else 'software'} playback, deep seeks, restart resume and cleanup passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--vaapi-device", type=Path, help="Also replay the same source through VA-API")
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    args.quality = "8 Mbps"
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="main10-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="main10-scratch-", dir=WORK) as name:
            scratch = Path(name)
            media = scratch / "media"
            source, short = make_assets(scratch, media)
            result["source"] = {"streams": probe(source, "-show_entries", STREAMS)["streams"],
                                "patches": planes(short, 3840, 2160, 10), "bytes": source.stat().st_size}
            with source.open("rb") as video_file:
                result["source"]["sha256"] = file_digest(video_file, "sha256").hexdigest()
            video = result["source"]["streams"][0]
            assert (video["codec_name"], video["profile"], video["pix_fmt"], video["width"], video["height"], video["avg_frame_rate"]) == (
                "hevc", "Main 10", "yuv420p10le", 3840, 2160, "24/1"), video
            assert [video.get(key) for key in ("color_range", "color_space", "color_transfer", "color_primaries")] == ["tv", "bt709", "bt709", "bt709"], video
            hlg, = probe(media / "Movies" / "Spectral.mkv", "-show_entries", STREAMS)["streams"]
            assert hlg["color_transfer"] == "arib-std-b67", hlg
            samples = {"patches": result["source"]["patches"], "audio_hashes": [p["data_hash"] for p in audio_packets(source)]}
            container = "jellyfin-rs-main10-" + uuid.uuid4().hex[:8]
            with upstream(scratch, media, container=container) as (server, web):
                if not args.rust_only:
                    reference = result["upstream"] = {"seek": {}, "resume": {}}
                    try:
                        visit(args, samples, scratch / "upstream-first", evidence / "upstream/seek", server, reference["seek"])
                        fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
                        server.wait_until_ready()
                        saved = reference["seek"]["stopped_ticks"]
                        assert resume_position(server, item_id(server, TITLE)) == saved
                        visit(args, samples, scratch / "upstream-resume", evidence / "upstream/resume", server,
                              reference["resume"], saved=saved)
                        reference["http"] = http_checks(server, media, scratch / "upstream-http")
                    finally:
                        reference["ffmpeg"] = reference_jobs(container, TITLE)
                    print("Stock Web → pinned 4K Main10 software scale, deep seeks and restart resume passed", flush=True)
            if not args.reference_only:
                replay_rust(args, samples, scratch / "software", media, web, evidence / "rust", result.setdefault("rust", {}))
                if args.vaapi_device:
                    (evidence / "software-complete.json").write_text(json.dumps(result, indent=2) + "\n")
                    replay_rust(args, samples, scratch / "vaapi", media, web, evidence / "vaapi",
                                result.setdefault("vaapi", {}), device=args.vaapi_device.resolve())
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
