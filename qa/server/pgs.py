# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Compare selected Blu-ray bitmap subtitle burn-in in unmodified Jellyfin Web."""

import argparse
import json
from pathlib import Path
import re
import struct
import subprocess
import tempfile
from urllib.parse import parse_qs, urljoin, urlsplit
import uuid

from audio_conversion import cancel_held_worker, decoded_audio, ffmpeg, ffmpeg_wrapper, job_log, measure_sync, probe, sample
from dual_transcode import reference_jobs
from high_framerate import CadenceTrace
from library_scan import stop
from long_remux import click_resume, frame, seek
from remux import HLS, delete, media_urls, negotiate, read, scratch_empty
from scaling import item_id
from smoke import (ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, fixture, listen_port,
                   resume_position, rust_server, until, upstream, web_login)
from subtitle_selection import preferences
from video_transcode import audio_packets

TITLE = "Harbor"
LATE = "Mooring"
RUN_TIME = 306
DEEP = 188
CLEAR = 266
WIDTH, HEIGHT = 1920, 1080
PATCHES = {
    "gold": ((192, 790, 420, 72), (210, 146, 32)),
    "cyan": ((680, 840, 560, 96), (170, 25, 165)),
    "magenta": ((1250, 700, 420, 72), (100, 228, 207)),
}


