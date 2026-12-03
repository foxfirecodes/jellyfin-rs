# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Check initial selection and manual overrides for language-tagged SRT tracks."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import subprocess
import tempfile
import traceback
from urllib.parse import urlsplit

from episodes import detail, tree
from library_changed import sign_in_client
from library_scan import stop
from movie_srt import (
    WebTrace, android_session, caption_at, image_text, read, sources, subtitle_route, tracks, web_select,
    web_visible,
)
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, rust_server, signal_item, until, upstream, web_login,
)

SCENES = {
    ".default.fr.srt": ("GOLDEN ROUTE", "fra", True, False),
    ".en.forced.srt": ("IVORY BEACON", "eng", False, True),
    ".en.srt": ("COPPER SIGNAL", "eng", False, False),
}
EPISODE = (".en.forced.default.srt", ("PAPER FALCON", "eng", True, True))
LABEL_TRACKS = (
    ("eng", "Signs", "default+forced"),
    ("eng", "SDH", "hearing_impaired"),
    ("zho", "Simplified", "0"),
    ("zho", "Traditional", "0"),
    ("eng", "", "0"),
    ("eng", "", "0"),
    ("und", "", "0"),
)
DEVICE_PROFILE = {
    "DirectPlayProfiles": [{"Type": "Video", "Container": "mp4", "VideoCodec": "h264", "AudioCodec": "aac"}],
    "SubtitleProfiles": [{"Format": "vtt", "Method": "External"}],
}
FIELDS = ("SubtitleMode", "SubtitleLanguagePreference", "AudioLanguagePreference", "PlayDefaultAudioTrack",
          "RememberSubtitleSelections")
CASES = {
    "default": {"SubtitleMode": "Default", "SubtitleLanguagePreference": "eng"},
    "forced": {"SubtitleMode": "OnlyForced", "SubtitleLanguagePreference": "eng"},
    "forced-other": {"SubtitleMode": "OnlyForced", "SubtitleLanguagePreference": "fra"},
    "smart-matching": {"SubtitleMode": "Smart", "SubtitleLanguagePreference": "eng",
                       "AudioLanguagePreference": "eng", "PlayDefaultAudioTrack": False},
    "smart-foreign": {"SubtitleMode": "Smart", "SubtitleLanguagePreference": "eng",
                      "AudioLanguagePreference": "fra", "PlayDefaultAudioTrack": False},
    "smart-container-default": {"SubtitleMode": "Smart", "SubtitleLanguagePreference": "eng",
                                "AudioLanguagePreference": "fra", "PlayDefaultAudioTrack": True},
    "always": {"SubtitleMode": "Always", "SubtitleLanguagePreference": "eng"},
    "none": {"SubtitleMode": "None", "SubtitleLanguagePreference": "eng"},
}
RECOMMENDED = {
    "default": ("GOLDEN ROUTE", "eng"),
    "forced": ("IVORY BEACON", "eng"),
    "forced-other": (None, "eng"),
    "smart-matching": ("IVORY BEACON", "eng"),
    "smart-foreign": ("COPPER SIGNAL", "fra"),
    "smart-container-default": ("IVORY BEACON", "eng"),
    "always": ("COPPER SIGNAL", "eng"),
    "none": (None, "eng"),
}


def captions(cue):
    return f"1\n00:00:01,000 --> 00:00:40,000\n{cue}\n".encode()


def prepare_labels(media, work):
    fixture.make_assets(media)
    video = next((media / "Movies").rglob("Signal*.mp4"))
    movie = video.parents[1] / "Caption Lab (2024)" / "Caption Lab (2024).mkv"
    movie.parent.mkdir()
    (movie.parent / "movie.nfo").write_text("<movie><title>Caption Lab</title><year>2024</year></movie>")
    text = work / "caption.srt"
    text.write_bytes(captions("TRACK LABEL CONTROL"))
    maps = [value for _ in LABEL_TRACKS for value in ("-map", "1:s:0")]
    options = []
    for i, (language, title, flags) in enumerate(LABEL_TRACKS):
        options.extend((f"-metadata:s:s:{i}", f"language={language}",
                        f"-metadata:s:s:{i}", f"title={title}", f"-disposition:s:{i}", flags))
    fixture.render("-stream_loop", "-1", "-i", str(video), "-i", str(text), "-t", "45",
                   "-map", "0:v", "-map", "0:a?", *maps, "-c", "copy", *options,
                   str(movie))


