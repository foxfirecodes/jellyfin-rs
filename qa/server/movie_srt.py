# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Replay an external movie SRT through stock Web and optionally Rust Android."""

import argparse
from contextlib import ExitStack, contextmanager
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import re
import subprocess
import tempfile
from threading import Thread
import time
import traceback
import uuid
from urllib.parse import parse_qs, urlsplit
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from episodes import detail, report_stop
from index_cache import ScanProbe
from library_changed import LIMITED, LIMITED_PASSWORD, restricted_viewer, root_ids, sign_in_client
from long_remux import seek
from smoke import (
    ROOT, SIGNAL, WORK, TICKS_PER_MS, Browser, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, queue_media_refresh, resume_position, rust_server,
    signal_item, until, upstream, web_login,
)

FIRST, SECOND = "SILVER ORBIT", "AMBER HARBOR"
LABEL = "English - SUBRIP - External"
SRT = (f"1\n00:00:01,000 --> 00:00:35,000\n{FIRST}\n\n"
       f"2\n00:02:22,000 --> 00:02:56,000\n{SECOND}\n")
DURATION = 360
SEEK_SECONDS = 151
PRESENTATION = ["Type", "Index", "Codec", "Language", "DisplayTitle", "IsExternal", "IsTextSubtitleStream",
                "IsDefault", "IsForced", "IsHearingImpaired", "SupportsExternalStream"]


def prepare(media):
    fixture.make_assets(media)
    movie = next((media / "Movies").rglob("Signal*.mp4"))
    fixture.render("-f", "lavfi", "-i", "testsrc2=s=320x180:r=15,drawbox=y=ih-45:w=iw:h=45:color=black:t=fill",
                   "-f", "lavfi", "-i", "sine=frequency=220:sample_rate=48000",
                   "-t", str(DURATION), "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2",
                   "-pix_fmt", "yuv420p", "-c:a", "aac", "-movflags", "+faststart", str(movie))
    sidecar = movie.with_suffix(".en.srt")
    sidecar.write_text(SRT)
    return movie, sidecar


def sources(data):
    source, = data["MediaSources"]
    return source


def tracks(source):
    return [track for track in source["MediaStreams"] if track["Type"] == "Subtitle"]


def read(server, route):
    with urlopen(Request(server.origin + route, headers={"Authorization": server.auth}), timeout=12) as reply:
        return reply.headers.get_content_type(), reply.read()


def subtitle_route(item, index):
    return f"/Videos/{item}/{item}/Subtitles/{index}/"


def initial(server):
    item = signal_item(server)["Id"]
    data = detail(server, item)
    source = sources(data)
    track, = tracks(source)
    assert track["Index"] == 0 and track["Language"] == "eng" and track["Codec"] == "subrip", track
    assert track["DisplayTitle"] == LABEL
    assert all(track[key] for key in ["IsExternal", "IsTextSubtitleStream", "SupportsExternalStream"])
    assert not any(track[key] for key in ["IsDefault", "IsForced", "IsHearingImpaired"])
    assert tracks(data)[0]["Index"] == track["Index"]
    assert [(row["Type"], row["Index"]) for row in source["MediaStreams"]] == [
        ("Subtitle", 0), ("Video", 1), ("Audio", 2)]
    assert source["DefaultAudioStreamIndex"] == 2
    route = subtitle_route(item, track["Index"])
    assert read(server, route + "Stream.srt") == ("application/x-subrip", SRT.encode())
    mime, js = read(server, route + "0/Stream.js")
    events = json.loads(js)["TrackEvents"]
    assert mime == "application/json" and events == [
        {"Id": "1", "Text": FIRST, "StartPositionTicks": 10_000_000, "EndPositionTicks": 350_000_000},
        {"Id": "2", "Text": SECOND, "StartPositionTicks": 1_420_000_000, "EndPositionTicks": 1_760_000_000},
    ]
    mime, vtt = read(server, route + "0/Stream.vtt")
    assert mime == "text/vtt" and vtt.startswith(b"WEBVTT") and SECOND.encode() in vtt
    offer = sources(server.call(f"/Items/{item}/PlaybackInfo", {
        "SubtitleStreamIndex": "0", "AudioStreamIndex": 2,
        "DeviceProfile": {
            "DirectPlayProfiles": [{"Type": "Video", "Container": "mp4", "VideoCodec": "h264", "AudioCodec": "aac"}],
            "SubtitleProfiles": [{"Format": "vtt", "Method": "External"}],
        },
    }))
    assert offer["SupportsDirectPlay"] and offer["DefaultSubtitleStreamIndex"] == 0
    assert offer["DefaultAudioStreamIndex"] == 2 and not offer.get("TranscodingUrl")
    delivery, = tracks(offer)
    assert delivery["DeliveryMethod"] == "External" and delivery["DeliveryUrl"].split("?")[0].endswith("/0/0/Stream.vtt")
    return item, {"track": {key: track.get(key) for key in PRESENTATION}, "events": events,
                  "stream_indices": [row["Index"] for row in source["MediaStreams"]],
                  "http_offer": request_shape(delivery["DeliveryUrl"])}


