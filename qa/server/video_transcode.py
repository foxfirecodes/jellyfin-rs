# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay MPEG-4 Part 2 to software H.264 with AAC copy in stock Jellyfin Web."""

import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile
from urllib.parse import parse_qs, urlencode, urljoin, urlsplit
import uuid

from audio_conversion import (
    AudioTrace, cancel_held_worker, ffmpeg_wrapper, job_log, measure_sync, probe, read_offers, sample,
)
from long_remux import click_resume, seek
from remux import HLS, media_urls, negotiate, read, scratch_empty
from smoke import (
    ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, fixture, listen_port,
    resume_position, rust_server, until, upstream, web_login,
)

TITLE = "Beacon"
RUNTIME = 900
FORWARD, BACKWARD = .74, .28


def make_assets(media):
    fixture.make_assets(media)
    folder = media / "Movies" / TITLE
    folder.mkdir()
    source = folder / f"{TITLE}.mkv"
    # The white marker and 880 Hz pulse give a common clock in the source picture and audio.
    fixture.render(
        "-f", "lavfi", "-i", "testsrc2=s=160x90:r=12",
        "-f", "lavfi", "-i", r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000",
        "-t", str(RUNTIME), "-vf",
        "drawbox=w=32:h=32:color=black:t=fill,drawbox=w=32:h=32:color=white:t=fill:enable='lt(mod(t,2),0.5)'",
        "-c:v", "mpeg4", "-q:v", "5", "-g", "24", "-bf", "0", "-threads", "2", "-pix_fmt", "yuv420p",
        "-c:a", "aac", "-ac", "2", "-b:a", "192k", str(source),
    )
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><year>2024</year><lockdata>true</lockdata></movie>")
    return source


def item_id(server):
    item, = server.call(f"/Items?recursive=true&includeItemTypes=Movie&searchTerm={TITLE}")["Items"]
    assert item["Name"] == TITLE
    return item["Id"]


def audio_packets(path):
    return probe(path, "-select_streams", "a", "-show_packets", "-show_data_hash", "sha256", "-show_entries",
                 "packet=pts_time,dts,duration,data_hash")["packets"]


def measure_clip(clips, name, source_audio, dimensions=(160, 90)):
    clip = clips / f"{name}.mp4"
    video, audio = probe(clip, "-show_entries",
                         "stream=codec_name,profile,level,width,height,pix_fmt,channels,sample_rate,sample_aspect_ratio,display_aspect_ratio")["streams"]
    assert (video["codec_name"], video["width"], video["height"], video["pix_fmt"]) == ("h264", *dimensions, "yuv420p")
    assert audio["codec_name"] == "aac" and audio["profile"] == "LC"
    assert audio["channels"] == 2 and int(audio["sample_rate"]) == 48000
    decoded = []
    for i in range(2):
        path = clips / f"{name}-{i}.mp4"
        report = probe(path, "-select_streams", "v", "-show_packets", "-count_frames", "-show_entries",
                       "packet=flags,pts_time:stream=nb_read_frames")
        assert report["packets"][0]["flags"].startswith("K")
        count = int(report["streams"][0]["nb_read_frames"])
        assert count > 0, (name, i, report)
        decoded.append({"first_pts": float(report["packets"][0]["pts_time"]), "frames": count})

    packets = audio_packets(clip)
    hashes = [packet["data_hash"] for packet in packets]
    assert len(hashes) > 1
    # A seek can legitimately start at a different AAC frame. Every sampled packet must still be a copy.
    assert any(source_audio[i:i + len(hashes)] == hashes for i, digest in enumerate(source_audio)
               if digest == hashes[0]), (clip, len(hashes))
    gaps = [b["dts"] - a["dts"] - a["duration"] for a, b in zip(packets, packets[1:])]
    assert max(map(abs, gaps)) <= 96, (clip, sorted(set(gaps)))
    return {
        "video": video, "audio": audio, "independent_fragments": decoded, "copied_aac_packets": len(hashes),
        "max_audio_packet_gap_samples": max(map(abs, gaps)),
    } | measure_sync(clip, float(packets[0]["pts_time"]), min_flashes=2)