def write_pgs(path, cues, *, forced=False):
    # A tiny synthetic fixture writer. Each display set has an epoch start,
    # one indexed-color object, a palette, and an explicit empty composition to clear it.
    with path.open("wb") as stream:
        def segment(at, kind, data=b""):
            stream.write(struct.pack(">2sIIBH", b"PG", at * 90_000, at * 90_000, kind, len(data)))
            stream.write(data)

        def pcs(number, objects):
            return struct.pack(">HHBHBBB", WIDTH, HEIGHT, 0x20, number, 0x80 if objects else 0, 0, 0) + bytes([objects])

        for i, (start, end, name) in enumerate(cues):
            (x, y, w, h), (luma, cr, cb) = PATCHES[name]
            segment(start, 0x16, pcs(i * 2, 1) + struct.pack(">HBBHH", 0, 0, 0x40 if forced else 0, x, y))
            segment(start, 0x17, struct.pack(">BBHHHH", 1, 0, x, y, w, h))
            segment(start, 0x14, bytes([0, 0, 0, 16, 128, 128, 0, 1, luma, cr, cb, 255, 2, 235, 128, 128, 255]))

            def run(length, color):
                return (0xC000 | length).to_bytes(2, "big") + bytes([color])

            row = b"\0" + run(w // 4, 2) + b"\0" + run(w - w // 4, 1) + b"\0\0"
            raster = row * h
            segment(start, 0x15, b"\0\0\0\xc0" + (len(raster) + 4).to_bytes(3, "big") + struct.pack(">HH", w, h) + raster)
            segment(start, 0x80)
            segment(end, 0x16, pcs(i * 2 + 1, 0))
            segment(end, 0x80)


def make_source(scratch, media):
    fixture.make_assets(media)
    folder = media / "Movies" / TITLE
    folder.mkdir()
    forced, alternate, loop = (scratch / name for name in ("forced.sup", "alternate.sup", "loop.mp4"))
    write_pgs(forced, ((1, 17, "gold"), (36, 247, "cyan")), forced=True)
    write_pgs(alternate, ((1, 17, "magenta"), (36, 247, "magenta")))
    fixture.render("-f", "lavfi", "-i", "color=c=0x182230:s=160x90:r=24",
                   "-vf", "drawbox=w=4:h=4:color=white:t=fill:enable='lt(mod(t,2),0.5)',scale=1920:1080",
                   "-t", "6", "-filter_threads", "2", "-c:v", "libx264", "-threads:v", "2", "-preset", "ultrafast",
                   "-pix_fmt", "yuv420p", "-g", "48", "-bf", "0", "-sc_threshold", "0", str(loop))
    movie = folder / f"{TITLE}.mkv"
    fixture.render("-stream_loop", "-1", "-i", str(loop), "-f", "lavfi", "-i",
                   r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000",
                   "-itsoffset", "1", "-i", str(forced), "-itsoffset", "1.5", "-i", str(alternate),
                   "-map", "0:v", "-map", "1:a", "-map", "2:s", "-map", "3:s",
                   "-t", str(RUN_TIME), "-c:v", "copy", "-c:a", "aac", "-ac", "2", "-c:s", "copy",
                   "-metadata:s:a:0", "language=eng", "-metadata:s:s:0", "language=eng", "-metadata:s:s:0", "title=Harbor signs",
                   "-metadata:s:s:1", "language=fra", "-metadata:s:s:1", "title=Harbor alternate",
                   "-disposition:s:0", "forced", "-disposition:s:1", "0", str(movie))
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><lockdata>true</lockdata></movie>")
    late = scratch / "late.sup"
    write_pgs(late, ((0, 16, "gold"),), forced=True)
    fixture.render("-i", str(movie), "-itsoffset", "100", "-i", str(late),
                   "-map", "0:0", "-map", "0:1", "-map", "1:s", "-c", "copy",
                   "-t", "130", "-metadata:s:s:0", "language=eng", "-disposition:s:0", "forced",
                   str(media / "Movies" / f"{LATE}.mkv"))
    return movie


def wire(source):
    query = parse_qs(urlsplit(source.get("TranscodingUrl") or "").query)
    fields = ("Index", "Type", "Codec", "Language", "DisplayTitle", "Title", "IsForced", "IsDefault", "IsExternal",
              "IsTextSubtitleStream", "SupportsExternalStream", "DeliveryMethod", "Score")
    return {"default": source.get("DefaultSubtitleStreamIndex"), "audio": source.get("DefaultAudioStreamIndex"),
            "direct": source["SupportsDirectPlay"], "direct_stream": source["SupportsDirectStream"],
            "transcoding": source["SupportsTranscoding"], "hls": source.get("TranscodingSubProtocol"),
            "options": {key: value[0] for key, value in query.items() if key in (
                "SubtitleStreamIndex", "SubtitleMethod", "SubtitleCodec", "TranscodeReasons", "VideoCodec",
                "AllowVideoStreamCopy", "AudioCodec", "AudioStreamIndex", "StartTimeTicks", "MaxFramerate",
            )},
            "tracks": [{key: track.get(key) for key in fields} for track in source["MediaStreams"] if track["Type"] == "Subtitle"]}


class PgsTrace(CadenceTrace):
    def __init__(self, *args):
        super().__init__(*args)
        self.profile_requests = []
        self.screens = []

    def observe(self, message):
        super().observe(message)
        if message.get("method") != "Network.requestWillBeSent":
            return
        request = message["params"]["request"]
        path = urlsplit(request["url"]).path.lower()
        if path.endswith("/playbackinfo") and request.get("postData"):
            body = json.loads(request["postData"])
            profile = body["DeviceProfile"]
            self.profile_requests.append({
                "subtitle": body.get("SubtitleStreamIndex"), "direct_allowed": body.get("EnableDirectPlay"),
                "subtitle_profiles": profile["SubtitleProfiles"],
                "mkv": [p for p in profile["DirectPlayProfiles"] if "mkv" in p.get("Container", "").split(",")],
            })
        elif path.endswith((".m3u8", "/stream.mkv", "/activeencodings")) or "/subtitles/" in path:
            query = parse_qs(urlsplit(request["url"]).query)
            keys = ("SubtitleStreamIndex", "SubtitleMethod", "SubtitleCodec", "TranscodeReasons", "AudioCodec", "VideoCodec")
            self.screens.append({"path": path, "method": request["method"],
                                 "options": {k: query[k][0] for k in keys if k in query}})

    def offers_read(self):
        return [wire(source) for request in self.offers.copy()
                for source in json.loads(self.response_body(request))["MediaSources"]]


def pixel_state(browser):
    points = [[(x + w / 2) / WIDTH, (y + h / 2) / HEIGHT] for (x, y, w, h), _ in PATCHES.values()]
    # Canvas reads the decoded video element, independent of Web's overlay UI.
    record = browser.js("""(() => {
        const video = document.querySelector('video');
        if (!video || !video.videoWidth || video.readyState < 2 || video.seeking || video.paused) return null;
        const canvas = document.createElement('canvas');
        canvas.width = video.videoWidth;
        canvas.height = video.videoHeight;
        const ctx = canvas.getContext('2d', {willReadFrequently: true});
        ctx.drawImage(video, 0, 0);
        const rgb = POINTS.map(([x,y]) => [...ctx.getImageData(
            Math.floor(x * canvas.width), Math.floor(y * canvas.height), 1, 1).data].slice(0, 3));
        return {seconds: video.currentTime, width: video.videoWidth, height: video.videoHeight, rgb};
    })()""".replace("POINTS", json.dumps(points)))
    if record:
        (r, g, b), (rc, gc, bc), (rm, gm, bm) = record["rgb"]
        record["visible"] = [k for k, shown in (("gold", r > 160 and g > 160 and b < 100),
                             ("cyan", rc < 100 and gc > 150 and bc > 150),
                             ("magenta", rm > 150 and gm < 100 and bm > 150)) if shown]
    return record


def capture(browser, evidence, name, seconds, expected, *, margin=14):
    def matching():
        result = pixel_state(browser)
        if (result and seconds - 2 < result["seconds"] < seconds + margin and result["visible"] == expected):
            return result
    result = until(f"Did not see {expected} pixels at {seconds}s", matching, 28)
    browser.snap(evidence / f"{name}.png")
    return result


def select(browser, text, index):
    count = len(browser.offers)
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=440, y=740)
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=600, y=803)
    browser.click(".btnSubtitles")
    browser.select(f"[...document.querySelectorAll('.actionSheetMenuItem')].find(e => e.checkVisibility() && e.innerText.includes({json.dumps(text)}))")
    until("Stock Web did not renegotiate the selected track", lambda: browser.js("true") and len(browser.offers) > count)
    offer = browser.offers_read()[-1]
    assert offer["default"] == index, offer
    return offer


