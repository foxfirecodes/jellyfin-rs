# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Replay styled embedded ASS with stock Web's ordinary subtitle setting."""

import argparse
from hashlib import file_digest
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from urllib.parse import parse_qsl, urlencode, urljoin, urlsplit, urlunsplit
import uuid

from audio_conversion import cancel_held_worker, decoded_audio, ffmpeg, ffmpeg_wrapper, job_log, measure_sync, probe, sample
from dual_transcode import reference_jobs
from library_scan import stop as stop_web
from long_remux import click_resume, frame, seek
from main10 import quality
from pgs import PgsTrace, select
from remux import HLS, delete, media_urls, negotiate, read, scratch_empty
from scaling import item_id
from smoke import (OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status,
                   fixture, listen_port, resume_position, rust_server, until, upstream, web_login)
from subtitle_selection import preferences
from video_transcode import audio_packets
from PIL import Image

TITLE = "Waymarks"
RUNTIME = 306
DEEP, CLEAR, GAP = 188, 266, 24
FONT = ROOT / "assets/material-icons/MaterialIcons-Regular.ttf"
SCRIPT = r"""[Script Info]
ScriptType: v4.00+
PlayResX: 1920
PlayResY: 1080
ScaledBorderAndShadow: yes

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Gold,Material Icons,115,&H0000FFFF,&H0000FFFF,&H001020A0,&H00000000,0,0,0,0,100,100,14,0,1,5,0,5,24,24,24,1
Style: Cyan,Material Icons,140,&H00FFFF00,&H00FFFF00,&H00302080,&H00000000,0,0,0,0,100,100,16,0,1,6,0,5,24,24,24,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.00,0:00:17.00,Gold,,0,0,0,,{\pos(450,280)}""" + "\ue88a\ue145\ue87c\n" + r"""Dialogue: 0,0:00:36.00,0:04:07.00,Cyan,,0,0,0,,{\pos(1390,705)}""" + "\ue8b6\ue5c8\ue86c\n"


def make_source(scratch, media):
    fixture.make_assets(media)
    folder = media / "Movies" / TITLE
    folder.mkdir()
    script, loop = scratch / "signs.ass", scratch / "loop.mp4"
    script.write_text(SCRIPT)
    fixture.render("-f", "lavfi", "-i", "color=c=0x182230:s=160x90:r=24",
                   "-vf", "drawbox=w=4:h=4:color=white:t=fill:enable='lt(mod(t,2),0.5)',scale=1920:1080",
                   "-t", "6", "-filter_threads", "2", "-c:v", "libx264", "-threads:v", "2", "-preset", "ultrafast",
                   "-pix_fmt", "yuv420p", "-g", "48", "-bf", "0", "-sc_threshold", "0",
                   "-b:v", "4M", "-minrate", "4M", "-maxrate", "4M", "-bufsize", "8M", "-x264-params", "nal-hrd=cbr",
                   str(loop))
    movie = folder / f"{TITLE}.mkv"
    fixture.render("-stream_loop", "-1", "-i", str(loop), "-f", "lavfi", "-i",
                   r"aevalsrc=0.22*sin(2*PI*880*t)*lt(mod(t\,2)\,0.5):s=48000", "-i", str(script),
                   "-map", "0:v", "-map", "1:a", "-map", "2:s", "-t", str(RUNTIME),
                   "-c:v", "copy", "-c:a", "aac", "-ac", "2", "-c:s", "copy", "-attach", str(FONT),
                   "-metadata:s:t:0", "mimetype=application/x-truetype-font",
                   "-metadata:s:a:0", "language=eng", "-metadata:s:s:0", "language=eng",
                   "-metadata:s:s:0", "title=Waymarks signs", "-disposition:s:0", "forced", str(movie))
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><lockdata>true</lockdata></movie>")
    return movie