def request_shape(url):
    url = urlsplit(url)
    return {"path": url.path, "query_keys": sorted(parse_qs(url.query))}


class WebTrace(Browser):
    def __init__(self, *args):
        super().__init__(*args)
        self.playback = []
        self.subtitles = []

    def observe(self, message):
        super().observe(message)
        event, params = message.get("method"), message.get("params", {})
        if event == "Network.requestWillBeSent":
            request = params["request"]
            shape = request_shape(request["url"])
            if shape["path"].endswith("/PlaybackInfo"):
                body = json.loads(request.get("postData", "{}"))
                self.playback.append((params["requestId"], {
                    "selected": body.get("SubtitleStreamIndex"),
                    "selected_audio": body.get("AudioStreamIndex"),
                    "profiles": body.get("DeviceProfile", {}).get("SubtitleProfiles"),
                }))
            if "/subtitles/" in shape["path"].lower():
                self.subtitles.append(shape)
        elif event == "Network.responseReceived":
            response = params["response"]
            shape = request_shape(response["url"])
            if "/subtitles/" in shape["path"].lower():
                self.subtitles.append(shape | {"status": response["status"], "mime": response["mimeType"]})

    def playback_responses(self):
        result = []
        for request_id, request in self.playback:
            reply = json.loads(self.invoke("Network.getResponseBody", requestId=request_id)["body"])
            source = sources(reply)
            result.append(request | {
                "direct": source["SupportsDirectPlay"],
                "default_index": source.get("DefaultSubtitleStreamIndex"),
                "default_audio": source.get("DefaultAudioStreamIndex"),
                "delivery": [(track.get("DeliveryMethod"), request_shape(track["DeliveryUrl"]))
                             for track in tracks(source) if track.get("DeliveryUrl")],
            })
        return result


def web_visible(browser):
    return browser.js("""(() => {
        const video = [...document.querySelectorAll('video')].find(v => !v.paused && v.readyState >= 2);
        if (!video) return null;
        const captions = [...video.textTracks].filter(t => t.mode === 'showing')
            .flatMap(t => [...t.activeCues || []].map(cue => cue.text.replace(/^\u200e/, '')));
        return { seconds: video.currentTime, captions };
    })()""")


def caption_at(browser, seconds, cue, *, margin=12):
    def state():
        state = web_visible(browser)
        if (state and seconds <= state["seconds"] <= seconds + margin
                and state["captions"] == ([cue] if cue else [])):
            return state
    return until(f"Stock Web did not show {cue!r} near {seconds}s", state, 24)


def web_select(browser, label):
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=440, y=740)
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=600, y=803)
    browser.click(".btnSubtitles")
    browser.click(".actionSheetMenuItem", text=label)


