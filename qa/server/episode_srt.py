# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Replay distinct external SRT tracks on adjacent Night Shift episodes."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import traceback
from urllib.error import HTTPError

from episodes import detail, report_stop, status, tree
from index_cache import ScanProbe
from library_access import response, scan
from library_changed import root_ids, sign_in_client
from library_scan import open_season, stop
from long_remux import seek
from movie_srt import (
    DURATION, LABEL, PRESENTATION, SEEK_SECONDS, WebTrace, android_session, caption_at, image_text,
    read, sources, subtitle_route, tracks, web_select,
)
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status,
    fixture, listen_port, queue_media_refresh, resume_position, rust_server, until, upstream, web_login,
)

CUES = {"Arrival": ("IVORY COMET", "SCARLET WHARF"), "Departure": ("COPPER ECHO", "VIOLET BRIDGE")}
REPLACEMENT = ("GOLDEN ANCHOR", "AZURE GARDEN")
SAVED_TICKS = 1_250_000_000


def srt(cues):
    return (f"1\n00:00:01,000 --> 00:00:35,000\n{cues[0]}\n\n"
            f"2\n00:02:22,000 --> 00:02:56,000\n{cues[1]}\n").encode()


def prepare(media):
    fixture.make_assets(media)
    folder = media / "Shows/Night Shift/Season 01"
    sidecars = {}
    for number, (name, cues) in enumerate(CUES.items(), 1):
        clip = folder / f"Night Shift S01E{number:02}.mp4"
        fixture.render("-f", "lavfi", "-i",
                       f"testsrc2=s=320x180:r=15,hue=h={60 * number},drawbox=y=ih-45:w=iw:h=45:color=black:t=fill",
                       "-f", "lavfi", "-i", f"sine=frequency={220 * number}:sample_rate=48000",
                       "-t", str(DURATION), "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2",
                       "-pix_fmt", "yuv420p", "-c:a", "aac", "-movflags", "+faststart", str(clip))
        path = clip.with_suffix(".en.srt")
        path.write_bytes(srt(cues))
        sidecars[name] = path
    (folder / "Season.en.srt").write_bytes(srt(("UNMATCHED", "UNMATCHED")))
    return sidecars


def indexed(server, item, cues):
    data = detail(server, item)
    source = sources(data)
    track, = tracks(source)
    assert track["Index"] == 0 and track["Codec"] == "subrip" and track["Language"] == "eng", track
    assert track["DisplayTitle"] == LABEL
    assert all(track[key] for key in ("IsExternal", "IsTextSubtitleStream", "SupportsExternalStream"))
    assert not any(track[key] for key in ("IsDefault", "IsForced", "IsHearingImpaired"))
    assert tracks(data)[0]["Index"] == 0
    assert [(row["Type"], row["Index"]) for row in source["MediaStreams"]] == [
        ("Subtitle", 0), ("Video", 1), ("Audio", 2)]
    assert source["DefaultAudioStreamIndex"] == 2
    route = subtitle_route(item, 0)
    assert read(server, route + "Stream.srt") == ("application/x-subrip", srt(cues))
    mime, body = read(server, route + "0/Stream.js")
    events = json.loads(body)["TrackEvents"]
    assert mime == "application/json"
    assert [(row["Text"], row["StartPositionTicks"], row["EndPositionTicks"]) for row in events] == [
        (cues[0], 10_000_000, 350_000_000), (cues[1], 1_420_000_000, 1_760_000_000)]
    return {"item": item, "track": {key: track.get(key) for key in PRESENTATION}, "events": events}


def on_episode(browser, item):
    return browser.js(f"""[...document.querySelectorAll('video')].some(v =>
        v.readyState >= 2 && !v.paused &&
        new URL(v.currentSrc).pathname.toLowerCase().includes('/videos/{item.lower()}/'))""")


