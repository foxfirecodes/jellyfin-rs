# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Follow real-time Aircheck growth and open a finalized clock-reset recording in stock Web."""

import argparse
from array import array
from contextlib import ExitStack
from hashlib import sha256
import json
from pathlib import Path
import re
import sqlite3
import subprocess
import tempfile
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlencode, urljoin, urlsplit, urlunsplit
import uuid

from audio_conversion import AudioTrace, amplitude, decoded_audio, ffmpeg, measure_sync, probe, read_offers
from deinterlace import RECORDING, make_recording, picture_rows
from index_cache import ScanProbe, offer as vod_offer, render_version
from library_scan import stop
from long_remux import frame, seek
from remux import HLS, delete, media_urls, negotiate, read, scratch_empty
from scaling import item_id
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, process, queue_media_refresh, rust_server, until, web_login,
)


def ts_prefixes(source, *times):
    packets = probe(source, "-select_streams", "v:0", "-show_packets", "-show_entries",
                    "packet=pts_time,dts_time,pos,flags")["packets"]
    origin = float(packets[0]["pts_time"])
    keys = [(int(packet["pos"]), float(packet["pts_time"]) - origin) for packet in packets
            if packet["flags"].startswith("K")]
    cuts = [next((pos, time) for pos, time in keys if time >= wanted) for wanted in times]
    assert all(pos % 188 == 0 for pos, _ in cuts), cuts
    return origin, cuts


def append(source, recording, start, end):
    with source.open("rb") as input_file, recording.open("ab") as output:
        input_file.seek(start)
        data = input_file.read(end - start)
        assert len(data) == end - start
        output.write(data)


def playlist_info(manifest, body=None):
    body = read(manifest).decode() if body is None else body
    if "#EXT-X-MAP:" in body:
        init, parts = media_urls(manifest, body)
    else:
        init, parts = None, [urljoin(manifest, line) for line in body.splitlines() if not line.startswith("#")]
    return {
        "init": init, "parts": parts, "end": "#EXT-X-ENDLIST" in body,
        "sequence": int(re.search(r"#EXT-X-MEDIA-SEQUENCE:(\d+)", body)[1]),
        "lengths": [float(value) for value in re.findall(r"#EXTINF:([\d.]+),", body)],
    }


def browser_playlist(browser, minimum, *, finalized=False):
    def ready():
        browser.js("true")
        for request, url in reversed(list(browser.variants.items())):
            try:
                current = playlist_info(url, browser.response_body(request))
            except AssertionError:
                continue  # CDP reports the response before its body is complete.
            if current["end"] == finalized and sum(current["lengths"]) >= minimum:
                return url, current
    return until("Stock Web did not load the expected live playlist", ready, 30)


def presented(browser, target):
    point = frame(browser, target)
    before = decoded_audio(browser)
    point["audio_bytes"] = until("Chromium did not decode advancing unmuted audio",
                                 lambda: (now if (now := decoded_audio(browser)) > before else None))
    point["media_duration"] = browser.js("String(document.querySelector('video').duration)")
    return point


def seek_to(browser, target):
    until(f"{target} did not enter the Web player's seekable range", lambda: browser.js(f"""
        (() => {{
            const video = document.querySelector('video');
            if (!video?.seekable.length) return false;
            return video.seekable.start(0) <= {target} && {target} < video.seekable.end(0);
        }})()
    """), 25)
    browser.js(f"""
        (() => {{
            const video = document.querySelector('video');
            video.qaPresented = null;
            video.currentTime = {target};
        }})()
    """)
    point = presented(browser, target)
    assert abs(point["media_time"] - target) < 1.5, point
    return point


