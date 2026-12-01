# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay the AV1 Main10 PQ chart in stock Web and compare it with HEVC."""

import argparse
from fractions import Fraction
from functools import partial
from hashlib import file_digest
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
from types import SimpleNamespace
import uuid

from audio_conversion import probe
from dual_transcode import reference_jobs
from hdr10 import (
    MAPPER, PQ_TAGS, PQ_TEXTURE, PQ_VIDEO_FIELDS, REFERENCE, RUNTIME, TITLE as HEVC_TITLE,
    check_filter_unavailable, discover, make_assets, measure_hdr, patch_delta, patch_values, replay_rust,
)
from main10 import STREAMS, visit
from scaling import item_id
from smoke import ROOT, WORK, cleanup_on_signal, fixture, resume_position, upstream
from video_transcode import audio_packets

TITLE = "Photonic"
FRAME_HDR = ("Mastering display metadata", "Content light level metadata")


def make_sources(work, media, result):
    control = make_assets(work, media, SimpleNamespace(title=HEVC_TITLE, hlg=False, transfer="smpte2084"))
    folder = media / "Movies" / TITLE
    folder.mkdir()
    source = folder / f"{TITLE}.mkv"
    loop, elementary = work / "av1-pq-loop.mp4", work / "av1-pq-loop.obu"
    fixture.render("-threads", "4", "-i", str(work / "patch-loop.mp4"), "-filter_complex_threads", "2",
                   "-filter_complex", PQ_TEXTURE, "-c:v", "libsvtav1", "-preset", "9", "-g", "48", "-pix_fmt", "yuv420p10le",
                   "-b:v", "13000k", *PQ_TAGS, "-svtav1-params",
                   "lp=4:irefresh-type=2:mastering-display=G(0.17,0.797)B(0.131,0.046)R(0.708,0.292)"
                   "WP(0.3127,0.329)L(1000,0.005):content-light=1000,300", str(loop))
    fixture.render("-stream_loop", "-1", "-i", str(loop), "-i", str(control), "-t", str(RUNTIME),
                   "-map", "0:v:0", "-map", "1:a:0", "-c", "copy", str(source))
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><lockdata>true</lockdata></movie>")
    fixture.render("-i", str(loop), "-map", "0:v:0", "-c:v", "copy", "-f", "obu", str(elementary))
    first = probe(elementary, "-read_intervals", "%+#1", "-show_frames",
                  "-show_entries", "frame=side_data_list:frame_side_data:frame=pix_fmt,color_range,color_space,"
                  "color_primaries,color_transfer")["frames"][0]
    colors = ("pix_fmt", "color_range", "color_space", "color_primaries", "color_transfer")
    assert tuple(first[k] for k in colors) == ("yuv420p10le", "tv", "bt2020nc", "bt2020", "smpte2084"), first
    metadata = {row["side_data_type"]: row for row in first.get("side_data_list", ())}
    mastering, light = (metadata[key] for key in FRAME_HDR)
    assert abs(float(Fraction(mastering["min_luminance"])) - .005) < .0001, mastering
    assert abs(float(Fraction(mastering["max_luminance"])) - 1000) < .01, mastering
    assert (light["max_content"], light["max_average"]) == (1000, 300), light
    video, audio = probe(source, "-show_entries", STREAMS)["streams"]
    assert tuple(video[k] for k in PQ_VIDEO_FIELDS) == (
        "av1", "Main", 3840, 2160, "yuv420p10le", "24/1", "tv", "bt2020nc", "bt2020", "smpte2084"), video
    assert source.stat().st_size * 8 / RUNTIME > 8_000_000, source.stat()
    patches = {i: patch_values(loop, 3840, 2160, 10, frame_index=i) for i in (0, 48, 96)}
    control_patches = {i: patch_values(work / "patch-loop.mp4", 3840, 2160, 10, frame_index=i) for i in patches}
    source_delta = max(patch_delta(values, control_patches[i]) for i, values in patches.items())
    with source.open("rb") as file:
        digest = file_digest(file, "sha256").hexdigest()
    result.update(video=video, audio=audio, sha256=digest, bytes=source.stat().st_size, bitstream_frame=first,
                  av1_patches=patches, hevc_patches=control_patches, max_source_delta_10bit=source_delta)
    return source, control