def web_flow(executable, scratch, evidence, server, ids):
    with chromium(executable, scratch, evidence, server.origin, browser_type=WebTrace) as browser:
        web_login(browser, server)
        open_season(browser, ids, [ids[episode] for episode in (*CUES, "Return")])
        browser.snap(evidence / "web-season.png")
        browser.click(f".listItem[data-id='{ids['Arrival']}'] .listItemImageButton")
        result = {}
        for name, (first, second) in CUES.items():
            item = ids[name]
            until(f"Stock Web did not start {name}", lambda: on_episode(browser, item))
            offers = browser.playback_responses()
            offer = offers[-1]
            assert offer["direct"]
            if name == "Departure":
                assert offer["selected"] == 0 and offer["default_index"] == 0, offer
            selected = offer["default_index"] is not None and offer["default_index"] >= 0
            initially = caption_at(browser, 1, first if selected else None, margin=30)
            if not selected or name == "Arrival":
                # Establish a positive on transition even on a captions-off account.
                if selected:
                    web_select(browser, "Off")
                    caption_at(browser, 1, None, margin=30)
                web_select(browser, LABEL)
            enabled = caption_at(browser, 1, first, margin=30)
            browser.snap(evidence / f"web-{name}-first.png")
            seek(browser, SEEK_SECONDS / DURATION)
            sought = caption_at(browser, SEEK_SECONDS - 3, second)
            browser.snap(evidence / f"web-{name}-seek.png")
            result[name] = {"initial": initially, "enabled": enabled, "sought": sought, "offer": offer}
            if name == "Arrival":
                browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=455, y=826)
                browser.click(".btnNextTrack")
            else:
                web_select(browser, "Off")
                result[name]["off"] = caption_at(browser, SEEK_SECONDS - 3, None, margin=25)
                browser.snap(evidence / "web-Departure-off.png")
        stopped = stop(browser)
        assert stopped["method"] == "DirectPlay"
        assert abs(stopped["position_ticks"] / 10_000_000 - SEEK_SECONDS) < 6
        for name in CUES:
            item = ids[name]
            assert any(row.get("content_range") and row["path"].lower().startswith(f"/videos/{item}/")
                       for row in browser.network)
            assert any(row.get("status") == 200 and item in row["path"].replace("-", "")
                       and row["path"].endswith("/0/0/Stream.js") for row in browser.subtitles)
        assert {row["method"] for row in browser.network if row.get("method")} == {"DirectPlay"}
        assert not any(".m3u8" in row["path"] for row in browser.network)
        return result | {"stop": stopped, "subtitle_requests": browser.subtitles,
                         "playback": browser.playback_responses()}


def tracks_for(server, item):
    return tracks(sources(server.call(f"/Items/{item}/PlaybackInfo")))


