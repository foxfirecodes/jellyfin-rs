# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Measure stock Web's surround to stereo AAC downmix with copied H.264."""

import argparse
from array import array
from hashlib import file_digest
import json
import math
import os
from pathlib import Path
import re
import subprocess
import tempfile
from urllib.parse import parse_qs, urljoin, urlsplit
import uuid

from audio_conversion import (SAMPLE_RATE, amplitude, cancel_held_worker, decoded_audio, ffmpeg, ffmpeg_wrapper,
                              job_log, probe, rising_edges, sample, video_slices)
from dual_transcode import reference_jobs
from high_framerate import CadenceTrace
from library_scan import stop
from long_remux import click_resume, frame, seek
from remux import HLS, delete, media_urls, negotiate, read, scratch_empty
from scaling import item_id
from smoke import (OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status,
                   fixture, listen_port, resume_position, rust_server, until, upstream, web_login)
from video_transcode import audio_packets

REORDERED = "Interval"
RUNTIME = 306
FORWARD, BACKWARD = .74, .28
FRONTS_AND_LFE = {"FL": (350, .14), "FR": (550, .14), "FC": (900, .22), "LFE": (80, .18)}
SIDES = {"SL": (650, .19), "SR": (750, .19)}
CHANNELS = FRONTS_AND_LFE | SIDES
# FFmpeg's decoded 7.1 order puts the back pair before the side pair.
TRUEHD_CHANNELS = FRONTS_AND_LFE | {"BL": (450, .16), "BR": (1150, .16)} | SIDES
ALT = 1300
STREAMS = "stream=index,codec_name,profile,channels,channel_layout,sample_rate"
# Default pinned 12.4 on the fixture. Gains are measured against the decoded
# source channels, so the tolerance covers encoder variation at both ends.
PINNED_GAINS = ({"FL": .954, "FR": 0, "FC": .567, "LFE": 0, "SL": .476, "SR": 0},
                {"FL": 0, "FR": .954, "FC": .567, "LFE": 0, "SL": 0, "SR": .477})


