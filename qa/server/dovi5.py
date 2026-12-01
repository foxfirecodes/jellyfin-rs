# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay a genuine Dolby Vision Profile 5 chart through stock Web and SDR HLS."""

import argparse
from hashlib import file_digest
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import uuid

from audio_conversion import ffmpeg, probe
from dual_transcode import reference_jobs
from hdr10 import MAPPER, check_filter_unavailable, direct_hdr_bytes, replay_rust
from main10 import measure_media, visit
from scaling import item_id
from smoke import ROOT, WORK, cleanup_on_signal, fixture, resume_position, upstream
from video_transcode import audio_packets

TITLE = "Huewheel"
RUNTIME = 306
CHART_SHA256 = "c769fb66838b74eb5d7035143121bf25b7baaa9299008881c5e7f45737884f9d"
PATCHES = [(x, y) for y in (360, 480, 600, 720) for x in range(540, 1381, 120)]
SOFTWARE_MAPPER = f"{MAPPER}:range=tv:format=yuv420p"


def chart_patches(path):
    pixels = ffmpeg(path, "-map", "0:v:0", "-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo")
    assert len(pixels) == 1920 * 1080 * 3, (path, len(pixels))
    return [list(pixels[(y * 1920 + x) * 3:(y * 1920 + x) * 3 + 3]) for x, y in PATCHES]


def verify_chart(patches):
    grays = patches[:8]
    assert all(max(rgb) - min(rgb) <= 6 for rgb in grays), grays
    assert all(right[1] - left[1] >= 5 for left, right in zip(grays, grays[1:])), grays
    for index, channel in ((8, 0), (12, 1), (16, 2)):
        rgb = patches[index]
        assert rgb[channel] - max(value for i, value in enumerate(rgb) if i != channel) >= 100, rgb


def inspect_profile(args, work, media):
    stream, = probe(media, "-select_streams", "v:0", "-show_entries",
                    "stream=codec_name,profile,width,height,pix_fmt,color_range,color_space,color_transfer,avg_frame_rate:stream_side_data")["streams"]
    assert (stream["codec_name"], stream["profile"], stream["pix_fmt"], stream["width"], stream["height"],
            stream["avg_frame_rate"]) == ("hevc", "Main 10", "yuv420p10le", 1920, 1080, "24/1"), stream
    record, = [row for row in stream["side_data_list"] if row["side_data_type"] == "DOVI configuration record"]
    assert tuple(record[key] for key in ("dv_profile", "dv_bl_signal_compatibility_id", "bl_present_flag",
                                         "el_present_flag", "rpu_present_flag")) == (5, 0, 1, 0, 1), record
    details = probe(media, "-select_streams", "v:0", "-read_intervals", "%+#1", "-show_frames",
                    "-show_entries", "frame=side_data_list:frame_side_data")["frames"][0]["side_data_list"]
    metadata, = [row for row in details if row["side_data_type"] == "Dolby Vision Metadata"]
    names = [row["side_data_type"] for row in details]
    assert "Dolby Vision RPU Data" in names and "Mastering display metadata" not in names, names
    annexb, rpu = work / f"{media.stem}.hevc", work / f"{media.stem}.rpu"
    fixture.render("-i", str(media), "-map", "0:v:0", "-c:v", "copy", "-bsf:v", "hevc_mp4toannexb", str(annexb))
    subprocess.run([args.dovi_tool, "extract-rpu", "-i", annexb, "-o", rpu],
                   cwd=work, stdout=subprocess.DEVNULL, check=True)
    summary = subprocess.check_output([args.dovi_tool, "info", "-i", rpu, "--summary"], cwd=work, text=True)
    assert "Profile: 5" in summary, summary
    with media.open("rb") as handle:
        digest = file_digest(handle, "sha256").hexdigest()
    return {"stream": stream, "decoded_rpu": metadata, "rpu_summary": summary, "sha256": digest}


def make_source(args, work, media, result):
    result["media_kit"] = inspect_profile(args, work, args.chart)
    assert result["media_kit"]["sha256"] == CHART_SHA256, result["media_kit"]["sha256"]
    fixture.make_assets(media)
    folder = media / "Movies" / TITLE
    folder.mkdir()
    source, marked = folder / f"{TITLE}.mkv", work / "marked.mp4"
    # Copy a white tile from the original IPTPQc2 chart to add a sync flash.
    # libx265 preserves the decoded RPU while encoding the original plane values.
    marker = ("[0:v]split[picture][tile];[tile]crop=96:80:1344:326[flash];"
              "[picture][flash]overlay=0:0:format=yuv420p10:enable='lt(mod(t,2),0.5)'[marked]")
    fixture.render("-threads", "2", "-i", str(args.chart), "-filter_complex_threads", "2", "-filter_complex", marker,
                   "-map", "[marked]", "-c:v", "libx265", "-profile:v", "main10", "-dolbyvision", "1", "-preset",
                   "ultrafast", "-crf", "15", "-pix_fmt", "yuv420p10le", "-x265-params",
                   "pools=2:frame-threads=2:bframes=0:keyint=48:min-keyint=48:scenecut=0:open-gop=0:"
                   "vbv-maxrate=20000:vbv-bufsize=20000:log-level=error", "-strict", "unofficial", "-tag:v", "hev1", str(marked))
    fixture.render("-stream_loop", "-1", "-i", str(marked), "-f", "lavfi", "-i",
                   r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000",
                   "-t", str(RUNTIME), "-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy",
                   "-c:a", "aac", "-ac", "2", "-b:a", "192k", str(source))
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><lockdata>true</lockdata></movie>")
    result["playback_fixture"] = inspect_profile(args, work, source)
    assert result["playback_fixture"]["stream"]["color_space"] == "ipt-c2"
    assert f"Frames: {RUNTIME * 24}" in result["playback_fixture"]["rpu_summary"]
    return source