class AssTrace(PgsTrace):
    def __init__(self, *args):
        super().__init__(*args)
        self.caption_responses = []

    def observe(self, message):
        super().observe(message)
        if message.get("method") == "Target.attachedToTarget":
            session = message["params"]["sessionId"]
            for method in ("Network.enable", "Runtime.runIfWaitingForDebugger"):
                self.serial += 1
                self.connection.send(json.dumps({"id": self.serial, "method": method, "sessionId": session}))
        if message.get("method") != "Network.responseReceived":
            return
        response = message["params"]["response"]
        path = urlsplit(response["url"]).path
        if any(part in path.lower() for part in ("/subtitles/", "/attachments/", "/fallbackfont/")):
            self.caption_responses.append({"path": path, "status": response["status"], "mime": response["mimeType"]})


def pixel_state(browser):
    # The decoded picture excludes the Web client's separate ASS renderer.
    return browser.js("""(() => {
        const video = document.querySelector('video');
        if (!video || !video.videoWidth || video.readyState < 2 || video.seeking || video.paused) return null;
        const canvas = document.createElement('canvas');
        canvas.width = 480;
        canvas.height = 270;
        const ctx = canvas.getContext('2d', {willReadFrequently: true});
        ctx.drawImage(video, 0, 0, 480, 270);
        const {data} = ctx.getImageData(0, 0, 480, 270);
        const counts = {gold: 0, cyan: 0};
        const boxes = {gold: [480,270,0,0], cyan: [480,270,0,0]};
        for (let i = 0; i < data.length; i += 4) {
            const [r,g,b] = [data[i],data[i+1],data[i+2]];
            const color = r > 180 && g > 160 && b < 85 ? 'gold' : r < 90 && g > 160 && b > 160 ? 'cyan' : null;
            if (!color) continue;
            const x = (i / 4) % 480, y = Math.floor(i / 4 / 480);
            counts[color]++;
            const box = boxes[color];
            box[0] = Math.min(box[0], x); box[1] = Math.min(box[1], y);
            box[2] = Math.max(box[2], x); box[3] = Math.max(box[3], y);
        }
        const visible = Object.keys(counts).filter(k => counts[k] > 50);
        return {seconds: video.currentTime, width: video.videoWidth, height: video.videoHeight, counts, boxes, visible};
    })()""")


def capture(browser, evidence, name, seconds, expected):
    def matching():
        point = pixel_state(browser)
        if point and seconds - 2 < point["seconds"] < seconds + 18 and point["visible"] == expected:
            return point
    result = until(f"Did not see {expected} in decoded video near {seconds}s", matching, 32)
    for color in expected:
        x0, y0, x1, y1 = result["boxes"][color]
        assert (30 < x0 < x1 < 190 and 25 < y0 < y1 < 110) if color == "gold" else (
            250 < x0 < x1 < 444 and 125 < y0 < y1 < 222), result
    browser.snap(evidence / f"{name}.png")
    return result