def web_flow(executable, scratch, evidence, server, item):
    with chromium(executable, scratch, evidence, server.origin, browser_type=WebTrace) as browser:
        web_login(browser, server)
        browser.open_movie(item, SIGNAL)
        browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        first = until("No first playable frame", lambda: web_visible(browser))
        # Let Stock Web apply its initial track before exercising the in-player
        # Off control. The fixture's upstream account can start with English.
        if any(offer["default_index"] is not None and offer["default_index"] >= 0
               for offer in browser.playback_responses()):
            caption_at(browser, 1, FIRST)
        web_select(browser, "Off")
        off = caption_at(browser, 1, None, margin=30)
        web_select(browser, LABEL)
        enabled = caption_at(browser, 1, FIRST, margin=33)
        browser.snap(evidence / "web-first-caption.png")
        seek(browser, SEEK_SECONDS / DURATION)
        sought = caption_at(browser, SEEK_SECONDS - 3, SECOND)
        browser.snap(evidence / "web-after-seek.png")
        web_select(browser, "Off")
        disabled = caption_at(browser, SEEK_SECONDS - 3, None, margin=25)
        browser.snap(evidence / "web-captions-off.png")
        # Bring back the player's Back button after the text-track menu closes.
        browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=36, y=24)
        browser.click_point(36, 24)
        saved = until("Web position was not saved", lambda: resume_position(server, item))
        browser.js("true")
        assert abs(saved / 10_000_000 - disabled["seconds"]) < 5
        assert any(row.get("content_range") and row["path"].lower().endswith("/stream.mp4")
                   for row in browser.network)
        methods = {row["method"] for row in browser.network if row.get("method")}
        assert methods == {"DirectPlay"}
        assert not any(".m3u8" in row["path"] for row in browser.network)
        assert any(row.get("status") == 200 and row["path"].endswith("/Stream.js")
                   for row in browser.subtitles)
        return {"first_video": first, "initial_off": off, "first_caption": enabled,
                "sought_caption": sought, "disabled": disabled, "saved_ticks": saved,
                "play_methods": sorted(methods), "playback": browser.playback_responses(),
                "subtitle_requests": browser.subtitles}


def refresh_check(server, sidecar, item, *, reference, probe=None):
    before = detail(server, item)
    route = subtitle_route(item, 0)
    count = len(probe.scans()) if probe else None
    sidecar.unlink()
    if not reference:
        expect_status(404, read, server, route + "Stream.srt")
    queue_media_refresh(server, item)
    until("Removed subtitle remained in PlaybackInfo",
          lambda: not tracks(sources(server.call(f"/Items/{item}/PlaybackInfo"))), 30)
    after_remove = detail(server, item)
    assert after_remove["Id"] == before["Id"] == item
    updated = SRT.replace(FIRST, "COBALT MOON")
    staging = sidecar.with_suffix(".stage")
    staging.write_text(updated)
    staging.replace(sidecar)
    queue_media_refresh(server, item)
    until("New subtitle did not appear in PlaybackInfo",
          lambda: tracks(sources(server.call(f"/Items/{item}/PlaybackInfo"))), 30)
    assert read(server, route + "Stream.srt") == ("application/x-subrip", updated.encode())
    after = detail(server, item)
    assert after["Id"] == item and after["RunTimeTicks"] == before["RunTimeTicks"]
    assert after["UserData"] == before["UserData"]
    keys = ("Type", "Codec", "Width", "Height", "Channels", "SampleRate")
    describe = lambda data: [tuple(stream.get(key) for key in keys)
                             for stream in data["MediaStreams"] if stream["Type"] != "Subtitle"]
    assert describe(before) == describe(after_remove) == describe(after)
    denied = None
    if reference:
        restricted = restricted_viewer(server, reference=True)
        try:
            read(restricted, route + "Stream.srt")
            denied = 200
        except HTTPError as error:
            denied = error.code
    else:
        restricted, user = sign_in_client(server, LIMITED, LIMITED_PASSWORD)
        server.call(f"/Users/{user}/Policy", {"EnableAllFolders": False,
                                             "EnabledFolders": [root_ids(server)["Shows"]]})
        expect_status(404, read, restricted, route + "Stream.srt")
        expect_status(404, read, restricted, f"/Items/{item}/PlaybackInfo")
        expect_status(401, fixture.Server(urlsplit(server.origin).port).call, route + "Stream.srt")
        expect_status(404, read, server, f"/Videos/{item}/{'0' * 32}/Subtitles/0/Stream.srt")
        assert len(probe.scans()) == count
        denied = 404
    return {"removed": True, "readded": True, "ticks": after["UserData"]["PlaybackPositionTicks"],
            "restricted_status": denied, "probes_before_and_after": count, "id": item}


