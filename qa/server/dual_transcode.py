# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay 1080p HEVC/AC-3 to software H.264/AAC in stock Jellyfin Web."""

import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile
from urllib.parse import parse_qs, urljoin, urlsplit
import uuid

from audio_conversion import (
    AudioTrace, cancel_held_worker, ffmpeg_wrapper, job_log, measure_sync, probe, read_offers, sample,
)
from library_scan import stop
from long_remux import click_resume, seek
from remux import HLS, media_urls, negotiate, read, scratch_empty
from smoke import (
    ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, fixture, listen_port,
    resume_position, rust_server, until, upstream, web_login,
)
from video_transcode import audio_packets, verify_work

TITLE = "Survey"
RUNTIME = 300
FORWARD, BACKWARD = .74, .28


def make_assets(media):
    fixture.make_assets(media)
    folder = media / "Movies" / TITLE
    folder.mkdir()
    source = folder / f"{TITLE}.mkv"
    # A picture marker and a tone at the same source time reveal A/V drift.
    fixture.render(
        "-f", "lavfi", "-i", "testsrc2=s=320x180:r=24",
        "-f", "lavfi", "-i", r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000",
        "-t", str(RUNTIME), "-vf",
        "scale=1920:1080,drawbox=w=32:h=32:color=black:t=fill,drawbox=w=32:h=32:color=white:t=fill:enable='lt(mod(t,2),0.5)'",
        "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
        "-x265-params", "pools=2:frame-threads=2:keyint=48:min-keyint=48:scenecut=0:open-gop=0:log-level=error",
        "-c:a", "ac3", "-ac", "2", "-b:a", "192k", str(source),
    )
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><lockdata>true</lockdata></movie>")
    return source


def item_id(server):
    item, = server.call(f"/Items?recursive=true&includeItemTypes=Movie&searchTerm={TITLE}")["Items"]
    assert item["Name"] == TITLE
    return item["Id"]


def reference_jobs(container, title=TITLE, *, extension="mkv"):
    names = fixture.execute("docker", "exec", container, "ls", "-1", "/config/log",
                            capture_output=True).stdout.splitlines()
    records = []
    for name in names:
        if not name.startswith("FFmpeg."):
            continue
        content = fixture.execute("docker", "exec", container, "cat", "/config/log/" + name,
                                  capture_output=True).stdout.splitlines()
        if not any(f"/{title}.{extension}" in line for line in content):
            continue
        command = next(line for line in content if line.startswith("/usr/lib/jellyfin-ffmpeg/ffmpeg "))
        records.append({
            "log": name, "command": command,
            "version": next((line for line in content if line.startswith("ffmpeg version")), None),
            "mapping": [line.strip() for line in content if re.match(r"  Stream #\d+:\d+ ->", line)],
            "tail": content[-6:],
        })
    return records


def measure_clip(clips, name, *, exact_join):
    clip = clips / f"{name}.mp4"
    video, audio = probe(clip, "-show_entries", "stream=codec_name,profile,level,width,height,pix_fmt,channels,sample_rate")["streams"]
    assert (video["codec_name"], video["width"], video["height"], video["pix_fmt"]) == ("h264", 1920, 1080, "yuv420p"), video
    assert (audio["codec_name"], audio["profile"], audio["channels"], audio["sample_rate"]) == ("aac", "LC", 2, "48000"), audio
    decoded = []
    for i in range(2):
        path = clips / f"{name}-{i}.mp4"
        report = probe(path, "-select_streams", "v", "-show_packets", "-count_frames", "-show_entries",
                       "packet=flags,pts_time,dts:stream=nb_read_frames")
        packets = report["packets"]
        assert packets[0]["flags"].startswith("K") and all(a["dts"] < b["dts"] for a, b in zip(packets, packets[1:]))
        count = int(report["streams"][0]["nb_read_frames"])
        assert count == len(packets), (path, count, len(packets))
        decoded.append({"first_pts": float(packets[0]["pts_time"]),
                        "last_pts": max(float(packet["pts_time"]) for packet in packets), "frames": count})
    packets = audio_packets(clip)
    gaps = [b["dts"] - a["dts"] - a["duration"] for a, b in zip(packets, packets[1:])]
    if exact_join:
        assert gaps and set(gaps) == {0}, (clip, sorted(set(gaps)))
        video_gap = decoded[1]["first_pts"] - decoded[0]["last_pts"]
        assert 0 < video_gap < .09, (clip, video_gap)
        assert video["level"] == 40, video
    return {
        "video": video, "audio": audio, "independent_fragments": decoded,
        "aac_packets": len(packets), "audio_packet_gap_samples": sorted(set(gaps)),
    } | measure_sync(clip, float(packets[0]["pts_time"]), min_flashes=2)