def burn_in_setting(browser, evidence):
    until("Stock Web did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
    browser.click("button[aria-controls='app-user-menu']")
    browser.click("#app-user-menu a[href*='mypreferencesmenu']")
    browser.click("a[href*='mypreferencessubtitles']")
    until("Web subtitle settings did not load", lambda: browser.js("document.querySelector('#selectSubtitleBurnIn')?.checkVisibility()"))
    setting = browser.js("""(() => {
        const choice = document.querySelector('#selectSubtitleBurnIn');
        const previous = choice.value;
        choice.value = 'allcomplexformats';
        choice.dispatchEvent(new Event('change', {bubbles: true}));
        return {previous, selected: choice.options[choice.selectedIndex].textContent.trim()};
    })()""")
    browser.snap(evidence / "burn-in-setting.png")
    browser.click(".subtitlesettings .btnSave")
    until("Subtitle settings did not save", lambda: browser.js("true") and any(
        row["path"].lower().endswith("/configuration") and row.get("status") == 204 for row in browser.network))
    return setting


def open_movie(browser, item):
    browser.open_movie(item, TITLE)
    browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")


def open_resume(browser, item):
    browser.invoke("Page.navigate", url=browser.origin + "/web/#/home")
    click_resume(browser, item)


def stop(browser):
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
    return stop_web(browser)


def shown_external(browser, path):
    browser.snap(path)
    with Image.open(path) as image:
        crop = image.convert("RGB").crop((145, 185, 520, 390))
        return sum(r > 180 and g > 160 and b < 85 for r, g, b in crop.get_flattened_data())


def observe_default(args, scratch, evidence, server, item, result):
    evidence.mkdir(parents=True)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=AssTrace) as browser:
        browser.invoke("Target.setAutoAttach", autoAttach=True, waitForDebuggerOnStart=True, flatten=True,
                       filter=[{"type": "worker"}, {"exclude": True}])
        web_login(browser, server)
        open_movie(browser, item)
        result["pixels"] = capture(browser, evidence, "auto-decoded", 2, [])
        result["offer"] = offer = browser.offers_read()[-1]
        result["profile_requests"] = browser.profile_requests
        result["caption_responses"] = browser.caption_responses
        assert offer["default"] == 2 and any(p["Format"] == "ass" for p in browser.profile_requests[-1]["subtitle_profiles"])
        assert offer["direct"] and offer["default"] == 2 and offer["tracks"][0]["DeliveryMethod"] == "External", offer
        until("Stock Web did not retrieve ASS and the embedded font", lambda: browser.js("true") and
              any(row["path"].lower().endswith("stream.ass") and row["status"] == 200 for row in browser.caption_responses)
              and any("/attachments/" in row["path"].lower() and row["status"] == 200 for row in browser.caption_responses), 12)
        result["rendered_gold_pixels"] = until("Browser did not render the embedded-font cue", lambda:
            (count := shown_external(browser, evidence / "external-render.png")) > 100 and count, 12)
        result["stop"] = stop(browser)
        assert result["stop"]["method"] == "DirectPlay"


def visit(args, scratch, evidence, server, item, audio, result, *, saved=0):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=AssTrace) as browser:
        web_login(browser, server)
        result["setting"] = burn_in_setting(browser, evidence)
        if saved:
            open_resume(browser, item)
        else:
            open_movie(browser, item)
        try:
            result["initial"] = capture(browser, evidence, "initial", saved / 10_000_000 if saved else 2,
                                        ["cyan"] if saved else ["gold"])
            before = decoded_audio(browser)
            until("Chromium did not decode audio", lambda: decoded_audio(browser) > before)
            result["burn_offer"] = offer = browser.offers_read()[-1]
            assert not offer["direct"] and offer["default"] == 2 and offer["options"]["SubtitleMethod"] == "Encode", offer
            assert offer["tracks"][0]["Codec"].lower() == "ass" and offer["tracks"][0]["DeliveryMethod"] == "Encode", offer
            assert "ass" not in {p["Format"] for p in browser.profile_requests[-1]["subtitle_profiles"]}
            if not saved:
                result["quality_menu"] = quality(browser, evidence, "1.5 Mbps")
                result["scaled"] = capture(browser, evidence, "scaled", 3, ["gold"])
                assert (result["scaled"]["width"], result["scaled"]["height"]) == (1280, 720), result["scaled"]
                assert max(abs(a - b) for a, b in zip(result["initial"]["boxes"]["gold"],
                                                     result["scaled"]["boxes"]["gold"])) <= 6
                for name, point, visible in (("gap", GAP, []), ("deep", DEEP, ["cyan"]),
                                             ("cleared", CLEAR, []), ("backward", DEEP, ["cyan"])):
                    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
                    seek(browser, point / RUNTIME)
                    frame(browser, point)
                    result[name] = capture(browser, evidence, name, point, visible)
                    if name == "deep":
                        result["delivered"] = sample(browser, evidence, clips, "delivery", point,
                                                     save_parts=True, read_media=browser.fragment_body)
            result["stop"] = stop(browser)
            result["saved_ticks"] = resume_position(server, item)
            assert result["stop"]["method"] == "Transcode" and result["stop"]["position_ticks"] == result["saved_ticks"]
            if saved:
                # Cold Auto playback uses the same burn-in setting and position. Switch Off at Auto.
                open_resume(browser, item)
                capture(browser, evidence, "before-off", result["saved_ticks"] / 10_000_000, ["cyan"])
                result["off_offer"] = off = select(browser, "Off", -1)
                assert off["direct"] and off["hls"] != "hls", off
                result["off"] = capture(browser, evidence, "off", saved / 10_000_000, [])
                assert any(row["path"].lower().endswith("/stream.mkv") and row.get("status") == 206
                           for row in browser.network), browser.network
                result["off_stop"] = stop(browser)
                assert result["off_stop"]["method"] == "DirectPlay"
        finally:
            result.update(requests=browser.profile_requests, offers=browser.offers_read(),
                          caption_responses=browser.caption_responses, media_requests=browser.screens,
                          reports=browser.network)
    if not saved:
        clip = clips / "delivery.mp4"
        video, sound = probe(clip, "-show_entries", "stream=codec_name,width,height,channels,sample_rate")["streams"]
        assert video["codec_name"] == "h264" and (video["width"], video["height"]) == (1280, 720), video
        assert sound["codec_name"] == "aac", sound
        packets = audio_packets(clip)
        hashes = [p["data_hash"] for p in packets]
        assert any(audio[i:i + len(hashes)] == hashes for i, digest in enumerate(audio) if digest == hashes[0])
        result["media"] = {"video": video, "audio": sound, "copied_packets": len(hashes)} | measure_sync(
            clip, float(packets[0]["pts_time"]), min_flashes=2)
        result["media"]["cyan_pixels_by_fragment"] = [
            cyan_pixels(ffmpeg(clips / f"delivery-{ordinal}.mp4", "-an", "-frames:v", "1", "-vf", "scale=480:270,format=rgb24",
                               "-f", "rawvideo")) for ordinal in range(2)]
        assert min(result["media"]["cyan_pixels_by_fragment"]) > 50, result["media"]


