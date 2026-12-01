# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Verify MPEG-TS HLS offers, fragment timing and worker ownership over HTTP."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import tempfile
from urllib.parse import parse_qs, urljoin, urlsplit
from urllib.request import urlopen

from audio_conversion import cancel_held_worker, ffmpeg, ffmpeg_wrapper, job_log, measure_sync, probe, video_slices
from remux import HLS, delete, media_urls, negotiate, read, scratch_empty
from scaling import item_id
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, rust_server,
)


def segment(path, *, codec="h264"):
    data = probe(path, "-show_programs", "-show_streams", "-show_packets",
                 "-show_entries", "program=program_id:stream=index,codec_name,time_base,channels:"
                 "packet=stream_index,dts_time,duration_time,flags")
    assert len(data["programs"]) == 1, data["programs"]
    video, audio = data["streams"]
    assert (video["codec_name"], audio["codec_name"], audio["channels"]) == (codec, "aac", 2)
    frames = probe(path, "-show_frames", "-show_entries",
                   "frame=media_type,key_frame,best_effort_timestamp_time")["frames"]
    picture = [frame for frame in frames if frame["media_type"] == "video"]
    assert len(picture) > 1 and picture[0]["key_frame"] == 1, picture[:2]
    assert any(frame["media_type"] == "audio" for frame in frames)
    pts = [float(frame["best_effort_timestamp_time"]) for frame in picture]
    assert all(0 < nxt - prev < .044 for prev, nxt in zip(pts, pts[1:])), pts[:8]
    timing = {}
    for kind, track in (("video", video), ("audio", audio)):
        packets = [packet for packet in data["packets"] if packet["stream_index"] == track["index"]]
        clocks = [float(packet["dts_time"]) for packet in packets]
        assert all(a < b for a, b in zip(clocks, clocks[1:]))
        last_duration = float(packets[-1].get("duration_time", clocks[-1] - clocks[-2]))
        timing[kind] = {"start": clocks[0], "end": clocks[-1] + last_duration,
                        "packets": len(clocks)}
    return timing | {"picture_start": pts[0], "picture_end": pts[-1], "frames": len(pts)}


def pair(first, second, destination, *, codec="h264", flash_threshold=200):
    a, b = segment(first, codec=codec), segment(second, codec=codec)
    gaps = {kind: b[kind]["start"] - a[kind]["end"] for kind in ("video", "audio")}
    destination.write_bytes(first.read_bytes() + second.read_bytes())
    sync = measure_sync(destination, a["audio"]["start"], min_flashes=2, flash_threshold=flash_threshold)
    return {"first": a, "second": b, "join_gap_ms": {kind: round(sec * 1000, 3) for kind, sec in gaps.items()},
            "sync": sync}


def copied_streams(server, source, work, profile):
    response = negotiate(server, item_id(server, source.stem),
                         DeviceProfile={"TranscodingProfiles": [profile]})
    selected, = response["MediaSources"]
    assert selected["TranscodingContainer"] == "ts"
    master = urljoin(server.origin, selected["TranscodingUrl"])
    manifest = urljoin(master, read(master).decode().splitlines()[-1])
    urls = [urljoin(manifest, line) for line in read(manifest).decode().splitlines() if not line.startswith("#")]
    paths = [work / f"copied-{index}.ts" for index in range(2)]
    for output, url in zip(paths, urls):
        output.write_bytes(read(url))
    joined = work / "copied-joined.ts"
    info = pair(*paths, joined)
    assert info["first"]["picture_start"] == 0 and info["first"]["video"]["start"] < 0, info["first"]
    assert max(map(abs, info["join_gap_ms"].values())) < 2, info
    payloads = video_slices(joined)
    assert payloads == video_slices(source)[:len(payloads)]
    delete(server, response["PlaySessionId"])
    return info | {"copied_video_packets": len(payloads)}


def hevc_slices(path):
    stream = ffmpeg(path, "-map", "0:v", "-c", "copy", "-bsf:v", "hevc_mp4toannexb", "-f", "hevc")
    nals = re.split(rb"\x00\x00(?:\x00)?\x01", stream)
    return [sha256(nal.rstrip(b"\0")).hexdigest() for nal in nals if nal and ((nal[0] >> 1) & 63) < 32]