def visit(args, scratch, evidence, server, item, result, *, saved=0, exact_join=False):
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
        until("No PlaybackInfo response", lambda: browser.js("true") and browser.offers)
        offer = read_offers(browser)[-1]
        result.update(offer=offer, profile=browser.negotiation,
                      mkv_video_codecs=browser.mkv_video_codecs, mkv_audio_codecs=browser.mkv_audio_codecs)
        try:
            checkpoints = result["checkpoints"] = {}
            checkpoints["first-frame"] = sample(browser, evidence, clips, "first-frame", saved / 10_000_000, save_parts=True)
            assert abs(checkpoints["first-frame"]["seconds"] - saved / 10_000_000) < 5
            assert offer["container"] == "mkv" and offer["hls"] == "hls" and offer["target_container"] == "mp4", offer
            assert offer["transcoding"] and not offer["direct_play"] and not offer["direct_stream"], offer
            options = offer["url_options"]
            assert "h264" in options["VideoCodec"].split(",") and "aac" in options["AudioCodec"].split(","), options
            assert options["AudioStreamIndex"] == "1" and offer["audio_index"] == 1, offer
            assert [stream["Codec"] for stream in offer["streams"]] == ["hevc", "ac3"], offer
            assert options["TranscodeReasons"].split(",") == ["VideoCodecNotSupported", "AudioCodecNotSupported"], options
            if not saved:
                for name, fraction in [("forward-seek", FORWARD), ("backward-seek", BACKWARD)]:
                    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
                    seek(browser, fraction)
                    checkpoints[name] = sample(browser, evidence, clips, name, RUNTIME * fraction, save_parts=True)
            browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
            report = stop(browser)
            ticks = resume_position(server, item)
            assert report["method"] == "Transcode" and report["position_ticks"] == ticks
            assert abs(ticks / 10_000_000 - RUNTIME * BACKWARD) < 15
            result.update(stopped_ticks=ticks, reported_method=report["method"])
        except AssertionError:
            result["player_on_failure"] = browser.js("""
                (() => {
                    const v = document.querySelector('video');
                    return v && {time: v.currentTime, ready: v.readyState, paused: v.paused,
                        error: v.error?.message, quality: v.getVideoPlaybackQuality().totalVideoFrames};
                })()
            """)
            raise
        finally:
            result["requests"] = browser.media_requests
    for name, point in checkpoints.items():
        point["media"] = measure_clip(clips, name, exact_join=exact_join)
        left, right = point["media"]["video_sample_range_seconds"]
        assert left - 1 <= point["seconds"] <= right + 1, point