def label_flow(executable, scratch, evidence, server, item, *, pinned):
    preferences(server, SubtitleMode="None")
    item_streams = tracks(sources(detail(server, item)))
    offered = tracks(sources(server.call(f"/Items/{item}/PlaybackInfo")))
    assert len(offered) == len(item_streams) == len(LABEL_TRACKS)
    expected = [("English", "Signs", "Default", "Forced"), ("English", "SDH"),
                ("Chinese", "Simplified"), ("Chinese", "Traditional"),
                ("English", "SUBRIP"), ("English", "SUBRIP"), ("Und", "SUBRIP")]
    labels = [row["DisplayTitle"] for row in offered]
    assert [row["DisplayTitle"] for row in item_streams] == labels
    for label, words in zip(labels, expected):
        assert all(word.casefold() in label.casefold() for word in words), (label, words)
    if not pinned:
        assert len(set(labels)) == len(labels), labels
        assert offered[1]["IsHearingImpaired"]
    with chromium(executable, scratch, evidence, server.origin, browser_type=WebTrace) as browser:
        web_login(browser, server)
        browser.open_movie(item, "Caption Lab")
        browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        until("No playable video", lambda: (state := web_visible(browser)) and state["seconds"] > .5)
        browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=440, y=740)
        browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=600, y=803)
        browser.click(".btnSubtitles")
        shown = until("Subtitles menu did not open", lambda: browser.js(
            "[...document.querySelectorAll('.actionSheetMenuItem')].map(e=>e.textContent.trim())"))
        assert all(any(label in visible for visible in shown) for label in labels), (labels, shown)
        browser.snap(evidence / "labels.png")
    return {"wire": labels, "web": shown}


def prepare(media):
    fixture.make_assets(media)
    movie = next((media / "Movies").rglob("Signal*.mp4"))
    fixture.render("-f", "lavfi", "-i", "testsrc2=s=320x180:r=15,drawbox=y=ih-45:w=iw:h=45:color=black:t=fill",
                   "-f", "lavfi", "-i", "sine=frequency=220:sample_rate=48000",
                   "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
                   "-t", "60", "-map", "0:v", "-map", "1:a", "-map", "2:a",
                   "-metadata:s:a:0", "language=eng", "-metadata:s:a:1", "language=fra",
                   "-disposition:a:0", "default", "-disposition:a:1", "0", "-c:v", "libx264",
                   "-preset", "ultrafast", "-threads", "2", "-pix_fmt", "yuv420p", "-c:a", "aac",
                   "-movflags", "+faststart", str(movie))
    for suffix, (cue, *_) in SCENES.items():
        movie.with_suffix(suffix).write_bytes(captions(cue))
    beacon = movie.parents[1] / "Beacon (2024)" / "Beacon (2024).mp4"
    beacon.parent.mkdir()
    fixture.render("-i", str(movie), "-map", "0:v:0", "-map", "0:a:0",
                   "-c", "copy", "-movflags", "+faststart", str(beacon))
    for suffix, (cue, *_) in SCENES.items():
        beacon.with_suffix(suffix).write_bytes(captions(cue))
    episode = media / "Shows/Night Shift/Season 01/Night Shift S01E02.mp4"
    suffix, data = EPISODE
    episode.with_suffix(suffix).write_bytes(captions(data[0]))


def preferences(server, **changes):
    config = server.call("/Users/Me")["Configuration"]
    body = config | {"SubtitleMode": "Default", "SubtitleLanguagePreference": "",
                     "AudioLanguagePreference": "", "PlayDefaultAudioTrack": True,
                     "RememberSubtitleSelections": False} | changes
    server.call("/Users/Configuration", body)
    return {key: server.call("/Users/Me")["Configuration"].get(key) for key in FIELDS}