def set_preferences(server):
    preferences(server, SubtitleMode="OnlyForced", SubtitleLanguagePreference="eng", AudioLanguagePreference="eng")


def cyan_pixels(raw):
    with Image.frombytes("RGB", (480, 270), raw) as image:
        return sum(r < 90 and g > 160 and b > 160 for r, g, b in image.get_flattened_data())


def without_token(url):
    parts = urlsplit(url)
    query = [(key, value) for key, value in parse_qsl(parts.query) if key.lower() != "apikey"]
    return urlunsplit(parts._replace(query=urlencode(query)))


def worker_checks(server, port, data, scratch, jobs, hold, logs):
    item = item_id(server, TITLE)
    profile = {"DirectPlayProfiles": [{"Type": "Video", "Container": "mkv", "VideoCodec": "h264", "AudioCodec": "aac"}],
               "TranscodingProfiles": [{**HLS, "VideoCodec": "h264"}]}

    def plan(viewer, **options):
        response = negotiate(viewer, item, DeviceProfile=profile, SubtitleStreamIndex=2, **options)
        source, = response["MediaSources"]
        master = urljoin(viewer.origin, source["TranscodingUrl"])
        manifest = urljoin(master, read(master).decode().splitlines()[-1])
        init, parts = media_urls(manifest, read(manifest).decode())
        return response["PlaySessionId"], manifest, init, parts

    decision = negotiate(server, item, DeviceProfile=profile, SubtitleStreamIndex=2, EnableTranscoding=False)
    assert decision["ErrorCode"] == "NoCompatibleStream", decision
    play, manifest, _, parts = plan(server)
    cut = len(parts) // 2

    def active(pattern):
        def ready(pid):
            log = logs / f"{pid}.log"
            return log.is_file() and re.search(pattern, log.read_text(errors="replace"))
        return ready

    cancel_held_worker(server, port, data, play, parts[cut], jobs, hold, running=active(r"Stream #0:2 -> #0:0 \(copy\)"))
    extraction = job_log(jobs)[-1]
    assert extraction["subtitle"] == "copy" and extraction["streams"] == ["0:2", "0:t?"], extraction
    expect_status(404, read, manifest)

    play, manifest, init, parts = plan(server)
    header = read(init)
    compact, = [path for path in data.glob("remux-*/*/subtitle.mks") if path.stat().st_nlink == 1]
    attachment = probe(compact, "-select_streams", "t", "-show_entries", "stream=codec_name,extradata_size:stream_tags")
    font, = attachment["streams"]
    assert font["codec_name"] == "ttf" and font["extradata_size"] == FONT.stat().st_size, attachment
    compact_bytes = compact.stat().st_size
    assert compact_bytes < FONT.stat().st_size + 8192, compact_bytes
    positive = scratch / "burned.mp4"
    positive.write_bytes(header + read(parts[cut]))
    color = "scale=480:270,format=rgb24"
    positive_pixels = cyan_pixels(ffmpeg(positive, "-an", "-frames:v", "1", "-vf", color, "-f", "rawvideo"))
    assert positive_pixels > 100, positive_pixels

    # Render without the attachment under an empty system font config. That makes this control
    # independent of whether another host happens to have Material Icons installed.
    bare = scratch / "bare.mks"
    fixture.render("-i", str(compact), "-map", "0:s:0", "-c:s", "copy", "-f", "matroska", str(bare))
    fonts = scratch / "fonts.conf"
    fonts.write_text('<?xml version="1.0"?><!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd"><fontconfig/>')
    fallback = subprocess.check_output([
        "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=c=0x182230:s=480x270:r=24",
        "-vf", "setpts=PTS+188/TB,subtitles=filename=bare.mks,format=rgb24", "-frames:v", "1", "-f", "rawvideo", "-",
    ], cwd=scratch, env={**os.environ, "FONTCONFIG_FILE": str(fonts)})
    negative_pixels = cyan_pixels(fallback)
    assert negative_pixels == 0, negative_pixels

    cancel_held_worker(server, port, data, play, parts[cut + 4], jobs, hold,
                       running=active(r"fontselect:.*MaterialIcons-Regular"))
    encode = job_log(jobs)[-1]
    font_log = next(line.strip() for line in (logs / f"{encode['pid']}.log").read_text().splitlines()
                    if "fontselect:" in line and "MaterialIcons-Regular" in line)
    assert encode["video"] == "libx264" and encode["audio"] == "copy" and encode["hwaccel"] is None, encode
    expect_status(404, read, manifest)

    other = fixture.Server(port)
    other_id = other.sign_in(OBSERVER, OBSERVER_PASSWORD)
    external_profile = {**profile, "SubtitleProfiles": [{"Format": "ass", "Method": "External"}]}
    source, = negotiate(other, item, DeviceProfile=external_profile, SubtitleStreamIndex=2)["MediaSources"]
    assert source["SupportsDirectPlay"]
    ass, = [stream["DeliveryUrl"] for stream in source["MediaStreams"] if stream["Type"] == "Subtitle"]
    font_url, = [entry["DeliveryUrl"] for entry in source["MediaAttachments"]]
    assert b"Material Icons" in read(urljoin(other.origin, ass))
    assert read(urljoin(other.origin, font_url)) == FONT.read_bytes()
    mine, playlist_a, _, _ = plan(server)
    theirs, playlist_b, _, _ = plan(other)
    expect_status(401, read, without_token(playlist_a))
    expect_status(404, read, without_token(playlist_a), Authorization=other.auth)
    delete(server, mine)
    expect_status(404, read, playlist_a)
    assert read(playlist_b).startswith(b"#EXTM3U")
    server.call(f"/Users/{other_id}/Policy", {"EnableAllFolders": False, "EnabledFolders": []})
    expect_status(404, read, urljoin(other.origin, ass))
    expect_status(404, read, urljoin(other.origin, font_url))
    expect_status(404, negotiate, other, item, DeviceProfile=profile, SubtitleStreamIndex=2)
    expect_status(404, read, playlist_b)
    delete(other, theirs)
    until("Subtitle assets survived cancellation", lambda: scratch_empty(data))
    return {"extracted_font": font, "compact_bytes": compact_bytes, "present_font_pixels": positive_pixels,
            "missing_font_pixels": negative_pixels, "cancelled_extraction": extraction, "cancelled_encode": encode,
            "font_selection_log": font_log, "other_offer_survived_stop": True, "revoked_offer_http_status": 404}


