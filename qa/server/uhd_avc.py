# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Exercise the HEVC HDR10-to-SDR AVC size and level tiers over HTTP."""

import argparse
from pathlib import Path
import re
import tempfile
from types import SimpleNamespace
from urllib.parse import parse_qs, urljoin, urlsplit

from audio_conversion import cancel_held_worker, ffmpeg_wrapper, job_log, probe
from hdr10 import PQ_TAGS, REFERENCE, TITLE, direct_hdr_bytes, make_assets, patch_delta, patch_values, profile
from hls_ts import hevc_slices
from remux import delete, negotiate, read, scratch_empty
from scaling import item_id
from smoke import ROOT, WORK, cleanup_on_signal, create_accounts, expect_status, fixture, listen_port, rust_server


def capped_profile(*conditions):
    device = profile("SDR", video="hevc")
    device["TranscodingProfiles"][0]["Container"] = "ts"
    device["CodecProfiles"].append({
        "Type": "Video", "Codec": "h264",
        "Conditions": [{"Property": field, "Condition": "LessThanEqual", "Value": str(value),
                        "IsRequired": True} for field, value in conditions],
    })
    return device


def offer(server, source, bitrate, device, **options):
    response = negotiate(server, item_id(server, source.stem), DeviceProfile=device,
                         MaxStreamingBitrate=bitrate, **options)
    selected, = response["MediaSources"]
    master = urljoin(server.origin, selected["TranscodingUrl"])
    options = parse_qs(urlsplit(master).query)
    manifest = urljoin(master, read(master).decode().splitlines()[-1])
    fragments = [urljoin(manifest, line) for line in read(manifest).decode().splitlines()
                 if not line.startswith("#")]
    return response["PlaySessionId"], options, manifest, fragments


def check_cases(server, source, small, tagged, work, port, data, jobs, hold, debug):
    direct_hdr_bytes(server, source, "HDR10")
    assert not job_log(jobs)
    output = work / "sample.ts"
    for title, media, bitrate, conditions, expected in (
        ("native-size Auto", source, 120_000_000, (), (3840, 2160, 51)),
        ("8 Mbps", source, 8_000_000, (), (1920, 1080, 40)),
        ("1.5 Mbps", source, 1_500_000, (), (1280, 720, 31)),
        ("level 4.2", source, 120_000_000, (("VideoLevel", 42),), (1920, 1080, 40)),
        ("level 5.0", source, 120_000_000, (("VideoLevel", 50),), (2560, 1440, 50)),
        ("height with a tighter bitrate-derived width", source, 20_000_000, (("Height", 1080),), (1920, 1080, 40)),
        ("paired dimensions", source, 120_000_000, (("Width", 1920), ("Height", 1080)), (1920, 1080, 40)),
        ("codec bitrate", source, 120_000_000, (("VideoBitrate", 8_000_000),), (1920, 1080, 40)),
        ("smaller source fits", small, 120_000_000, (), (1280, 720, 31)),
    ):
        play, options, _, fragments = offer(server, media, bitrate, capped_profile(*conditions))
        assert options["VideoCodec"] == ["h264"] and int(options["VideoBitrate"][0]) < bitrate, options
        assert options["AudioCodec"] == ["aac"], options
        output.write_bytes(read(fragments[0]))
        video, audio = probe(output, "-show_entries",
                             "stream=codec_name,width,height,level,pix_fmt,color_range,color_space,color_transfer,color_primaries,channels")["streams"]
        assert (video["width"], video["height"], video["level"]) == expected, (title, video)
        assert [video[name] for name in ("codec_name", "pix_fmt", "color_range", "color_space",
                                         "color_transfer", "color_primaries")] == [
            "h264", "yuv420p", "tv", "bt709", "bt709", "bt709"], video
        assert audio == {"codec_name": "aac", "channels": 2}, audio
        if media == source:
            assert patch_delta(patch_values(output, *expected[:2], 8), REFERENCE) <= 4
        delete(server, play)
        print(f"{title}: {expected[0]}×{expected[1]} AVC level {expected[2]}", flush=True)

    device = capped_profile()
    device["CodecProfiles"][0]["Conditions"][0]["Value"] = "HDR10"
    device["TranscodingProfiles"][0]["VideoCodec"] = "hevc"
    before = len(job_log(jobs))
    play, options, _, fragments = offer(server, tagged, 120_000_000, device, EnableDirectPlay=False)
    assert options["VideoCodec"] == ["hevc"]
    output.write_bytes(read(fragments[0]))
    slices = hevc_slices(output)
    assert slices and hevc_slices(tagged)[:len(slices)] == slices
    assert len(job_log(jobs)) == before
    delete(server, play)

    play, _, manifest, fragments = offer(server, source, 120_000_000, capped_profile())
    completed = job_log(jobs)
    assert any(job["level"] == "51" and job["audio"] == "copy" for job in completed)

    def active(pid):
        log = debug / f"{pid}.log"
        return log.is_file() and re.search(r"Issuing encode for pic|frame=\s*[1-9]\d*", log.read_text(errors="replace"))

    cancel_held_worker(server, port, data, play, fragments[len(fragments) * 3 // 4],
                       jobs, hold, running=active)
    expect_status(404, read, manifest)
    assert scratch_empty(data)
    print("HDR10 Direct Play and HLS copy preserved. Active 4K worker cancelled.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ffmpeg", type=Path, required=True, help="FFmpeg build with tonemapx")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--vaapi-device")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="uhd-avc-http-") as path:
        work = Path(path)
        source = make_assets(work, work / "media", SimpleNamespace(title=TITLE, hlg=False, transfer="smpte2084"))
        movies = source.parent.parent
        small, tagged = movies / "Compact.mkv", movies / "Tagged.mkv"
        fixture.render("-i", str(source), "-t", "12", "-vf", "scale=1280:720", "-c:v", "libx265",
                       "-preset", "ultrafast", "-pix_fmt", "yuv420p10le", *PQ_TAGS,
                       "-x265-params", "pools=2:frame-threads=2:log-level=error", "-c:a", "copy", str(small))
        fixture.render("-i", str(source), "-map", "0", "-c", "copy", *PQ_TAGS,
                       "-metadata:s:v", "BPS=70000", str(tagged))
        port, data = listen_port(), work / "db"
        create_accounts(args.server, data)
        debug = work / "ffmpeg-debug"
        env, jobs, hold = ffmpeg_wrapper(work, encoder_option="-c:v", debug_logs=debug, debug_jobs=True,
                                       ffmpeg_path=args.ffmpeg.resolve())
        options = ("--vaapi-device", args.vaapi_device) if args.vaapi_device else ()
        with rust_server(args.server, port, data, movies, None, work, env=env, serve_args=options) as server:
            server.sign_in()
            check_cases(server, source, small, tagged, work, port, data, jobs, hold, debug)
        assert not list(data.glob("remux-*"))


if __name__ == "__main__":
    main()