@contextmanager
def android_wire(origin, trace, *, capture_playback=False, media_dir=None, capture_timing=False,
                 reject=None, on_download_chunk=None):
    """Relay emulator requests to loopback while keeping tokens out of evidence."""
    class Handler(BaseHTTPRequestHandler):
        def relay(self):
            started = time.monotonic_ns() if capture_timing else None
            request = request_shape(self.path)
            body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            lower = request["path"].lower()
            download = lower.startswith("/items/") and lower.endswith("/download")
            query = {key.lower(): values[0] for key, values in parse_qs(urlsplit(self.path).query).items()}
            watched = (lower.startswith(("/videos/", "/sessions/playing", "/mediasegments/"))
                       or lower.endswith("/playbackinfo") or lower == "/users/authenticatebyname")
            watched |= download and on_download_chunk is not None
            if lower.startswith("/sessions/playing") and body:
                report = json.loads(body)
                request.update(item=report.get("ItemId"), method=report.get("PlayMethod"),
                               ticks=report.get("PositionTicks"), paused=report.get("IsPaused"),
                               session=report.get("PlaySessionId"), previous=report.get("PreviousPlaySessionId"))
            elif capture_playback and lower.startswith("/videos/"):
                request["session"] = query.get("playsessionid")
            if lower.endswith("/playbackinfo") and body:
                info = json.loads(body)
                request["selected"] = info.get("SubtitleStreamIndex")
                if capture_playback:
                    request["playback_request"] = {key: info.get(key) for key in (
                        "DeviceProfile", "StartTimeTicks", "EnableDirectPlay", "EnableDirectStream",
                        "MaxStreamingBitrate", "MediaSourceId",
                        "EnableTranscoding", "AudioStreamIndex", "SubtitleStreamIndex",
                        "AllowVideoStreamCopy", "AllowAudioStreamCopy",
                    )}
            if reject is not None and (status := reject(request)) is not None:
                request["status"] = status
                trace.append(request)
                self.send_error(status)
                return
            excluded = {"connection", "transfer-encoding", "server", "date"}
            connection = HTTPConnection("127.0.0.1", urlsplit(origin).port, timeout=15)
            try:
                connection.request(self.command, self.path, body, {
                    key: value for key, value in self.headers.items() if key.lower() not in excluded | {"host"}
                })
                with connection.getresponse() as response:
                    ready = time.monotonic_ns() if capture_timing else None
                    playback = None
                    segment = None
                    if lower.endswith("/playbackinfo") and response.status == 200:
                        playback = response.read()
                        info = json.loads(playback)
                        media_sources = info.get("MediaSources", [])
                        request["defaults"] = [
                            {"audio": source.get("DefaultAudioStreamIndex"),
                             "subtitle": source.get("DefaultSubtitleStreamIndex")}
                            for source in media_sources
                        ]
                        if capture_playback:
                            request["error_code"] = info.get("ErrorCode")
                            request["session"] = info.get("PlaySessionId")
                            request["offers"] = [
                                {key: source.get(key) for key in (
                                    "Container", "SupportsDirectPlay", "SupportsDirectStream",
                                    "SupportsTranscoding", "TranscodingContainer", "TranscodingSubProtocol",
                                )} | {
                                    "transcode": request_shape(source["TranscodingUrl"]) | {
                                        "options": {key: values[0] for key, values in
                                                    parse_qs(urlsplit(source["TranscodingUrl"]).query).items()
                                                    if key.casefold() in (
                                                        "segmentcontainer", "videocodec", "audiocodec",
                                                        "starttimeticks", "transcodereasons", "audiostreamindex",
                                                    )}
                                    } if source.get("TranscodingUrl") else None,
                                    "streams": [{key: stream.get(key) for key in (
                                        "Index", "Type", "Codec", "Profile", "BitDepth", "Width", "Height",
                                        "VideoRangeType", "Channels", "SampleRate",
                                    )} for stream in source.get("MediaStreams", [])],
                                } for source in media_sources
                            ]
                    media_segment = "/hls" in lower and lower.endswith((".ts", ".mp4", ".m4s"))
                    media_playlist = lower.startswith("/videos/") and lower.endswith(".m3u8")
                    if (media_dir is not None and response.status == 200 and self.command == "GET"
                            and (media_segment or media_playlist)
                            and 0 < int(response.getheader("Content-Length", "0")) <= 8 * 1024 * 1024):
                        segment = response.read()
                        name = f"{uuid.uuid4().hex[:10]}-{Path(lower).name}"
                        saved = segment
                        if media_playlist:
                            saved = re.sub(rb"\?[^\r\n\x22]*", b"", segment)
                        (media_dir / name).write_bytes(saved)
                        request["capture"] = name
                    if watched:
                        request.update(status=response.status, mime=response.getheader("Content-Type"),
                                       range=response.getheader("Content-Range"))
                        if capture_timing:
                            request.update(request_ns=started, headers_ns=ready)
                        trace.append(request)
                    self.send_response(response.status)
                    for key, value in response.getheaders():
                        if key.lower() not in excluded:
                            self.send_header(key, value)
                    self.end_headers()
                    if self.command != "HEAD":
                        if playback is not None:
                            self.wfile.write(playback)
                        elif segment is not None:
                            self.wfile.write(segment)
                        else:
                            notify = on_download_chunk if download else None
                            while chunk := response.read(65536):
                                self.wfile.write(chunk)
                                if notify:
                                    notify()
                                    notify = None
                    if capture_timing and watched:
                        self.wfile.flush()
                        request["forwarded_ns"] = time.monotonic_ns()
            except (BrokenPipeError, ConnectionResetError):
                pass
            finally:
                connection.close()

        do_GET = do_HEAD = do_POST = do_DELETE = relay

        def log_message(self, *_):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server.server_port
        finally:
            server.shutdown()
            thread.join()


