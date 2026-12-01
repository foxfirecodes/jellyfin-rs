# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Compare H.264 size limits and stock Web HLS playback with pinned Jellyfin."""

import argparse
import base64
import json
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import parse_qs, urlencode, urljoin, urlsplit
import uuid

from audio_conversion import AudioTrace, decoded_audio, ffmpeg_wrapper, job_log, probe, read_offers, sample
from long_remux import click_resume, frame, seek
from remux import delete, media_urls, read, scratch_empty
from smoke import (
    ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, fixture, listen_port, resume_position,
    rust_server, until, upstream, web_login,
)
from video_transcode import audio_packets, measure_clip, verify_work

TITLE = "Lookout"
SMALL = "Tower"
RUNTIME = 360
ORIGINAL = (960, 720)
CAPS = (640, 360)
SCALED = (480, 360)
FORWARD, BACKWARD = .74, .28


def render_movie(media, title, dimensions, length, *, h264=False):
    folder = media / "Movies" / title
    folder.mkdir()
    extension = "mp4" if h264 else "mkv"
    source = folder / f"{title}.{extension}"
    w, h = dimensions
    video = ("-c:v", "libx264", "-preset", "ultrafast", "-crf", "18", "-movflags", "+faststart") if h264 else (
        "-c:v", "mpeg4", "-q:v", "6", "-bf", "0")
    fixture.render(
        "-f", "lavfi", "-i", f"testsrc2=s={w}x{h}:r=12",
        "-f", "lavfi", "-i", r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000",
        "-t", str(length), "-vf",
        "drawbox=w=88:h=88:color=black:t=fill,drawbox=w=88:h=88:color=white:t=fill:enable='lt(mod(t,2),0.5)'",
        *video, "-g", "24", "-threads", "2", "-pix_fmt", "yuv420p",
        "-c:a", "aac", "-ac", "2", "-b:a", "192k", str(source),
    )
    (folder / "movie.nfo").write_text(f"<movie><title>{title}</title><year>2024</year><lockdata>true</lockdata></movie>")
    return source


def item_id(server, title):
    item, = server.call(f"/Items?recursive=true&includeItemTypes=Movie&searchTerm={title}")["Items"]
    assert item["Name"] == title
    return item["Id"]


def with_caps(profile, width, height):
    limits = [{"Condition": "LessThanEqual", "Property": prop, "Value": str(value), "IsRequired": True}
              for prop, value in (("Width", width), ("Height", height)) if value is not None]
    return {**profile, "CodecProfiles": [
        *profile["CodecProfiles"], {"Type": "Video", "Codec": "h264", "Conditions": limits},
    ]}


class ScalingTrace(AudioTrace):
    def __init__(self, *args):
        super().__init__(*args)
        self.device_profile = None
        self.bitrates = []
        self.profile_overrides = 0
        self.fetch_commands = set()

    def override_profile(self):
        self.invoke("Fetch.enable", patterns=[{"urlPattern": f"{self.origin}/Items/*/PlaybackInfo*"}])

    def observe(self, message):
        super().observe(message)
        if message.get("id") in self.fetch_commands:
            self.fetch_commands.remove(message["id"])
            assert "error" not in message, message
        method = message.get("method")
        if method not in ("Fetch.requestPaused", "Network.requestWillBeSent"):
            return
        params = message["params"]
        request = params["request"]
        if urlsplit(request["url"]).path.lower().endswith("/playbackinfo") and request.get("postData"):
            body = json.loads(request["postData"])
            if method == "Network.requestWillBeSent":
                self.device_profile = body["DeviceProfile"]
                self.bitrates.append(body.get("MaxStreamingBitrate"))
            else:
                body["DeviceProfile"] = with_caps(body["DeviceProfile"], *CAPS)
                self.profile_overrides += 1
                self.fetch_commands.add(self.send("Fetch.continueRequest", requestId=params["requestId"],
                                                  postData=base64.b64encode(json.dumps(body).encode()).decode()))
        elif method == "Fetch.requestPaused":
            self.fetch_commands.add(self.send("Fetch.continueRequest", requestId=params["requestId"]))


