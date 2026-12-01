# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Pair stock Jellyfin Web for 1080p high-frame-rate software HLS."""

import argparse
import base64
from collections import Counter
from fractions import Fraction
import json
from pathlib import Path
import re
import subprocess
import tempfile
from urllib.parse import parse_qs, urlencode, urljoin, urlsplit
import uuid

from audio_conversion import AudioTrace, ffmpeg, ffmpeg_wrapper, job_log, measure_sync, probe, read_offers, sample, video_slices
from dual_transcode import reference_jobs
from library_scan import stop
from long_remux import click_resume, seek
from remux import HLS, delete, media_urls, negotiate, read, scratch_empty
from scaling import item_id
from smoke import (
    ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, fixture, listen_port,
    resume_position, rust_server, until, upstream, web_login,
)
from video_transcode import audio_packets, verify_work

TITLE = "Cadence"
RUNTIME = 300
SOURCE_RATE = Fraction(60000, 1001)
FORWARD, BACKWARD = .74, .28
MODES = {"stock": None, "injected-30": 30}


def make_assets(media):
    fixture.make_assets(media)
    folder = media / "Movies" / TITLE
    folder.mkdir()
    source = folder / f"{TITLE}.mkv"
    # A white flash and an 880 Hz pulse share a clock. The bars below the flash encode
    # the low four bits of the source frame number so decoded drops and repeats are visible.
    markers = ["drawbox=w=4:h=4:color=black:t=fill",
               "drawbox=w=4:h=4:color=white:t=fill:enable='lt(mod(t,2),0.5)'"]
    for bit in range(4):
        box = f"drawbox=x={bit * 8}:y=8:w=8:h=4:color="
        markers.extend((box + "black:t=fill", box + f"white:t=fill:enable='mod(floor(n/{1 << bit}),2)'"))
    fixture.render("-f", "lavfi", "-i", f"color=c=0x4a6382:s=160x90:r={SOURCE_RATE}",
                   "-f", "lavfi", "-i", r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000",
                   "-t", str(RUNTIME), "-vf", ",".join(markers + ["scale=1920:1080:flags=neighbor"]),
                   "-filter_threads", "2", "-c:v", "libx265", "-pix_fmt", "yuv420p", "-preset", "ultrafast",
                   "-x265-params", "pools=2:frame-threads=2:bframes=0:keyint=120:min-keyint=120:scenecut=0:log-level=error",
                   "-c:a", "aac", "-ac", "2", "-b:a", "192k", str(source))
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><lockdata>true</lockdata></movie>")
    avc = media / "Movies" / "Sprint.mp4"
    flv = media / "Movies" / "Courier.flv"
    fixture.render("-i", str(source), "-t", "18", "-vf", "fps=60", "-c:v", "libx264", "-preset", "veryfast",
                   "-profile:v", "high", "-level:v", "4.2", "-threads:v", "2", "-g", "120", "-bf", "0",
                   "-c:a", "copy", "-movflags", "+faststart", str(avc))
    fixture.render("-i", str(avc), "-c", "copy", str(flv))
    return source, avc, flv


def capped_profile(profile, rate):
    return {**profile, "CodecProfiles": [*profile.get("CodecProfiles", []), {
        "Type": "Video", "Codec": "h264", "Conditions": [
            {"Condition": "LessThanEqual", "Property": "VideoFramerate", "Value": str(rate), "IsRequired": True},
        ],
    }]}