def track_table(server, item):
    table = {}
    for track in tracks(sources(detail(server, item))):
        index = track["Index"]
        mime, raw = read(server, subtitle_route(item, index) + "Stream.srt")
        assert mime == "application/x-subrip"
        cue = raw.decode().splitlines()[-1]
        table[cue] = {key: track.get(key) for key in ("Index", "Language", "DisplayTitle", "IsDefault", "IsForced")}
    return table


def inspect_tracks(server, item, expected):
    result = track_table(server, item)
    assert set(result) == {cue for cue, *_ in expected}, result
    for cue, code, default, forced in expected:
        track = result[cue]
        assert (track["Language"], track["IsDefault"], track["IsForced"]) == (code, default, forced), track
        assert (" - Default" in track["DisplayTitle"]) == default
        assert (" - Forced" in track["DisplayTitle"]) == forced
    return result


def offer(server, item, *, profile=False, **choices):
    route = f"/Items/{item}/PlaybackInfo"
    if profile:
        body = {"MediaSourceId": item, "DeviceProfile": DEVICE_PROFILE} | choices
        source = sources(server.call(route, body))
    else:
        source = sources(server.call(route))
    audio = {track["Index"]: track.get("Language") for track in source["MediaStreams"] if track["Type"] == "Audio"}
    return {"subtitle": source.get("DefaultSubtitleStreamIndex"),
            "audio": audio.get(source.get("DefaultAudioStreamIndex")),
            "audio_streams": audio, "scores": {track["Index"]: track.get("Score") for track in tracks(source)},
            "direct": source["SupportsDirectPlay"]}


def matrix(server, item, table):
    result = {}
    for name, changes in CASES.items():
        config = preferences(server, **changes)
        plain = offer(server, item)
        profiled = offer(server, item, profile=True)
        cue, lang = RECOMMENDED[name]
        index = table[cue]["Index"] if cue else None
        assert plain["subtitle"] == profiled["subtitle"] == index, (name, plain, profiled)
        assert plain["audio"] == profiled["audio"] == lang, (name, plain, profiled)
        assert plain["direct"] and profiled["direct"], (name, plain, profiled)
        result[name] = {"config": config, "get": plain, "post": profiled}
    preferences(server, **CASES["smart-matching"])
    french = next(int(index) for index, lang in offer(server, item)["audio_streams"].items() if lang in ("fre", "fra"))
    result["explicit-audio"] = offer(server, item, profile=True, AudioStreamIndex=french)
    preferences(server, **CASES["forced"])
    result["explicit-off"] = offer(server, item, profile=True, SubtitleStreamIndex=-1)
    result["explicit-plain"] = offer(server, item, profile=True, SubtitleStreamIndex=table["COPPER SIGNAL"]["Index"])
    assert result["explicit-audio"]["audio"] == "fra"
    assert result["explicit-audio"]["subtitle"] == table["IVORY BEACON"]["Index"]
    assert result["explicit-off"]["subtitle"] == -1
    assert result["explicit-plain"]["subtitle"] == table["COPPER SIGNAL"]["Index"]
    return result


def episode_matrix(server, item, table):
    result = {}
    for mode in ("Default", "OnlyForced", "Always", "None"):
        preferences(server, SubtitleMode=mode, SubtitleLanguagePreference="eng")
        result[mode] = offer(server, item, profile=True)
        expected = None if mode == "None" else table["PAPER FALCON"]["Index"]
        assert result[mode]["subtitle"] == expected, result[mode]
    return result


def web_flow(browser_path, scratch, evidence, server, item, table, case):
    config = preferences(server, **CASES[case])
    expected = offer(server, item, profile=True)
    with chromium(browser_path, scratch, evidence, server.origin, browser_type=WebTrace) as web:
        web_login(web, server)
        web.open_movie(item, "Beacon")
        web.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        cue, _ = RECOMMENDED[case]
        initial = caption_at(web, 3, cue, margin=22)
        web.snap(evidence / "initial.png")
        rows = web.playback_responses()
        if cue:
            assert rows[-1]["default_index"] == expected["subtitle"], rows
        else:
            assert rows[-1]["default_index"] in (None, -1), rows
        result = {"config": config, "independent_api": expected, "actual_playback_info": rows,
                  "initial": initial, "initial_requests": web.subtitles.copy()}
        if case in ("forced", "none"):
            web_select(web, "Off")
            result["off"] = caption_at(web, 1, None, margin=37)
            web.snap(evidence / "off.png")
            web_select(web, table["COPPER SIGNAL"]["DisplayTitle"])
            result["explicit"] = caption_at(web, 1, "COPPER SIGNAL", margin=37)
            web.snap(evidence / "explicit.png")
        web.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=600, y=803)
        assert stop(web)["method"] == "DirectPlay"
        assert any(row.get("content_range") for row in web.network)
        assert not any(".m3u8" in row["path"] for row in web.network)
        return result | {"requests": web.subtitles}