def end_playback(browser, server, item):
    stop_path = "/Sessions/Playing/Stopped"

    def completed_stops():
        return sum(entry["path"] == stop_path and entry.get("status") == 204 for entry in browser.network)

    previous = completed_stops()
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=550, y=790)
    browser.click_point(38, 24)
    until("Stock Web did not stop", lambda: browser.js("true") and completed_stops() > previous)
    stop = [report for report in browser.reports if report["path"] == stop_path][-1]
    assert stop["PlayMethod"] == "Transcode"
    return stop["PositionTicks"], resume_position(server, item)


def dimensions(browser):
    return browser.js("(()=>{const v=document.querySelector('video');return [v.videoWidth,v.videoHeight]})()")


def quality_replay(args, scratch, evidence, server, item, source_audio):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=ScalingTrace) as browser:
        web_login(browser, server)
        browser.open_movie(item, TITLE)
        browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        frame(browser, 0)
        until("Player did not settle before opening Settings", lambda: (
            (browser.time() or 0) > 1 and decoded_audio(browser) > 8192))
        assert dimensions(browser) == list(ORIGINAL)
        initial_offer = read_offers(browser)[-1]
        initial_method = next(report["PlayMethod"] for report in browser.reports if report["path"] == "/Sessions/Playing")
        if args.h264:
            assert initial_offer["direct_play"] and initial_method == "DirectPlay"
            assert any(request.get("status") == 206 and request["path"].lower().startswith("/videos/")
                       for request in browser.network)
        else:
            assert initial_method == "Transcode"
        before = len(browser.variants)
        browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=540, y=790)
        browser.click(".btnVideoOsdSettings")
        browser.select("[...document.querySelectorAll('button')].find(e=>e.checkVisibility() && e.innerText.startsWith('Quality'))")
        browser.snap(evidence / "quality-menu.png")
        browser.click("button", text="1.5 Mbps")
        until("Quality did not reload HLS", lambda: browser.js("true") and
              browser.bitrates[-1] == 1_500_000 and len(browser.variants) > before, 30)
        point = sample(browser, evidence, clips, "after-quality", 0, save_parts=True)
        assert dimensions(browser) == list(ORIGINAL)
        offer = read_offers(browser)[-1]
        assert "MaxWidth" not in offer["url_options"] and "MaxHeight" not in offer["url_options"]
        if args.h264:
            assert not offer["direct_play"]
            assert offer["url_options"]["TranscodeReasons"] == "ContainerBitrateExceedsLimit"
        end_playback(browser, server, item)
        record = {"bitrates": browser.bitrates, "initial_offer": initial_offer, "initial_method": initial_method,
                  "offer": offer, "quality_method": "Transcode", "requests": browser.media_requests,
                  "browser_display": list(ORIGINAL), "checkpoint": point}
        profile = browser.device_profile
    record["checkpoint"]["media"] = measure_clip(clips, "after-quality", source_audio, ORIGINAL)
    assert record["checkpoint"]["media"]["video"]["display_aspect_ratio"] == "4:3"
    return record, profile


def capped_visit(args, scratch, evidence, server, item, source_audio, *, saved=0):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=ScalingTrace) as browser:
        browser.override_profile()
        web_login(browser, server)
        if saved:
            click_resume(browser, item)
        else:
            browser.open_movie(item, TITLE)
            browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        first = sample(browser, evidence, clips, "first-frame", saved / 10_000_000, save_parts=True)
        assert abs(first["seconds"] - saved / 10_000_000) < 5
        assert dimensions(browser) == list(SCALED) and browser.profile_overrides > 0
        offer = read_offers(browser)[-1]
        assert offer["url_options"]["MaxWidth"] == str(CAPS[0]) and offer["url_options"]["MaxHeight"] == str(CAPS[1])
        checkpoints = {"first-frame": first}
        if not saved:
            for name, fraction in [("forward-seek", FORWARD), ("backward-seek", BACKWARD)]:
                seek(browser, fraction)
                checkpoints[name] = sample(browser, evidence, clips, name, RUNTIME * fraction, save_parts=True)
                assert dimensions(browser) == list(SCALED)
        reported, ticks = end_playback(browser, server, item)
        assert ticks == reported and abs(ticks / 10_000_000 - RUNTIME * BACKWARD) < 15
        record = {"stopped_ticks": ticks, "profile_overrides": browser.profile_overrides, "offer": offer,
                  "play_method": "Transcode",
                  "requests": browser.media_requests, "checkpoints": checkpoints}
    for name, point in checkpoints.items():
        point["media"] = measure_clip(clips, name, source_audio, SCALED)
        assert point["media"]["video"]["display_aspect_ratio"] == "4:3"
        left, right = point["media"]["video_sample_range_seconds"]
        assert left - 1 <= point["seconds"] <= right + 1
    return record