def visit(args, scratch, evidence, server, result, audio, *, saved=0, rust=False):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    item = item_id(server, TITLE)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=PgsTrace) as browser:
        web_login(browser, server)
        if saved:
            click_resume(browser, item)
        else:
            browser.open_movie(item, TITLE)
            browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        try:
            time = saved / 10_000_000 if saved else 2
            expected = (["cyan"] if rust else []) if saved else ["gold"]
            result["initial"] = capture(browser, evidence, "initial", time, expected)
            before = decoded_audio(browser)
            until("Audio did not advance", lambda: decoded_audio(browser) > before)
            def verify_burn():
                offer = browser.offers_read()[-1]
                assert offer["default"] == 2 and not offer["direct"] and not offer["direct_stream"], offer
                assert offer["hls"] == "hls" and offer["options"]["SubtitleMethod"] == "Encode", offer
                assert {t["DeliveryMethod"] for t in offer["tracks"]} == {"Encode"}, offer
                return offer

            result["automatic_offer"] = verify_burn()
            if not saved:
                for name, point, marks in (("gap", 23, []), ("long-cue", DEEP, ["cyan"] if rust else []),
                                            ("cleared", CLEAR, []), ("back-to-long-cue", DEEP, ["cyan"] if rust else [])):
                    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
                    seek(browser, point / RUN_TIME)
                    frame(browser, point)
                    result[name] = capture(browser, evidence, name, point, marks)
                    if name == "long-cue":
                        result["delivered"] = sample(browser, evidence, clips, "sample", point,
                                                     read_media=browser.fragment_body)
            else:
                result["delivered"] = sample(browser, evidence, clips, "sample", time,
                                             read_media=browser.fragment_body)
                off = select(browser, "Off", -1)
                assert off["direct"] and off["hls"] != "hls", off
                result["off"] = capture(browser, evidence, "off", time, [], margin=28)
                alternate = select(browser, "Harbor alternate", 3)
                assert alternate["options"]["SubtitleStreamIndex"] == "3", alternate
                result["alternate-mid-cue"] = capture(browser, evidence, "alternate-mid-cue", time,
                                                      ["magenta"] if rust else [], margin=34)
                browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
                seek(browser, 0)
                result["alternate"] = capture(browser, evidence, "alternate", 2, ["magenta"])
                select(browser, "Harbor signs", 2)
                verify_burn()
                result["forced"] = capture(browser, evidence, "forced", 2, ["gold"])
                assert any(row["path"].lower().endswith("/stream.mkv") and row.get("status") == 206
                           and row.get("content_range") for row in browser.network), browser.network
                assert not any("/subtitles/" in row["path"] for row in browser.screens), browser.screens
            result["stop"] = stop(browser)
            result["saved_ticks"] = resume_position(server, item)
        finally:
            result.update(requests=browser.profile_requests, offers=browser.offers_read(),
                          media_requests=browser.screens, reports=browser.network)
    clip = clips / "sample.mp4"
    video, sound = probe(clip, "-show_entries", "stream=codec_name,width,height,channels,sample_rate")["streams"]
    assert (video["codec_name"], video["width"], video["height"]) == ("h264", WIDTH, HEIGHT), video
    assert (sound["codec_name"], sound["channels"], sound["sample_rate"]) == ("aac", 2, "48000"), sound
    packets = audio_packets(clip)
    hashes = [p["data_hash"] for p in packets]
    assert any(audio[i:i + len(hashes)] == hashes for i, digest in enumerate(audio) if digest == hashes[0]), clip
    result["media"] = {"video": video, "copied_packets": len(hashes)} | measure_sync(
        clip, float(packets[0]["pts_time"]), min_flashes=2)