def visit(args, scratch, evidence, server, item, source_audio, *, saved=0):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=AudioTrace) as browser:
        web_login(browser, server)
        if saved:
            click_resume(browser, item)
        else:
            browser.open_movie(item, TITLE)
            browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        checkpoints = {"first-frame": sample(browser, evidence, clips, "first-frame", saved / 10_000_000,
                                             save_parts=True)}
        assert abs(checkpoints["first-frame"]["seconds"] - saved / 10_000_000) < 5
        offer = read_offers(browser)[-1]
        assert offer["container"] == "mkv" and offer["hls"] == "hls" and offer["target_container"] == "mp4"
        assert offer["transcoding"] and not offer["direct_play"] and not offer["direct_stream"]
        assert offer["url_options"]["TranscodeReasons"] == "VideoCodecNotSupported"
        assert "h264" in offer["url_options"]["VideoCodec"].split(",")
        assert offer["url_options"]["AudioCodec"] == "aac" and offer["url_options"]["AudioStreamIndex"] == "1"
        assert [stream["Codec"] for stream in offer["streams"]] == ["mpeg4", "aac"]
        assert browser.mkv_video_codecs and all("mpeg4" not in codecs for codecs in browser.mkv_video_codecs)
        assert any("aac" in codecs for codecs in browser.mkv_audio_codecs)
        assert any(request["options"]["StartTimeTicks"] == saved and request["options"]["EnableDirectPlay"] is None
                   for request in browser.negotiation), browser.negotiation
        if not saved:
            for name, fraction in [("forward-seek", FORWARD), ("backward-seek", BACKWARD)]:
                seek(browser, fraction)
                checkpoints[name] = sample(browser, evidence, clips, name, RUNTIME * fraction, save_parts=True)
        browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=550, y=790)
        browser.click_point(38, 24)
        until("Stock Web did not stop", lambda: browser.js("true") and any(
            entry["path"] == "/Sessions/Playing/Stopped" and entry.get("status") == 204
            for entry in browser.network))
        stop, = [report for report in browser.reports if report["path"] == "/Sessions/Playing/Stopped"]
        ticks = resume_position(server, item)
        assert stop["PlayMethod"] == "Transcode" and stop["PositionTicks"] == ticks
        assert abs(ticks / 10_000_000 - RUNTIME * BACKWARD) < 15
        result = {"offer": offer, "profile": browser.negotiation, "mkv_video_codecs": browser.mkv_video_codecs,
                  "mkv_audio_codecs": browser.mkv_audio_codecs, "requests": browser.media_requests,
                  "stopped_ticks": ticks, "reported_method": stop["PlayMethod"]}
    for name, point in checkpoints.items():
        point["media"] = measure_clip(clips, name, source_audio)
        left, right = point["media"]["video_sample_range_seconds"]
        assert left - 1 <= point["seconds"] <= right + 1, point
    return result | {"checkpoints": checkpoints}


def reference_jobs(container):
    names = fixture.execute("docker", "exec", container, "ls", "-1", "/config/log",
                            capture_output=True).stdout.splitlines()
    records = []
    for name in names:
        if not name.startswith("FFmpeg."):
            continue
        content = fixture.execute("docker", "exec", container, "cat", "/config/log/" + name,
                                  capture_output=True).stdout
        if f"/{TITLE}.mkv" not in content:
            continue
        command = next(line for line in content.splitlines() if line.startswith("/usr/lib/jellyfin-ffmpeg/ffmpeg "))
        mapping = [line.strip() for line in content.splitlines() if re.match(r"  Stream #\d+:\d+ ->", line)]
        assert "-codec:v:0 libx264" in command and "-codec:a:0 copy" in command
        if mapping:
            assert "mpeg4 (native) -> h264 (libx264)" in mapping[0] and mapping[1].endswith("(copy)")
        seek = re.search(r"(?:^|\s)-ss (\S+)", command)
        records.append({"log": name, "mapping": mapping, "seek": seek.group(1) if seek else None})
    assert any(record["mapping"] for record in records)
    return records