def check_limits(server, port, data, item, jobs, hold, scratch):
    def constrained(*conditions):
        return {"TranscodingProfiles": [HLS], "CodecProfiles": [{"Type": "Video", "Codec": "h264",
            "Conditions": [{"Property": property, "Condition": "LessThanEqual", "Value": bound,
                             "IsRequired": True} for property, bound in conditions]}]}

    for options in (
        {"EnableTranscoding": False}, {"SubtitleStreamIndex": 2}, {"MaxStreamingBitrate": 500_000},
        {"DeviceProfile": constrained(("VideoLevel", "31"))},
        {"DeviceProfile": {"TranscodingProfiles": [{**HLS, "AudioCodec": "opus"}]}},
    ):
        assert negotiate(server, item, **options)["ErrorCode"] == "NoCompatibleStream", options

    response = negotiate(server, item, MaxStreamingBitrate=1_000_000,
                         DeviceProfile=constrained(("Width", "1280"), ("VideoLevel", "31")))
    source, = response["MediaSources"]
    master = urljoin(server.origin, source["TranscodingUrl"])
    options = parse_qs(urlsplit(master).query)
    assert options["VideoBitrate"] == ["374000"] and options["AudioBitrate"] == ["256000"], options
    header = read(master).decode()
    assert int(re.search(r"BANDWIDTH=(\d+)", header)[1]) <= 1_000_000
    manifest = urljoin(master, header.splitlines()[-1])
    init, fragments = media_urls(manifest, read(manifest).decode())
    clip = scratch / "capped.mp4"
    clip.write_bytes(read(init) + read(fragments[0]))
    video, audio = probe(clip, "-show_entries", "stream=codec_name,level,width,height")["streams"]
    assert video == {"codec_name": "h264", "level": 31, "width": 960, "height": 540}, video
    assert audio["codec_name"] == "aac", audio
    play = response["PlaySessionId"]
    cancel_held_worker(server, port, data, play, fragments[len(fragments) // 2], jobs, hold)
    held = job_log(jobs)[-1]
    assert (held["video"], held["audio"], held["streams"]) == ("libx264", "aac", ["0:0", "0:1"]), held
    expect_status(404, read, manifest)
    return {"video_vbv_bits_per_second": 374_000, "output": [video, audio], "cancelled_worker": held}


def replay_upstream(args, scratch, media, evidence, results):
    container = "jellyfin-rs-dual-" + uuid.uuid4().hex[:8]
    with upstream(scratch, media, container=container) as (server, web):
        item = item_id(server)
        result = results["upstream"] = {"seek": {}, "resume": {}}
        try:
            visit(args, scratch / "upstream-first", evidence / "upstream/seek", server, item, result["seek"])
            fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
            server.wait_until_ready()
            saved = result["seek"]["stopped_ticks"]
            assert resume_position(server, item) == saved
            visit(args, scratch / "upstream-resume", evidence / "upstream/resume", server, item, result["resume"], saved=saved)
        finally:
            result["ffmpeg"] = reference_jobs(container)
        assert any(len(job["mapping"]) == 2 and "hevc (native) -> h264 (libx264)" in job["mapping"][0]
                   and "ac3 (native) -> aac (" in job["mapping"][1] for job in result["ffmpeg"]), result["ffmpeg"]
        print("Stock Web → pinned upstream played 1080p software H.264 and AAC across seek and restart", flush=True)
    return web


def replay_rust(args, scratch, media, web, evidence, results):
    binary = args.server.resolve()
    port, data = listen_port(), scratch / "db"
    create_accounts(binary, data)
    env, jobs, hold = ffmpeg_wrapper(scratch, encoder_option="-c:v")
    result = results["rust"] = {"seek": {}, "resume": {}}
    with rust_server(binary, port, data, media / "Movies", web, evidence, env=env) as server:
        server.sign_in()
        auth, item = server.auth, item_id(server)
        visit(args, scratch / "rust-first", evidence / "rust/seek", server, item, result["seek"], exact_join=True)
        until("Web stop left encoder scratch", lambda: scratch_empty(data))
    assert not list(data.glob("remux-*"))
    result["initial_jobs"] = job_log(jobs)
    with rust_server(binary, port, data, media / "Movies", web, evidence, env=env) as server:
        server.auth = auth
        saved = result["seek"]["stopped_ticks"]
        assert item_id(server) == item and resume_position(server, item) == saved
        visit(args, scratch / "rust-resume", evidence / "rust/resume", server, item, result["resume"],
              saved=saved, exact_join=True)
        until("Resumed Web stop left encoder scratch", lambda: scratch_empty(data))
        result["resumed_jobs"] = job_log(jobs)[len(result["initial_jobs"]):]
        verify_work(result["initial_jobs"], result["resumed_jobs"], result["seek"], result["resume"], audio="aac")
        result["limits"] = check_limits(server, port, data, item, jobs, hold, scratch)
    assert not list(data.glob("remux-*"))
    print("Stock Web → Rust played 1080p software H.264 and AAC with bounded seeks, restart resume, and cleanup", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true", help="Reuse a pinned reference capture")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="dual-transcode-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    results = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="dual-transcode-scratch-", dir=WORK) as temp:
            scratch = Path(temp)
            media = scratch / "media"
            source = make_assets(media)
            streams = probe(source, "-show_entries", "stream=codec_name,index,channels,profile,width,height,field_order,avg_frame_rate")["streams"]
            assert [stream["codec_name"] for stream in streams] == ["hevc", "ac3"]
            results["source"] = {"duration": RUNTIME, "streams": streams, "bytes": source.stat().st_size}
            if args.rust_only:
                with upstream(scratch, media) as (_, web):
                    pass
            else:
                web = replay_upstream(args, scratch, media, evidence, results)
            if not args.reference_only:
                replay_rust(args, scratch, media, web, evidence, results)
    finally:
        (evidence / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