def make_source(media, scratch, truehd_bed):
    fixture.make_assets(media)
    title = "Eightfold" if truehd_bed else "Soundfield"
    directory = media / "Movies" / title
    directory.mkdir()
    source = directory / f"{title}.mkv"
    if truehd_bed:
        # Mux a continuous elementary stream. Looping an intermediate Matroska
        # file would reuse millisecond-rounded timestamps for the 40-sample units.
        bed = truehd_bed.read_bytes()
        sequence = scratch / "bed.thd"
        with sequence.open("wb") as stream:
            for _ in range((RUNTIME + 3) // 4):
                stream.write(bed)
        surround = ("-fflags", "+genpts", "-i", str(sequence))
        surround_codec = ("-c:a:0", "copy")
    else:
        expressions = []
        for channel, (frequency, level) in CHANNELS.items():
            gate = r"*lt(mod(t\,2)\,0.5)" if channel == "FC" else ""
            expressions.append(f"{level}*sin(2*PI*{frequency}*t){gate}")
        surround = ("-f", "lavfi", "-i", "aevalsrc=" + "|".join(expressions) + ":s=48000:c=5.1(side)")
        surround_codec = ("-c:a:0", "eac3", "-b:a:0", "640k")
    fixture.render(
        "-f", "lavfi", "-i", "testsrc2=s=320x180:r=24",
        *surround,
        "-f", "lavfi", "-i", f"aevalsrc=0.2*sin(2*PI*{ALT}*t):s=48000:c=stereo",
        "-t", str(RUNTIME), "-map", "0:v", "-map", "1:a", "-map", "2:a",
        "-vf", "drawbox=w=32:h=32:color=black:t=fill,drawbox=w=32:h=32:color=white:t=fill:enable='lt(mod(t,2),0.5)'",
        "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2", "-pix_fmt", "yuv420p", "-g", "48",
        "-sc_threshold", "0", "-bf", "0", *surround_codec,
        "-metadata:s:a:0", "language=eng", "-metadata:s:a:0", "title=Surround room", "-disposition:a:0", "default",
        "-c:a:1", "aac", "-b:a:1", "192k", "-metadata:s:a:1", "language=fra",
        "-metadata:s:a:1", "title=Stereo alternate", "-disposition:a:1", "0", str(source),
    )
    if truehd_bed:
        # A normal Matroska track statistic lets pinned consider H.264 copy when
        # its inferred video bitrate is missing alongside lossless audio.
        packets = probe(source, "-select_streams", "v:0", "-show_packets", "-show_entries", "packet=size")["packets"]
        bps = round(sum(int(packet["size"]) for packet in packets) * 8 / RUNTIME)
        tagged = scratch / "with-track-stats.mkv"
        fixture.render("-i", str(source), "-map", "0", "-c", "copy", "-metadata:s:v:0", f"BPS={bps}", str(tagged))
        tagged.replace(source)
    (directory / "movie.nfo").write_text(f"<movie><title>{title}</title><lockdata>true</lockdata></movie>")
    fixture.render("-i", str(source), "-t", "28", "-map", "0:0", "-map", "0:1",
                   "-c:v", "libx264", "-preset", "veryfast", "-threads", "2", "-g", "48",
                   "-bf", "3", "-sc_threshold", "0", "-c:a", "copy", str(media / "Movies" / f"{REORDERED}.mkv"))
    return source


def pcm(path, track, channels, *options):
    samples = array("f")
    samples.frombytes(ffmpeg(path, "-map", f"0:a:{track}", *options, "-f", "f32le"))
    return [samples[index::channels] for index in range(channels)]


def tones(samples, start, length, frequencies):
    return {name: amplitude(samples[start:start + length], frequency) for name, frequency in frequencies.items()}


def describe_source(source, truehd_bed):
    streams = probe(source, "-show_entries", STREAMS)["streams"]
    surround = streams[1]
    channels = TRUEHD_CHANNELS if truehd_bed else CHANNELS
    codec, layout = ("truehd", "7.1") if truehd_bed else ("eac3", "5.1(side)")
    assert (surround["codec_name"], surround["channel_layout"], surround["channels"], surround["sample_rate"]) == (
        codec, layout, len(channels), "48000"), surround
    assert streams[2]["codec_name"] == "aac" and streams[2]["channel_layout"] == "stereo"
    if truehd_bed:
        assert "atmos" not in (surround.get("profile") or "").lower(), surround
    frequencies = {name: value[0] for name, value in channels.items()}
    all_channels = pcm(source, 0, len(channels), "-t", "1")
    levels = {}
    for (name, (_, expected)), channel in zip(channels.items(), all_channels):
        level = tones(channel, 9600, 9600, frequencies)
        assert abs(level[name] - expected) < .025 and max(level, key=level.get) == name, (name, level)
        assert all(value < .005 for label, value in level.items() if label != name), (name, level)
        levels[name] = level[name]
    with source.open("rb") as data:
        digest = file_digest(data, "sha256").hexdigest()
    return {"title": source.stem, "streams": streams, "source_levels": levels, "sha256": digest,
            "bytes": source.stat().st_size, "channel_frequencies": frequencies}


def fragments(clip, part, source_info, source_slices, *, exact_join):
    slices = video_slices(clip)
    assert slices and any(source_slices[i:i + len(slices)] == slices for i, value in enumerate(source_slices)
                          if value == slices[0]), clip
    measurements = measure_stereo_mix(clip, part, source_info, exact_join=exact_join,
                                      truehd=source_info["streams"][1]["codec_name"] == "truehd",
                                      flash_filter="crop=16:16:8:8,scale=1:1,format=gray")
    return {"matching_h264_slices": len(slices)} | measurements


def measure_stereo_mix(clip, part, source_info, *, exact_join, flash_filter, truehd=False):
    video, audio = probe(clip, "-show_entries", STREAMS)["streams"]
    assert (video["codec_name"], audio["codec_name"], audio["profile"], audio["channels"], audio.get("channel_layout"),
            audio["sample_rate"]) == ("h264", "aac", "LC", 2, "stereo", "48000"), (video, audio)
    packets = audio_packets(clip)
    audio_start = float(packets[0]["pts_time"])
    gaps = [b["dts"] - a["dts"] - a["duration"] for a, b in zip(packets, packets[1:])]
    if exact_join:
        assert gaps and set(gaps) == {0}, (clip, sorted(set(gaps)))
    elif truehd:
        # Pinned can reuse one cached fragment and restart the next with a
        # half-second input offset after a seek. Preserve that gap in the PCM clock.
        assert gaps and min(gaps) >= -1024 and max(gaps) <= SAMPLE_RATE // 2, (clip, sorted(set(gaps)))
    else:
        assert gaps and max(map(abs, gaps)) <= 1024, (clip, sorted(set(gaps)))
    right = audio_packets(part)
    join_pts = float(right[0]["pts_time"])
    video_times = [float(v["best_effort_timestamp_time"]) for v in probe(
        clip, "-select_streams", "v", "-show_frames", "-show_entries", "frame=best_effort_timestamp_time")["frames"]]
    flash_pixels = ffmpeg(clip, "-map", "0:v", "-vf", flash_filter,
                          "-fps_mode", "passthrough", "-enc_time_base", "1:90000", "-f", "rawvideo")
    assert len(video_times) == len(flash_pixels)
    flashes = rising_edges(video_times, [pixel > 200 for pixel in flash_pixels])
    assert len(flashes) >= 2, flashes

    missing_audio = [(float(a["pts_time"]) + a["duration"] / SAMPLE_RATE, float(b["pts_time"]))
                     for a, b, gap in zip(packets, packets[1:], gaps) if gap > 1024]
    if missing_audio:
        stereo = pcm(clip, 0, 2, "-af", "asetpts=PTS-STARTPTS,aresample=async=1")
    else:
        stereo = pcm(clip, 0, 2)
    flashes = [flash for flash in flashes if all(flash + .5 < start or flash > end for start, end in missing_audio)]
    assert len(flashes) >= 2, flashes
    block = SAMPLE_RATE // 50
    times = range(0, len(stereo[0]) - block + 1, block)
    frequencies = source_info["channel_frequencies"]
    center_frequency = frequencies["FC"]
    levels = [amplitude(stereo[0][i:i + block], center_frequency) for i in times]
    center_edges = rising_edges([audio_start + i / SAMPLE_RATE for i in times], [v > .045 for v in levels])
    offsets = [round(1000 * (min(center_edges, key=lambda t: abs(t - flash)) - flash), 2) for flash in flashes]
    assert max(map(abs, offsets)) < 120, (clip, flashes, offsets)
    during = round((flashes[len(flashes) // 2] - audio_start + .16) * SAMPLE_RATE)
    ratios, spectral = [], []
    for channel in stereo:
        detected = tones(channel, during, 9600, frequencies)
        spectral.append(detected)
        ratios.append({name: value / source_info["source_levels"][name] for name, value in detected.items()})
    if truehd:
        for measured, side in zip(ratios, ("L", "R")):
            assert all(.2 < measured[name] < 1.2 for name in ("FC", "F" + side, "S" + side, "B" + side)), ratios
            opposite = "R" if side == "L" else "L"
            assert all(value < .012 for name, value in measured.items()
                       if name == "LFE" or name.endswith(opposite)), ratios
    else:
        for measured, expected in zip(ratios, PINNED_GAINS):
            assert all(abs(measured[k] - want) < (.01 if want == 0 else .045)
                       for k, want in expected.items()), (clip, measured)
    center_delta = amplitude([l - r for l, r in zip(stereo[0][during:during + 9600],
                                                  stereo[1][during:during + 9600])], center_frequency)
    assert center_delta < .01, (clip, center_delta)
    join_index = round((join_pts - audio_start) * SAMPLE_RATE) if missing_audio else sum(
        packet["duration"] for packet in packets[:-len(right)])
    boundary = {}
    for name, frequency in frequencies.items():
        if name in ("FC", "LFE"):
            continue
        output = 0 if name.endswith("L") else 1
        channel = stereo[output]
        windows = (("before", -block), ("after", 0), ("after_one_aac_frame", 1024))
        band = boundary[name] = {
            position: amplitude(channel[join_index + delta:join_index + delta + block], frequency)
            for position, delta in windows
        }
        if exact_join and (truehd or name in ("FL", "FR")):
            # Timestamp rounding in 1 ms TrueHD Matroska can change the phase
            # in an AAC overlap window. Capture it and check the next window too.
            after = band["after_one_aac_frame"] if truehd else band["after"]
            before = band["before"]
            minimum = .85 * spectral[output][name] if truehd else .1
            assert min(before, after) > minimum and max(before, after) / min(before, after) < 1.15, (
                clip, name, band)
    peak = max(max(map(abs, channel)) for channel in stereo)
    assert .25 < peak < .75, (clip, peak)
    return {"aac": audio, "mix_gain_left_right": ratios,
            "amplitude_left_right": spectral, "peak": peak, "peak_dbfs": 20 * math.log10(peak),
            "samples_at_or_above_fs": sum(abs(value) >= 1 for channel in stereo for value in channel),
            "aac_packet_gap_samples": sorted(set(gaps)), "aac_packets": len(packets), "missing_audio_seconds": missing_audio,
            "audio_join_pts": join_pts, "front_tone_near_join": [boundary["FL"], boundary["FR"]],
            "surround_tones_near_join": {name: levels for name, levels in boundary.items() if name not in ("FL", "FR")},
            "center_minus_flash_ms": offsets, "center_difference_amplitude": center_delta}


class SurroundTrace(CadenceTrace):
    def __init__(self, *args):
        super().__init__(*args)
        self.audio_profile = []

    def observe(self, message):
        super().observe(message)
        if message.get("method") != "Network.requestWillBeSent":
            return
        request = message["params"]["request"]
        if urlsplit(request["url"]).path.lower().endswith("/playbackinfo") and request.get("postData"):
            body = json.loads(request["postData"])
            profile = body["DeviceProfile"]
            self.audio_profile.append({"audio_index": body.get("AudioStreamIndex"), "bitrate": body.get("MaxStreamingBitrate"),
                                       "hls_profiles": [p for p in profile["TranscodingProfiles"] if p.get("Protocol") == "hls"]})

    def latest_offer(self):
        response = json.loads(self.response_body(self.offers[-1]))
        source, = response["MediaSources"]
        query = parse_qs(urlsplit(source.get("TranscodingUrl") or "").query)
        return {"direct": source["SupportsDirectPlay"], "direct_stream": source["SupportsDirectStream"],
                "transcoding": source["SupportsTranscoding"], "hls": source.get("TranscodingSubProtocol"),
                "audio_index": source["DefaultAudioStreamIndex"],
                "play_session": query.get("PlaySessionId", [response.get("PlaySessionId")])[0],
                "streams": [{key: stream.get(key) for key in ("Index", "Codec", "Profile", "Channels", "BitRate")}
                            for stream in source["MediaStreams"]],
                "options": {key: value[0] for key, value in query.items() if key in (
                    "AudioCodec", "AudioStreamIndex", "VideoCodec", "TranscodeReasons", "AudioBitrate",
                    "TranscodingMaxAudioChannels", "AllowVideoStreamCopy", "AudioChannels", "MaxFramerate", "VideoBitrate",
                )}}


def visit(args, scratch, evidence, server, info, slices, result, *, saved=0, exact_join=False):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    item = item_id(server, info["title"])
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=SurroundTrace) as browser:
        web_login(browser, server)
        if saved:
            click_resume(browser, item)
        else:
            browser.open_movie(item, info["title"])
            browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        try:
            points = result["checkpoints"] = {"first": sample(browser, evidence, clips, "first", saved / 10_000_000,
                                                            save_parts=True, read_media=browser.fragment_body)}
            assert abs(points["first"]["seconds"] - saved / 10_000_000) < 5, points
            result["offer"] = browser.latest_offer()
            assert not result["offer"]["direct"] and result["offer"]["audio_index"] == 1
            assert result["offer"]["hls"] == "hls", result
            assert result["offer"]["options"]["TranscodeReasons"] == "AudioCodecNotSupported", result["offer"]
            codec = info["streams"][1]["codec_name"]
            assert browser.mkv_audio_codecs and all(codec not in codecs for codecs in browser.mkv_audio_codecs)
            assert any(profile.get("MaxAudioChannels") == "2" for request in browser.audio_profile
                       for profile in request["hls_profiles"]), browser.audio_profile
            if not saved:
                for name, fraction in (("forward", FORWARD), ("backward", BACKWARD)):
                    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
                    seek(browser, fraction)
                    points[name] = sample(browser, evidence, clips, name, RUNTIME * fraction, save_parts=True,
                                          read_media=browser.fragment_body)
            result["stop"] = stop(browser)
            result["saved_ticks"] = resume_position(server, item)
            assert result["stop"]["position_ticks"] == result["saved_ticks"] and result["stop"]["method"] == "Transcode"
        finally:
            result.update(profile=browser.audio_profile, mkv_audio_codecs=browser.mkv_audio_codecs,
                          media_requests=browser.media_requests, reports=browser.network)
            if browser.offers and "offer" not in result:
                result["offer"] = browser.latest_offer()
    for name, point in points.items():
        point["media"] = fragments(clips / f"{name}.mp4", clips / f"{name}-1.mp4", info, slices, exact_join=exact_join)


def confirm_auto(browser, evidence):
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=460)
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=540, y=790)
    browser.click(".btnVideoOsdSettings")
    browser.select("[...document.querySelectorAll('button')].find(e=>e.checkVisibility() && e.innerText.startsWith('Quality'))")

    def visible_choices():
        choices = browser.js("""[...document.querySelectorAll('.actionSheetMenuItem')].filter(e=>e.checkVisibility())
            .map(e=>e.innerText.trim().split(String.fromCharCode(10)).at(-1))
            .filter(x=>x==='Auto'||x.endsWith(' kbps')||x.endsWith(' Mbps'))""")
        return choices if "Auto" in choices else None

    choices = until("Web did not show its quality choices", visible_choices)
    browser.snap(evidence / "quality-menu.png")
    browser.select("""[...document.querySelectorAll('.actionSheetMenuItem')]
        .find(e=>e.checkVisibility() && e.innerText.trim().endsWith('Auto'))""")
    return {"selected": "Auto", "available": choices}


def select_audio(browser, label, index, evidence):
    count = len(browser.offers)
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=500, y=754)
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=570, y=803)
    browser.select("""[...document.querySelectorAll('button')].find(e => e.checkVisibility() &&
        (e.matches('.btnAudio, .btnAudioTrack') || /^Audio($| track)/i.test(e.getAttribute('aria-label') || e.title)))""")
    selector = "'.actionSheetMenuItem'"
    browser.snap(evidence / f"audio-menu-{index}.png")
    browser.select(f"[...document.querySelectorAll({selector})].find(e => e.checkVisibility() && e.innerText.includes({json.dumps(label)}))")
    until("Web did not renegotiate the selected audio", lambda: browser.js("true") and len(browser.offers) > count, 25)
    offer = browser.latest_offer()
    assert offer["audio_index"] == index, offer
    if offer["hls"] == "hls":
        def selected_playlist():
            browser.js("true")
            latest = list(browser.variants.values())
            return latest and parse_qs(urlsplit(latest[-1]).query).get("PlaySessionId") == [offer["play_session"]]

        until("Web did not fetch the selected audio playlist", selected_playlist, 25)
    return offer


