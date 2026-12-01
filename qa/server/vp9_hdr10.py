# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Compare stock Web VP9 Profile 2 HDR10/Opus playback and SDR HLS."""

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

from audio_conversion import opus_pre_skip, probe
from dual_transcode import reference_jobs
from hdr10 import (
    MAPPER, MASTER, PQ_TAGS, PQ_TEXTURE, PQ_VIDEO_FIELDS, REFERENCE, RUNTIME, TITLE as HEVC_TITLE,
    discover, make_assets, measure_hdr, patch_delta, patch_values, profile, replay_rust,
)
from main10 import STREAMS, visit
from scaling import item_id
from smoke import ROOT, WORK, cleanup_on_signal, fixture, resume_position, upstream
from video_transcode import audio_packets

TITLE = "Halation"
WEBM_PROFILE = partial(profile, container="webm", video="vp9", audio="opus")


def make_source(work, media, result):
    make_assets(work, media, SimpleNamespace(title=HEVC_TITLE, hlg=False, transfer="smpte2084"))
    folder = media / "Movies" / TITLE
    folder.mkdir()
    source = folder / f"{TITLE}.webm"
    loop, ivf = work / "vp9-pq-loop.mp4", work / "vp9-pq.ivf"
    fixture.render("-threads", "4", "-i", str(work / "patch-loop.mp4"), "-filter_complex_threads", "2",
                   "-filter_complex", PQ_TEXTURE, "-c:v", "libvpx-vp9", "-profile:v", "2", "-pix_fmt", "yuv420p10le",
                   "-deadline", "realtime", "-cpu-used", "7", "-row-mt", "1", "-threads:v", "8",
                   "-lag-in-frames", "0", "-auto-alt-ref", "0", "-g", "48", "-b:v", "14M", "-minrate", "14M",
                   "-maxrate", "14M", "-bufsize", "28M", *PQ_TAGS, str(loop))
    fixture.render("-stream_loop", "-1", "-mastering_display", MASTER, "-content_light", "1000,300", "-i", str(loop),
                   "-f", "lavfi", "-i", r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000",
                   "-t", str(RUNTIME), "-map", "0:v", "-map", "1:a", "-c:v", "copy", *PQ_TAGS,
                   "-c:a", "libopus", "-b:a", "128k", "-vbr", "off", "-frame_duration", "20", "-ac", "2", str(source))
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><lockdata>true</lockdata></movie>")
    fixture.render("-i", str(source), "-map", "0:v:0", "-t", "2", "-c:v", "copy", "-f", "ivf", str(ivf))

    stream_fields = "stream_side_data"
    video, = probe(source, "-select_streams", "v:0", "-show_entries", f"{STREAMS}:{stream_fields}")["streams"]
    bare, = probe(ivf, "-show_entries", f"{STREAMS}:{stream_fields}")["streams"]
    assert tuple(video[k] for k in PQ_VIDEO_FIELDS) == (
        "vp9", "Profile 2", 3840, 2160, "yuv420p10le", "24/1", "tv", "bt2020nc", "bt2020", "smpte2084"), video
    assert tuple(bare[k] for k in ("codec_name", "profile", "pix_fmt", "color_range", "color_space")) == (
        "vp9", "Profile 2", "yuv420p10le", "tv", "bt2020nc"), bare
    assert bare.get("color_transfer") in (None, "unknown") and not bare.get("side_data_list"), bare
    metadata = {entry["side_data_type"]: entry for entry in video.get("side_data_list", ())}
    mastering, light = (metadata[k] for k in ("Mastering display metadata", "Content light level metadata"))
    assert abs(float(Fraction(mastering["min_luminance"])) - .005) < .0001, mastering
    assert float(Fraction(mastering["max_luminance"])) == 1000, mastering
    assert (light["max_content"], light["max_average"]) == (1000, 300), light

    audio, = probe(source, "-select_streams", "a:0", "-show_entries", STREAMS)["streams"]
    assert (audio["codec_name"], audio["sample_rate"], audio["channels"]) == ("opus", "48000", 2), audio
    pre_skip = opus_pre_skip(source)
    assert pre_skip == 312, pre_skip
    assert source.stat().st_size * 8 / RUNTIME > 8_000_000, source.stat()
    patches = {i: patch_values(loop, 3840, 2160, 10, frame_index=i) for i in (0, 48, 96)}
    hevc = {i: patch_values(work / "patch-loop.mp4", 3840, 2160, 10, frame_index=i) for i in patches}
    delta = max(patch_delta(values, hevc[i]) for i, values in patches.items())
    with source.open("rb") as file:
        digest = file_digest(file, "sha256").hexdigest()
    result.update(video=video, ivf_video=bare, audio=audio, opus_pre_skip=pre_skip,
                  sha256=digest, bytes=source.stat().st_size, vp9_patches=patches, hevc_patches=hevc,
                  max_source_delta_10bit=delta)
    return source