def verify_join(work, window, ordinal, *, sync=False):
    first = window["parts"][ordinal]
    second = window["parts"][ordinal + 1]
    init = read(window["init"])
    parts, timing, fields = [], [], []
    for index, url in enumerate((first, second)):
        part = work / f"join-{index}.mp4"
        parts.append(read(url))
        part.write_bytes(init + parts[-1])
        result = probe(part, "-show_streams", "-show_packets", "-show_entries",
                       "stream=codec_name,field_order:packet=codec_type,pts_time,duration_time,flags")
        assert [stream["codec_name"] for stream in result["streams"]] == ["h264", "aac"]
        assert result["streams"][0]["field_order"] == "progressive"
        bounds = {}
        for media in ("video", "audio"):
            packets = [packet for packet in result["packets"] if packet["codec_type"] == media]
            if media == "video":
                assert packets[0]["flags"].startswith("K")
                pictures = picture_rows(part, first=3)
                ids = [rows[0] for rows, _ in pictures]
                assert len(ids) == 3 and all(marker % 2 == 0 for marker in ids), ids
                assert all((b - a) % 120 == 2 for a, b in zip(ids, ids[1:])), ids
                assert all(max(edges) - min(edges) < 3 for _, edges in pictures), pictures
                fields.append(ids)
            bounds[media] = [float(packets[0]["pts_time"]),
                             float(packets[-1]["pts_time"]) + float(packets[-1]["duration_time"])]
        timing.append(bounds)
    for media, slack in (("video", .035), ("audio", .03)):
        assert abs(timing[1][media][0] - timing[0][media][1]) <= slack, timing
    # When a viewer joins mid-GOP, audio can be decoded before the first picture.
    assert all(abs(part["video"][0] - part["audio"][0]) < .1
               for number, part in enumerate(timing, ordinal) if number > 0), timing
    result = {"packet_bounds": timing, "first_field_ids": fields}
    if sync:
        joined = work / "joined.mp4"
        joined.write_bytes(init + b"".join(parts))
        result["decoded_sync"] = measure_sync(joined, timing[0]["audio"][0], min_flashes=2)
    return result


def packet_index(data):
    with sqlite3.connect(data / "server.db") as db:
        return db.execute("SELECT key, payload FROM packet_indexes ORDER BY key").fetchall()


def live_offer(server, item, **options):
    response = negotiate(server, item, **options)
    source, = response["MediaSources"]
    assert source["IsInfiniteStream"] and source.get("RunTimeTicks") is None
    assert not source["SupportsDirectPlay"] and source["SupportsTranscoding"]
    master = urljoin(server.origin, source["TranscodingUrl"])
    return response["PlaySessionId"], urljoin(master, read(master).decode().splitlines()[-1])


def stage_web(work):
    web = work / "web"
    web.mkdir()
    name = f"jellyfin-rs-growing-web-{uuid.uuid4().hex[:10]}"
    with ExitStack() as resources:
        resources.callback(lambda: subprocess.run(["docker", "rm", "-v", name], capture_output=True))
        subprocess.run(["docker", "create", "--name", name, fixture.IMAGE],
                       check=True, stdout=subprocess.DEVNULL)
        subprocess.run(["docker", "cp", f"{name}:/jellyfin/jellyfin-web/.", web], check=True)
    return web


def web_case(args, work, evidence, server, item, producer, recording, marker, data, counter):
    with chromium(args.chromium, work, evidence, server.origin, browser_type=AudioTrace) as browser:
        web_login(browser, server)
        browser.open_movie(item, RECORDING)
        browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        _, initial = browser_playlist(browser, 12)
        first = presented(browser, 9)
        assert producer.poll() is None and first["media_time"] < 24, first
        assert not counter.scans() and not packet_index(data)
        initial_bytes = recording.stat().st_size
        browser.snap(evidence / "growing-initial.png")
        _, extended = browser_playlist(browser, 42)
        assert extended["sequence"] == initial["sequence"] == 0
        assert extended["lengths"][:len(initial["lengths"])] == initial["lengths"]
        after = seek_to(browser, 40)
        assert after["media_time"] > sum(initial["lengths"]), after
        assert producer.poll() is None, "The Web player must render newly arrived video while input is live"
        later_bytes = recording.stat().st_size
        assert later_bytes > initial_bytes
        browser.snap(evidence / "growing-appended.png")
        join = verify_join(work, extended, 5, sync=True)
        other = fixture.Server(urlsplit(server.origin).port)
        other.sign_in(OBSERVER, OBSERVER_PASSWORD)
        address = urlsplit(extended["parts"][5])
        query = parse_qs(address.query)
        query["ApiKey"] = [other.auth.rsplit('Token="', 1)[1].rstrip('"')]
        expect_status(404, read, urlunsplit(address._replace(query=urlencode(query, doseq=True))))
        assert producer.wait(timeout=35) == 0
        marker.unlink()
        _, final = browser_playlist(browser, 47, finalized=True)
        backward = seek_to(browser, 10)
        final_edge = seek_to(browser, 49)
        browser.snap(evidence / "growing-final.png")
        offer = read_offers(browser)[-1]
        assert (offer["container"], offer["hls"], offer["target_container"]) == ("ts", "hls", "mp4"), offer
        until("Chromium did not stop at EOF", lambda: browser.js("true") and any(
            row["path"] == "/Sessions/Playing/Stopped" and row.get("status") == 204
            for row in browser.network))
        until("Growing FFmpeg scratch survived EOF", lambda: scratch_empty(data))
        assert not counter.scans() and not packet_index(data)
        watch = server.call(f"/Items/{item}")["UserData"]
        assert not watch["Played"] and not watch["PlaybackPositionTicks"], watch
        return {"initial": first, "appended_seek": after, "ended_backward_seek": backward,
                "ended_tail_seek": final_edge, "playlist_seconds": [sum(p["lengths"]) for p in
                                                                 (initial, extended, final)],
                "growing_bytes_while_producer_running": [initial_bytes, later_bytes],
                "join": join, "negotiation": offer}


