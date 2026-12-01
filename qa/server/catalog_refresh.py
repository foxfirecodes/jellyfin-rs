# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay a same-path media replacement using stock Web's item refresh."""

import argparse
from email.utils import formatdate
import json
import os
from pathlib import Path
import re
import shutil
import signal
import sqlite3
import struct
import subprocess
import tempfile
from urllib.parse import urljoin
from urllib.request import Request, urlopen

from audio_conversion import AudioTrace
from index_cache import ScanProbe, expect_timing, offer, read_timing
from long_remux import click_resume, frame, seek
from remux import TITLE, delete, media_urls, negotiate, read, relay, scratch_empty
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, queue_media_refresh, resume_position, rust_server, until,
    upstream, web_login,
)

OLD = (360, 160, 90, 1, 48000)
NEW = (438, 256, 144, 2, 44100)


def render(path, version):
    duration, width, height, channels, rate = version
    fixture.render("-f", "lavfi", "-i", f"testsrc2=s={width}x{height}:r=12",
                   "-f", "lavfi", "-i", f"sine=frequency={440 * channels}:sample_rate={rate}",
                   "-t", str(duration), "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2",
                   "-pix_fmt", "yuv420p", "-g", "72", "-sc_threshold", "0", "-c:a", "aac",
                   "-ac", str(channels), "-f", "flv", "-flvflags", "add_keyframe_index", str(path))


def make_assets(work, media):
    fixture.make_assets(media)
    folder = media / "Movies" / TITLE
    folder.mkdir()
    source = folder / f"{TITLE}.flv"
    replacement = work / "replacement.flv"
    render(source, OLD)
    render(replacement, NEW)
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><year>2024</year><lockdata>true</lockdata></movie>")
    return source, replacement


def descriptors(source):
    return {"runtime": source["RunTimeTicks"] / 10_000_000,
            "streams": [{key: track.get(key) for key in (
                "Index", "Type", "Codec", "Width", "Height", "Channels", "SampleRate", "Language", "IsDefault")}
                for track in source["MediaStreams"]]}


def matches(description, version):
    duration, width, height, channels, rate = version
    video = next(t for t in description["streams"] if t["Type"] == "Video")
    audio = next(t for t in description["streams"] if t["Type"] == "Audio")
    return (abs(description["runtime"] - duration) < .15
            and (video["Codec"], video["Width"], video["Height"]) == ("h264", width, height)
            and (audio["Codec"], audio["Channels"], audio["SampleRate"]) == ("aac", channels, rate))


class RefreshTrace(AudioTrace):
    def __init__(self, *args):
        super().__init__(*args)
        self.refresh_requests = []

    def observe(self, message):
        super().observe(message)
        if message.get("method") == "Network.requestWillBeSent":
            request = message["params"]["request"]
            url = request["url"]
            if url.startswith(self.origin + "/") and url.split("?")[0].lower().endswith("/refresh"):
                self.refresh_requests.append({"method": request["method"], "route": url[len(self.origin):]})


def details(server, item):
    return server.call(f"/Items/{item}")


