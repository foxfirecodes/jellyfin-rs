# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Measure HEVC HDR10 and HLG tone mapping and fMP4 playback with stock Web."""

import argparse
from functools import partial
from hashlib import file_digest
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from types import SimpleNamespace
from urllib.parse import urljoin
import uuid

from audio_conversion import cancel_held_worker, decoded_audio, ffmpeg, ffmpeg_wrapper, job_log, probe, read_offers, sample
from dual_transcode import reference_jobs
from high_framerate import CadenceTrace
from library_scan import stop
from long_remux import frame, seek
from main10 import STREAMS, measure_media, quality, vaapi_trace, visit
from remux import HLS, media_urls, negotiate, read, scratch_empty
from scaling import dimensions, item_id
from smoke import ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, fixture, listen_port, rust_server, until, upstream, web_login
from video_transcode import audio_packets, resume_position, verify_work

TITLE = "Beaconlight"
RUNTIME = 306
STEPS = (0.1, 1, 10, 50, 100, 203, 400, 1000)
COLORS = ((80, 4, 4), (6, 65, 6), (5, 8, 60), (75, 55, 5), (7, 65, 65), (65, 8, 65), (60, 30, 12), (300, 160, 35))
HLG_STEPS = (.045, .095, .175, .28, .42, .58, .75, .95)
HLG_COLORS = ((.56, .12, .10), (.16, .50, .19), (.14, .14, .63), (.70, .57, .12),
              (.13, .64, .62), (.61, .12, .61), (.62, .35, .15), (.94, .77, .30))
MASTER = "G(8500,39850)B(6550,2300)R(35400,14600)WP(15635,16450)L(10000000,50)"
PQ_TAGS = ("-color_range", "tv", "-colorspace", "bt2020nc", "-color_primaries", "bt2020", "-color_trc", "smpte2084")
PQ_VIDEO_FIELDS = ("codec_name", "profile", "width", "height", "pix_fmt", "avg_frame_rate",
                   "color_range", "color_space", "color_primaries", "color_transfer")
# A moving strip below the measured patch centers makes the stock quality cap effective.
PQ_TEXTURE = ("[0:v]split[chart][strip];"
              "[strip]crop=3840:400:0:1760,noise=alls=65:allf=t+u:all_seed=251,format=yuv420p10le[noise];"
              "[chart][noise]overlay=0:1760:format=yuv420p10")
REFERENCE = {
    "gray_ycbcr": [[y, 128, 128] for y in (25, 40, 79, 138, 169, 200, 223, 235)],
    "color_ycbcr": [[56, 126, 216], [117, 81, 63], [66, 176, 96], [135, 63, 151],
                   [126, 143, 57], [70, 175, 197], [118, 105, 157], [173, 75, 168]],
}
HLG_REFERENCE = {
    "gray_ycbcr": [[y, 128, 128] for y in (27, 37, 51, 69, 91, 117, 155, 203)],
    "color_ycbcr": [[43, 122, 189], [83, 104, 84], [44, 178, 110], [114, 74, 158],
                   [110, 137, 67], [51, 169, 189], [84, 98, 168], [145, 57, 183]],
}
MAPPER = "tonemapx=tonemap=bt2390:desat=0:peak=100:t=bt709:m=bt709:p=bt709"
DOVI_TITLE = "Prism"
DOVI_CONTROL = "Sunplate"
DOVI_KIND = "DOVIWithHDR10"