def subtitle_preferences(server):
    item = item_id(server, TITLE)
    route = f"/Items/{item}/PlaybackInfo"
    result = {}
    for label, mode in (("none", "None"), ("only_forced", "OnlyForced")):
        preferences(server, SubtitleMode=mode, SubtitleLanguagePreference="eng", AudioLanguagePreference="eng")
        current = result[label] = wire(server.call(route)["MediaSources"][0])
        assert current["default"] == (None if mode == "None" else 2), current
        assert [(t["Index"], t["Codec"], t["Language"], t["IsForced"], t["IsExternal"], t["IsTextSubtitleStream"])
                for t in current["tracks"]] == [
                    (2, "PGSSUB", "eng", True, False, False), (3, "PGSSUB", "fra", False, False, False)], current
    return result


def worker_checks(server, port, data, scratch, jobs, hold, debug, late):
    item = item_id(server, TITLE)
    profile = {"DirectPlayProfiles": [{"Type": "Video", "Container": "mkv", "VideoCodec": "h264", "AudioCodec": "aac"}],
               "TranscodingProfiles": [{**HLS, "VideoCodec": "h264"}],
               "CodecProfiles": [{"Type": "Video", "Codec": "h264", "Conditions": [
                   {"Property": "Width", "Condition": "LessThanEqual", "Value": "960", "IsRequired": True}]}]}
    impossible = negotiate(server, item, DeviceProfile=profile, SubtitleStreamIndex=2, EnableTranscoding=False)
    assert impossible["ErrorCode"] == "NoCompatibleStream", impossible

    def offer(item_id=item, **options):
        response = negotiate(server, item_id, DeviceProfile=profile, SubtitleStreamIndex=2, **options)
        source, = response["MediaSources"]
        master = urljoin(server.origin, source["TranscodingUrl"])
        manifest = urljoin(master, read(master).decode().splitlines()[-1])
        init, parts = media_urls(manifest, read(manifest).decode())
        return response["PlaySessionId"], manifest, init, parts

    def active(pattern):
        def check(pid):
            log = debug / f"{pid}.log"
            return log.is_file() and re.search(pattern, log.read_text(errors="replace"))
        return check

    play, manifest, _, parts = offer()
    cancel_held_worker(server, port, data, play, parts[31], jobs, hold, running=active(r"Stream #0:2 -> #0:0 \(copy\)"))
    extraction = job_log(jobs)[-1]
    assert extraction["subtitle"] == "copy" and extraction["streams"] == ["0:2"], extraction
    expect_status(404, read, manifest)

    play, manifest, init, parts = offer()
    header = read(init)
    def decoded_pixels(header, fragment, name, x, y, *, gold=False):
        clip = scratch / f"{name}.mp4"
        clip.write_bytes(header + read(fragment))
        metadata, = probe(clip, "-select_streams", "v", "-show_entries", "stream=width,height")["streams"]
        assert metadata == {"width": 960, "height": 540}, metadata
        frames = probe(clip, "-select_streams", "v", "-show_frames", "-show_entries", "frame=best_effort_timestamp_time")["frames"]
        rgb = ffmpeg(clip, "-an", "-vf", f"format=rgb24,crop=1:1:{x}:{y}",
                     "-fps_mode", "passthrough", "-enc_time_base", "1:90000", "-f", "rawvideo")
        assert len(rgb) == len(frames) * 3
        samples = [(float(frame["best_effort_timestamp_time"]), list(rgb[3*i:3*i+3]))
                   for i, frame in enumerate(frames)]
        color = (lambda r, g, b: r > 160 and g > 160 and b < 100) if gold else (
            lambda r, g, b: r < 100 and g > 150 and b > 150)
        return samples, color

    # Initial offset and the expiry clear both fall within a sampled segment.
    points = {}
    for name, index, x, y in (("opens", 0, 201, 413), ("deep", 31, 480, 443), ("expires", 41, 480, 443)):
        samples, color = decoded_pixels(header, parts[index], name, x, y, gold=name == "opens")
        times = [at for at, values in samples if color(*values)]
        assert times, (name, samples[:5])
        points[name] = {"fragment": index, "samples": len(samples), "visible_samples": len(times),
                        "first_visible_pts": times[0], "last_visible_pts": times[-1]}
        if name == "opens":
            assert abs(times[0] - 1.0) < .055, times[0]
        elif name == "expires":
            assert abs(times[-1] - 247.0) < .055 and times[-1] < samples[-1][0], (times[-1], samples[-1])
        else:
            assert len(times) == len(samples), (name, times)

    cancel_held_worker(server, port, data, play, parts[25], jobs, hold, running=active(r"frame=\s*[1-9]\d*"))
    expect_status(404, read, manifest)
    video = job_log(jobs)[-1]
    assert video["graph"] and video["video"] == "libx264", video
    stream, = probe(late, "-select_streams", "s", "-show_entries", "stream=codec_name,width,height")["streams"]
    assert stream == {"codec_name": "hdmv_pgs_subtitle"}, stream
    play, _, init, parts = offer(item_id(server, LATE), StartTimeTicks=1_050_000_000)
    samples, color = decoded_pixels(read(init), parts[17], "late", 201, 413, gold=True)
    assert samples[0][0] >= 102 and all(color(*values) for _, values in samples), samples[:3]
    delete(server, play)
    return {"extraction_cancel": extraction, "encoder_cancel": video, "scaled_cue_boundaries": points,
            "late_track": {"probe": stream, "first_visible_pts": samples[0][0], "visible_frames": len(samples)}}