def android_flow(android, apk, device, server, item, table, evidence):
    config = preferences(server, **CASES["forced"])
    recommend = offer(server, item)
    with android_session(android, apk, device, server, evidence) as trace:
        try:
            device.open("Signal")
        except AssertionError:
            device.open("Signal")

        def observed(file, cue, *, absent=False):
            def visible():
                text = image_text(device.capture(file))
                return {"ocr": text} if (cue in text) != absent else None
            return until(f"Android did not reach the expected {cue} caption state", visible, 20)

        first = observed("android-initial", "IVORY BEACON")
        device.dispatch("pause")
        first["position_ms"] = device.media()[1]
        assert 1000 <= first["position_ms"] < 40_000, first

        def toggle(label):
            device.click(device.show_player_control("Subtitles"))
            device.click(device.control(label))

        toggle("Off")
        off = observed("android-off", "IVORY BEACON", absent=True)
        toggle(table["COPPER SIGNAL"]["DisplayTitle"])
        device.dispatch("play")
        explicit = observed("android-explicit", "COPPER SIGNAL")
        device.key("KEYCODE_BACK")
        until("Android did not stop Direct Play", lambda: any(
            row.get("method") == "DirectPlay" and row["status"] == 204
            and row["path"] == "/Sessions/Playing/Stopped" for row in trace))
        playback = [row for row in trace if row["path"].endswith("/PlaybackInfo") and row["status"] == 200]
        assert playback and playback[0]["selected"] is None, playback
        assert playback[0]["defaults"][0]["subtitle"] == recommend["subtitle"], playback
        assert any(row.get("mime") == "application/x-subrip" for row in trace)
        assert {row["method"] for row in trace if row.get("method")} == {"DirectPlay"}
    return {"config": config, "recommend": recommend, "initial": first,
            "off": off, "explicit": explicit, "wire": trace}