class CadenceTrace(AudioTrace):
    def __init__(self, *args):
        super().__init__(*args)
        self.constraints = []
        self.cap = None
        self.pending = set()
        self.overrides = 0
        self.fragment_requests = {}
        self.fragment_bodies = {}

    def override_rate(self, rate):
        self.cap = rate
        self.invoke("Fetch.enable", patterns=[{"urlPattern": f"{self.origin}/Items/*/PlaybackInfo*"}])

    def fragment_body(self, url):
        key = self.fragment_key(url)
        request = until(f"Web did not receive fragment {key[0]}", lambda: self.js("true") and self.fragment_bodies.get(key))
        body = self.invoke("Network.getResponseBody", requestId=request)
        assert body["base64Encoded"], key[0]
        return base64.b64decode(body["body"])

    @staticmethod
    def fragment_key(url):
        parts = urlsplit(url)
        return int(Path(parts.path).stem), parse_qs(parts.query).get("PlaySessionId", [None])[0]

    def observe(self, message):
        super().observe(message)
        if message.get("id") in self.pending:
            self.pending.remove(message["id"])
            assert "error" not in message, message
        method = message.get("method")
        if method == "Network.responseReceived":
            params = message["params"]
            response = params["response"]
            path = urlsplit(response["url"]).path
            if response["status"] == 200 and response["url"].startswith(self.origin + "/") and "/hls1/main/" in path:
                self.fragment_requests[params["requestId"]] = self.fragment_key(response["url"])
        elif method == "Network.loadingFinished":
            request = message["params"]["requestId"]
            if request in self.fragment_requests:
                self.fragment_bodies[self.fragment_requests.pop(request)] = request
        if method not in ("Fetch.requestPaused", "Network.requestWillBeSent"):
            return
        params = message["params"]
        request = params["request"]
        post = request.get("postData") if urlsplit(request["url"]).path.lower().endswith("/playbackinfo") else None
        if method == "Fetch.requestPaused":
            changed = {}
            if post:
                body = json.loads(post)
                body["DeviceProfile"] = capped_profile(body["DeviceProfile"], self.cap)
                changed["postData"] = base64.b64encode(json.dumps(body).encode()).decode()
                self.overrides += 1
            self.pending.add(self.send("Fetch.continueRequest", requestId=params["requestId"], **changed))
        elif post:
            body = json.loads(post)
            profile = body["DeviceProfile"]
            self.constraints.append({"request_bitrate": body.get("MaxStreamingBitrate"),
                                     "profile_bitrate": profile.get("MaxStreamingBitrate"),
                                     "codec_profiles": profile.get("CodecProfiles", [])})


def decoded_markers(clip, *, width=1920):
    pixels = ffmpeg(clip, "-an", "-vf", f"crop={width // 5}:{width // 80}:0:{width * 9 // 160},scale=4:1:flags=area,format=gray",
                    "-fps_mode", "passthrough", "-enc_time_base", "1:90000", "-f", "rawvideo")
    assert len(pixels) % 4 == 0
    return [sum(1 << bit for bit, pixel in enumerate(pixels[i:i + 4]) if pixel > 128)
            for i in range(0, len(pixels), 4)]


def measure_clip(clips, name, source_audio, *, cap, rust, source_rate=SOURCE_RATE):
    clip = clips / f"{name}.mp4"
    video, audio = probe(clip, "-show_entries", "stream=codec_name,profile,level,width,height,avg_frame_rate,channels,sample_rate")["streams"]
    assert (video["codec_name"], video["width"], video["height"]) == ("h264", 1920, 1080), video
    assert (audio["codec_name"], audio["profile"], audio["sample_rate"], audio["channels"]) == ("aac", "LC", "48000", 2), audio
    expected = cap or float(source_rate)
    assert abs(float(Fraction(video["avg_frame_rate"])) - expected) < .15, video
    if rust:
        assert video["level"] == (40 if cap else 42), video
    fragments = []
    markers = []
    for i in range(2):
        part = clips / f"{name}-{i}.mp4"
        packets = probe(part, "-select_streams", "v", "-show_packets", "-show_entries", "packet=flags,pts_time,dts")["packets"]
        assert packets[0]["flags"].startswith("K") and all(a["dts"] < b["dts"] for a, b in zip(packets, packets[1:]))
        pts = sorted(float(packet["pts_time"]) for packet in packets)
        decoded = decoded_markers(part)
        assert len(decoded) == len(pts) and len(pts) > 2, (len(decoded), len(pts))
        markers.extend(decoded)
        fragments.append({"first_pts": pts[0], "last_pts": pts[-1], "frames": len(pts),
                          "pts_steps_us": Counter(round((b - a) * 1_000_000) for a, b in zip(pts, pts[1:]))})
    join = round((fragments[1]["first_pts"] - fragments[0]["last_pts"]) * 1_000_000)
    interval = 1_000_000 / expected
    assert abs(join - interval) <= 1100, (clip, join)
    assert all(abs(step - interval) <= 1100 for part in fragments for step in part["pts_steps_us"]), fragments
    steps = Counter((b - a) % 16 for a, b in zip(markers, markers[1:]))
    if cap:
        # Millisecond source timestamps can move a drop to either side of a grid tick.
        # Frame markers show how many source frames advanced and detect repeated pictures.
        mean_step = sum(step * count for step, count in steps.items()) / (len(markers) - 1)
        assert set(steps) <= {1, 2, 3} and abs(mean_step - float(source_rate) / cap) < .04, (clip, steps)
    else:
        assert steps == {1: len(markers) - 1}, (clip, steps)
    packets = audio_packets(clip)
    hashes = [packet["data_hash"] for packet in packets]
    assert any(source_audio[i:i + len(hashes)] == hashes for i, digest in enumerate(source_audio)
               if digest == hashes[0]), (clip, len(hashes))
    gaps = [b["dts"] - a["dts"] - a["duration"] for a, b in zip(packets, packets[1:])]
    assert gaps and max(map(abs, gaps)) <= 96, (clip, sorted(set(gaps)))
    return {"video": video, "audio": audio, "fragment_samples": fragments,
            "video_join_step_us": join, "source_frame_steps": steps, "copied_aac_packets": len(hashes),
            "audio_pts_gaps_samples": sorted(set(gaps))} | measure_sync(clip, float(packets[0]["pts_time"]), min_flashes=2)