def fetch_geometry(master, scratch):
    variant = urljoin(master, read(master).decode().splitlines()[-1])
    init, fragments = media_urls(variant, read(variant).decode())
    output = scratch / "result.mp4"
    output.write_bytes(read(init) + read(fragments[0]))
    geometry, = probe(output, "-select_streams", "v", "-show_entries",
                      "stream=codec_name,width,height,sample_aspect_ratio,display_aspect_ratio")["streams"]
    assert geometry["display_aspect_ratio"] == "4:3" and geometry["codec_name"] == "h264"
    return geometry, {k: v[0] for k, v in parse_qs(urlsplit(variant).query).items()
                      if k in ("MaxWidth", "MaxHeight", "Height")}


def release(server, play, master, jobs):
    query = parse_qs(urlsplit(master).query)
    if jobs:
        delete(server, play)
    elif "DeviceId" in query:
        encoding = urlencode({"DeviceId": query["DeviceId"][0], "PlaySessionId": play})
        server.call(f"/Videos/ActiveEncodings?{encoding}", method="DELETE")


def profile_cases(server, profile, item, small, scratch, *, jobs=None):
    cases = {
        "width_only": (item, (641, None), (640, 480), 1_500_000),
        "height_only_bitrate_limited": (item, (None, 359), ORIGINAL, 1_500_000),
        "height_only_headroom": (item, (None, 360), SCALED, 80_000_000),
        "already_fits": (small, CAPS, (320, 240), 1_500_000),
    }
    results = {}
    for name, (target, caps, wanted, bitrate) in cases.items():
        response = server.call(f"/Items/{target}/PlaybackInfo", {
            "IsPlayback": True, "StartTimeTicks": 0, "SubtitleStreamIndex": -1,
            "MaxStreamingBitrate": bitrate, "DeviceProfile": with_caps(profile, *caps),
        })
        source, = response["MediaSources"]
        master = urljoin(server.origin, source["TranscodingUrl"])
        geometry, variant_limits = fetch_geometry(master, scratch)
        assert (geometry["width"], geometry["height"]) == wanted, (name, geometry)
        assert variant_limits == {k: str(value) for k, value in zip(("MaxWidth", "MaxHeight"), caps)
                                  if value is not None}, (name, variant_limits)
        results[name] = {"caps": caps, "geometry": geometry, "variant_limits": variant_limits, "bitrate": bitrate}
        if jobs:
            transform = job_log(jobs)[-1]["trim"]
            if name in ("already_fits", "height_only_bitrate_limited"):
                assert "scale=" not in transform
            else:
                assert transform.endswith(f",scale={wanted[0]}:{wanted[1]}")
            results[name]["filter"] = transform
        release(server, response["PlaySessionId"], master, jobs)
    return results