def play(browser, server, item, evidence, clip, label, version, saved=0):
    stop_count = sum(entry["path"].lower() == "/sessions/playing/stopped" and entry.get("status") == 204
                     for entry in browser.network)
    if saved:
        click_resume(browser, item)
    else:
        browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
    start = frame(browser, saved / 10_000_000)
    assert abs(start["seconds"] - saved / 10_000_000) < 5, start
    assert browser.js("[document.querySelector('video').videoWidth, document.querySelector('video').videoHeight]") == list(version[1:3])
    audio_bytes = browser.js("document.querySelector('video').webkitAudioDecodedByteCount")
    until("Chromium did not decode audio", lambda: browser.js(
        "document.querySelector('video').webkitAudioDecodedByteCount") > audio_bytes)
    browser.snap(evidence / f"{label}.png")
    source, = json.loads(browser.response_body(browser.offers[-1]))["MediaSources"]
    assert matches(descriptors(source), version), descriptors(source)
    assert source["TranscodingSubProtocol"] == "hls"
    manifest = browser.response_body([receipt for name, receipt in browser.playlists if name == "main.m3u8"][-1])
    playlist = sum(float(value) for value in re.findall(r"#EXTINF:([\d.]+),", manifest))
    assert abs(playlist - version[0]) < 1, playlist
    seek(browser, .38 if not saved else .66)
    after_seek = frame(browser, version[0] * (.38 if not saved else .66))
    fragment = next(url for ordinal, url in reversed(list(browser.fragment_urls.items())) if ordinal >= 0)
    clip.write_bytes(read(browser.fragment_urls[-1]) + read(fragment))
    media = inspect_clip(clip)
    assert media == list(version[1:]), media
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=550, y=790)
    browser.click_point(38, 24)
    until("Stock Web did not stop playback", lambda: browser.js("true") and sum(
        entry["path"].lower() == "/sessions/playing/stopped" and entry.get("status") == 204
        for entry in browser.network) > stop_count)
    stop = [report for report in browser.reports if report["path"] == "/Sessions/Playing/Stopped"][-1]
    assert stop["PlayMethod"] == "Transcode"
    ticks = until("The stop position did not reach Continue Watching", lambda: (
        stop["PositionTicks"] if resume_position(server, item) == stop["PositionTicks"] else None))
    return {"first_frame": start, "seek_frame": after_seek, "playlist_seconds": playlist,
            "stop": stop, "audio_index": source["DefaultAudioStreamIndex"], "offer": descriptors(source),
            "delivered_picture_and_audio": media}


def inspect_clip(clip):
    metadata = json.loads(subprocess.check_output(
        ["ffprobe", "-v", "error", "-show_streams", "-count_frames", "-of", "json", clip]))
    video = next(t for t in metadata["streams"] if t["codec_type"] == "video")
    audio = next(t for t in metadata["streams"] if t["codec_type"] == "audio")
    assert (video["codec_name"], audio["codec_name"]) == ("h264", "aac")
    assert int(video["nb_read_frames"]) > 0 and int(audio["nb_read_frames"]) > 0
    return [video["width"], video["height"], audio["channels"], int(audio["sample_rate"])]


def web_cases(browser_path, work, evidence, server, path, replacement):
    evidence.mkdir()
    item = relay(server)["Id"]
    before = details(server, item)
    assert matches(descriptors(before), OLD), descriptors(before)
    original_profile, replacement_profile = work / "before", work / "after"
    before_run, after_run = evidence / "before", evidence / "after"
    before_run.mkdir()
    after_run.mkdir()
    clip = work / "received.mp4"
    with chromium(browser_path, original_profile, before_run, server.origin, browser_type=RefreshTrace) as browser:
        web_login(browser, server)
        browser.open_movie(item, TITLE)
        original = play(browser, server, item, before_run, clip, "original-picture", OLD)
        saved = original["stop"]["PositionTicks"]
        watched = details(server, item)["UserData"]
        old_inode = path.stat().st_ino
        os.replace(replacement, path)
        assert path.stat().st_ino != old_inode
        before_refresh = details(server, item)
        assert matches(descriptors(before_refresh), OLD), descriptors(before_refresh)
        browser.select("[...document.querySelectorAll('[data-action=menu], .btnMoreCommands')].find(e => e.checkVisibility())")
        browser.click("button, [role=option]", text="Refresh metadata")
        mode = until("Refresh dialog did not open", lambda: browser.js(
            "document.querySelector('#selectMetadataRefreshMode')?.value"))
        assert mode == "scan", mode
        browser.snap(before_run / "refresh-dialog.png")
        browser.click(".formDialogFooter button", text="Refresh")
        until("Web did not send a successful item refresh", lambda: browser.js("true") and any(
            entry["path"].lower() == f"/items/{item}/refresh" and entry.get("status") == 204
            for entry in browser.network))
        route, = browser.refresh_requests
        def updated():
            current = details(server, item)
            return current if matches(descriptors(current), NEW) else None
        after = until("Media descriptors did not refresh", updated, 45)
        assert relay(server)["Id"] == item
        assert after["UserData"]["PlaybackPositionTicks"] == saved
        state = {key: [watched.get(key), after["UserData"].get(key)] for key in (
            "PlaybackPositionTicks", "Played", "PlayCount", "LastPlayedDate", "IsFavorite")}
        assert all(a == b for a, b in state.values()), state
        assert resume_position(server, item) == saved
    with chromium(browser_path, replacement_profile, after_run, server.origin, browser_type=RefreshTrace) as browser:
        web_login(browser, server)
        replacement_run = play(browser, server, item, after_run, clip, "replacement-picture", NEW, saved)
    return {"item": item, "refresh": route, "user_state": state, "before": original,
            "after": replacement_run, "before_refresh": descriptors(before_refresh),
            "refreshed_details": descriptors(after)}