def visit(args, scratch, evidence, server, item, source_audio, result, *, cap=None, saved=0, rust=False):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=CadenceTrace) as browser:
        if cap is not None:
            browser.override_rate(cap)
        web_login(browser, server)
        if saved:
            click_resume(browser, item)
        else:
            browser.open_movie(item, TITLE)
            browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        until("No PlaybackInfo response", lambda: browser.js("true") and browser.offers)
        offer = read_offers(browser)[-1]
        result.update(offer=offer, options=browser.negotiation, constraints=browser.constraints, overrides=browser.overrides)
        assert bool(browser.overrides) == bool(cap)
        assert offer["container"] == "mkv" and offer["target_container"] == "mp4" and offer["hls"] == "hls", offer
        assert not offer["direct_play"] and not offer["direct_stream"] and offer["transcoding"], offer
        url = offer["url_options"]
        assert abs(float(url["MaxFramerate"]) - (cap or float(SOURCE_RATE))) < .001, url
        assert url["AudioCodec"] == "aac" and url["TranscodeReasons"] == "VideoCodecNotSupported", url
        checkpoints = result["checkpoints"] = {}
        try:
            checkpoints["first-frame"] = sample(browser, evidence, clips, "first-frame", saved / 10_000_000,
                                                save_parts=True, read_media=browser.fragment_body)
            assert abs(checkpoints["first-frame"]["seconds"] - saved / 10_000_000) < 5
            if not saved:
                for name, fraction in [("forward-seek", FORWARD), ("backward-seek", BACKWARD)]:
                    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
                    seek(browser, fraction)
                    checkpoints[name] = sample(browser, evidence, clips, name, RUNTIME * fraction,
                                               save_parts=True, read_media=browser.fragment_body)
            browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
            report = stop(browser)
            assert report["method"] == "Transcode", report
            ticks = resume_position(server, item)
            assert report["position_ticks"] == ticks and abs(ticks / 10_000_000 - RUNTIME * BACKWARD) < 15, (report, ticks)
            result.update(stopped_ticks=ticks, reported_method=report["method"])
        finally:
            result["requests"] = browser.media_requests
    for name, point in checkpoints.items():
        measured = point["media"] = measure_clip(clips, name, source_audio, cap=cap, rust=rust)
        lo, hi = measured["video_sample_range_seconds"]
        assert lo - 1 <= point["seconds"] <= hi + 1, point


def replay_upstream(args, scratch, media, evidence, source_audio, result):
    container = "jellyfin-rs-cadence-" + uuid.uuid4().hex[:8]
    with upstream(scratch, media, container=container) as (server, web):
        item = item_id(server, TITLE)
        try:
            for mode, cap in args.modes.items():
                reset_progress(server, item)
                mode_result = result[mode] = {"seek": {}, "resume": {}}
                stage = f"upstream-{mode}"
                visit(args, scratch / stage, evidence / "upstream" / mode / "seek", server, item, source_audio,
                      mode_result["seek"], cap=cap)
                saved = mode_result["seek"]["stopped_ticks"]
                fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
                server.wait_until_ready()
                assert resume_position(server, item) == saved
                visit(args, scratch / f"{stage}-resume", evidence / "upstream" / mode / "resume", server, item,
                      source_audio, mode_result["resume"], cap=cap, saved=saved)
                print(f"Pinned Web {mode} cadence, deep seeks, and restart resume passed", flush=True)
            result["http"] = check_http(server, media, scratch / "upstream-http")
        finally:
            result["ffmpeg"] = reference_jobs(container, TITLE)
    return web