def explicit_height_cases(server, profile, item, scratch, *, jobs=None):
    route = f"/Items/{item}/PlaybackInfo"
    body = {"IsPlayback": True, "SubtitleStreamIndex": -1, "DeviceProfile": profile}
    results = {}
    for name, endpoint, extra in (
        ("playback_info_body", route, {"MaxHeight": 360}),
        ("playback_info_query", route + "?MaxHeight=360", {}),
    ):
        response = server.call(endpoint, {**body, **extra, "MaxStreamingBitrate": 80_000_000})
        source, = response["MediaSources"]
        assert source["SupportsDirectPlay"] and not source.get("TranscodingUrl")
        results[name] = {"direct_play": True}

    encode = {**body, "EnableDirectPlay": False, "EnableDirectStream": False, "AllowVideoStreamCopy": False}
    for name, bitrate, caps, wanted in (
        ("hls_maxheight_headroom", 80_000_000, {"MaxHeight": 360}, SCALED),
        ("hls_maxheight_bitrate_limited", 1_500_000, {"MaxHeight": 360}, ORIGINAL),
        ("hls_maxheight_width_bitrate_limited", 1_500_000, {"MaxWidth": 960, "MaxHeight": 360}, SCALED),
        ("hls_height_headroom", 80_000_000, {"Height": 360}, SCALED),
        ("hls_height_bitrate_limited", 1_500_000, {"Height": 360}, ORIGINAL),
        ("hls_height_width_bitrate_limited", 1_500_000, {"MaxWidth": 960, "Height": 360}, SCALED),
    ):
        response = server.call(route, {**encode, "MaxStreamingBitrate": bitrate})
        source, = response["MediaSources"]
        master = urljoin(server.origin, source["TranscodingUrl"]) + "&" + urlencode(caps)
        geometry, variant_limits = fetch_geometry(master, scratch)
        assert (geometry["width"], geometry["height"]) == wanted, (name, geometry)
        assert variant_limits == {k: str(value) for k, value in caps.items()}
        if jobs:
            transform = job_log(jobs)[-1]["trim"]
            if wanted == ORIGINAL:
                assert "scale=" not in transform
            else:
                assert transform.endswith(",scale=480:360")
            if name == "hls_maxheight_headroom":
                expect_status(400, read, master + "&MaxWidth=320")
                assert fetch_geometry(master, scratch)[0] == geometry
        results[name] = {"caps": caps, "geometry": geometry, "variant_limits": variant_limits, "bitrate": bitrate}
        release(server, response["PlaySessionId"], master, jobs)
    for origin in ("profile", "hls"):
        options = {**body, "DeviceProfile": with_caps(profile, None, 359)} if origin == "profile" else encode
        response = server.call(route, {**options, "MaxStreamingBitrate": 80_000_000})
        source, = response["MediaSources"]
        master = urljoin(server.origin, source["TranscodingUrl"])
        if origin == "hls":
            master += "&MaxHeight=359"
        variant = urljoin(master, read(master).decode().splitlines()[-1])
        init, _ = media_urls(variant, read(variant).decode())
        expect_status(500, read, init)
        results[f"{origin}_effective_odd_height"] = {"height": 359, "init_status": 500}
        release(server, response["PlaySessionId"], master, jobs)
    return results


def upstream_filters(container):
    names = fixture.execute("docker", "exec", container, "ls", "-1", "/config/log",
                            capture_output=True).stdout.splitlines()
    jobs = []
    for name in names:
        if not name.startswith("FFmpeg.Transcode"):
            continue
        log = fixture.execute("docker", "exec", container, "cat", "/config/log/" + name,
                              capture_output=True).stdout
        if all(f"/{name}" not in log for name in (f"{TITLE}.mkv", f"{TITLE}.mp4", f"{SMALL}.mkv")):
            continue
        command = next(line for line in log.splitlines() if line.startswith("/usr/lib/jellyfin-ffmpeg/ffmpeg "))
        jobs.append({"log": name, "filter": command.split(' -vf "', 1)[1].split('"', 1)[0],
                     "copy_audio": "-codec:a:0 copy" in command, "encode_video": "-codec:v:0 libx264" in command})
    assert jobs and all(job["copy_audio"] and job["encode_video"] for job in jobs)
    return jobs