def discontinuity(server, item, work, source, recording, marker, initial_cut, data, counter):
    # Join independent recordings of the same program. The new clock starts
    # near the original origin again and its audio identifies which span played.
    second = work / "second-span.ts"
    fixture.render("-i", str(source), "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
                   "-map", "0:v:0", "-map", "1:a", "-c:v", "copy", "-c:a", "aac", "-ac", "2",
                   "-t", "24.024", "-muxdelay", "0", "-mpegts_copyts", "1", "-output_ts_offset", "37.25",
                   "-f", "mpegts", str(second))
    prefix = work / "reset-prefix.ts"
    append(source, prefix, 0, initial_cut[0])
    prefix.replace(recording)
    marker.touch()
    queue_media_refresh(server, item)
    until("Shorter marked version not published", lambda: live_metadata(server, item))
    play, url = live_offer(server, item)
    initial = playlist_info(url)
    append(second, recording, 0, second.stat().st_size)
    marker.unlink()
    final = until("Discontinuous recording did not reach ENDLIST",
                  lambda: window if (window := playlist_info(url))["end"] else None)
    assert not initial["end"] and abs(sum(final["lengths"]) - 2 * initial_cut[1]) < .16, final["lengths"]
    joined = verify_join(work, final, 3)
    assert .95 * initial_cut[1] < joined["packet_bounds"][1]["video"][0] < 1.1 * initial_cut[1], joined
    packets = probe(recording, "-select_streams", "v", "-show_packets",
                    "-show_entries", "packet=dts_time")["packets"]
    times = [float(packet["dts_time"]) for packet in packets if "dts_time" in packet]
    reset = min(right - left for left, right in zip(times, times[1:]))
    assert reset < -20, reset
    assert len(counter.scans()) == len(packet_index(data)) == 1
    delete(server, play)

    queue_media_refresh(server, item)
    media = until("Finished version not published", lambda: live_metadata(server, item, growing=False))
    duration = media["RunTimeTicks"] / 1e7
    assert abs(duration - 2 * initial_cut[1]) < .16
    assert duration == server.call(f"/Items/{item}")["RunTimeTicks"] / 1e7
    play, url = vod_offer(server, item)
    vod = playlist_info(url)
    assert vod["end"] and abs(sum(vod["lengths"]) - duration) < .002
    clock_join = verify_join(work, vod, 3)
    received = []
    for label, ordinal, pitch in [("before", 2, 880), ("after", 5, 440)]:
        content = read(vod["parts"][ordinal])
        packet_file = work / f"vod-{label}.mp4"
        packet_file.write_bytes(read(vod["init"]) + content)
        samples = array("f")
        samples.frombytes(ffmpeg(packet_file, "-map", "0:a", "-ac", "1", "-ar", "48000", "-f", "f32le"))
        levels = {tone: amplitude(samples[:288000], tone) for tone in (440, 880)}
        assert levels[pitch] > .01 and levels[pitch] > 10 * levels[1320 - pitch], levels
        received.append({"ordinal": ordinal, "sha256": sha256(content).hexdigest(), "tones": levels})
    assert len(counter.scans()) == len(packet_index(data)) == 2
    delete(server, play)

    # Stop another live offer with its producer marker still present and no EOF.
    marker.touch()
    play, url = live_offer(server, item)
    open_window = playlist_info(url)
    assert not open_window["end"] and not scratch_empty(data)
    delete(server, play)
    until("Cancelling a recording left FFmpeg scratch", lambda: scratch_empty(data))
    expect_status(404, read, open_window["parts"][0])
    marker.unlink()
    return {"source_reset_seconds": reset, "final_seconds": sum(final["lengths"]),
            "join": joined, "vod_clock_join": clock_join, "cancelled": True,
            "vod_seconds": duration, "seek_fragments": received}