def reset_progress(server, item):
    server.call(f"/UserItems/{item}/UserData", {"PlaybackPositionTicks": 0, "Played": False, "PlayCount": 0})


def check_http(server, media, scratch, *, rust=False):
    scratch.mkdir()
    profile = {"DirectPlayProfiles": [{"Type": "Video", "Container": "mp4,mkv", "VideoCodec": "h264", "AudioCodec": "aac"}],
               "TranscodingProfiles": [{**HLS, "VideoCodec": "h264"}]}
    avc = item_id(server, "Sprint")
    direct, = negotiate(server, avc, DeviceProfile=profile)["MediaSources"]
    assert direct["SupportsDirectPlay"], direct
    stream = f"{server.origin}/Videos/{avc}/stream.mp4?Static=true&MediaSourceId={avc}"
    with (media / "Movies" / "Sprint.mp4").open("rb") as original:
        assert read(stream, Range="bytes=0-127", Authorization=server.auth) == original.read(128)

    def sample_offer(item, name, *, device=profile, url_cap=None, **options):
        response = negotiate(server, item, DeviceProfile=device, **options)
        source, = response["MediaSources"]
        assert not source["SupportsDirectPlay"], source
        master = urljoin(server.origin, source["TranscodingUrl"])
        query = parse_qs(urlsplit(master).query)
        if url_cap:
            master = urlsplit(master)._replace(query=urlencode(query | {"MaxFramerate": [url_cap]}, doseq=True)).geturl()

        def retrieve(url):
            return read(url, Authorization=server.auth)

        head = retrieve(master).decode()
        main = urljoin(master, head.splitlines()[-1])
        init, segments = media_urls(main, retrieve(main).decode())
        clip = scratch / f"{name}.mp4"
        clip.write_bytes(retrieve(init) + retrieve(segments[0]))
        streams = probe(clip, "-show_entries", "stream=codec_name,level,avg_frame_rate,width,height")["streams"]
        if rust:
            if url_cap:
                incompatible = urlsplit(master)._replace(query=urlencode(query, doseq=True)).geturl()
                expect_status(400, retrieve, incompatible)
            delete(server, response["PlaySessionId"])
        return clip, {"rate_offer": query.get("MaxFramerate"), "reasons": query.get("TranscodeReasons", []),
                      "bandwidth": head.splitlines()[1], "streams": streams}

    _, avc_cap = sample_offer(avc, "avc-capped", device=capped_profile(profile, 30))
    assert avc_cap["reasons"] == ["VideoFramerateNotSupported"], avc_cap
    assert Fraction(avc_cap["streams"][0]["avg_frame_rate"]) == 30, avc_cap
    hevc = item_id(server, TITLE)
    _, explicit = sample_offer(hevc, "hevc-explicit", url_cap="30", MaxStreamingBitrate=1_500_000)
    assert explicit["rate_offer"] and float(explicit["rate_offer"][0]) > 59, explicit
    assert Fraction(explicit["streams"][0]["avg_frame_rate"]) == 30, explicit
    assert (explicit["streams"][0]["width"], explicit["streams"][0]["height"]) == (1280, 720), explicit
    _, body = sample_offer(hevc, "hevc-body", MaxFramerate=30)
    assert abs(float(Fraction(body["streams"][0]["avg_frame_rate"])) - float(SOURCE_RATE)) < .15, body

    copied, copy = sample_offer(item_id(server, "Courier"), "avc-copy")
    slices = video_slices(copied)
    original = video_slices(media / "Movies" / "Courier.flv")
    assert slices and slices == original[:len(slices)], copy
    assert abs(float(Fraction(copy["streams"][0]["avg_frame_rate"])) - 60) < .15, copy
    if rust:
        assert int(re.search(r"BANDWIDTH=(\d+)", explicit["bandwidth"])[1]) <= 1_500_000
        level40 = {**profile, "CodecProfiles": [{"Type": "Video", "Codec": "h264", "Conditions": [
            {"Condition": "LessThanEqual", "Property": "VideoLevel", "Value": "40", "IsRequired": True},
        ]}]}
        assert negotiate(server, hevc, DeviceProfile=level40, MaxStreamingBitrate=20_000_000).get("ErrorCode") == "NoCompatibleStream"
        _, level_default = sample_offer(hevc, "hevc-level40", device=level40)
        assert level_default["streams"][0]["width"] == 1280 and level_default["streams"][0]["level"] <= 40
        _, limited = sample_offer(hevc, "hevc-level40-at-30", device=capped_profile(level40, 30))
        assert limited["streams"][0]["level"] == 40 and Fraction(limited["streams"][0]["avg_frame_rate"]) == 30
    else:
        limited = None
    return {"avc_direct": "matching Range bytes", "avc_capped": avc_cap, "hls_explicit_30": explicit,
            "playback_info_body_30": body, "avc_copy": copy | {"original_video_slices": len(slices)},
            "level40_at_30fps": limited}