def hevc_audio_conversion(server, source, work, profile, jobs, cancel):
    item = item_id(server, source.stem)
    ts = {**profile, "VideoCodec": "h264,hevc"}
    mp4 = {**ts, "Container": "mp4"}
    policy = {
        "MaxStreamingBitrate": 10_000_000,
        "DirectPlayProfiles": [{"Type": "Video", "Container": "mkv", "VideoCodec": "hevc", "AudioCodec": "aac"}],
    }

    def offer(profiles, **options):
        return negotiate(server, item, DeviceProfile={**policy, "TranscodingProfiles": profiles}, **options)

    for profiles, options, expected in (
        ([profile], {}, "h264"),
        ([ts], {"AllowVideoStreamCopy": False}, "h264"),
        ([ts], {"MaxStreamingBitrate": 1_200_000}, "h264"),
        ([ts], {"AudioStreamIndex": 2}, None),
    ):
        response = offer(profiles, **options)
        selected, = response["MediaSources"]
        if expected:
            assert parse_qs(urlsplit(selected["TranscodingUrl"]).query)["VideoCodec"] == [expected], selected
            delete(server, response["PlaySessionId"])
        else:
            assert selected["SupportsDirectPlay"] and selected["DefaultAudioStreamIndex"] == 2, selected
    untagged = negotiate(server, item_id(server, "Untagged"),
                         DeviceProfile={**policy, "TranscodingProfiles": [ts]})
    selected, = untagged["MediaSources"]
    assert parse_qs(urlsplit(selected["TranscodingUrl"]).query)["VideoCodec"] == ["h264"], selected
    delete(server, untagged["PlaySessionId"])

    hashes = hevc_slices(source)
    measurements = {}
    for profiles, container in (([ts, mp4], "ts"), ([mp4], "mp4")):
        before = len(job_log(jobs))
        response = offer(profiles)
        selected, = response["MediaSources"]
        assert selected["TranscodingContainer"] == container and selected["DefaultAudioStreamIndex"] == 1
        master = urljoin(server.origin, selected["TranscodingUrl"])
        options = parse_qs(urlsplit(master).query)
        assert options["VideoCodec"] == ["hevc"] and options["AudioCodec"] == ["aac"], options
        assert options["TranscodeReasons"] == ["AudioCodecNotSupported"], options
        manifest = urljoin(master, read(master).decode().splitlines()[-1])
        text = read(manifest).decode()
        assert len(job_log(jobs)) == before
        if container == "mp4":
            init, urls = media_urls(manifest, text)
            clip = work / "hevc.mp4"
            clip.write_bytes(read(init) + read(urls[0]))
            video, audio = probe(clip, "-show_entries", "stream=codec_name,codec_tag_string,channels")["streams"]
            assert (video["codec_name"], video["codec_tag_string"], audio["codec_name"], audio["channels"]) == ("hevc", "hvc1", "aac", 2)
            actual = hevc_slices(clip)
            assert actual and actual == hashes[:len(actual)]
            measurements["fmp4_picture_slices"] = len(actual)
        else:
            urls = [urljoin(manifest, line) for line in text.splitlines() if line and not line.startswith("#")]
            paths = [work / f"hevc-{ordinal}.ts" for ordinal in (4, 5)]
            for path, url in zip(paths, urls[4:6]):
                path.write_bytes(read(url))
            joined = work / "hevc-joined.ts"
            timing = pair(*paths, joined, codec="hevc")
            assert timing["first"]["picture_start"] >= 20
            assert max(map(abs, timing["join_gap_ms"].values())) < 2, timing
            actual = hevc_slices(joined)
            start = hashes.index(actual[0])
            assert hashes[start:start + len(actual)] == actual
            measurements["ts_seek"] = timing | {"matching_slices": len(actual)}
        for job in job_log(jobs)[before:]:
            assert (job["video"], job["audio"], job["streams"]) == ("copy", "aac", ["0:0", "0:1"]), job
            assert 0 < float(job["end"]) - float(job["seek"] or 0) < 9, job
        delete(server, response["PlaySessionId"])
    response = offer([ts])
    master = urljoin(server.origin, response["MediaSources"][0]["TranscodingUrl"])
    manifest = urljoin(master, read(master).decode().splitlines()[-1])
    fragments = [urljoin(manifest, line) for line in read(manifest).decode().splitlines() if not line.startswith("#")]
    cancel(response["PlaySessionId"], fragments[4])
    measurements["cancelled_held_worker"] = True
    return measurements