def image_text(screenshot):
    image = screenshot if isinstance(screenshot, bytes) else None
    result = subprocess.run(["tesseract", screenshot if image is None else "stdin", "stdout", "--psm", "11"],
                            input=image, capture_output=True, check=True)
    return " ".join(re.findall(r"[A-Z]+", result.stdout.decode().upper()))


@contextmanager
def android_session(android, apk, device, server, evidence, *, capture_playback=False, media_dir=None,
                    capture_timing=False, reject=None, on_download_chunk=None):
    device.path = evidence
    trace = []
    device.reset_portrait()
    device.adb("uninstall", android.PACKAGE, check=False)
    device.adb("install", apk)
    with android_wire(server.origin, trace, capture_playback=capture_playback, media_dir=media_dir,
                      capture_timing=capture_timing, reject=reject, on_download_chunk=on_download_chunk) as port:
        device.adb("reverse", f"tcp:{port}", f"tcp:{port}")
        try:
            def home_ready():
                def home_frame():
                    return "MY MEDIA" in image_text(device.capture("android-home"))
                try:
                    return until("Android Home did not show My Media", home_frame, 20)
                except AssertionError:
                    return None

            try:
                device.login(port, home_ready)
            except AssertionError:
                # A cold emulator can leave the sign-in dialog during input.
                # This is a disposable install with only synthetic account data.
                device.reset_portrait()
                device.shell("pm", "clear", android.PACKAGE)
                device.login(port, home_ready)
            yield trace
        except Exception:
            try:
                device.capture("android-failure")
                device.nodes()
                (evidence / "android-failure.xml").write_bytes(
                    device.adb("exec-out", "cat", "/data/local/tmp/jellyfin-qa.xml", check=False))
            except (OSError, subprocess.SubprocessError) as error:
                (evidence / "android-capture-error.txt").write_text(str(error) + "\n")
            raise
        finally:
            device.shell("am", "force-stop", android.PACKAGE, check=False)
            device.adb("reverse", "--remove", f"tcp:{port}", check=False)
            (evidence / "android-wire.json").write_text(json.dumps(trace, indent=2) + "\n")