def account_scope(server):
    viewer, _ = sign_in_client(server, OBSERVER, OBSERVER_PASSWORD)
    own = server.call("/Users/Me")
    original = own["Configuration"]
    expect_status(403, viewer.call, f"/Users/Configuration?UserId={own['Id']}", {"SubtitleMode": "Default"})
    anon = fixture.Server(urlsplit(server.origin).port)
    expect_status(401, anon.call, "/Users/Configuration", {"SubtitleMode": "Default"})
    viewer.call(f"/Users/{viewer.call('/Users/Me')['Id']}/Configuration", {"SubtitleMode": "OnlyForced"})
    assert viewer.call("/Users/Me")["Configuration"]["SubtitleMode"] == "OnlyForced"
    assert server.call("/Users/Me")["Configuration"] == original
    return {"cross_account": 403, "anonymous": 401, "separate_modes": True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser")
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--labels", action="store_true", help="Check the rendered embedded-track menu")
    parser.add_argument("--evidence", type=Path)
    pair = parser.add_mutually_exclusive_group()
    pair.add_argument("--upstream-only", action="store_true")
    pair.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    if args.labels and (not args.browser or args.apk):
        parser.error("--labels requires --browser and does not use Android")
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = args.evidence.resolve() if args.evidence else Path(tempfile.mkdtemp(prefix="subtitle-selection-", dir=WORK))
    evidence.mkdir(parents=True, exist_ok=True)
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="scratch-", dir=WORK) as directory, ExitStack() as stack:
            scratch = Path(directory)
            media = scratch / "media"
            if args.labels:
                prepare_labels(media, scratch)
            else:
                prepare(media)
            pairs = {}
            web = None
            if not args.rust_only or args.browser:
                baseline, web = stack.enter_context(upstream(scratch, media))
                if not args.rust_only:
                    baseline.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
                    pairs["upstream"] = baseline
            if not args.upstream_only:
                binary, data, port = args.server.resolve(), scratch / "accounts", listen_port()
                create_accounts(binary, data, admin=True)
                candidate = stack.enter_context(rust_server(binary, port, data, media / "Movies", web,
                                                            evidence, shows=media / "Shows"))
                candidate.sign_in()
                pairs["rust"] = candidate
            for name, server in pairs.items():
                item = signal_item(server)["Id"]
                if args.labels:
                    item = until("Caption Lab movie was not indexed", lambda: next((row["Id"] for row in server.call(
                        "/Items?Recursive=true&IncludeItemTypes=Movie")["Items"] if row["Name"] == "Caption Lab"), None))
                    path = evidence / name
                    path.mkdir()
                    result[name] = label_flow(args.browser, scratch, path, server, item, pinned=name == "upstream")
                    print(f"Stock Web embedded subtitle labels → {name} passed", flush=True)
                    continue
                episode = tree(server)["Departure"]
                table = inspect_tracks(server, item, SCENES.values())
                episode_tracks = inspect_tracks(server, episode, [EPISODE[1]])
                result[name] = {"item": item, "fresh": {key: server.call("/Users/Me")["Configuration"].get(key)
                                                       for key in FIELDS},
                                "movie": table, "episode": episode_tracks,
                                "matrix": matrix(server, item, table),
                                "episode_matrix": episode_matrix(server, episode, episode_tracks)}
                path = evidence / name
                path.mkdir()
                print(f"Subtitle flags and preference matrix → {name} passed", flush=True)
                if args.browser:
                    beacon, = [row for row in server.call("/Items?Recursive=true&IncludeItemTypes=Movie&SearchTerm=Beacon")["Items"]
                               if row["Name"] == "Beacon"]
                    browser_item = beacon["Id"]
                    browser_table = inspect_tracks(server, browser_item, SCENES.values())
                    for case in ("default", "forced", "smart-matching", "none"):
                        out = path / case
                        out.mkdir()
                        result[name].setdefault("web", {})[case] = web_flow(
                            args.browser, scratch / (name + "-" + case), out, server, browser_item, browser_table, case)
                        print(f"Stock Web {case} → {name} passed", flush=True)
                if name == "rust":
                    result[name]["access"] = account_scope(server)
            if args.labels:
                return
            if len(pairs) == 2:
                for field in ("movie", "episode", "matrix", "episode_matrix"):
                    assert result["rust"][field] == result["upstream"][field], field
            if args.apk:
                import android
                android.WORK = scratch / "android"
                apk = args.apk.resolve()
                result["apk"] = android.apk_build(apk)
                failures = []
                with android.emulator(evidence) as device:
                    for name, server in pairs.items():
                        try:
                            result[name]["android"] = android_flow(
                                android, apk, device, server, result[name]["item"], result[name]["movie"], evidence / name)
                            print(f"Rust Android initial forced and explicit overrides → {name} passed", flush=True)
                        except (AssertionError, OSError, subprocess.SubprocessError) as error:
                            (evidence / name / "android-error.txt").write_text(traceback.format_exc())
                            failures.append(f"{name}: {error!r}")
                assert not failures, "\n".join(failures)
            if not args.upstream_only:
                stored = preferences(candidate, **CASES["smart-foreign"])
                auth = candidate.auth
                stack.close()
                with rust_server(binary, listen_port(), data, media / "Movies", None,
                                 evidence, shows=media / "Shows") as restarted:
                    restarted.auth = auth
                    assert {key: restarted.call("/Users/Me")["Configuration"].get(key)
                            for key in FIELDS} == stored
                    picked = offer(restarted, result["rust"]["item"])
                    assert picked["subtitle"] == result["rust"]["movie"]["COPPER SIGNAL"]["Index"]
                    result["rust"]["restart"] = picked
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