def cases(binary, work):
    movies, data = work / "movies", work / "db"
    movies.mkdir()
    source = movies / "Sample.mkv"
    fixture.render(
        "-f", "lavfi", "-i", "testsrc2=s=320x180:r=24",
        "-f", "lavfi", "-i", r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000",
        "-t", "48", "-vf", "drawbox=w=32:h=32:color=black:t=fill,drawbox=w=32:h=32:color=white:t=fill:enable='lt(mod(t,2),0.5)'",
        "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le",
        "-x265-params", "pools=2:frame-threads=2:bframes=0:keyint=48:min-keyint=48:open-gop=0:scenecut=0:log-level=error",
        "-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709",
        "-c:a", "ac3", "-ac", "2", str(work / "encoded.mkv"),
    )
    fixture.render("-i", str(work / "encoded.mkv"), "-map", "0", "-c", "copy", "-color_range", "tv",
                   "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", str(source))
    reordered = movies / "Reordered.mp4"
    fixture.render(
        "-f", "lavfi", "-i", "testsrc2=s=320x180:r=24",
        "-f", "lavfi", "-i", r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000",
        "-t", "18", "-vf", "drawbox=w=32:h=32:color=black:t=fill,drawbox=w=32:h=32:color=white:t=fill:enable='lt(mod(t,2),0.5)'",
        "-c:v", "libx264", "-preset", "veryfast", "-threads", "2", "-bf", "2", "-g", "48",
        "-sc_threshold", "0", "-c:a", "aac", "-ac", "2", str(reordered),
    )
    hevc = movies / "Picture.mkv"
    fixture.render(
        "-f", "lavfi", "-i", "testsrc2=s=320x180:r=24",
        "-f", "lavfi", "-i", r"aevalsrc=0|0|0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5)|0|0|0:s=48000:c=5.1(side)",
        "-f", "lavfi", "-i", "sine=frequency=330:sample_rate=48000",
        "-t", "48", "-vf", "drawbox=w=32:h=32:color=black:t=fill,drawbox=w=32:h=32:color=white:t=fill:enable='lt(mod(t,2),0.5)'",
        "-map", "0:v", "-map", "1:a", "-map", "2:a",
        "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
        "-x265-params", "pools=2:frame-threads=2:keyint=48:min-keyint=48:open-gop=0:scenecut=0:log-level=error",
        "-metadata:s:v", "BPS-eng=1500000",
        "-c:a:0", "wavpack", "-c:a:1", "aac", "-ac:a:1", "2", str(hevc),
    )
    fixture.render("-i", str(hevc), "-map", "0", "-c", "copy", "-metadata:s:v", "BPS-eng=",
                   str(movies / "Untagged.mkv"))
    create_accounts(binary, data)
    port = listen_port()
    debug = work / "ffmpeg-trace"
    env, jobs, hold = ffmpeg_wrapper(work, encoder_option="-c", debug_logs=debug, debug_jobs=True)
    mp4 = {**HLS, "VideoCodec": "h264"}
    ts = {**mp4, "Container": "ts"}
    with rust_server(binary, port, data, movies, None, work, env=env) as server:
        server.sign_in()
        item = item_id(server, "Sample")

        def offer(entries, **options):
            return negotiate(server, item, DeviceProfile={"TranscodingProfiles": entries}, **options)

        for profiles, expected in [
            ([mp4], "mp4"), ([ts, mp4], "ts"), ([mp4, ts], "mp4"),
            ([{**ts, "VideoCodec": "hevc"}, mp4], "mp4"),
            ([{**ts, "AudioCodec": "opus"}, mp4], "mp4"),
            ([{**ts, "Container": "unavailable, TS"}], "ts"),
        ]:
            test = offer(profiles)
            selected, = test["MediaSources"]
            assert selected["TranscodingContainer"] == expected, test
            delete(server, test["PlaySessionId"])
        for profile in ({**ts, "AudioCodec": "opus"}, {**ts, "MaxAudioChannels": "0"},
                        {**ts, "VideoCodec": "hevc"}):
            assert offer([profile])["ErrorCode"] == "NoCompatibleStream"

        response = offer([ts])
        selected, = response["MediaSources"]
        play = response["PlaySessionId"]
        master = urljoin(server.origin, selected["TranscodingUrl"])
        manifest = urljoin(master, read(master).decode().splitlines()[-1])
        text = read(manifest).decode()
        assert "#EXT-X-MAP" not in text and "#EXT-X-INDEPENDENT-SEGMENTS" in text
        parts = [urljoin(manifest, line) for line in text.splitlines() if not line.startswith("#")]
        assert len(parts) >= 6 and all(urlsplit(url).path.endswith(".ts") for url in parts)
        durations = [float(value) for value in re.findall(r"#EXTINF:([\d.]+),", text)]
        assert abs(sum(durations) - 48) < .1
        assert not job_log(jobs)

        other = fixture.Server(port)
        other.sign_in(OBSERVER, OBSERVER_PASSWORD)
        target = parts[4]
        unauthenticated = target.split("&ApiKey=")[0]
        expect_status(404, read, unauthenticated, Authorization=other.auth)
        expect_status(404, read, target.replace("/4.ts?", "/4.mp4?"))
        expect_status(404, read, target.replace("/4.ts?", "/-1.mp4?"))
        def encoding(pid):
            trace = debug / f"{pid}.log"
            return trace.is_file() and re.search(r"frame=\s*[1-9]\d*", trace.read_text(errors="replace"))

        cancel_held_worker(server, port, data, play, target, jobs, hold, running=encoding)
        expect_status(404, read, target)

        response = offer([ts])
        master = urljoin(server.origin, response["MediaSources"][0]["TranscodingUrl"])
        manifest = urljoin(master, read(master).decode().splitlines()[-1])
        parts = [urljoin(manifest, line) for line in read(manifest).decode().splitlines() if not line.startswith("#")]
        measurements = {}
        for start in (4, 0):
            files = [work / f"{n}.ts" for n in (start, start + 1)]
            for n, file in enumerate(files, start=start):
                with urlopen(parts[n], timeout=40) as reply:
                    assert reply.status == 200 and reply.headers.get_content_type() == "video/mp2t"
                    payload = reply.read()
                    assert payload[0] == 0x47 and len(payload) % 188 == 0
                    file.write_bytes(payload)
            observed = measurements[start] = pair(*files, work / "joined.ts")
            for actual, expected in [(observed["first"], sum(durations[:start])),
                                     (observed["second"], sum(durations[:start + 1]))]:
                assert abs(actual["picture_start"] - expected) < .045, actual
            assert max(map(abs, observed["join_gap_ms"].values())) < 2, observed
        delete(server, response["PlaySessionId"])
        assert scratch_empty(data)
        recorded = job_log(jobs)
        assert float(recorded[1]["seek"]) > 20
        assert all(0 < float(job["end"]) - float(job["seek"] or 0) < 8 for job in recorded)
        for job in recorded[1:]:
            trace = (debug / f"{job['pid']}.log").read_text()
            reads = re.findall(r"Statistics: (\d+) bytes read, (\d+) seeks", trace)
            assert len(reads) == 1, reads
            job["input_bytes"] = int(reads[0][0])
            assert 0 < job["input_bytes"] < source.stat().st_size, job
        copied = copied_streams(server, reordered, work, ts)
        def cancel(play, fragment):
            cancel_held_worker(server, port, data, play, fragment, jobs, hold, running=encoding)
            expect_status(404, read, fragment)

        hevc_copy = hevc_audio_conversion(server, hevc, work, ts, jobs, cancel)
        assert scratch_empty(data)
    assert not list(data.glob("remux-*"))
    return {"playlist_duration": sum(durations), "source_bytes": source.stat().st_size,
            "joins": measurements, "jobs": recorded, "copied_streams": copied, "hevc_audio_conversion": hevc_copy,
            "cancelled_worker": True}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="hls-ts-", dir=WORK) as directory:
        print(json.dumps(cases(args.server.resolve(), Path(directory)), indent=2))