def make_assets(scratch, media, args):
    fixture.make_assets(media)
    folder = media / "Movies" / args.title
    folder.mkdir()
    source = folder / f"{args.title}.mkv"
    loop = scratch / "patch-loop.mp4"

    def row(values):
        result = str(values[-1])
        for index in reversed(range(len(values) - 1)):
            result = f"if(lt(X*{len(values)}/W,{index + 1}),{values[index]},{result})"
        return result

    # HLG uses known nonlinear BT.2020 code fractions. PQ starts in linear light
    # with a 100 nit reference white, then zscale applies PQ.
    steps = HLG_STEPS if args.hlg else [value / 100 for value in STEPS]
    colors = HLG_COLORS if args.hlg else [[value / 100 for value in patch] for patch in COLORS]
    color = []
    for index, channel in enumerate("rgb"):
        lower = row([patch[index] for patch in colors])
        color.append(f"{channel}='if(lt(X/W,0.04)*lt(Y/H,0.08),if(lt(mod(T,2),0.5),{steps[-1]},{steps[0]}),"
                     f"if(lt(Y/H,0.5),{row(steps)},{lower}))'")
    transfer_in = args.transfer if args.hlg else "linear"
    filters = "format=gbrpf32le,geq=" + ":".join(color) + (
        f",zscale=pin=bt2020:tin={transfer_in}:min=gbr:rin=full:p=bt2020:t={args.transfer}:m=bt2020nc:r=limited:npl=100,"
        "format=yuv420p10le,scale=3840:2160:flags=neighbor")
    tags = ("-color_range", "tv", "-colorspace", "bt2020nc", "-color_primaries", "bt2020", "-color_trc", args.transfer)
    hdr10 = "" if args.hlg else f":hdr10=1:master-display={MASTER}:max-cll=1000,300"
    fixture.render("-f", "lavfi", "-i", "nullsrc=s=320x180:r=24", "-t", "6", "-filter_threads", "2", "-vf", filters,
                   "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le", *tags,
                   "-x265-params", "pools=2:frame-threads=2:bframes=0:keyint=48:min-keyint=48:scenecut=0:open-gop=0:"
                   f"colorprim=bt2020:transfer={args.transfer}:colormatrix=bt2020nc:range=limited{hdr10}:log-level=error", str(loop))
    fixture.render("-stream_loop", "-1", "-i", str(loop), "-f", "lavfi", "-i",
                   r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000", "-t", str(RUNTIME),
                   "-map", "0:v", "-map", "1:a", "-c:v", "copy", *tags, "-c:a", "aac", "-ac", "2", "-b:a", "192k", str(source))
    (folder / "movie.nfo").write_text(f"<movie><title>{args.title}</title><lockdata>true</lockdata></movie>")
    return source