def play(args, audio, work, evidence, server, result, **options):
    measure = partial(measure_hdr, reference=REFERENCE, max_patch_error=12, audio_codec="opus")
    visit(args, audio, work, evidence, server, result, title=TITLE, measure=measure, audio_codec="opus", **options)
    assert result["initial_offer"]["direct_play"] and result["initial_dimensions"] == [3840, 2160], result["initial_offer"]
    initial = result["initial_range_response"]
    assert initial["status"] == 206 and "/stream.webm" in initial["path"], initial
    assert any(report["path"] == "/Sessions/Playing" and report["PlayMethod"] == "DirectPlay"
               for report in result["reports"]), result["reports"]
    assert result["offer"]["audio_index"] == 1 and result["offer"]["url_options"]["AudioStreamIndex"] == "1"
    assert result["offer"]["url_options"]["TranscodeReasons"] == "ContainerBitrateExceedsLimit", result["offer"]
    for checkpoint in result["checkpoints"].values():
        samples = checkpoint["media"]
        assert samples["opus_pre_skip"] == 312 and max(map(abs, samples["tone_minus_flash_ms"])) <= 15, samples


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
        assert result["hevc_control"]["dimensions"] == [1920, 1080]
        delta = patch_delta(first["checkpoints"]["first-frame"]["media"], result["hevc_control"]["media"])
        result["max_vp9_hevc_delta_8bit"] = delta
        assert delta <= 12, delta
    finally:
        result["ffmpeg"] = reference_jobs(container, TITLE, extension="webm")
    assert result["ffmpeg"] and all(MAPPER in job["command"] and
                                    "Stream #0:1 -> #0:1 (copy)" in job["mapping"] for job in result["ffmpeg"])
    print("Pinned Web VP9 HDR Auto, 8 Mbps, deep seeks, restart resume and HEVC control passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--ffmpeg", type=Path, default=Path(shutil.which("ffmpeg") or "ffmpeg"))
    parser.add_argument("--vaapi-device", type=Path)
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    args.ffmpeg = args.ffmpeg.resolve()
    args.title, args.quality, args.kind = TITLE, "8 Mbps", "HDR10"
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="vp9-pq-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="vp9-pq-scratch-", dir=WORK) as directory:
            work = Path(directory)
            media = work / "media"
            source = make_source(work, media, result.setdefault("source", {}))
            audio = [packet["data_hash"] for packet in audio_packets(source)]
            container = "jellyfin-rs-vp9-pq-" + uuid.uuid4().hex[:8]
            with upstream(work, media, container=container) as (server, web):
                if not args.rust_only:
                    replay_reference(args, audio, work, evidence / "pinned", server, container,
                                     result.setdefault("pinned", {}))
            if not args.reference_only:
                backends = [("software", None)]
                if args.vaapi_device:
                    backends.append(("vaapi", args.vaapi_device.resolve()))
                for name, device in backends:
                    run = result.setdefault(name, {})
                    replay_rust(args, audio, source, work / name, web, evidence / name, run, device=device,
                                play=play, make_profile=WEBM_PROFILE)
                    jobs = run["initial_jobs"] + run["resumed_jobs"] + [run["http"]["cancelled_worker"]]
                    assert all(job["decoder"] == "vp9" and job["audio"] == "copy" for job in jobs), jobs
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