def bounded_jobs(entries, *, extractions):
    copies = [j for j in entries if j["subtitle"] == "copy"]
    assert len(copies) == extractions, entries
    encodes = [j for j in entries if j["graph"]]
    assert encodes and all(j["audio"] == "copy" and j["video"] == "libx264" and j["hwaccel"] is None for j in encodes)
    windows = [(float(j["seek"] or 0), float(j["end"])) for j in encodes if j["end"]]
    assert max(end - start for start, end in windows) <= 7.1, windows
    assert any(abs(start - DEEP) < 10 for start, _ in windows), windows
    return {"extracted_tracks": [j["streams"] for j in copies], "jobs": entries,
            "max_seconds_read": max(end - start for start, end in windows)}


def replay_rust(args, scratch, evidence, media, web, audio, result):
    scratch.mkdir()
    evidence.mkdir()
    binary, port, data = args.server.resolve(), listen_port(), scratch / "db"
    create_accounts(binary, data)
    debug = scratch / "ffmpeg-debug"
    env, jobs, hold = ffmpeg_wrapper(scratch, encoder_option="-copyts", debug_logs=debug)

    def start():
        serve_args = ("--vaapi-device", args.vaapi_device) if args.vaapi_device else ()
        return rust_server(binary, port, data, media / "Movies", web, evidence, env=env, serve_args=serve_args)

    with start() as server:
        server.sign_in()
        auth = server.auth
        result.update(subtitle_preferences(server))
        first = result.setdefault("seek", {})
        visit(args, scratch / "seek", evidence / "seek", server, first, audio, rust=True)
        until("PGS extraction or segment scratch survived Stop", lambda: scratch_empty(data))
    assert not list(data.glob("remux-*"))
    initial = job_log(jobs)
    result["initial_jobs"] = bounded_jobs(initial, extractions=1)
    with start() as server:
        server.auth = auth
        saved = first["saved_ticks"]
        assert saved > 0 and resume_position(server, item_id(server, TITLE)) == saved
        visit(args, scratch / "resume", evidence / "resume", server, result.setdefault("resume", {}), audio, saved=saved, rust=True)
        until("Subtitle switches left temporary media", lambda: scratch_empty(data))
        result["resume_jobs"] = bounded_jobs(job_log(jobs)[len(initial):], extractions=3)
        result["http"] = worker_checks(server, port, data, scratch, jobs, hold, debug, media / "Movies" / f"{LATE}.mkv")
    assert not list(data.glob("remux-*"))
    print("Stock Web → Rust PGS pixels, track switches, seeks, restart resume and worker cleanup passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--vaapi-device", type=Path)
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="pgs-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="pgs-scratch-", dir=WORK) as name:
            scratch = Path(name)
            media = scratch / "media"
            source = make_source(scratch, media)
            audio = [packet["data_hash"] for packet in audio_packets(source)]
            result["input_subtitles"] = probe(source, "-select_streams", "s", "-show_packets", "-show_entries",
                                              "packet=stream_index,pts_time,size")["packets"]
            container = "jellyfin-rs-pgs-" + uuid.uuid4().hex[:8]
            with upstream(scratch, media, container=container) as (server, web):
                if not args.rust_only:
                    item = item_id(server, TITLE)
                    observation = result["upstream"] = {"seek": {}, "resume": {}} | subtitle_preferences(server)
                    try:
                        visit(args, scratch / "seek", evidence / "upstream/seek", server, observation["seek"], audio)
                        fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
                        server.wait_until_ready()
                        saved = observation["seek"]["saved_ticks"]
                        assert saved > 0 and resume_position(server, item) == saved
                        visit(args, scratch / "resume", evidence / "upstream/resume", server, observation["resume"], audio, saved=saved)
                    finally:
                        observation["ffmpeg"] = reference_jobs(container, TITLE)
                    print("Stock Web → pinned PGS selection, observed deep-seek gaps and resume replay passed", flush=True)
            if not args.reference_only:
                replay_rust(args, scratch / "rust", evidence / "rust", media, web, audio, result.setdefault("rust", {}))
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