def web_vod(args, work, evidence, server, item, data, duration):
    evidence.mkdir(exist_ok=True)
    with chromium(args.chromium, work, evidence, server.origin, browser_type=AudioTrace) as browser:
        web_login(browser, server)
        browser.open_movie(item, RECORDING)
        browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        _, manifest = browser_playlist(browser, duration - .01, finalized=True)
        assert abs(sum(manifest["lengths"]) - duration) < .002
        measurements = {"first_frame": presented(browser, 0)}
        for name, target in (("after-reset", 37.5), ("before-reset", 10.5)):
            browser.js("document.querySelector('video').qaPresented = null")
            browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
            seek(browser, target / duration)
            measurements[name] = presented(browser, target)
            assert abs(measurements[name]["media_time"] - target) < 1.8, measurements[name]
            browser.snap(evidence / f"{name}.png")
        stop(browser)
        until("VOD scratch survived stock Web Stop", lambda: scratch_empty(data))
        return measurements


def rolling_window(server, item, work, recording, marker, data, counter):
    loop = work / "rolling-loop.mp4"
    render_version(loop, 12, 2)
    version = work / "rolling.ts"
    fixture.render("-stream_loop", "-1", "-i", str(loop), "-t", "216",
                   "-map", "0:v:0", "-map", "0:a:0", "-c", "copy", str(version))
    _, (cut,) = ts_prefixes(version, 24)
    prefix = work / "rolling-prefix.ts"
    append(version, prefix, 0, cut[0])
    prefix.replace(recording)
    marker.touch()
    queue_media_refresh(server, item)
    until("Rolling copy control not published", lambda: live_metadata(server, item))
    play, url = live_offer(server, item, DeviceProfile={"TranscodingProfiles": [{**HLS, "Container": "ts"}]})
    initial = playlist_info(url)
    assert initial["sequence"] == 0 and initial["init"] is None
    clip = work / "rolling-served.ts"
    clip.write_bytes(read(initial["parts"][0]))
    video, audio = probe(clip, "-show_streams", "-show_entries", "stream=codec_name")["streams"]
    assert (video["codec_name"], audio["codec_name"]) == ("h264", "aac")
    append(version, recording, cut[0], version.stat().st_size)
    current = until("Rolling HLS did not expire the initial sequence",
                    lambda: window if (window := playlist_info(url))["sequence"] >= 4 else None)
    assert len(current["parts"]) == 30 and not current["end"]
    expect_status(404, read, initial["parts"][0])
    parts_on_disk = list(data.glob("remux-*/*/segment-*.ts"))
    assert 30 <= len(parts_on_disk) <= 32, len(parts_on_disk)

    # A same-path inode replacement must never mix with the active offer.
    version.replace(recording)
    expect_status(409, read, url)
    until("Rejected replacement left FFmpeg scratch", lambda: scratch_empty(data))
    delete(server, play)
    marker.unlink()
    assert len(counter.scans()) == len(packet_index(data)) == 2
    return {"media_sequence": current["sequence"], "advertised_segments": len(current["parts"]),
            "segments_on_disk": len(parts_on_disk), "same_path_replacement": "rejected"}