def replay_rust(args, scratch, media, web, evidence, source_audio, result):
    binary = args.server.resolve()
    port = listen_port()
    env, jobs, _ = ffmpeg_wrapper(scratch, encoder_option="-c:v")

    def start(data):
        return rust_server(binary, port, data, media / "Movies", web, evidence, env=env)

    for mode, cap in args.modes.items():
        data = scratch / f"db-{mode}"
        create_accounts(binary, data)
        mode_result = result[mode] = {"seek": {}, "resume": {}}
        before = len(job_log(jobs))
        with start(data) as server:
            server.sign_in()
            auth, item = server.auth, item_id(server, TITLE)
            visit(args, scratch / f"rust-{mode}", evidence / "rust" / mode / "seek", server, item, source_audio,
                  mode_result["seek"], cap=cap, rust=True)
            until("Web stop left Rust encoder scratch", lambda: scratch_empty(data))
        assert not list(data.glob("remux-*"))
        initial = job_log(jobs)[before:]
        with start(data) as server:
            server.auth = auth
            saved = mode_result["seek"]["stopped_ticks"]
            assert item_id(server, TITLE) == item and resume_position(server, item) == saved
            visit(args, scratch / f"rust-{mode}-resume", evidence / "rust" / mode / "resume", server, item, source_audio,
                  mode_result["resume"], cap=cap, saved=saved, rust=True)
            until("Resumed Web stop left Rust encoder scratch", lambda: scratch_empty(data))
            resumed = job_log(jobs)[before + len(initial):]
            mode_result.update(initial_jobs=initial, resumed_jobs=resumed)
            verify_work(initial, resumed, mode_result["seek"], mode_result["resume"], fps=cap)
            if cap:
                result["http"] = check_http(server, media, scratch / "rust-http", rust=True)
        assert not list(data.glob("remux-*"))
        print(f"Rust Web {mode} cadence, bounded seeks, restart resume, and cleanup passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true", help="Reuse the pinned reference capture")
    parser.add_argument("--mode", choices=MODES, help="Run one browser mode")
    args = parser.parse_args()
    args.modes = {args.mode: MODES[args.mode]} if args.mode else MODES
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="high-framerate-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    results = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="high-framerate-scratch-", dir=WORK) as temp:
            scratch = Path(temp)
            media = scratch / "media"
            source, avc, _ = make_assets(media)
            entries = "stream=codec_name,profile,width,height,r_frame_rate,avg_frame_rate"
            results["source"] = {"hevc": probe(source, "-show_entries", entries)["streams"],
                                 "avc": probe(avc, "-show_entries", entries)["streams"]}
            source_audio = [p["data_hash"] for p in audio_packets(source)]
            if args.rust_only:
                with upstream(scratch, media) as (_, web):
                    pass
            else:
                web = replay_upstream(args, scratch, media, evidence, source_audio, results.setdefault("upstream", {}))
            if not args.reference_only:
                replay_rust(args, scratch, media, web, evidence, source_audio, results.setdefault("rust", {}))
    finally:
        (evidence / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