def replay_rust(args, scratch, evidence, media, web, audio, result):
    scratch.mkdir()
    evidence.mkdir()
    binary, port, data = args.server.resolve(), listen_port(), scratch / "db"
    create_accounts(binary, data, admin=True)
    logs = scratch / "ffmpeg-logs"
    env, jobs, hold = ffmpeg_wrapper(scratch, encoder_option="-copyts", debug_logs=logs)

    def start():
        return rust_server(binary, port, data, media / "Movies", web, evidence, env=env)

    with start() as server:
        server.sign_in()
        set_preferences(server)
        auth, item = server.auth, item_id(server, TITLE)
        observe_default(args, scratch / "auto", evidence / "auto", server, item, result.setdefault("auto", {}))
        until("Default-profile Stop left ASS assets", lambda: scratch_empty(data))
        visit(args, scratch / "first", evidence / "seek", server, item, audio, result.setdefault("seek", {}))
        until("Stop left ASS assets", lambda: scratch_empty(data))
    assert not list(data.glob("remux-*"))
    with start() as server:
        server.auth = auth
        saved = result["seek"]["saved_ticks"]
        assert saved > 0 and resume_position(server, item_id(server, TITLE)) == saved
        visit(args, scratch / "second", evidence / "resume", server, item, audio, result.setdefault("resume", {}), saved=saved)
        until("Stop or Off left ASS assets", lambda: scratch_empty(data))
        result["jobs"] = job_log(jobs)
        encodes = [job for job in result["jobs"] if job["video"] == "libx264"]
        assert all(job["audio"] == "copy" and job["hwaccel"] is None and "subtitles=filename=subtitle.mks" in job["trim"]
                   for job in encodes), encodes
        spans = [(float(job["seek"] or 0), float(job["end"])) for job in encodes]
        result["max_input_window"] = max(end - start for start, end in spans)
        assert result["max_input_window"] <= 7.1 and any(abs(start - DEEP) < 10 for start, _ in spans), spans
        result["http"] = worker_checks(server, port, data, scratch, jobs, hold, logs)
    assert not list(data.glob("remux-*"))
    print("Stock Web → Rust ASS burn-in, seeks, restart resume, Off and worker cleanup passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="ass-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="ass-scratch-", dir=WORK) as directory:
            scratch = Path(directory)
            media = scratch / "media"
            source = make_source(scratch, media)
            with source.open("rb") as stream:
                result["sha256"] = file_digest(stream, "sha256").hexdigest()
            result["source"] = probe(source, "-show_entries", "stream=index,codec_type,codec_name,width,height:stream_tags")
            audio = [packet["data_hash"] for packet in audio_packets(source)]
            container = "jellyfin-rs-ass-" + uuid.uuid4().hex[:8]
            with upstream(scratch, media, container=container) as (server, web):
                if not args.rust_only:
                    item = item_id(server, TITLE)
                    set_preferences(server)
                    pinned = result["pinned"] = {"seek": {}, "resume": {}}
                    try:
                        observe_default(args, scratch / "auto", evidence / "pinned/auto", server, item, pinned.setdefault("auto", {}))
                        print("Pinned stock Web Auto used external ASS and fetched its font", flush=True)
                        visit(args, scratch / "first", evidence / "pinned/seek", server, item, audio, pinned["seek"])
                        saved = pinned["seek"]["saved_ticks"]
                        fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
                        server.wait_until_ready()
                        assert saved > 0 and resume_position(server, item) == saved
                        visit(args, scratch / "second", evidence / "pinned/resume", server, item, audio, pinned["resume"], saved=saved)
                    finally:
                        pinned["ffmpeg"] = reference_jobs(container, TITLE)
                    print("Pinned stock Web burn-in, seeks, restart resume and Off passed", flush=True)
            if not args.reference_only:
                replay_rust(args, scratch / "rust", evidence / "rust", media, web, audio, result.setdefault("rust", {}))
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