def monitor_tone():
    sink = os.environ["PULSE_SINK"]
    assert sink.startswith("jellyfin_qa_"), sink
    capture = subprocess.run(["timeout", "2.5", "parec", f"--device={sink}.monitor", "--latency-msec=50",
                              "--format=float32le", "--rate=48000", "--channels=2"],
                             capture_output=True)
    assert capture.returncode == 124 and len(capture.stdout) >= 4 * SAMPLE_RATE, (
        capture.returncode, len(capture.stdout), capture.stderr.decode(errors="replace"))
    data = array("f")
    data.frombytes(capture.stdout[:len(capture.stdout) // 8 * 8])
    window = data[-19200:]
    gains = [{"alternate": amplitude(window[channel::2], ALT),
              "center": amplitude(window[channel::2], CHANNELS["FC"][0]) } for channel in (0, 1)]
    assert all(g["alternate"] > .05 and g["center"] < .01 for g in gains), gains
    return gains


def audio_switch(browser, evidence, clips, target, info):
    offer = select_audio(browser, "Stereo alternate", 2, evidence)
    point = frame(browser, target)
    before = decoded_audio(browser)
    until("Alternate track did not decode", lambda: decoded_audio(browser) > before, 20)
    if offer["direct"]:
        until("Web did not use the original MKV", lambda: browser.js("true") and any(
            row["path"].lower().endswith("/stream.mkv") and row.get("status") == 206 for row in browser.network))
        transport = "static MKV range"
    else:
        sample(browser, evidence, clips, "alternate-hls", target, read_media=browser.fragment_body)
        hashes = [p["data_hash"] for p in audio_packets(clips / "alternate-hls.mp4")]
        assert contiguous_hashes(info["alternate_hashes"], hashes), (len(hashes), offer)
        transport = "HLS with original AAC packets"
    playback = monitor_tone()
    browser.snap(evidence / "stereo-alternate.png")
    return {"offer": offer, "frame": point, "transport": transport, "monitor_tone_amplitude": playback}


def contiguous_hashes(original, received):
    return bool(received) and any(original[i:i + len(received)] == received for i, value in enumerate(original)
                                  if value == received[0])


def track_switches(args, scratch, evidence, server, info, slices, result, *, saved, exact_join=False):
    evidence.mkdir(parents=True)
    clips = scratch / "clips"
    clips.mkdir(parents=True)
    target = saved / 10_000_000
    with chromium(args.browser, scratch, evidence, server.origin, browser_type=SurroundTrace) as browser:
        web_login(browser, server)
        click_resume(browser, item_id(server, info["title"]))
        try:
            frame(browser, target)
            result["quality_menu"] = confirm_auto(browser, evidence)
            result["alternate"] = audio_switch(browser, evidence, clips, target, info)
            select_audio(browser, "Surround room", 1, evidence)
            result["track_return"] = sample(browser, evidence, clips, "track-return", target, save_parts=True,
                                            read_media=browser.fragment_body)
            # Web sometimes leaves playback without a Stopped report after a track
            # switch. The separate seek/resume pass asserts the report and saved ticks.
            browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=21, y=26)
            browser.click('button[aria-label="Back"]')
            until("Web did not leave playback after the audio switch", lambda: browser.js(
                "![...document.querySelectorAll('video')].some(v=>v.checkVisibility() && !v.paused)"))
        finally:
            result.update(profile=browser.audio_profile, media_requests=browser.media_requests, reports=browser.network)
    result["track_return"]["media"] = fragments(clips / "track-return.mp4", clips / "track-return-1.mp4",
                                                info, slices, exact_join=exact_join)


def scoped_checks(server, port, data, scratch, movies, jobs, hold, debug, info):
    item = item_id(server, info["title"])
    profile = {"DirectPlayProfiles": [{"Type": "Video", "Container": "mkv", "VideoCodec": "h264", "AudioCodec": "aac"}],
               "TranscodingProfiles": [{**HLS, "VideoCodec": "h264", "MaxAudioChannels": "2"}]}

    def hls(host, selected_item=item, **options):
        reply = negotiate(host, selected_item, DeviceProfile=profile, EnableDirectPlay=False, **options)
        source, = reply["MediaSources"]
        master = urljoin(host.origin, source["TranscodingUrl"])
        manifest = urljoin(master, read(master).decode().splitlines()[-1])
        init, parts = media_urls(manifest, read(manifest).decode())
        return reply["PlaySessionId"], master, manifest, init, parts

    play, _, manifest, _, parts = hls(server, AudioStreamIndex=1)

    def active(pid):
        log = debug / f"{pid}.log"
        if not log.is_file():
            return False
        value = log.read_text(errors="replace")
        return "chl:stereo" in value and re.search(r"frame=\s*[1-9]\d*", value)

    cancel_held_worker(server, port, data, play, parts[len(parts) // 2], jobs, hold, running=active)
    expect_status(404, read, manifest)
    cancelled = job_log(jobs)[-1]
    assert cancelled["audio_filter"].startswith("volume=2,aresample=") and cancelled["streams"] == ["0:0", "0:1"]

    before = len(job_log(jobs))
    play, _, _, init, parts = hls(server, AudioStreamIndex=2)
    clip = scratch / "alternate-copy.mp4"
    clip.write_bytes(read(init) + read(parts[0]))
    hashes = [p["data_hash"] for p in audio_packets(clip)]
    assert contiguous_hashes(info["alternate_hashes"], hashes), hashes
    assert len(job_log(jobs)) == before
    delete(server, play)

    play, _, _, init, parts = hls(server, item_id(server, REORDERED), AudioStreamIndex=1)
    reordered = scratch / "reordered.mp4"
    reordered.write_bytes(read(init) + b"".join(read(part) for part in parts[:3]))
    original = video_slices(movies / f"{REORDERED}.mkv")
    delivered = video_slices(reordered)
    assert delivered and delivered == original[:len(delivered)], len(delivered)
    video = probe(reordered, "-select_streams", "v", "-show_packets", "-show_entries", "packet=pts,dts")["packets"]
    audio = audio_packets(reordered)
    assert any(p["pts"] != p["dts"] for p in video)
    assert all(a["dts"] < b["dts"] for a, b in zip(video, video[1:]))
    assert all(a["dts"] + a["duration"] == b["dts"] for a, b in zip(audio, audio[1:]))
    delete(server, play)

    restricted = fixture.Server(port)
    restricted.sign_in(OBSERVER, OBSERVER_PASSWORD)
    viewer = restricted.call("/Users/Me")["Id"]
    _, master, manifest, init, parts = hls(restricted, AudioStreamIndex=1)
    assert read(init) and read(parts[0])
    server.call(f"/Users/{viewer}/Policy", {"EnableAllFolders": False, "EnabledFolders": []})
    expect_status(404, negotiate, restricted, item, DeviceProfile=profile, AudioStreamIndex=1)
    for url in (master, manifest, init, parts[0]):
        expect_status(404, read, url)
    until("Revoked offer retained scratch", lambda: scratch_empty(data))
    return {"cancelled": cancelled, "alternate_copy_original_packets": len(hashes),
            "reordered_video": {"h264_slices": len(delivered), "aac_packets": len(audio), "fragments": 3},
            "access": {"playback_info": 404, "revoked_master_variant_init_and_fragment": [404] * 4}}


def replay_rust(args, scratch, evidence, media, web, info, slices, result):
    scratch.mkdir()
    evidence.mkdir()
    port, data = listen_port(), scratch / "db"
    binary = args.server.resolve()
    create_accounts(binary, data, admin=True)
    debug = scratch / "ffmpeg-debug"
    env, jobs, hold = ffmpeg_wrapper(scratch, debug_logs=debug)

    def start():
        return rust_server(binary, port, data, media / "Movies", web, evidence, env=env)

    with start() as server:
        server.sign_in()
        auth = server.auth
        first = result["seek"] = {}
        visit(args, scratch / "seek", evidence / "seek", server, info, slices, first, exact_join=True)
        until("Stop left temporary audio conversion", lambda: scratch_empty(data))
    assert not list(data.glob("remux-*"))
    with start() as server:
        server.auth = auth
        saved = first["saved_ticks"]
        assert saved > 0 and resume_position(server, item_id(server, info["title"])) == saved
        visit(args, scratch / "resume", evidence / "resume", server, info, slices, result.setdefault("resume", {}),
              saved=saved, exact_join=True)
        until("Stop left temporary audio conversion", lambda: scratch_empty(data))
        track_switches(args, scratch / "tracks", evidence / "tracks", server, info, slices,
                       result.setdefault("tracks", {}), saved=result["resume"]["saved_ticks"], exact_join=True)
        until("Playback exit left temporary audio conversion", lambda: scratch_empty(data))
        workers = result["browser_jobs"] = job_log(jobs)
        assert all((j["video"], j["audio"], j["streams"]) == ("copy", "aac", ["0:0", "0:1"])
                   and j["audio_filter"].startswith("volume=2,aresample=") for j in workers), workers
        spans = [float(j["end"]) - float(j["seek"] or 0) for j in workers if j["end"]]
        assert spans and 0 < max(spans) <= 7.1, spans
        for position in (RUNTIME * FORWARD, RUNTIME * BACKWARD):
            assert any(j["seek"] and abs(float(j["seek"]) - position) < 12 for j in workers)
        result["max_input_window_seconds"] = max(spans)
        result["http"] = scoped_checks(server, port, data, scratch, media / "Movies", jobs, hold, debug, info)
    assert not list(data.glob("remux-*"))
    print(f"Rust Web {info['streams'][1]['codec_name']} downmix, track choice, seeks, restart resume and cleanup passed",
          flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--truehd-bed", type=Path, help="Short synthetic 7.1 TrueHD elementary stream (see media-server spec)")
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    codec = "truehd" if args.truehd_bed else "eac3"
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix=f"{codec}-downmix-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix=f"{codec}-downmix-scratch-", dir=WORK) as name:
            scratch = Path(name)
            media = scratch / "media"
            source = make_source(media, scratch, args.truehd_bed)
            info = result["source"] = describe_source(source, args.truehd_bed)
            alternate_path = scratch / "alternate.m4a"
            fixture.render("-i", str(source), "-map", "0:2", "-c", "copy", str(alternate_path))
            case = info | {"alternate_hashes": [p["data_hash"] for p in audio_packets(alternate_path)]}
            slices = video_slices(source)
            container = f"jellyfin-rs-{codec}-" + uuid.uuid4().hex[:8]
            with upstream(scratch, media, container=container) as (server, web):
                if not args.rust_only:
                    item = item_id(server, info["title"])
                    pinned = result["pinned"] = {"seek": {}, "resume": {}}
                    config = server.call("/System/Configuration/encoding")
                    pinned["sound_settings"] = {key: value for key, value in config.items() if "downmix" in key.lower()}
                    try:
                        visit(args, scratch / "first", evidence / "pinned/seek", server, case, slices, pinned["seek"])
                        fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
                        server.wait_until_ready()
                        saved = pinned["seek"]["saved_ticks"]
                        assert saved > 0 and resume_position(server, item) == saved
                        visit(args, scratch / "resumed", evidence / "pinned/resume", server, case, slices, pinned["resume"], saved=saved)
                        track_switches(args, scratch / "tracks", evidence / "pinned/tracks", server, case, slices,
                                       pinned.setdefault("tracks", {}), saved=pinned["resume"]["saved_ticks"])
                    finally:
                        pinned["ffmpeg"] = reference_jobs(container, info["title"])
                    print(f"Pinned Web {codec} playback, stereo samples, seeks and restart resume passed", flush=True)
            if not args.reference_only:
                replay_rust(args, scratch / "rust", evidence / "rust", media, web, case, slices, result.setdefault("rust", {}))
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