def android_flow(android, apk, device, server, ids, evidence):
    for name in CUES:
        report_stop(server, ids[name], 0)
        assert resume_position(server, ids[name]) == 0
    result = {}
    with android_session(android, apk, device, server, evidence) as trace:
        def select_subtitle(label):
            device.click(device.show_player_control("Subtitles"))
            device.click(device.control(label))

        def visible(filename, text, *, timeout=10):
            def frame():
                observed = image_text(device.capture(filename))
                return observed if text in observed else None
            return until(f"Android did not display {text}", frame, timeout)

        try:
            device.open("Arrival")
        except AssertionError:
            # Retry after the native search dialog loses focus on a cold launch.
            device.open("Arrival")
        for name, (first, second) in CUES.items():
            until(f"Android did not start {name}", lambda: device.playing(name), 20)
            device.dispatch("pause")
            if name == "Departure":
                transition = image_text(device.capture("android-Departure-handoff"))
                assert all(cue not in transition for cue in CUES["Arrival"]), transition
                result["handoff_ocr"] = transition
            select_subtitle(LABEL)
            device.dispatch("play")
            first_screen = visible(f"android-{name}-first", first)
            device.dispatch("pause")
            first_ms = device.media()[1]
            assert 1000 <= first_ms < 35_000, first_ms
            x0, y0, x1, y1 = device.bounds(device.show_player_control("Seek"))
            device.dispatch("play")
            # Land before the second cue starts. The earlier movie replay
            # isolates the existing APK's behavior inside an already-active cue.
            device.tap(round(x0 + (x1 - x0) * 138 / DURATION), (y0 + y1) // 2)
            second_screen = visible(f"android-{name}-seek", second, timeout=22)
            device.dispatch("pause")
            second_ms = device.media()[1]
            assert 142_000 <= second_ms < 176_000, second_ms
            assert all(cue not in first_screen and cue not in second_screen
                       for other, cues in CUES.items() if other != name for cue in cues)
            result[name] = {"first_ocr": first_screen, "first_ms": first_ms,
                            "sought_ocr": second_screen, "sought_ms": second_ms}
            if name == "Arrival":
                button = device.show_player_control("Next track")
                device.dispatch("play")
                device.click(button)
            else:
                select_subtitle("Off")
                until("Android kept the Departure cue after Off",
                      lambda: second not in image_text(device.capture("android-Departure-off")))
                device.key("KEYCODE_BACK")
        for name in CUES:
            item = ids[name]
            report = until(f"Android did not stop {name}", lambda: next(
                (row for row in trace if row.get("item") == item and row["status"] == 204
                 and row["path"] == "/Sessions/Playing/Stopped"), None))
            assert report["method"] == "DirectPlay"
            assert any(row.get("range") and row["path"].lower().startswith(f"/videos/{item}/stream")
                       for row in trace)
            assert any(row.get("mime") == "application/x-subrip" and
                       row["path"] == subtitle_route(item, 0) + "Stream.srt" for row in trace)
            result[name]["stop_ticks"] = report["ticks"]
        assert {row["method"] for row in trace if row.get("method")} == {"DirectPlay"}
        assert resume_position(server, ids["Departure"]) == result["Departure"]["stop_ticks"]
    return result | {"wire": trace}


def file_status(server, route):
    try:
        read(server, route)
        return 200
    except HTTPError as error:
        return error.code


def access(server, ids, *, reference):
    if reference:
        server.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
    viewer, user = sign_in_client(server, OBSERVER, OBSERVER_PASSWORD)
    folders = root_ids(server)
    route = f"/Users/{user}/Policy"
    policy = viewer.call("/Users/Me")["Policy"]
    policy.update({"EnableAllFolders": False, "EnabledFolders": [folders["Movies"]]})
    server.call(route, policy)
    assert root_ids(viewer) == {"Movies": folders["Movies"]}
    item = ids["Arrival"]
    raw = subtitle_route(item, 0) + "Stream.srt"
    wrong_source = f"/Videos/{item}/{ids['Departure']}/Subtitles/0/Stream.srt"
    cross_source = file_status(server, wrong_source)
    subtitle_status = file_status(viewer, raw)
    playback_status = response(viewer, f"/Items/{item}/PlaybackInfo")
    assert playback_status == 404
    if not reference:
        assert subtitle_status == 404
        assert cross_source == 404
        expect_status(401, read, fixture.Server(int(server.origin.rsplit(":", 1)[1])), raw)
    policy["EnabledFolders"] = [folders["Shows"]]
    server.call(route, policy)
    assert root_ids(viewer) == {"Shows": folders["Shows"]}
    assert read(viewer, raw) == ("application/x-subrip", srt(CUES["Arrival"]))
    assert resume_position(viewer, item) == 0
    return {"movies_only_subtitle": subtitle_status, "movies_only_playback": playback_status,
            "shows_only_subtitle": 200, "cross_source_status": cross_source, "same_token": True}


def refresh(server, ids, sidecars, *, reference, probe=None):
    arrival, item = ids["Arrival"], ids["Departure"]
    report_stop(server, arrival, 3_500_000_000)
    report_stop(server, item, SAVED_TICKS)
    before = status(server, ids)
    assert before["resume_ticks"] == SAVED_TICKS and before["series_next_up"] == ["Departure"], before
    descriptor_fields = ("Type", "Codec", "Width", "Height", "Channels", "SampleRate")
    def media(item_id):
        row = detail(server, item_id)
        streams = [tuple(stream.get(key) for key in descriptor_fields)
                   for stream in row["MediaStreams"] if stream["Type"] != "Subtitle"]
        return row["Id"], row["RunTimeTicks"], streams, row["UserData"]
    snapshots = {key: media(ids[key]) for key in CUES}
    count = len(probe.scans()) if probe else None
    path = sidecars["Departure"]
    staged = path.with_suffix(".stage")
    staged.write_bytes(srt(REPLACEMENT))
    staged.replace(path)
    route = subtitle_route(item, 0) + "Stream.srt"
    pre_refresh_status = file_status(server, route)
    if not reference:
        assert pre_refresh_status == 404
    queue_media_refresh(server, item)

    def changed():
        try:
            return read(server, route) == ("application/x-subrip", srt(REPLACEMENT))
        except HTTPError as error:
            if error.code != 404:
                raise
            return False
    until("Updated SRT not delivered after refreshing Departure", changed, 30)
    indexed(server, item, REPLACEMENT)
    sidecars["Arrival"].unlink()
    scan_result = scan(server)
    until("Removed SRT still indexed after the library scan", lambda: not tracks_for(server, arrival), 30)
    assert indexed(server, item, REPLACEMENT)
    assert {key: media(ids[key]) for key in CUES} == snapshots
    assert tree(server) == ids and status(server, ids) == before
    removed_status = file_status(server, subtitle_route(arrival, 0) + "Stream.srt")
    assert [(row["Type"], row["Index"]) for row in sources(detail(server, arrival))["MediaStreams"]] == [
        ("Video", 0), ("Audio", 1)]
    if not reference:
        assert removed_status == 404
        assert len(probe.scans()) == count
    return {"before_refresh_route_status": pre_refresh_status, "removed_route_status": removed_status,
            "scan": scan_result, "watch_and_next_up": before, "probe_count": count}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", help="Chromium executable for the pinned stock Web replay")
    parser.add_argument("--apk", type=Path, help="Existing x86_64 Media3 APK. Requires Tesseract.")
    parser.add_argument("--android-only", action="store_true", help="Run the APK replay without Chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    pair = parser.add_mutually_exclusive_group()
    pair.add_argument("--upstream-only", action="store_true")
    pair.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    if args.android_only and not args.apk:
        parser.error("--android-only requires --apk")
    if not args.android_only and not args.browser:
        parser.error("provide --browser or --android-only with --apk")
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="episode-srt-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="scratch-", dir=WORK) as work, ExitStack() as stack:
            scratch = Path(work)
            media = scratch / "media"
            sidecars = prepare(media)
            pairs = {}
            web = None
            if not args.rust_only or not args.android_only:
                reference, web = stack.enter_context(upstream(scratch, media))
                if not args.rust_only:
                    pairs["upstream"] = reference
            libraries = {"upstream": sidecars}
            probe = None
            if not args.upstream_only:
                binary, data = args.server.resolve(), scratch / "data"
                create_accounts(binary, data, admin=True)
                probe = ScanProbe(scratch, probe_flag="-show_streams")
                rust_media = scratch / "rust-media"
                shutil.copytree(media, rust_media)
                libraries["rust"] = {key: rust_media / path.relative_to(media) for key, path in sidecars.items()}
                rust = stack.enter_context(rust_server(binary, listen_port(), data, rust_media / "Movies", web,
                                                       evidence, shows=rust_media / "Shows", env=probe.env))
                rust.sign_in()
                pairs["rust"] = rust
            for name, server in pairs.items():
                out = evidence / name
                out.mkdir()
                ids = tree(server)
                result[name] = {"ids": ids, "indexed": [indexed(server, ids[key], cues) for key, cues in CUES.items()]}
                config = server.call("/Users/Me")["Configuration"]
                result[name]["configuration"] = {key: config.get(key) for key in ("SubtitleMode", "RememberSubtitleSelections")}
                assert not tracks_for(server, ids["Return"])
                if not args.android_only:
                    result[name]["web"] = web_flow(args.browser, scratch / name, out, server, ids)
                    print(f"Stock Web with episode captions → {name} passed", flush=True)
            failures = []
            if args.apk:
                import android
                android.WORK = scratch / "android"
                apk = args.apk.resolve()
                result["apk"] = android.apk_build(apk)
                with android.emulator(evidence) as device:
                    for name, server in pairs.items():
                        try:
                            result[name]["android"] = android_flow(
                                android, apk, device, server, result[name]["ids"], evidence / name)
                            print(f"Rust Android with episode captions → {name} passed", flush=True)
                        except (AssertionError, OSError, subprocess.SubprocessError) as error:
                            result[name]["android_error"] = str(error)
                            (evidence / name / "android-error.txt").write_text(traceback.format_exc())
                            failures.append(f"{name}: {error!r}")
            if args.android_only:
                assert not failures, "\n".join(failures)
                return
            for name, server in pairs.items():
                is_reference = name == "upstream"
                ids = result[name]["ids"]
                result[name]["access"] = access(server, ids, reference=is_reference)
                result[name]["refresh"] = refresh(server, ids, libraries[name], reference=is_reference,
                                                  probe=None if is_reference else probe)
                print(f"Episode subtitle access, refresh and Next Up → {name} passed", flush=True)
            assert not failures, "\n".join(failures)
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