def play(args, audio, work, evidence, server, result, **options):
    # AV1's extra texture shares the H.264 budget with the chart on seek.
    measure = partial(measure_hdr, reference=REFERENCE, max_patch_error=12)
    visit(args, audio, work, evidence, server, result, title=TITLE, measure=measure, **options)
    assert result["initial_offer"]["direct_play"] and result["initial_dimensions"] == [3840, 2160], result["initial_offer"]
    assert result["initial_range_response"]["status"] == 206
    assert any(report["path"] == "/Sessions/Playing" and report["PlayMethod"] == "DirectPlay"
               for report in result["reports"]), result["reports"]
    assert result["offer"]["audio_index"] == 1 and result["offer"]["url_options"]["AudioStreamIndex"] == "1"
    assert result["offer"]["url_options"]["TranscodeReasons"] == "ContainerBitrateExceedsLimit"
    for point in result["checkpoints"].values():
        patches = point["media"]
        errors = [abs(a - b) for key in ("gray_ycbcr", "color_ycbcr")
                  for row_a, row_b in zip(patches[key], REFERENCE[key], strict=True)
                  for a, b in zip(row_a, row_b, strict=True)]
        patches["mean_chart_error_8bit"] = sum(errors) / len(errors)
        assert patches["mean_chart_error_8bit"] <= 3, (patches["mean_chart_error_8bit"], patches)


def replay_reference(args, audio, work, evidence, server, container, result):
    try:
        first = result.setdefault("seek", {})
        play(args, audio, work / "first", evidence / "seek", server, first)
        saved = first["stopped_ticks"]
        fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
        server.wait_until_ready()
        assert saved > 0 and resume_position(server, item_id(server, TITLE)) == saved
        play(args, audio, work / "restarted", evidence / "resume", server, result.setdefault("resume", {}), saved=saved)
        discover(SimpleNamespace(browser=args.browser, title=HEVC_TITLE), work / "control", evidence / "control",
                 server, result.setdefault("hevc_control", {}))
        assert result["hevc_control"]["dimensions"] == [1920, 1080], result["hevc_control"]["dimensions"]
        delta = patch_delta(first["checkpoints"]["first-frame"]["media"], result["hevc_control"]["media"])
        result["max_av1_hevc_delta_8bit"] = delta
        assert delta <= 6, result["max_av1_hevc_delta_8bit"]
    finally:
        result["ffmpeg"] = reference_jobs(container, TITLE)
        result["hevc_ffmpeg"] = reference_jobs(container, HEVC_TITLE)
    assert result["ffmpeg"] and all(MAPPER in job["command"] for job in result["ffmpeg"]), result["ffmpeg"]
    print("Pinned AV1 PQ Auto and 8 Mbps Web replay plus matched HEVC control passed", flush=True)


def verify_decoder(result, *, device=False):
    jobs = result["initial_jobs"] + result["resumed_jobs"] + [result["http"]["cancelled_worker"]]
    accepted = {"av1"} if device else {"libdav1d", "libaom-av1"}
    assert all(job["decoder"] in accepted for job in jobs), jobs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--ffmpeg", type=Path, default=Path(shutil.which("ffmpeg") or "ffmpeg"))
    parser.add_argument("--vaapi-device", type=Path)
    pair = parser.add_mutually_exclusive_group()
    pair.add_argument("--reference-only", action="store_true")
    pair.add_argument("--rust-only", action="store_true")
    pair.add_argument("--http-without-tonemapx", action="store_true")
    args = parser.parse_args()
    args.ffmpeg = args.ffmpeg.resolve()
    args.title, args.quality, args.kind = TITLE, "8 Mbps", "HDR10"
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="av1-pq-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="av1-pq-scratch-", dir=WORK) as directory:
            work = Path(directory)
            media = work / "media"
            source, control = make_sources(work, media, result.setdefault("source", {}))
            audio = [packet["data_hash"] for packet in audio_packets(source)]
            assert audio == [packet["data_hash"] for packet in audio_packets(control)]
            result["source"]["matched_aac"] = True
            if args.http_without_tonemapx:
                result["http"] = check_filter_unavailable(args, source, work / "http", evidence)
                return
            container = "jellyfin-rs-av1-pq-" + uuid.uuid4().hex[:8]
            with upstream(work, media, container=container) as (server, web):
                if not args.rust_only:
                    replay_reference(args, audio, work, evidence / "pinned", server, container,
                                     result.setdefault("pinned", {}))
            if not args.reference_only:
                replay_rust(args, audio, source, work / "software", web, evidence / "software",
                            result.setdefault("software", {}), play=play)
                verify_decoder(result["software"])
                if args.vaapi_device:
                    replay_rust(args, audio, source, work / "vaapi", web, evidence / "vaapi",
                                result.setdefault("vaapi", {}), device=args.vaapi_device.resolve(), play=play)
                    verify_decoder(result["vaapi"], device=True)
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