def check_limits(server, port, data, item, jobs, hold, scratch):
    for options in (
        {"EnableTranscoding": False}, {"AllowAudioStreamCopy": False}, {"SubtitleStreamIndex": 2},
        {"MaxStreamingBitrate": 500_000},
        {"DeviceProfile": {"TranscodingProfiles": [{**HLS, "VideoCodec": "vp9"}]}},
        {"DeviceProfile": {"TranscodingProfiles": [{**HLS, "MaxAudioChannels": "0"}]}},
    ):
        assert negotiate(server, item, **options).get("ErrorCode") == "NoCompatibleStream", options
    for prop, bound in (("Width", "1"), ("VideoLevel", "30"), ("VideoFramerate", "0")):
        profile = {"TranscodingProfiles": [HLS], "CodecProfiles": [{"Type": "Video", "Codec": "h264",
            "Conditions": [{"Property": prop, "Condition": "LessThanEqual", "Value": bound, "IsRequired": True}]}]}
        assert negotiate(server, item, DeviceProfile=profile)["ErrorCode"] == "NoCompatibleStream", prop
    response = negotiate(server, item, MaxStreamingBitrate=1_000_000, AllowVideoStreamCopy=False)
    source, = response["MediaSources"]
    master = server.origin + source["TranscodingUrl"]
    advertised = int(parse_qs(urlsplit(master).query)["VideoBitrate"][0])
    assert advertised == 374000
    header = read(master).decode()
    assert int(re.search(r"BANDWIDTH=(\d+)", header)[1]) <= 1_000_000
    manifest = urljoin(master, header.splitlines()[-1])
    init, fragments = media_urls(manifest, read(manifest).decode())
    clip = scratch / "capped.mp4"
    clip.write_bytes(read(init) + read(fragments[0]))
    stream, = probe(clip, "-select_streams", "v", "-show_entries", "stream=codec_name,profile,level")["streams"]
    assert stream == {"codec_name": "h264", "profile": "High", "level": 31}
    assert int(job_log(jobs)[-1]["maxrate"]) == advertised
    play = response["PlaySessionId"]
    cancel_held_worker(server, port, data, play, fragments[len(fragments) // 2], jobs, hold)
    expect_status(404, read, manifest)
    return {"streaming_cap": 1_000_000, "video_vbv_bits_per_second": advertised, "output": stream,
            "held_worker_reaped": True}


def check_mono(server, item, clip):
    # A stereo AAC source needs both encoders when this HLS profile accepts only mono.
    profile = {"TranscodingProfiles": [{**HLS, "VideoCodec": "h264", "MaxAudioChannels": "1"}]}
    response = negotiate(server, item, DeviceProfile=profile)
    source, = response["MediaSources"]
    master = urljoin(server.origin, source["TranscodingUrl"])
    assert parse_qs(urlsplit(master).query)["TranscodingMaxAudioChannels"] == ["1"]

    def retrieve(url):
        return read(url, Authorization=server.auth)

    manifest = urljoin(master, retrieve(master).decode().splitlines()[-1])
    init, parts = media_urls(manifest, retrieve(manifest).decode())
    clip.write_bytes(retrieve(init) + retrieve(parts[0]))
    audio, = probe(clip, "-select_streams", "a", "-show_entries", "stream=codec_name,profile,channels")["streams"]
    assert audio == {"codec_name": "aac", "profile": "LC", "channels": 1}, audio
    device = re.search(r'DeviceId="([^"]+)"', server.auth)[1]
    query = urlencode({"DeviceId": device, "PlaySessionId": response["PlaySessionId"]})
    server.call(f"/Videos/ActiveEncodings?{query}", method="DELETE")
    return audio


def verify_work(initial_jobs, resumed_jobs, first, resumed, *, scale=None, audio="copy", fps=None, video="libx264"):
    assert initial_jobs and resumed_jobs
    for job in initial_jobs + resumed_jobs:
        assert (job["video"], job["audio"], job["streams"]) == (video, audio, ["0:0", "0:1"])
        start = float(job["seek"] or 0)
        end = float(job["end"])
        filters = job["trim"]
        if fps is not None:
            assert filters.startswith(f"fps={fps},"), job
            filters = filters.removeprefix(f"fps={fps},")
        trim = re.fullmatch(r"trim=start=([\d.]+):end=([\d.]+)(?:,scale=(\d+:\d+))?", filters)
        assert trim and 0 < float(trim[2]) - float(trim[1]) <= 12
        assert trim[3] == scale, job
        assert 0 < end - start <= 13
    stages = [p["seconds"] for p in first["checkpoints"].values()]
    starts = [float(job["seek"] or 0) for job in initial_jobs]
    assert all(any(abs(start - point) < 30 for point in stages) for start in starts)
    assert all(any(abs(start - point) < 15 for start in starts) for point in stages)
    resume_point = resumed["checkpoints"]["first-frame"]["seconds"]
    assert all(abs(float(job["seek"] or 0) - resume_point) < 30 for job in resumed_jobs), resumed_jobs


def paired(args, scratch, media, evidence, source_audio, results):
    container = "jellyfin-rs-video-" + uuid.uuid4().hex[:8]
    with upstream(scratch, media, container=container) as (server, web):
        item = item_id(server)
        first = visit(args, scratch / "upstream-first", evidence / "upstream/seek", server, item, source_audio)
        results["upstream"] = {"seek": first, "ffmpeg": reference_jobs(container)}
        fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
        server.wait_until_ready()
        assert resume_position(server, item) == first["stopped_ticks"]
        resumed = visit(args, scratch / "upstream-resume", evidence / "upstream/resume",
                        server, item, source_audio, saved=first["stopped_ticks"])
        results["upstream"].update(resume=resumed, ffmpeg=reference_jobs(container))
        results["upstream"]["mono_profile_http"] = check_mono(server, item, scratch / "upstream-mono.mp4")
        print("Stock Web → pinned upstream software H.264 encode, AAC copy, and restart resume passed", flush=True)
        if args.reference_only:
            return

        binary = args.server.resolve()
        port, data = listen_port(), scratch / "db"
        create_accounts(binary, data)
        env, jobs, hold = ffmpeg_wrapper(scratch, encoder_option="-c:v")
        with rust_server(binary, port, data, media / "Movies", web, evidence, env=env) as server:
            server.sign_in()
            auth, item = server.auth, item_id(server)
            first = visit(args, scratch / "rust-first", evidence / "rust/seek", server, item, source_audio)
            results["rust"] = {"seek": first}
            until("Web stop left encoder scratch", lambda: scratch_empty(data))
        assert not list(data.glob("remux-*"))
        initial_jobs = job_log(jobs)
        with rust_server(binary, port, data, media / "Movies", web, evidence, env=env) as server:
            server.auth = auth
            assert item_id(server) == item and resume_position(server, item) == first["stopped_ticks"]
            resumed = visit(args, scratch / "rust-resume", evidence / "rust/resume",
                            server, item, source_audio, saved=first["stopped_ticks"])
            until("Resumed Web stop left encoder scratch", lambda: scratch_empty(data))
            resumed_jobs = job_log(jobs)[len(initial_jobs):]
            verify_work(initial_jobs, resumed_jobs, first, resumed)
            limits = check_limits(server, port, data, item, jobs, hold, scratch)
            results["rust"]["mono_profile_http"] = check_mono(server, item, scratch / "rust-mono.mp4")
        assert not list(data.glob("remux-*"))
        results["rust"].update(resume=resumed, initial_jobs=initial_jobs, resumed_jobs=resumed_jobs, limits=limits)
        print("Stock Web → Rust software H.264 encode, bounded seeks, durable resume, and cancellation passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--reference-only", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="video-transcode-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    results = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="video-transcode-scratch-", dir=WORK) as temp:
            scratch = Path(temp)
            media = scratch / "media"
            source = make_assets(media)
            streams = probe(source, "-show_entries", "stream=codec_name,index,channels,profile")["streams"]
            assert [stream["codec_name"] for stream in streams] == ["mpeg4", "aac"]
            results["source"] = {"duration": RUNTIME, "streams": streams, "bytes": source.stat().st_size}
            paired(args, scratch, media, evidence, [p["data_hash"] for p in audio_packets(source)], results)
    finally:
        (evidence / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
