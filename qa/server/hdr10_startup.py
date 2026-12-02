# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Check cold Main10 to AVC/AAC HLS without a whole-file packet scan."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import parse_qs, urljoin, urlsplit
from urllib.request import urlopen

from async_startup import docker, idle, running
from durable_catalogue import add_library
from remux import delete, media_urls, negotiate, read
from smoke import WORK, cleanup_on_signal, expect_status, fixture, until

TITLE = "Lantern Test Chart"
PQ = ("-color_range", "tv", "-colorspace", "bt2020nc", "-color_primaries", "bt2020",
      "-color_trc", "smpte2084")


def assets(work, media, *, untagged=False, uhd=False, duration=38, long_gop=False):
    movies = media / "Movies"
    movies.mkdir(parents=True)
    loop = work / "loop.mkv"
    geometry = "1920x804:r=24000/1001" if untagged else (
        "3840x2160:r=24" if uhd else "960x540:r=24")
    color = ("-color_range", "tv") if untagged else PQ
    vui = "range=limited" if untagged else (
        "colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:range=limited:hdr10=1")
    clip_length = "18" if long_gop else "3"
    key_interval = 480 if long_gop else 48
    fixture.render("-f", "lavfi", "-i", f"testsrc2=s={geometry}", "-t", clip_length,
                   "-vf", "format=yuv420p10le", "-filter_threads", "1", "-c:v", "libx265",
                   "-preset", "ultrafast", "-x265-params",
                   f"pools=2:frame-threads=2:bframes=0:keyint={key_interval}:min-keyint={key_interval}:"
                   "scenecut=0:open-gop=0:"
                   f"{vui}:log-level=error", *color, str(loop))
    stats = ()
    if untagged:
        packets = probe(loop, "format=duration:packet=size")
        bps = round(sum(int(packet["size"]) for packet in packets["packets"]) * 8
                    / float(packets["format"]["duration"]))
        stats = ("-metadata:s:v:0", f"BPS={bps}")
    source = movies / f"{TITLE}.mkv"
    fixture.render("-stream_loop", "-1", "-i", str(loop), "-f", "lavfi", "-i",
                   "sine=frequency=440:sample_rate=48000", "-t", str(duration), "-map", "0:v", "-map", "1:a",
                   "-c:v", "copy", *color, "-c:a", "eac3", "-ac", "6", "-b:a", "384k",
                   *stats, "-avoid_negative_ts", "make_zero", str(source))
    settings = probe(source, "format=start_time:stream=codec_name,pix_fmt,color_range,"
                     "color_space,color_transfer,color_primaries,channels")
    assert float(settings["format"]["start_time"]) == 0
    video = settings["streams"][0]
    assert video["pix_fmt"] == "yuv420p10le" and video["color_range"] == "tv"
    if untagged:
        assert all(video.get(key) in {None, "unknown"} for key in
                   ("color_space", "color_transfer", "color_primaries"))
    else:
        assert video["color_transfer"] == "smpte2084"
    assert settings["streams"][1]["codec_name"] == "eac3" and settings["streams"][1]["channels"] == 6
    if long_gop:
        packets = probe(source, "packet=pts_time,flags", "-select_streams", "v:0")["packets"]
        keys = [float(packet["pts_time"]) for packet in packets if "K" in packet["flags"]]
        assert keys[1] - keys[0] > 12


def probe(file, fields, *options):
    return json.loads(subprocess.check_output(
        ["ffprobe", "-v", "error", "-of", "json", "-show_entries", fields, *options, str(file)]
    ))