def make_dovi_assets(scratch, media, tool):
    control = make_assets(scratch, media, SimpleNamespace(title=DOVI_CONTROL, hlg=False, transfer="smpte2084"))
    folder = media / "Movies" / DOVI_TITLE
    folder.mkdir()
    source = folder / f"{DOVI_TITLE}.mkv"
    elementary, injected = scratch / "base.hevc", scratch / "injected.hevc"
    config, rpu, extracted = scratch / "rpu.json", scratch / "rpu.bin", scratch / "extracted.bin"
    loop = scratch / "dovi-loop.mp4"

    def run(*command):
        return subprocess.check_output([tool, *command], cwd=scratch, text=True)

    # Vary L1 measurements and the 100-nit trim across the loop while keeping the picture constant.
    metadata = {"profile": "8.1", "cm_version": "V40", "length": 144,
                "level6": {"max_display_mastering_luminance": 1000, "min_display_mastering_luminance": 50,
                           "max_content_light_level": 1000, "max_frame_average_light_level": 300},
                "shots": [{"start": i * 48, "duration": 48, "metadata_blocks": [
                    {"Level1": {"min_pq": 32, "max_pq": peak, "avg_pq": average}},
                    {"Level2": {"target_max_pq": 2081, "trim_slope": 2048, "trim_offset": trim, "trim_power": 2048,
                                "trim_chroma_weight": 2048, "trim_saturation_gain": 2048, "ms_weight": 2048}}]}
                          for i, (peak, average, trim) in enumerate(((3079, 1350, 1730), (2900, 1690, 2350), (3010, 1930, 2060)))]}
    config.write_text(json.dumps(metadata))
    fixture.render("-i", str(scratch / "patch-loop.mp4"), "-map", "0:v:0", "-c", "copy", str(elementary))
    run("generate", "-j", config, "-o", rpu)
    run("inject-rpu", "--no-add-aud", "-i", elementary, "-r", rpu, "-o", injected)
    # FFmpeg derives the container's DOVI configuration record from the injected RPU.
    fixture.render("-r", "24", "-i", str(injected), "-c:v", "copy", "-bsf:v", "dovi_rpu=compression=none",
                   "-video_track_timescale", "24000", "-strict", "unofficial", "-tag:v", "hev1", str(loop))
    fixture.render("-stream_loop", "-1", "-i", str(loop), "-i", str(control), "-t", str(RUNTIME),
                   "-map", "0:v:0", "-map", "1:a:0", "-c", "copy", str(source))
    (folder / "movie.nfo").write_text(f"<movie><title>{DOVI_TITLE}</title><lockdata>true</lockdata></movie>")

    stream, = probe(source, "-select_streams", "v:0", "-show_entries", "stream_side_data")["streams"]
    record, = [entry for entry in stream["side_data_list"] if entry["side_data_type"] == "DOVI configuration record"]
    assert tuple(record[key] for key in ("dv_profile", "dv_bl_signal_compatibility_id", "bl_present_flag",
                                         "el_present_flag", "rpu_present_flag")) == (8, 1, 1, 0, 1), record
    fixture.render("-i", str(source), "-map", "0:v:0", "-c", "copy", "-bsf:v", "hevc_mp4toannexb", str(injected))
    run("extract-rpu", "-i", injected, "-o", extracted)
    summary = run("info", "-i", extracted, "--summary")
    assert f"Frames: {RUNTIME * 24}" in summary and "Profile: 8" in summary, summary
    inspected = []
    for shot in metadata["shots"]:
        frame_number = shot["start"]
        report = run("info", "-i", extracted, "--frame", str(frame_number))
        parsed = json.loads(report[report.index("{"):])
        blocks = {key: value for block in parsed["vdr_dm_data"]["cmv29_metadata"]["ext_metadata_blocks"]
                  for key, value in block.items()}
        assert parsed["dovi_profile"] == 8 and blocks["Level1"]["max_pq"] == shot["metadata_blocks"][0]["Level1"]["max_pq"]
        assert blocks["Level2"] == shot["metadata_blocks"][1]["Level2"]
        inspected.append({"frame": frame_number, "level1": blocks["Level1"], "level2": blocks["Level2"]})
    # Compare only coded slices. The RPU and container framing can differ without changing the base layer.
    def slice_hash(path):
        return ffmpeg(path, "-map", "0:v:0", "-c", "copy", "-bsf:v", "hevc_mp4toannexb,filter_units=pass_types=0-31",
                      "-f", "streamhash").decode().strip()

    base_hash = slice_hash(control)
    assert base_hash and slice_hash(source) == base_hash
    assert [packet["data_hash"] for packet in audio_packets(control)] == [packet["data_hash"] for packet in audio_packets(source)]
    return source, {"record": record, "extracted_rpu": summary, "rpu_samples": inspected, "generator": metadata,
                    "matched_base_slices": base_hash, "matched_audio": True, "dovi_tool": run("--version").strip()}