def android_flow(android, apk, device, server, item, evidence):
    # Clear only the synthetic movie's resume position so this pairing starts at cue one.
    report_stop(server, item, 0)
    assert resume_position(server, item) == 0, "The synthetic watch reset did not take effect"
    with android_session(android, apk, device, server, evidence) as trace:
        device.open(SIGNAL)
        device.dispatch("pause")
        device.click(device.show_player_control("Subtitles"))
        device.capture("android-subtitle-menu")
        device.click(device.control(LABEL))
        device.dispatch("play")

        def visible(name, expected, *, timeout=8):
            def read_frame():
                screenshot = device.capture(name)
                text = image_text(screenshot)
                return text if expected in text else None
            return until(f"Android did not render {expected}", read_frame, timeout)

        first = visible("android-first-caption", FIRST)
        device.dispatch("pause")
        first_position = device.media()[1]
        assert 1000 <= first_position < 35_000, first_position

        def select(label):
            device.click(device.show_player_control("Subtitles"))
            device.click(device.control(label))

        select("Off")
        until("Android's first caption remained visible after Off",
              lambda: FIRST not in image_text(device.capture("android-first-caption-off")))
        select(LABEL)
        device.dispatch("play")
        visible("android-first-caption-reenabled", FIRST)

        def seek_while_playing(seconds):
            # Read the bounds with the OSD held open, then scrub during playback.
            device.dispatch("pause")
            x0, y0, x1, y1 = device.bounds(device.show_player_control("Seek"))
            device.dispatch("play")
            device.tap(round(x0 + (x1 - x0) * seconds / DURATION), (y0 + y1) // 2)

        seek_while_playing(SEEK_SECONDS)
        until("Android did not seek into second cue",
              lambda: 142_000 <= device.media()[1] < 176_000)
        active_seek_position = device.media()[1]
        second = None
        try:
            second = visible("android-after-seek", SECOND)
        except AssertionError:
            # Compare selected-sidecar behavior across both pairings even
            # if the client misses a cue that was already active at seek.
            device.capture("android-missed-active-cue")
            # Land a few seconds before cue two so it can start naturally.
            seek_while_playing(138)
            try:
                second = visible("android-after-cue-start", SECOND, timeout=18)
            except AssertionError:
                device.capture("android-missed-cue-start")
        device.dispatch("pause")
        select("Off")
        device.dispatch("play")

        def off():
            text = image_text(device.capture("android-captions-off"))
            return bool(device.playing(SIGNAL)) and SECOND not in text
        until("Android caption was still visible after Off", off)
        stopped = device.media()[1]
        assert 142_000 <= stopped < 176_000, stopped
        device.key("KEYCODE_BACK")
        report = until("Android did not report a Direct Play stop", lambda: next(
            (row for row in trace if row["path"] == "/Sessions/Playing/Stopped"
             and row.get("method") == "DirectPlay" and row["status"] == 204), None))
        saved = until("Android did not save movie progress", lambda: resume_position(server, item))
        assert saved == report["ticks"], (saved, report["ticks"])
        assert abs(saved // TICKS_PER_MS - stopped) < 5000, (saved, stopped)
        assert any(row.get("mime") == "application/x-subrip" and row["path"].endswith("/Stream.srt")
                   for row in trace), trace
        assert trace and {row["method"] for row in trace if row.get("method")} == {"DirectPlay"}, trace
        assert any(row.get("range") for row in trace if "/subtitles/" not in row["path"].lower())
        return {"first_ocr": first, "first_position_ms": first_position,
                "active_seek_position_ms": active_seek_position,
                "active_seek_rendered": second is not None and not (evidence / "android-missed-active-cue.png").exists(),
                "sought_ocr": second, "disabled_position_ms": stopped,
                "saved_ticks": saved, "wire_requests": trace}

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", required=True, help="Chromium executable")
    parser.add_argument("--apk", type=Path, help="Existing x86_64 Media3 APK. Requires Tesseract.")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="movie-srt-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    result = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="scratch-", dir=WORK) as temp, ExitStack() as stack:
            scratch = Path(temp)
            movie, sidecar = prepare(scratch / "media")
            baseline, web = stack.enter_context(upstream(scratch, scratch / "media"))
            probe = ScanProbe(scratch, probe_flag="-show_streams")
            data = scratch / "data"
            create_accounts(args.server.resolve(), data, admin=True)
            subprocess.run([args.server.resolve(), "add-user", "--data", data, LIMITED],
                           input=LIMITED_PASSWORD + "\n", text=True, check=True, stdout=subprocess.DEVNULL)
            candidate = stack.enter_context(rust_server(args.server.resolve(), listen_port(), data,
                                            movie.parents[1], web, evidence, shows=movie.parents[2] / "Shows",
                                            env=probe.env))
            candidate.sign_in()
            pairs = {"upstream": baseline, "rust": candidate}
            for name, server in pairs.items():
                out = evidence / name
                out.mkdir()
                item, result[name] = initial(server)
                result[name]["id"] = item
                result[name]["web"] = web_flow(args.browser, scratch / name, out, server, item)
                print(f"Stock Web → {name} passed", flush=True)
            failures = []
            if args.apk:
                import android
                android.WORK = scratch / "android"
                result["apk"] = android.apk_build(args.apk.resolve())
                with android.emulator(evidence) as device:
                    for name, server in pairs.items():
                        try:
                            result[name]["android"] = android_flow(
                                android, args.apk.resolve(), device, server, result[name]["id"], evidence / name)
                            android_result = result[name]["android"]
                            print(f"Rust Android → {name}: first cue and Direct Play; "
                                  f"cue after active seek={android_result['active_seek_rendered']}, "
                                  f"later cue rendered={bool(android_result['sought_ocr'])}", flush=True)
                        except (AssertionError, OSError, subprocess.SubprocessError) as error:
                            result[name]["android_failure"] = str(error)
                            (evidence / name / "android-error.txt").write_text(traceback.format_exc())
                            failures.append(f"{name}: {error}")
            for name, server in pairs.items():
                result[name]["refresh"] = refresh_check(server, sidecar, result[name]["id"],
                                                        reference=name == "upstream",
                                                        probe=probe if name == "rust" else None)
                sidecar.write_text(SRT)
                print(f"Explicit subtitle refresh → {name} passed", flush=True)
            assert not failures, "\n".join(failures)
            if args.apk:
                for key in ("active_seek_rendered", "sought_ocr"):
                    assert bool(result["upstream"]["android"][key]) == bool(result["rust"]["android"][key]), key
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