def render_tracks(path, length, width, two_tracks=False):
    inputs = ["-f", "lavfi", "-i", f"testsrc2=s={width}x90:r=12",
              "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"]
    maps = ["-map", "0:v", "-map", "1:a"]
    streams = ["-metadata:s:a:0", "language=eng"]
    if two_tracks:
        inputs += ["-f", "lavfi", "-i", "sine=frequency=880:sample_rate=44100"]
        maps += ["-map", "2:a"]
        streams += ["-ac:a:1", "2", "-disposition:a:0", "0", "-disposition:a:1", "default",
                    "-metadata:s:a:1", "language=spa"]
    fixture.render(*inputs, *maps, "-t", str(length), "-c:v", "libx264", "-preset", "ultrafast",
                   "-threads", "2", "-g", "72", "-sc_threshold", "0", "-c:a", "aac", *streams, str(path))


def media_snapshot(server, item):
    info = details(server, item)
    source, = info["MediaSources"]
    assert info["RunTimeTicks"] == source["RunTimeTicks"]
    assert descriptors(info) == descriptors(source)
    return descriptors(source) | {"default_audio": source["DefaultAudioStreamIndex"], "size": source["Size"]}


def http_cases(binary, work, evidence):
    movies, shows = work / "Movies", work / "Shows"
    movies.mkdir()
    season = shows / "Night Shift" / "Season 01"
    season.mkdir(parents=True)
    episode = season / "Night Shift S01E01 - Arrival.mp4"
    path = movies / "Versioned.mp4"
    middle, final = work / "middle.mp4", work / "ready.mp4"
    render_tracks(path, 24, 160)
    render_tracks(middle, 31, 192)
    render_tracks(final, 42, 256, two_tracks=True)
    size = max(file.stat().st_size for file in (path, middle, final)) + 8
    for file in (path, middle, final):
        pad = size - file.stat().st_size
        with file.open("ab") as writer:
            writer.write(struct.pack(">I4s", pad, b"free") + bytes(pad - 8))
    original_stat = path.stat()
    shutil.copy2(path, episode)
    port, data = listen_port(), work / "db"
    # Open an account in the previous schema, then migrate the same database while adding an admin.
    def add_user(name, password, *role):
        subprocess.run([binary, "add-user", "--data", data, name, *role], input=password + "\n",
                       text=True, check=True, stdout=subprocess.DEVNULL)
    add_user(OBSERVER, OBSERVER_PASSWORD)
    with sqlite3.connect(data / "server.db") as legacy:
        observer_id, = legacy.execute("SELECT id FROM users").fetchone()
        legacy.execute("ALTER TABLE users DROP COLUMN playback_preferences")
        legacy.execute("ALTER TABLE users DROP COLUMN library_folders")
        legacy.execute("ALTER TABLE users DROP COLUMN administrator")
        legacy.execute("ALTER TABLE watch DROP COLUMN playback_owner")
        legacy.execute("PRAGMA user_version = 0")
    add_user(fixture.USER, fixture.PASSWORD, "--admin")
    probe = ScanProbe(work, probe_flag="-show_streams")

    def install(file):
        os.utime(file, ns=(original_stat.st_atime_ns, original_stat.st_mtime_ns))
        file.replace(path)

    with rust_server(binary, port, data, movies, None, evidence, shows=shows, env=probe.env) as admin:
        admin.sign_in()
        assert admin.call("/Users/Me")["Policy"]["IsAdministrator"]
        viewer = fixture.Server(port)
        assert viewer.sign_in(OBSERVER, OBSERVER_PASSWORD) == observer_id
        assert not viewer.call("/Users/Me")["Policy"]["IsAdministrator"]
        item, = admin.call("/Items?recursive=true&includeItemTypes=Movie")["Items"]
        episode_item, = admin.call("/Items?recursive=true&includeItemTypes=Episode")["Items"]
        item = item["Id"]
        episode_id = episode_item["Id"]
        expect_status(401, queue_media_refresh, fixture.Server(port), item)
        expect_status(403, queue_media_refresh, viewer, item)
        before = media_snapshot(viewer, item)
        assert matches(before, (24, 160, 90, 1, 48000)) and len(before["streams"]) == 2
        static = f"{admin.origin}/Videos/{item}/stream.mp4?Static=true"
        assert read(static, Authorization=viewer.auth, Range="bytes=0-63") == path.read_bytes()[:64]
        old_play, old = offer(viewer, item)
        cold_play, cold = offer(admin, item)
        variant = read(old).decode()
        init, parts = media_urls(old, variant)
        assert read(init) and read(parts[0])
        incomplete = work / "incomplete.mp4"
        with final.open("rb") as source:
            incomplete.write_bytes(source.read(512))
        install(incomplete)
        queue_media_refresh(admin, item)
        log = evidence / "rust-server.log"
        until("FFprobe did not reject the incomplete MP4", lambda: "moov atom not found" in log.read_text())
        assert media_snapshot(viewer, item) == before
        expect_status(409, admin.call, f"/Items/{item}/PlaybackInfo")
        expect_status(409, read, static, Authorization=admin.auth)
        for url in (cold, old, init, parts[0]):
            expect_status(409, read, url)

        install(middle)
        probe.hold.touch()
        queue_media_refresh(admin, item)
        pending = until("Metadata probe did not hold the middle version", probe.stopped_worker)
        try:
            install(final)
            installed = path.stat()
            assert (installed.st_dev, installed.st_size, installed.st_mtime_ns) == (
                original_stat.st_dev, original_stat.st_size, original_stat.st_mtime_ns)
            assert installed.st_ino != original_stat.st_ino
            # FFprobe can read this exact version. Fail its first invocation after it emits real metadata.
            probe.fail.touch()
            queue_media_refresh(admin, item)
            until("The replacement probe failure was not observed",
                  lambda: log.read_text().count(f"Media refresh for {item}:") == 2)
            assert media_snapshot(viewer, item) == before
            expect_status(409, admin.call, f"/Items/{item}/PlaybackInfo")
            queue_media_refresh(admin, item)
            after = until("New metadata was not published while the old probe was held", lambda: (
                result if (result := media_snapshot(viewer, item))["default_audio"] == 2 else None))
            assert after["runtime"] == 42 and len(after["streams"]) == 3 and after["size"] == size, after
            assert [track["Language"] for track in after["streams"] if track["Type"] == "Audio"] == ["eng", "spa"]
        finally:
            os.kill(pending, signal.SIGCONT)
        until("Stale metadata probe was not reaped", lambda: not Path(f"/proc/{pending}").exists())
        until("Stale metadata result was not rejected", lambda: "changed during media refresh" in log.read_text())
        assert media_snapshot(viewer, item) == after
        for url in (cold, old, init, parts[0]):
            expect_status(409, read, url)
        saved_date = formatdate(original_stat.st_mtime, usegmt=True)
        headers = {"Authorization": viewer.auth, "Range": "bytes=112-239", "If-Modified-Since": saved_date}
        with urlopen(Request(static, headers=headers), timeout=10) as response:
            assert response.status == 206
            assert response.headers["Cache-Control"] == "private, no-store"
            assert response.read() == path.read_bytes()[112:240]
        headers = {"Authorization": viewer.auth, "Range": "bytes=112-239", "If-Range": saved_date}
        with urlopen(Request(static, headers=headers), timeout=10) as response:
            assert response.status == 200 and response.read() == path.read_bytes()
        selected = {}
        for audio, expected in [(None, [256, 90, 2, 44100]), (1, [256, 90, 1, 48000])]:
            options = {"AudioStreamIndex": audio} if audio is not None else {}
            offer_result = negotiate(viewer, item, EnableDirectPlay=False, **options)
            source, = offer_result["MediaSources"]
            assert source["DefaultAudioStreamIndex"] == (2 if audio is None else audio)
            assert descriptors(source) == {key: after[key] for key in ("runtime", "streams")}
            master = urljoin(admin.origin, source["TranscodingUrl"])
            manifest = urljoin(master, read(master).decode().splitlines()[-1])
            timing = read_timing(manifest)
            expect_timing(timing, 6, 42)
            init, parts = media_urls(manifest, read(manifest).decode())
            clip = work / "selected.mp4"
            clip.write_bytes(read(init) + read(parts[-2]))
            assert inspect_clip(clip) == expected
            selected[str(audio or "default")] = {"playlist_seconds": sum(timing), "decoded": expected}
            delete(viewer, offer_result["PlaySessionId"])
        # An episode uses the same refresh without changing its season membership or ID.
        shutil.copy2(path, middle)
        middle.replace(episode)
        queue_media_refresh(admin, episode_id)
        until("Episode metadata was not refreshed", lambda: media_snapshot(viewer, episode_id)["runtime"] == 42)
        refreshed_episode = details(viewer, episode_id)
        assert refreshed_episode["SeasonId"] == episode_item["SeasonId"]
        assert refreshed_episode["SeriesId"] == episode_item["SeriesId"]
        assert refreshed_episode["Id"] == episode_id
        delete(admin, cold_play)
        delete(viewer, old_play)
        assert scratch_empty(data)
    probes = probe.scans()
    assert [entry["file"] for entry in probes] == [
        path.name, episode.name, path.name, path.name, path.name, path.name, episode.name]
    failed, retried = probes[4:6]
    assert (failed["mode"], retried["mode"]) == ("fail", "scan")
    for key in ("device", "inode", "bytes", "mtime_ns", "ctime_ns"):
        assert failed[key] == retried[key], (key, failed, retried)
    return {"before": before, "after": after, "probes": probes, "selected": selected, "episode": episode_id,
            "legacy_viewer_preserved": True, "stale_hls_status": 409, "old_date_direct_play": [206, 200],
            "incomplete_probe_rejected": True, "same_version_retry": True,
            "stale_metadata_probe_rejected": True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser")
    parser.add_argument("--upstream-only", action="store_true")
    args = parser.parse_args()
    if args.upstream_only and not args.browser:
        parser.error("--upstream-only requires --browser")
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="catalog-refresh-results-", dir=WORK))
    print(evidence, flush=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="catalog-refresh-", dir=WORK) as scratch:
        work = Path(scratch)
        if not args.upstream_only:
            http_work = work / "http"
            http_work.mkdir()
            result = http_cases(ROOT / "target/debug/jellyfin-server", http_work, evidence)
            (evidence / "http.json").write_text(json.dumps(result, indent=2) + "\n")
            print("Rust HTTP refresh, access checks, stale and failed metadata probes, and stream selection passed")
        if not args.browser:
            return
        media = work / "media"
        source, replacement = make_assets(work, media)
        spare = work / "rust-replacement.flv"
        if not args.upstream_only:
            rust_media = work / "rust-media"
            shutil.copytree(media, rust_media)
            shutil.copy2(replacement, spare)
        with upstream(work, media) as (server, web):
            result = web_cases(args.browser, work, evidence / "upstream", server, source, replacement)
            (evidence / "upstream.json").write_text(json.dumps(result, indent=2) + "\n")
            print("Stock Web → pinned upstream played and resumed the same item after metadata refresh")
            if not args.upstream_only:
                rust_browser = work / "rust-browser"
                rust_browser.mkdir()
                binary, data = ROOT / "target/debug/jellyfin-server", work / "db"
                create_accounts(binary, data, admin=True)
                with rust_server(binary, listen_port(), data, rust_media / "Movies", web, evidence) as rust:
                    rust.sign_in()
                    result = web_cases(args.browser, rust_browser, evidence / "rust", rust,
                                       rust_media / source.relative_to(media), spare)
                    (evidence / "rust.json").write_text(json.dumps(result, indent=2) + "\n")
                    print("Stock Web → Rust played and resumed the same item after metadata refresh")


if __name__ == "__main__":
    main()