def patch_values(path, width, height, bits, *, frame_index=0):
    pixel_format = "yuv420p10le" if bits == 10 else "yuv420p"
    choose = ("-vf", f"select=eq(n\\,{frame_index})", "-fps_mode", "passthrough") if frame_index else ()
    data = ffmpeg(path, "-map", "0:v:0", *choose, "-frames:v", "1", "-pix_fmt", pixel_format, "-f", "rawvideo")
    stride = 2 if bits == 10 else 1
    total = width * height
    assert len(data) == total * 3 * stride // 2

    def read(x, y, plane_offset, step):
        position = (plane_offset + (y // step) * (width // step) + x // step) * stride
        return int.from_bytes(data[position:position + stride], "little")

    rows = []
    for y in (height // 3, height * 2 // 3):
        rows.append([[read(x, y, 0, 1), read(x, y, total, 2), read(x, y, total * 5 // 4, 2)]
                     for x in (width * (2 * i + 1) // 16 for i in range(8))])
    return {"gray_ycbcr": rows[0], "color_ycbcr": rows[1]}


def patch_delta(actual, reference):
    return max(abs(a - b) for key in ("gray_ycbcr", "color_ycbcr")
               for row_a, row_b in zip(actual[key], reference[key], strict=True)
               for a, b in zip(row_a, row_b, strict=True))


def inspect(clip):
    video, audio = probe(clip, "-show_entries", STREAMS)["streams"]
    return {"video": video, "audio": audio,
            **patch_values(clip, video["width"], video["height"], 8)}


def discover(args, scratch, evidence, server, result, *, shot_patches=False):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=CadenceTrace) as browser:
        web_login(browser, server)
        browser.open_movie(item_id(server, args.title), args.title)
        browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        until("Missing initial offer", lambda: browser.js("true") and browser.offers)
        result["initial_offer"] = read_offers(browser)[-1]
        try:
            result["initial_frame"] = frame(browser, 0)
            until("Initial playback did not settle", lambda: (browser.time() or 0) > 1 and decoded_audio(browser) > 0)
            result["quality_menu"] = quality(browser, evidence, "8 Mbps")
            result["offer"] = read_offers(browser)[-1]
            result["checkpoint"] = sample(browser, evidence, clips, "quality", 0, save_parts=True,
                                          read_media=browser.fragment_body)
            result["dimensions"] = dimensions(browser)
            if shot_patches:
                # Quality changes resume the old playhead. Use the first two actual
                # responses for both titles so the frame indices refer to the same shots.
                receipt = list(browser.variants)[-1]
                init, parts = media_urls(browser.variants[receipt], browser.response_body(receipt))
                if browser.fragment_key(parts[0]) not in browser.fragment_bodies:
                    seek(browser, 0)
                (clips / "first-shots.mp4").write_bytes(
                    browser.fragment_body(init) + b"".join(browser.fragment_body(part) for part in parts[:2]))
            browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=460)
            result["stop"] = stop(browser)
        finally:
            result.update(constraints=browser.constraints, requests=browser.media_requests, reports=browser.reports)
    result["media"] = inspect(clips / "quality.mp4")
    if shot_patches:
        assert result["dimensions"] == [1920, 1080], result["dimensions"]
        result["shot_patches"] = {i: patch_values(clips / "first-shots.mp4", 1920, 1080, 8, frame_index=i)
                                  for i in (0, 48, 96)}


def compare_web_fallback(args, scratch, evidence, server, result):
    for key, title in (("dolby_vision", DOVI_TITLE), ("hdr10_control", DOVI_CONTROL)):
        item = item_id(server, title)
        server.call(f"/UserItems/{item}/UserData", {"PlaybackPositionTicks": 0, "Played": False, "PlayCount": 0})
        discover(SimpleNamespace(browser=args.browser, title=title), scratch / key, evidence / key, server,
                 result.setdefault(key, {}), shot_patches=True)
    measured = result["dolby_vision"]["shot_patches"]
    control = result["hdr10_control"]["shot_patches"]
    result["max_patch_delta_8bit"] = error = max(
        abs(dv_value - hdr_value)
        for index, patches in measured.items() for key, row in patches.items()
        for dv_patch, hdr_patch in zip(row, control[index][key], strict=True)
        for dv_value, hdr_value in zip(dv_patch, hdr_patch, strict=True)
    )
    assert error <= 2, result["max_patch_delta_8bit"]


def measure_hdr(clips, name, audio, *, rust, reference, max_patch_error=4, audio_codec="aac"):
    result = measure_media(clips, name, audio, rust=rust, audio_codec=audio_codec)
    clip = clips / f"{name}.mp4"
    patches = patch_values(clip, 1920, 1080, 8)
    error = patch_delta(patches, reference)
    assert error <= max_patch_error, (name, patches, error)
    gray = [row[0] for row in patches["gray_ycbcr"]]
    assert all(b - a >= 8 for a, b in zip(gray, gray[1:])), gray
    side_data = probe(clip, "-select_streams", "v", "-read_intervals", "%+#1", "-show_frames",
                      "-show_entries", "frame=side_data_list:frame_side_data")["frames"][0]
    kinds = [item["side_data_type"] for item in side_data.get("side_data_list", ())]
    assert not {"Mastering display metadata", "Content light level metadata", "Dolby Vision RPU Data",
                "Dolby Vision Metadata"}.intersection(kinds), kinds
    return result | patches | {"max_pinned_patch_error_8bit": error, "picture_side_data": kinds}


def run_web(args, audio, scratch, evidence, server, result, **options):
    measure = partial(measure_hdr, reference=args.patches)
    visit(args, audio, scratch, evidence, server, result, title=args.title, measure=measure, **options)
    assert result["offer"]["audio_index"] == 1 and result["offer"]["url_options"]["AudioStreamIndex"] == "1"


def direct_hdr_bytes(server, source, kind, *, make_profile=None):
    item = item_id(server, source.stem)
    offered, = negotiate(server, item, DeviceProfile=(make_profile or profile)(kind))["MediaSources"]
    assert offered["SupportsDirectPlay"] and offered["MediaStreams"][0]["VideoRangeType"] == kind, offered
    url = f"{server.origin}/Videos/{item}/stream{source.suffix}?Static=true&MediaSourceId={item}"
    with source.open("rb") as original:
        assert read(url, Range="bytes=0-127", Authorization=server.auth) == original.read(128)


def profile(range_type, *, container="mkv", video="hevc,av1", audio="aac"):
    return {"DirectPlayProfiles": [{"Type": "Video", "Container": container, "VideoCodec": video, "AudioCodec": audio}],
            "CodecProfiles": [{"Type": "Video", "Codec": video, "Conditions": [
                {"Condition": "Equals", "Property": "VideoRangeType", "Value": range_type, "IsRequired": True}]}],
            "TranscodingProfiles": [{**HLS, "VideoCodec": "h264", "AudioCodec": audio}]}


def dovi_profile_offers(server):
    item = item_id(server, DOVI_TITLE)
    result = {}
    for kind in (DOVI_KIND, "HDR10", "SDR"):
        response = negotiate(server, item, DeviceProfile=profile(kind), MaxStreamingBitrate=8_000_000)
        offered, = response["MediaSources"]
        result[kind] = {"direct_play": offered["SupportsDirectPlay"], "transcoding": offered["SupportsTranscoding"],
                        "video_range": offered["MediaStreams"][0]["VideoRangeType"]}
    return result


def check_http(server, source, data, port, jobs, hold, debug, kind, *, make_profile=profile):
    item = item_id(server, source.stem)
    count = len(job_log(jobs))
    direct_hdr_bytes(server, source, kind, make_profile=make_profile)
    assert len(job_log(jobs)) == count
    response = negotiate(server, item, DeviceProfile=make_profile("SDR"), MaxStreamingBitrate=8_000_000)
    offered, = response["MediaSources"]
    assert not offered["SupportsDirectPlay"] and offered["SupportsTranscoding"], offered
    master = urljoin(server.origin, offered["TranscodingUrl"])
    manifest = urljoin(master, read(master).decode().splitlines()[-1])
    _, fragments = media_urls(manifest, read(manifest).decode())

    def encoding(pid):
        log = debug / f"{pid}.log"
        return log.is_file() and re.search(r"Issuing encode for pic|frame=\s*[1-9]\d*", log.read_text(errors="replace"))

    cancel_held_worker(server, port, data, response["PlaySessionId"], fragments[len(fragments) // 2], jobs, hold,
                       running=encoding)
    expect_status(404, read, manifest)
    return {"hdr_direct_play_bytes": 128, "direct_play_encoding_jobs": 0,
            "sdr_only_profile_routes_to_tonemap": True, "cancelled_worker": job_log(jobs)[-1]}


def hardware_stages(debug, job, *, input_size):
    lines = vaapi_trace(debug, job, input_size=input_size)
    log = (debug / f"{job['pid']}.log").read_text(errors="replace").splitlines()
    return lines + [next(line for line in log if marker in line)
                    for marker in ("Filter 'Parsed_hwdownload", "Filter 'Parsed_tonemapx", "Surface format is nv12")]


def check_filter_unavailable(args, source, scratch, evidence):
    capabilities = subprocess.check_output([args.ffmpeg, "-hide_banner", "-filters"], text=True)
    assert not any(line.split()[1:2] == ["tonemapx"] for line in capabilities.splitlines()), args.ffmpeg
    scratch.mkdir()
    binary, port, data = args.server.resolve(), listen_port(), scratch / "db"
    create_accounts(binary, data)
    env, jobs, _ = ffmpeg_wrapper(scratch, encoder_option="-c:v", ffmpeg_path=args.ffmpeg)
    with rust_server(binary, port, data, source.parent.parent, None, evidence, env=env) as server:
        server.sign_in()
        direct_hdr_bytes(server, source, args.kind)
        result = negotiate(server, item_id(server, source.stem), DeviceProfile=profile("SDR"), MaxStreamingBitrate=8_000_000)
        assert result["ErrorCode"] == "NoCompatibleStream" and not job_log(jobs), result
    print(f"Rust HTTP: {args.kind} Direct Play bytes intact and SDR conversion unavailable without tonemapx", flush=True)
    return {"hdr_direct_play_bytes": 128, "sdr_transcode_error": result["ErrorCode"], "encoding_jobs": 0}


def replay_rust(args, audio, source, scratch, web, evidence, result, *, device=None, play=run_web, filter_tail=None,
                make_profile=profile):
    scratch.mkdir()
    evidence.mkdir()
    binary, port, data = args.server.resolve(), listen_port(), scratch / "db"
    create_accounts(binary, data)
    debug = scratch / "ffmpeg-debug"
    env, jobs, hold = ffmpeg_wrapper(scratch, encoder_option="-c:v", debug_logs=debug, ffmpeg_path=args.ffmpeg)
    serve_args = ("--vaapi-device", device) if device else ()

    def start():
        return rust_server(binary, port, data, source.parent.parent, web, evidence, env=env, serve_args=serve_args)

    with start() as server:
        server.sign_in()
        auth = server.auth
        play(args, audio, scratch / "first", evidence / "seek", server, result.setdefault("seek", {}), rust=True)
        until("Web stop left tone-mapping scratch", lambda: scratch_empty(data))
    assert not list(data.glob("remux-*"))
    result["initial_jobs"] = initial = job_log(jobs)
    with start() as server:
        server.auth = auth
        saved = result["seek"]["stopped_ticks"]
        assert resume_position(server, item_id(server, args.title)) == saved
        play(args, audio, scratch / "resumed", evidence / "resume", server,
             result.setdefault("resume", {}), rust=True, saved=saved)
        until("Web resume stop left tone-mapping scratch", lambda: scratch_empty(data))
        result["resumed_jobs"] = resumed = job_log(jobs)[len(initial):]
        tail = f",scale=1920:1080,{MAPPER}:range=tv:format=yuv420p"
        if device:
            tail = (",scale_vaapi=w=1920:h=1080:format=p010le,hwdownload,format=p010le,format=yuv420p10le,"
                    f"{MAPPER}:range=tv:format=nv12,hwupload")
        if filter_tail:
            tail = filter_tail

        if args.kind == "HDR10" and filter_tail is None:
            picture, = probe(source, "-select_streams", "v:0", "-show_entries",
                             "stream=codec_name,width,height")["streams"]
            if picture == {"codec_name": "hevc", "width": 3840, "height": 2160}:
                auto_tail = (tail.replace("w=1920:h=1080", "w=3840:h=2160") if device
                             else tail.removeprefix(",scale=1920:1080"))

                def quality_jobs(entries, phase):
                    first = next(i for i, job in enumerate(entries) if job["trim"].endswith(tail))
                    # Web starts at Auto before the normal Quality menu switches to 8 Mbps.
                    for job in entries[:first]:
                        assert job["trim"].endswith(auto_tail) and job["level"] == "51", job
                    result[f"{phase}_auto_4k_workers"] = first
                    return entries[first:]

                initial = quality_jobs(initial, "initial")
                resumed = quality_jobs(resumed, "resumed")

        assert all(job["trim"].endswith(tail) and job["hwaccel"] == ("vaapi" if device else None)
                   for job in initial + resumed), initial + resumed

        def trims(entries):
            return [entry | {"trim": entry["trim"].removesuffix(tail) + ",scale=1920:1080"} for entry in entries]

        verify_work(trims(initial), trims(resumed), result["seek"], result["resume"], scale="1920:1080",
                    video="h264_vaapi" if device else "libx264")
        result["http"] = check_http(server, source, data, port, jobs, hold, debug, args.kind, make_profile=make_profile)
        if device:
            picture, = probe(source, "-select_streams", "v:0", "-show_entries", "stream=width,height")["streams"]
            input_size = picture["width"], picture["height"]
            result["hardware_stages"] = {name: hardware_stages(debug, job, input_size=input_size) for name, job in (
                ("initial", initial[0]), ("resume", resumed[0]), ("cancelled", result["http"]["cancelled_worker"]))}
    assert not list(data.glob("remux-*"))
    print(f"Stock Web → Rust {args.kind} {'Radeon + CPU tone map' if device else 'software'} seek, restart resume and cleanup passed",
          flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--ffmpeg", type=Path, default=Path(shutil.which("ffmpeg") or "ffmpeg"),
                        help="FFmpeg with tonemapx for Rust's workers")
    parser.add_argument("--vaapi-device", type=Path)
    parser.add_argument("--vaapi-only", action="store_true", help="Skip the Rust software replay")
    parser.add_argument("--hlg", action="store_true", help="Use the BT.2100 HLG fixture")
    parser.add_argument("--dovi-tool", type=Path, help="Use dovi_tool to generate the synthetic Profile 8.1 fixture")
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    pairing.add_argument("--settings-only", action="store_true")
    pairing.add_argument("--http-without-tonemapx", action="store_true", help="Use FFmpeg lacking tonemapx")
    args = parser.parse_args()
    if args.vaapi_only and (not args.vaapi_device or args.reference_only or args.settings_only or args.http_without_tonemapx):
        parser.error("--vaapi-only requires --vaapi-device and a Rust Web replay")
    if args.dovi_tool and (args.hlg or args.settings_only):
        parser.error("--dovi-tool selects Profile 8.1 and its matched HDR10 control")
    args.ffmpeg = args.ffmpeg.resolve()
    args.quality = "8 Mbps"
    args.kind = "HLG" if args.hlg else "HDR10"
    args.title = "Afterglow" if args.hlg else TITLE
    if args.dovi_tool:
        args.kind, args.title = DOVI_KIND, DOVI_TITLE
    args.transfer = "arib-std-b67" if args.hlg else "smpte2084"
    args.patches = HLG_REFERENCE if args.hlg else REFERENCE
    name_prefix = "dovi81" if args.dovi_tool else args.kind.lower()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix=f"{name_prefix}-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix=f"{name_prefix}-scratch-", dir=WORK) as name:
            scratch = Path(name)
            media = scratch / "media"
            if args.dovi_tool:
                source, result["dovi"] = make_dovi_assets(scratch, media, args.dovi_tool.resolve())
            else:
                source = make_assets(scratch, media, args)
            result["source"] = {"streams": probe(source, "-show_entries", STREAMS)["streams"],
                                **patch_values(source, 3840, 2160, 10),
                                **({"gray_hlg_code_fractions": HLG_STEPS, "rgb_hlg_code_fractions": HLG_COLORS} if args.hlg
                                   else {"gray_nits": STEPS}),
                                "metadata": probe(source, "-select_streams", "v", "-read_intervals", "%+#1", "-show_frames",
                                                  "-show_entries", "frame=side_data_list:frame_side_data")["frames"]}
            with source.open("rb") as video:
                result["source"]["sha256"] = file_digest(video, "sha256").hexdigest()
            stream = result["source"]["streams"][0]
            assert [stream[key] for key in ("codec_name", "profile", "width", "height", "pix_fmt", "avg_frame_rate",
                                            "color_primaries", "color_transfer", "color_space", "color_range")] == [
                "hevc", "Main 10", 3840, 2160, "yuv420p10le", "24/1", "bt2020", args.transfer, "bt2020nc", "tv"], stream
            side_data = {data["side_data_type"]: data for data in result["source"]["metadata"][0].get("side_data_list", [])}
            if args.hlg:
                assert not {"Mastering display metadata", "Content light level metadata"}.intersection(side_data)
                expected = [round(64 + 876 * step) for step in HLG_STEPS]
                assert all(abs(pixel[0] - want) <= 2 for pixel, want in zip(result["source"]["gray_ycbcr"], expected))
            else:
                mastering = side_data["Mastering display metadata"]
                light = side_data["Content light level metadata"]
                assert (mastering["min_luminance"], mastering["max_luminance"], light["max_content"], light["max_average"]) == (
                    "50/10000", "10000000/10000", 1000, 300), (mastering, light)
            if args.http_without_tonemapx:
                result["http"] = check_filter_unavailable(args, source, scratch / "no-tonemapx", evidence)
                return
            audio = [packet["data_hash"] for packet in audio_packets(source)]
            container = f"jellyfin-rs-{name_prefix}-" + uuid.uuid4().hex[:8]
            with upstream(scratch, media, container=container) as (server, web):
                path = "/System/Configuration/encoding"
                config = server.call(path)
                result["encoding_defaults"] = {key: value for key, value in config.items()
                                               if "tonemap" in key.lower() or key == "HardwareAccelerationType"}
                if args.settings_only:
                    previous_logs = set()
                    for mode, enabled in (("off", False), ("on", True)):
                        options = config | {"EnableTonemapping": enabled, "EnableVppTonemapping": False}
                        server.call(path, options)
                        actual = server.call(path)
                        assert actual["EnableTonemapping"] == enabled and actual["HardwareAccelerationType"] == "none"
                        current = result[mode] = {}
                        try:
                            discover(args, scratch / mode, evidence / mode, server, current)
                        finally:
                            current["ffmpeg"] = [job for job in reference_jobs(container, args.title)
                                                 if job["log"] not in previous_logs]
                            previous_logs.update(job["log"] for job in current["ffmpeg"])
                        assert any(MAPPER in job["command"] for job in current["ffmpeg"]), current["ffmpeg"]
                        assert current["dimensions"] == [1920, 1080], current["dimensions"]
                    assert result["off"]["media"] == result["on"]["media"], "Setting changed decoded software output"
                elif not args.rust_only:
                    reference = result["upstream"] = {"seek": {}, "resume": {}}
                    try:
                        assert not config["EnableTonemapping"] and config["HardwareAccelerationType"] == "none"
                        run_web(args, audio, scratch / "upstream-first", evidence / "upstream/seek", server, reference["seek"])
                        fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
                        server.wait_until_ready()
                        saved = reference["seek"]["stopped_ticks"]
                        assert resume_position(server, item_id(server, args.title)) == saved
                        run_web(args, audio, scratch / "upstream-resumed", evidence / "upstream/resume", server,
                                reference["resume"], saved=saved)
                    finally:
                        reference["ffmpeg"] = reference_jobs(container, args.title)
                    if args.dovi_tool:
                        reference["profile_offers"] = dovi_profile_offers(server)
                        direct_hdr_bytes(server, source, DOVI_KIND)
                        compare_web_fallback(args, scratch / "matched-control", evidence / "upstream/control", server,
                                             reference.setdefault("matched_control", {}))
                        reference["matched_control"]["ffmpeg"] = {
                            title: reference_jobs(container, title) for title in (DOVI_TITLE, DOVI_CONTROL)}
                    print(f"Stock Web → pinned {args.kind} software seek and restart resume passed", flush=True)
            if not (args.reference_only or args.settings_only):
                if not args.vaapi_only:
                    replay_rust(args, audio, source, scratch / "software", web, evidence / "rust", result.setdefault("rust", {}))
                if args.vaapi_device:
                    if not args.vaapi_only:
                        (evidence / "software-complete.json").write_text(json.dumps(result, indent=2) + "\n")
                    replay_rust(args, audio, source, scratch / "vaapi", web, evidence / "vaapi",
                                result.setdefault("vaapi", {}), device=args.vaapi_device.resolve())
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