def measure_dovi5(clips, name, audio, *, rust):
    clip = clips / f"{name}.mp4"
    result = measure_media(clips, name, audio, rust=rust, color_range="tv" if rust else "pc")
    patches = chart_patches(clip)
    verify_chart(patches)
    frame, = probe(clip, "-select_streams", "v:0", "-read_intervals", "%+#1", "-show_frames",
                   "-show_entries", "frame=side_data_list:frame_side_data")["frames"]
    kinds = [row["side_data_type"] for row in frame.get("side_data_list", [])]
    assert not any("Dolby Vision" in kind for kind in kinds), kinds
    return result | {"chart_rgb_patches": patches, "picture_side_data": kinds}


def play(args, audio, work, evidence, server, result, **options):
    visit(args, audio, work, evidence, server, result, title=TITLE, measure=measure_dovi5, **options)
    assert result["initial_dimensions"] == [1920, 1080] and result["offer"]["audio_index"] == 1
    assert not result["initial_offer"]["direct_play"], result["initial_offer"]


def replay_reference(args, audio, source, work, evidence, server, container, result):
    config = server.call("/System/Configuration/encoding")
    result["settings"] = {key: config[key] for key in ("HardwareAccelerationType", "EnableTonemapping")}
    try:
        play(args, audio, work / "first", evidence / "seek", server, result.setdefault("seek", {}))
        saved = result["seek"]["stopped_ticks"]
        fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
        server.wait_until_ready()
        assert saved > 0 and resume_position(server, item_id(server, TITLE)) == saved
        play(args, audio, work / "restarted", evidence / "resume", server, result.setdefault("resume", {}), saved=saved)
        direct_hdr_bytes(server, source, "DOVI")
    finally:
        result["ffmpeg"] = reference_jobs(container, TITLE)
    assert result["ffmpeg"] and all(MAPPER in job["command"] for job in result["ffmpeg"]), result["ffmpeg"]
    print("Pinned Profile 5 stock Web playback, color, seeks and restart resume passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--chart", type=Path, required=True, help="Dolby's 1080p24 OSS Media Kit Profile 5 test chart")
    parser.add_argument("--dovi-tool", type=Path, required=True)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--ffmpeg", type=Path, default=Path(shutil.which("ffmpeg") or "ffmpeg"))
    parser.add_argument("--vaapi-device", type=Path)
    pair = parser.add_mutually_exclusive_group()
    pair.add_argument("--reference-only", action="store_true")
    pair.add_argument("--rust-only", action="store_true")
    pair.add_argument("--http-without-tonemapx", action="store_true")
    args = parser.parse_args()
    args.chart = args.chart.resolve()
    args.dovi_tool = args.dovi_tool.resolve()
    args.ffmpeg = args.ffmpeg.resolve()
    args.title, args.quality, args.kind = TITLE, None, "DOVI"
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="dovi5-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="dovi5-scratch-", dir=WORK) as directory:
            work = Path(directory)
            media = work / "media"
            source = make_source(args, work, media, result.setdefault("source", {}))
            if args.http_without_tonemapx:
                result["http"] = check_filter_unavailable(args, source, work / "http", evidence)
                return
            audio = [packet["data_hash"] for packet in audio_packets(source)]
            container = "jellyfin-rs-dovi5-" + uuid.uuid4().hex[:8]
            with upstream(work, media, container=container) as (server, web):
                if not args.rust_only:
                    replay_reference(args, audio, source, work, evidence / "pinned", server, container,
                                     result.setdefault("pinned", {}))
            if not args.reference_only:
                replay_rust(args, audio, source, work / "software", web, evidence / "software",
                            result.setdefault("software", {}), play=play, filter_tail=f",{SOFTWARE_MAPPER}:apply_dovi=1")
                if args.vaapi_device:
                    mapper = (",hwdownload,format=p010le,setparams=colorspace=unknown,format=yuv420p10le,"
                              f"{SOFTWARE_MAPPER}:apply_dovi=1,format=nv12,hwupload")
                    replay_rust(args, audio, source, work / "vaapi", web, evidence / "vaapi", result.setdefault("vaapi", {}),
                                device=args.vaapi_device.resolve(), play=play, filter_tail=mapper)
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