def run(args, work):
    media, data, qa, transcodes = (work / key for key in ("media", "data", "probe", "transcodes"))
    assets(work, media, untagged=args.untagged, uhd=args.uhd, long_gop=args.long_gop)
    for path in (data, qa / "bin", transcodes):
        path.mkdir(parents=True)
    script = qa / "bin/ffprobe"
    script.write_text("""#!/bin/sh
for arg do
    if [ "$arg" = "-show_packets" ]; then
        printf 'packet scan requested\n' >> /qa/packet-probes
        exit 23
    fi
done
exec /usr/lib/jellyfin-ffmpeg/ffprobe "$@"
""")
    script.chmod(0o755)
    encoder = qa / "bin/ffmpeg"
    encoder.write_text("""#!/bin/sh
for arg do
    if [ "$arg" = "-hls_segment_filename" ]; then
        printf 'fragment\\n' >> /qa/encoder-jobs
        break
    fi
done
exec /usr/lib/jellyfin-ffmpeg/ffmpeg "$@"
""")
    encoder.chmod(0o755)
    mounts = [
        arg
        for source, target, readonly in [(media, "/library", True), (data, "/data", False),
                                        (qa, "/qa", False), (transcodes, "/transcodes", False)]
        for arg in ("--mount", f"type=bind,source={source},target={target}{',readonly' if readonly else ''}")
    ]
    docker("run", "--rm", "-i", "--pull", "never", "--user", f"{os.getuid()}:{os.getgid()}",
           *mounts, args.image, "add-user", "--admin", fixture.USER, input=fixture.PASSWORD + "\n",
           stdout=subprocess.DEVNULL)
    device_args = command = ()
    if args.vaapi_device:
        device = args.vaapi_device
        device_args = ("--device", f"{device}:{device}", "--group-add", str(device.stat().st_gid))
        command = ("serve", "--listen", "0.0.0.0:8096", "--vaapi-device", str(device))
    with running(args, mounts, "hdr10", docker_args=device_args, command=command) as (server, _, _, _):
        add_library(server, "Movies", "movies")
        server.call("/Library/Refresh", method="POST")
        item = until("Synthetic Main10 movie not indexed", lambda: next(iter(
            server.call("/Items?Recursive=true&IncludeItemTypes=Movie")["Items"]), None))
        idle(server)
        resume_at = 24.5 if args.resume else 0
        budget = 40_000_000 if args.uhd and not args.downscale else 8_000_000
        reply = negotiate(server, item["Id"], MaxStreamingBitrate=budget,
                          StartTimeTicks=round(resume_at * 10_000_000))
        if args.expect_no_offer:
            assert reply.get("ErrorCode") == "NoCompatibleStream" and not reply["MediaSources"]
            assert not (qa / "packet-probes").exists()
            return {"no_compatible_stream": True, "packet_probes": 0}
        source, = reply["MediaSources"]
        assert not source["SupportsDirectPlay"] and source["SupportsTranscoding"]
        assert source["TranscodingContainer"] == "mp4"
        master = urljoin(server.origin, source["TranscodingUrl"])
        options = {key.lower(): value for key, value in parse_qs(urlsplit(master).query).items()}
        assert options["videocodec"] == ["h264"] and options["audiocodec"] == ["aac"]
        stats = "/Sessions?DeviceId=visual-qa-seed"
        target = int(options["videobitrate"][0])
        if args.downscale:
            assert target == 7_024_000, target
        if args.untagged:
            assert 2_000_000 < target <= 7_024_000
        if args.untagged or args.downscale:
            assert server.call(stats) == []
        media_url = urljoin(master, read(master).decode().splitlines()[-1])
        try:
            from urllib.error import HTTPError
            try:
                with urlopen(media_url, timeout=8) as response:
                    playlist = response.read().decode()
            except HTTPError as error:
                if args.expect_index and error.code == 502 and (qa / "packet-probes").exists():
                    return {"cold_full_scan_blocked": True, "status": error.code}
                raise
            assert not args.expect_index
            assert "#EXT-X-ENDLIST" in playlist and "#EXT-X-INDEPENDENT-SEGMENTS" in playlist
            init_url, segments = media_urls(media_url, playlist)
            header = read(init_url)
            if args.untagged or args.downscale:
                session, = server.call(stats)
                details = session["TranscodingInfo"]
                assert details["VideoCodec"] == "h264" and details["AudioCodec"] == "aac"
                assert details["Bitrate"] == target + int(options["audiobitrate"][0])
                assert (details["Width"], details["Height"]) == (1920, 1080 if args.downscale else 804)
                assert session["PlayState"]["PlayMethod"] == "Transcode"
                assert session["NowPlayingItem"]["Id"] == item["Id"]
                assert server.call("/Sessions?DeviceId=another-device") == []
                other = fixture.Server(urlsplit(server.origin).port)
                expect_status(401, other.call, stats)
                other.sign_in()
                try:
                    assert other.call(stats) == []
                finally:
                    other.call("/Sessions/Logout", method="POST")
            lengths = [float(line.split(":", 1)[1].rstrip(",")) for line in playlist.splitlines()
                       if line.startswith("#EXTINF:")]
            assert len(lengths) == len(segments)
            if args.uhd:
                assert lengths[:4] == [2, 2, 2, 6]
            first_ordinal = next(i for i in range(len(lengths)) if sum(lengths[:i + 1]) > resume_at)
            if args.resume:
                assert sum(lengths[:first_ordinal]) == 24
                assert lengths[first_ordinal:first_ordinal + 3] == [2, 2, 2]
            first_media = read(segments[first_ordinal])
            assert read(segments[first_ordinal]) == first_media
            first_jobs = len((qa / "encoder-jobs").read_text().splitlines())
            assert first_jobs == 1, "Init and repeated first media started separate encoders"
            samples = []
            audio_spans = []
            ordinals = (first_ordinal, first_ordinal + 1, 0) if args.resume else (0, 1, 6) if args.uhd else (0, 4)
            for index in ordinals:
                clip = work / f"fragment-{index}.mp4"
                clip.write_bytes(header + (first_media if index == first_ordinal else read(segments[index])))
                video, audio = probe(clip, "stream=codec_name,width,height,pix_fmt,color_range,color_space,"
                                     "color_transfer,color_primaries")["streams"]
                assert video["codec_name"] == "h264" and video["pix_fmt"] == "yuv420p"
                if args.downscale:
                    assert (video["width"], video["height"]) == (1920, 1080)
                if args.untagged:
                    assert video.get("color_range", "tv") == "tv"
                    assert all(video.get(key) in {None, "unknown"} for key in
                               ("color_space", "color_transfer", "color_primaries"))
                else:
                    assert video["color_transfer"] == "bt709"
                assert audio["codec_name"] == "aac"
                first = probe(clip, "packet=pts_time", "-select_streams", "v:0")["packets"][0]
                assert abs(float(first["pts_time"]) - sum(lengths[:index])) < .12
                packets = probe(clip, "packet=pts_time,duration_time", "-select_streams", "a:0")["packets"]
                audio_spans.append((float(packets[0]["pts_time"]),
                                    float(packets[-1]["pts_time"]) + float(packets[-1]["duration_time"])))
                subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-i", str(clip), "-map", "0:v",
                                "-map", "0:a", "-t", "0.75", "-f", "null", "-"], check=True)
                samples.append(float(first["pts_time"]))
            assert not (qa / "packet-probes").exists()
            if args.uhd:
                assert abs(audio_spans[0][1] - audio_spans[1][0]) < .002
            return {"cold_playlist": 200, "packet_probes": 0,
                    "decoded_video": "h264/unspecified" if args.untagged else "h264/bt709",
                    "decoded_audio": "aac", "first_frame_pts": samples, "first_jobs": first_jobs,
                    "audio_pts_spans": audio_spans,
                    **({"transcoding_info": details} if args.untagged or args.downscale else {})}
        finally:
            delete(server, reply["PlaySessionId"])
            if args.untagged or args.downscale:
                assert server.call(stats) == []
            until("Stop did not clear owned remux files", lambda: all(not any(d.iterdir())
                   for d in transcodes.glob("remux-*")))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image")
    variants = parser.add_mutually_exclusive_group()
    variants.add_argument("--untagged", action="store_true")
    variants.add_argument("--uhd", action="store_true")
    parser.add_argument("--downscale", action="store_true", help="check 4K to 1080p at 8 Mbps")
    parser.add_argument("--long-gop", action="store_true", help="check sparse source keyframes")
    parser.add_argument("--vaapi-device", type=Path, help="pass a render node into the disposable server")
    parser.add_argument("--resume", action="store_true", help="check the short initialization window at a saved position")
    baseline = parser.add_mutually_exclusive_group()
    baseline.add_argument("--expect-index", action="store_true")
    baseline.add_argument("--expect-no-offer", action="store_true")
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    if (args.resume or args.downscale) and not args.uhd:
        parser.error("--resume and --downscale require --uhd")
    args.evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="hdr10-startup-", dir=WORK) as scratch:
        result = run(args, Path(scratch))
    print(json.dumps(result), flush=True)
    (args.evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