def reference_replay(args, scratch, evidence, server, container, source_audio):
    item = item_id(server, TITLE)
    stock, profile = quality_replay(args, scratch / "upstream-quality", evidence / "upstream/quality",
                                    server, item, source_audio)
    result = {"stock_quality": stock}
    first = capped_visit(args, scratch / "upstream-first", evidence / "upstream/seek", server, item, source_audio)
    result["forced_caps_seek"] = first
    fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
    server.wait_until_ready()
    assert resume_position(server, item) == first["stopped_ticks"]
    resumed = capped_visit(args, scratch / "upstream-resume", evidence / "upstream/resume", server,
                           item, source_audio, saved=first["stopped_ticks"])
    result["forced_caps_resume"] = resumed
    result["http_cases"] = profile_cases(server, profile, item, item_id(server, SMALL), scratch)
    if args.h264:
        result["explicit_height_cases"] = explicit_height_cases(server, profile, item, scratch)
    result["ffmpeg"] = upstream_filters(container)
    print("Stock Web → upstream quality, forced-profile seek/resume, and HTTP caps passed", flush=True)
    return result


def paired(args, scratch, media, evidence, source_audio, results):
    container = "jellyfin-rs-scaling-" + uuid.uuid4().hex[:8]
    with upstream(scratch, media, container=container) as (server, web):
        if not args.rust_only:
            results["upstream"] = reference_replay(args, scratch, evidence, server, container, source_audio)
        if args.reference_only:
            return

        binary = args.server.resolve()
        port, data = listen_port(), scratch / "db"
        create_accounts(binary, data)
        env, jobs, _ = ffmpeg_wrapper(scratch, encoder_option="-c:v")
        start = lambda: rust_server(binary, port, data, media / "Movies", web, evidence, env=env)
        with start() as server:
            server.sign_in()
            auth, item = server.auth, item_id(server, TITLE)
            stock, profile = quality_replay(args, scratch / "rust-quality", evidence / "rust/quality",
                                            server, item, source_audio)
            results["rust"] = {"stock_quality": stock}
            ordinary = job_log(jobs)
            assert ordinary and all("scale=" not in job["trim"] for job in ordinary)
            first = capped_visit(args, scratch / "rust-first", evidence / "rust/seek", server, item, source_audio)
            results["rust"]["forced_caps_seek"] = first
            until("Stock Web stop left scaling scratch", lambda: scratch_empty(data))
        assert not list(data.glob("remux-*"))
        first_jobs = job_log(jobs)[len(ordinary):]
        with start() as server:
            server.auth = auth
            assert item_id(server, TITLE) == item and resume_position(server, item) == first["stopped_ticks"]
            resumed = capped_visit(args, scratch / "rust-resume", evidence / "rust/resume", server,
                                   item, source_audio, saved=first["stopped_ticks"])
            resumed_jobs = job_log(jobs)[len(ordinary) + len(first_jobs):]
            verify_work(first_jobs, resumed_jobs, first, resumed, scale="480:360")
            results["rust"]["forced_caps_resume"] = resumed
            results["rust"]["http_cases"] = profile_cases(server, profile, item, item_id(server, SMALL), scratch, jobs=jobs)
            if args.h264:
                results["rust"]["explicit_height_cases"] = explicit_height_cases(server, profile, item, scratch, jobs=jobs)
            until("Scaling replay left scratch", lambda: scratch_empty(data))
        assert not list(data.glob("remux-*"))
        results["rust"]["ffmpeg"] = {"uncapped_quality": ordinary, "forced_seek": first_jobs, "forced_resume": resumed_jobs}
        print("Stock Web → Rust quality, bounded scaled seek/resume, and HTTP caps passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true", help="Reuse a pinned reference capture")
    parser.add_argument("--h264", action="store_true", help="Exercise H.264 input and explicit HLS height parameters")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="scaling-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    results = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="scaling-scratch-", dir=WORK) as temp:
            scratch = Path(temp)
            media = scratch / "media"
            fixture.make_assets(media)
            source = render_movie(media, TITLE, ORIGINAL, RUNTIME, h264=args.h264)
            render_movie(media, SMALL, (320, 240), 36)
            results["source"] = {"dimensions": ORIGINAL, "runtime": RUNTIME, "codec": "h264" if args.h264 else "mpeg4", "bytes": source.stat().st_size}
            paired(args, scratch, media, evidence, [p["data_hash"] for p in audio_packets(source)], results)
    finally:
        (evidence / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