def live_metadata(server, item, *, growing=True):
    try:
        offer, = server.call(f"/Items/{item}/PlaybackInfo")["MediaSources"]
    except HTTPError as error:
        if error.code == 409:
            return None
        raise
    return offer if bool(offer.get("IsInfiniteStream")) == growing else None


def cases(args, work, evidence):
    media = work / "media"
    (media / "Movies").mkdir(parents=True)
    recording = make_recording(work, media)
    source = work / "aircheck.ts"
    recording.rename(source)
    origin, (initial_cut,) = ts_prefixes(source, 24)
    marker = recording.with_name(recording.name + ".recording")
    web = stage_web(work)
    counter = ScanProbe(work)
    movies, data = media / "Movies", work / "db"
    create_accounts(args.binary, data, admin=True)
    port = listen_port()
    start = lambda: rust_server(args.binary, port, data, movies, web, evidence, env=counter.env)
    marker.touch()
    with process(["ffmpeg", "-nostdin", "-v", "error", "-readrate", "1", "-readrate_initial_burst", "24",
                  "-i", source, "-map", "0:v:0", "-map", "0:a:0", "-c", "copy", "-t", "54",
                  "-muxdelay", "0", "-mpegts_copyts", "1", "-output_ts_offset", "37.25",
                  "-f", "mpegts", recording], evidence / "producer.log") as producer:
        until("Producer did not publish the initial bytes",
              lambda: recording.exists() and recording.stat().st_size >= initial_cut[0] - 128 * 1024)
        with start() as server:
            server.sign_in()
            item = item_id(server, RECORDING)
            result = web_case(args, work, evidence, server, item, producer, recording, marker, data, counter)
            queue_media_refresh(server, item)
            media_source = until("Finalized recording runtime not published",
                                 lambda: live_metadata(server, item, growing=False))
            runtime = media_source["RunTimeTicks"] / 1e7
            assert 53.9 < runtime < 54.1 and item_id(server, RECORDING) == item
            play, url = vod_offer(server, item)
            first = playlist_info(url)
            assert "#EXT-X-PLAYLIST-TYPE:VOD" in read(url).decode()
            assert first["end"] and abs(sum(first["lengths"]) - runtime) < .1
            hash_before = sha256(read(first["parts"][-2])).hexdigest()
            saved = packet_index(data)
            assert len(saved) == len(counter.scans()) == 1
            delete(server, play)
    with start() as server:
        server.sign_in()
        assert item_id(server, RECORDING) == item
        play, url = vod_offer(server, item)
        reopened = playlist_info(url)
        assert reopened["lengths"] == first["lengths"]
        assert sha256(read(reopened["parts"][-2])).hexdigest() == hash_before
        assert packet_index(data) == saved and len(counter.scans()) == 1
        delete(server, play)
        until("VOD scratch survived Stop", lambda: scratch_empty(data))
        result["discontinuity"] = discontinuity(
            server, item, work, source, recording, marker, initial_cut, data, counter,
        )
        saved_with_reset = packet_index(data)
    with start() as server:
        server.sign_in()
        assert item_id(server, RECORDING) == item
        reset = result["discontinuity"]
        play, url = vod_offer(server, item)
        restarted = playlist_info(url)
        for fragment in reset["seek_fragments"]:
            assert sha256(read(restarted["parts"][fragment["ordinal"]])).hexdigest() == fragment["sha256"]
        delete(server, play)
        assert packet_index(data) == saved_with_reset and len(counter.scans()) == 2
        reset["web_after_restart"] = web_vod(args, work, evidence / "reset-vod", server, item, data,
                                             reset["vod_seconds"])
        assert packet_index(data) == saved_with_reset and len(counter.scans()) == 2
        result["rolling_window"] = rolling_window(server, item, work, recording, marker, data, counter)
    result["source_origin"] = origin
    result["initial_source_cut"] = initial_cut
    result["vod"] = {"seconds": runtime, "deep_fragment_sha256": hash_before, "scans_including_restart": 1}
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(mode=0o700, parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="growing-ts-", dir=WORK) as scratch:
        work = Path(scratch)
        # Headless Chromium uses the regular isolated QA audio sink supplied by the caller.
        result = cases(args, work, evidence)
    (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
