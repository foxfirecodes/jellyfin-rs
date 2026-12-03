# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Check the headless movie server over HTTP and optionally with stock Web and Rust Android."""

import argparse
import base64
from contextlib import ExitStack, closing, contextmanager
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
import uuid
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import Request, urlopen

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "visual"))
from cleanup import cleanup_on_signal, stop_process_group
import fixture

ROOT = fixture.ROOT
WORK = ROOT / "target/server-qa"
SIGNAL = "Signal"
OBSERVER = "second-viewer"
OBSERVER_PASSWORD = "second-synthetic-password"
TICKS_PER_MS = 10_000


def until(message, read, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if value := read():
            return value
        time.sleep(.15)
    raise AssertionError(message)


@contextmanager
def process(command, log, *, env=None):
    with log.open("ab") as output:
        child = subprocess.Popen(command, cwd=ROOT, stdout=output, stderr=subprocess.STDOUT,
                                 env=env, start_new_session=True)
        try:
            yield child
        finally:
            stop_process_group(child, timeout=8)


def json_get(url):
    with urlopen(url, timeout=3) as response:
        return json.load(response)


def listen_port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def render_assets(media, extra):
    fixture.make_assets(media)
    signal_movie = media / "Movies/Signal (2024)/Signal (2024).mp4"
    if extra:
        short = media / "Movies/Second Feature (2025).mp4"
        signal_movie.replace(short)
    fixture.render("-f", "lavfi", "-i", "testsrc2=s=320x180:r=15",
                   "-f", "lavfi", "-i", "sine=frequency=220:sample_rate=48000",
                   "-t", "360", "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2",
                   "-pix_fmt", "yuv420p", "-c:a", "aac", "-movflags", "+faststart", str(signal_movie))
    return signal_movie


def create_accounts(binary, directory, *, admin=False):
    for name, password in [(fixture.USER, fixture.PASSWORD), (OBSERVER, OBSERVER_PASSWORD)]:
        command = [binary, "add-user", "--data", directory, name]
        if admin and name == fixture.USER:
            command.append("--admin")
        subprocess.run(command, input=password + "\n",
                       text=True, check=True, stdout=subprocess.DEVNULL)


@contextmanager
def rust_server(binary, port, data, movies, web, evidence, *, shows=None, env=None, serve_args=(),
                wait_for_catalog=True):
    command = [binary, "serve", "--listen", f"127.0.0.1:{port}", "--data", data,
               "--name", "Rust Server QA"]
    if movies:
        command.extend(["--movies", movies])
    if shows:
        command.extend(["--shows", shows])
    if web:
        command.extend(["--web", web])
    command.extend(serve_args)
    log = evidence / "rust-server.log"
    offset = log.stat().st_size if log.exists() else 0
    test_env = {**(os.environ if env is None else env)}
    test_env.setdefault("JELLYFIN_RS_LOG", "debug")
    with process(command, log, env=test_env) as child:
        server = fixture.Server(port)

        def ready():
            if child.poll() is not None:
                raise AssertionError(f"Rust server exited. See {evidence / 'rust-server.log'}")
            try:
                return json_get(f"{server.origin}/System/Info/Public")
            except OSError:
                return None
        until("Rust server did not start", ready)
        if wait_for_catalog:
            def initial_pass_finished():
                if child.poll() is not None:
                    raise AssertionError(f"Rust server exited. See {log}")
                with log.open("rb") as output:
                    output.seek(offset)
                    state = output.read()
                return (b"Initial library scan finished " in state or b"Initial library scan skipped " in state
                        or any(line.startswith(b"Indexed ") for line in state.splitlines()))
            until("Rust startup scan did not finish", initial_pass_finished, timeout=60)
        yield server


@contextmanager
def upstream(scratch, media, *, container=None, prepared=False):
    port = listen_port()
    container = container or f"jellyfin-rs-server-qa-{uuid.uuid4().hex[:10]}"
    try:
        fixture.start(port, container=container, media=media, prepared=prepared)
        server = fixture.Server(port)
        server.sign_in()
        item = signal_item(server)
        server.call(f"/UserItems/{item['Id']}/UserData",
                    {"PlaybackPositionTicks": 0, "Played": False, "PlayCount": 0})
        web = scratch / "web"
        web.mkdir()
        fixture.execute("docker", "cp", f"{container}:/jellyfin/jellyfin-web/.", str(web))
        yield server, web
    finally:
        if fixture.container_info(container):
            fixture.execute("docker", "stop", container, stdout=subprocess.DEVNULL)


def signal_item(server):
    items = server.call("/Items?recursive=true&includeItemTypes=Movie&searchTerm=Signal")["Items"]
    item, = [item for item in items if item["Name"] == SIGNAL]
    return item


def resume_position(server, item):
    resume = server.call("/UserItems/Resume?mediaTypes=Video")["Items"]
    return next((entry["UserData"]["PlaybackPositionTicks"] for entry in resume if entry["Id"] == item), 0)


def expect_status(status, callback, *args, **kwargs):
    try:
        callback(*args, **kwargs)
    except HTTPError as error:
        assert error.code == status, (args, status, error.code)
    else:
        raise AssertionError(f"{args} did not return {status}")


def queue_media_refresh(server, item):
    return server.call(f"/Items/{item}/Refresh?metadataRefreshMode=Default&imageRefreshMode=Default", method="POST")


def refresh_media(server, item):
    queue_media_refresh(server, item)

    def playable():
        try:
            return server.call(f"/Items/{item}/PlaybackInfo")
        except HTTPError as error:
            if error.code != 409:
                raise
            return None
    return until("Refreshed media did not become playable", playable)


def http_flow(binary, scratch, media, movie, evidence):
    data = scratch / "http-db"
    create_accounts(binary, data)
    port = listen_port()
    with rust_server(binary, port, data, media / "Movies", None, evidence) as server:
        expect_status(401, server.call, "/Items")
        expect_status(401, server.sign_in, fixture.USER, "wrong")
        expect_status(401, server.sign_in, "unknown", "wrong")
        user = server.sign_in()
        other = fixture.Server(port)
        other_user = other.sign_in(OBSERVER, OBSERVER_PASSWORD)
        assert user != other_user
        views = server.call("/UserViews")["Items"]
        view, = views
        movies = server.call(f"/Items?parentId={view['Id']}&includeItemTypes=Movie&sortBy=SortName")
        assert [item["Name"] for item in movies["Items"]][:1] == ["Second Feature"]
        assert movies["TotalRecordCount"] >= 2
        paged = server.call(f"/Items?parentId={view['Id']}&includeItemTypes=Movie&startIndex=1&limit=1")
        assert paged["StartIndex"] == 1 and len(paged["Items"]) == 1
        item = signal_item(server)["Id"]
        detail = server.call(f"/Items/{item}")
        assert detail["Overview"] and detail["ProductionYear"] == 2024
        assert abs(detail["RunTimeTicks"] / 10_000_000 - 360) < .1
        route = f"/Items/{item}/PlaybackInfo"
        expect_status(403, server.call, route, {"UserId": other_user})
        assert server.call(route, {"EnableDirectPlay": False})["ErrorCode"] == "NoCompatibleStream"
        assert server.call(route, {"DeviceProfile": {"DirectPlayProfiles": [
            {"Type": "Video", "Container": "webm", "VideoCodec": "vp9"},
        ]}})["ErrorCode"] == "NoCompatibleStream"
        audio = next(track["Index"] for track in detail["MediaStreams"] if track["Type"] == "Audio")
        negotiation = server.call(route, {"UserId": user, "AudioStreamIndex": str(audio), "DeviceProfile": {"DirectPlayProfiles": [
            {"Type": "Video", "Container": "mp4", "VideoCodec": "h264", "AudioCodec": "aac"},
        ]}})
        source, = negotiation["MediaSources"]
        assert source["SupportsDirectPlay"] and source["Id"] == item
        assert {stream["Codec"] for stream in source["MediaStreams"]} == {"h264", "aac"}
        token = server.auth.rsplit('Token="', 1)[1].rstrip('"')
        stream = f"{server.origin}/Videos/{item}/stream.mp4?Static=true&MediaSourceId={item}"
        expect_status(401, urlopen, stream)
        stream += f"&ApiKey={token}"
        with urlopen(Request(stream, method="HEAD"), timeout=8) as response:
            size = int(response.headers["Content-Length"])
            assert size == movie.stat().st_size and response.headers["Accept-Ranges"] == "bytes"
            assert response.read() == b""
        with movie.open("rb") as file:
            for range_, offset, length in [("bytes=18-51", 18, 34), ("bytes=-13", size - 13, 13)]:
                with urlopen(Request(stream, headers={"Range": range_}), timeout=8) as response:
                    assert response.status == 206
                    assert response.headers["Content-Range"] == f"bytes {offset}-{offset + length - 1}/{size}"
                    file.seek(offset)
                    assert response.read() == file.read(length)
        expect_status(416, urlopen, Request(stream, headers={"Range": f"bytes={size}-"}))
        image_url = f"{server.origin}/Items/{item}/Images/Primary"
        expect_status(404, urlopen, image_url)
        tagged_image = image_url + "?tag=" + detail["ImageTags"]["Primary"]
        expect_status(404, urlopen, tagged_image)
        with urlopen(Request(tagged_image, headers={"Authorization": server.auth}), timeout=8) as response:
            assert response.headers["Content-Type"] == "image/png"

        report = {"ItemId": item, "PlaySessionId": negotiation["PlaySessionId"], "MediaSourceId": item,
                  "PositionTicks": 0, "IsPaused": False, "CanSeek": True, "PlayMethod": "DirectPlay"}
        playing = "/Sessions/Playing"
        server.call(playing, report)
        server.call(playing, report)
        report["PositionTicks"] = 1_250_000_000
        server.call(playing + "/Progress", report)
        assert resume_position(server, item) == report["PositionTicks"]
        report["PositionTicks"] = 1_450_000_000
        expect_status(403, server.call, playing + "/Stopped?userId=" + other_user, report)
        server.call(playing + "/Stopped", report)
        server.call(playing + "/Progress", {**report, "PositionTicks": 1_300_000_000})
        assert resume_position(server, item) == report["PositionTicks"]
        assert server.call(f"/Items/{item}")["UserData"]["PlayCount"] == 1
        assert resume_position(other, item) == 0
        expect_status(403, other.call, f"/UserItems/Resume?userId={user}")
        expect_status(403, other.call, f"/Users/{user}/Items/{item}")
        preferences = "/DisplayPreferences/usersettings?client=emby"
        server.call(preferences, {"CustomPrefs": {"homesection0": "resume"}})
        assert other.call(preferences)["CustomPrefs"]["homesection0"] == "smalllibrarytiles"
        server_id = server.call("/System/Info/Public")["Id"]
        auth = server.auth

    with rust_server(binary, port, data, media / "Movies", None, evidence) as restarted:
        restarted.auth = auth
        assert restarted.call("/Users/Me")["Id"] == user
        assert restarted.call("/System/Info/Public")["Id"] == server_id
        assert signal_item(restarted)["Id"] == item
        assert resume_position(restarted, item) == report["PositionTicks"]
        assert restarted.call(preferences)["CustomPrefs"]["homesection0"] == "resume"
        short = restarted.call("/Items?recursive=true&searchTerm=Second+Feature")["Items"][0]
        progress = {**report, "ItemId": short["Id"], "MediaSourceId": short["Id"],
                    "PositionTicks": 90_000_000}
        restarted.call(playing, progress)
        restarted.call(playing + "/Stopped", progress)
        assert restarted.call(f"/Items/{short['Id']}")["UserData"]["Played"]
        assert resume_position(restarted, short["Id"]) == 0
        restarted.call("/Sessions/Logout", {})
        expect_status(401, restarted.call, "/Users/Me")
        expect_status(401, urlopen, stream)
        assert other.call("/Users/Me")["Id"] == other_user
    return {"stream_bytes": size, "restarted_at_ticks": report["PositionTicks"], "second_account_ticks": 0}


class Browser:
    def __init__(self, connection, origin):
        self.connection = connection
        self.origin = origin
        self.serial = 0
        self.network = []
        self.playback_info_error = None

    def invoke(self, method, **params):
        return self.commands((method, params))[0]

    def send(self, method, **params):
        self.serial += 1
        self.connection.send(json.dumps({"id": self.serial, "method": method, "params": params}))
        return self.serial

    def commands(self, *commands):
        identifiers = [self.send(method, **params) for method, params in commands]
        results = {}
        while len(results) < len(commands):
            message = json.loads(self.connection.recv())
            identifier = message.get("id")
            if identifier in identifiers:
                assert "error" not in message, message.get("error")
                results[identifier] = message.get("result", {})
            else:
                self.observe(message)
        return [results[identifier] for identifier in identifiers]

    def observe(self, message):
        event = message.get("method")
        if event == "Network.responseReceived":
            response = message["params"]["response"]
            path = urlsplit(response["url"]).path
            if response["url"].startswith(self.origin + "/") and not path.startswith("/web/"):
                headers = {key.lower(): value for key, value in response["headers"].items()}
                self.network.append({"path": path, "status": response["status"],
                                     "content_range": headers.get("content-range")})
                if path.endswith("/PlaybackInfo") and response["status"] >= 400:
                    self.playback_info_error = message["params"]["requestId"]
        elif event == "Network.requestWillBeSent":
            request = message["params"]["request"]
            path = urlsplit(request["url"]).path
            if path.startswith("/Sessions/Playing") and request.get("postData"):
                report = json.loads(request["postData"])
                self.network.append({"path": path, "position_ticks": report.get("PositionTicks"),
                                     "method": report.get("PlayMethod")})

    def js(self, expression):
        result = self.invoke("Runtime.evaluate", expression=expression, returnByValue=True)
        assert not result.get("exceptionDetails"), result.get("exceptionDetails")
        return result.get("result", {}).get("value")

    def click(self, selector, *, text=None, fraction=.5):
        return self.select(
            f"Array.from(document.querySelectorAll({json.dumps(selector)})).find(e => "
            f"e.checkVisibility() && ({json.dumps(text)} === null || e.textContent.trim() === {json.dumps(text)}))", fraction)

    def select(self, expression, fraction=.5):
        previous = None

        def stable_target():
            nonlocal previous
            point = self.js(f"""
                (() => {{
                    const target = {expression};
                    if (!target) return null;
                    target.scrollIntoView({{block: 'center'}});
                    const r = target.getBoundingClientRect();
                    const x = Math.round(r.left + r.width * {fraction});
                    const y = Math.round(r.top + r.height / 2);
                    return target.contains(document.elementFromPoint(x, y)) ? [x, y] : null;
                }})()
            """)
            # The library page can mount while its title links are still sliding into place.
            stable = point if point == previous else None
            previous = point
            return stable

        point = until(f"Could not find visible {expression}", stable_target)
        self.click_point(*point)

    def click_point(self, x, y):
        # Queue both halves together so a delayed CDP reply cannot turn a click into a long press.
        self.commands(*(
            ("Input.dispatchMouseEvent", {"type": event, "x": x, "y": y, "button": "left", "clickCount": 1})
            for event in ("mousePressed", "mouseReleased")
        ))

    def open_movie(self, item, title):
        self.click("a", text="Movies")
        # Home still exposes the same movie link while the library route loads.
        self.click(f"#moviesPage .itemsContainer a[href*='{item}']", text=title)

    def insert(self, selector, text):
        self.click(selector)
        self.invoke("Input.insertText", text=text)

    def snap(self, path):
        image = self.invoke("Page.captureScreenshot", format="png", fromSurface=True)
        path.write_bytes(base64.b64decode(image["data"]))

    def time(self):
        return self.js("Array.from(document.querySelectorAll('video')).find(v => !v.paused && v.readyState >= 2)?.currentTime")


@contextmanager
def chromium(executable, scratch, evidence, origin, *, browser_type=Browser, final_snapshot=True, temporary=None):
    import websocket

    # Chromium places shared-memory fallback files and download spills in TMPDIR.
    # Keep this path short for Chromium's Unix-domain sockets.
    temporary = temporary or ROOT / "target/tmp"
    temporary.mkdir(parents=True, exist_ok=True)
    scratch.mkdir(parents=True, exist_ok=True)
    with ExitStack() as stack:
        runtime = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="web-", dir=temporary)))
        profile = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="browser-", dir=scratch)))
        env = {**os.environ, "TMPDIR": str(runtime), "XDG_CONFIG_HOME": str(runtime / "config"),
               "XDG_CACHE_HOME": str(runtime / "cache")}
        child = stack.enter_context(process(
            [executable, "--headless", "--no-first-run", "--no-default-browser-check",
             "--disable-dev-shm-usage", "--disable-background-networking", "--remote-debugging-port=0",
             "--window-size=1280,900", f"--user-data-dir={profile}", "about:blank"],
            evidence / "chromium.log", env=env))
        active = profile / "DevToolsActivePort"
        def debugger_port():
            if child.poll() is not None:
                raise RuntimeError(f"Chromium exited with {child.returncode}. See {evidence / 'chromium.log'}")
            try:
                port, newline, _ = active.read_text().partition("\n")
                return int(port) if newline else None
            except (FileNotFoundError, ValueError):
                return None
        port = until("Chromium did not start", debugger_port)
        target = next(page for page in json_get(f"http://127.0.0.1:{port}/json/list") if page["type"] == "page")
        with closing(websocket.create_connection(target["webSocketDebuggerUrl"], timeout=8, suppress_origin=True)) as connection:
            browser = browser_type(connection, origin)
            browser.invoke("Page.enable")
            browser.invoke("Network.enable")
            browser.invoke("Emulation.setDeviceMetricsOverride", width=1280, height=900, deviceScaleFactor=1, mobile=False)
            try:
                yield browser
            finally:
                try:
                    if final_snapshot:
                        browser.snap(evidence / "web-last.png")
                    if browser.playback_info_error:
                        error = browser.invoke("Network.getResponseBody", requestId=browser.playback_info_error)
                        (evidence / "web-playback-info-error.txt").write_text(error["body"])
                finally:
                    (evidence / "web-network.json").write_text(json.dumps(browser.network, indent=2) + "\n")


def web_login(browser, server, username=fixture.USER, password=fixture.PASSWORD):
    browser.invoke("Page.navigate", url=server.origin + "/web/")
    browser.insert("#txtManualName", username)
    browser.insert("#txtManualPassword", password)
    browser.click(".manualLoginForm button[type=submit]")


def web_flow(executable, scratch, evidence, server):
    server.sign_in()
    item = signal_item(server)["Id"]
    with chromium(executable, scratch, evidence, server.origin) as browser:
        web_login(browser, server)
        browser.open_movie(item, SIGNAL)
        until("Movie detail page did not load", lambda: browser.js(
            "[...document.querySelectorAll('.btnPlayOrResume, .btnPlay[data-action=resume]')].some(e => e.checkVisibility())"))
        browser.snap(evidence / "web-signal.png")
        browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        until("Stock Web did not play the movie", lambda: (browser.time() or 0) > 1)
        browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=500, y=790)
        browser.click(".osdPositionSlider", fraction=.42)
        until("The stock Web player did not seek", lambda: (browser.time() or 0) > 130)
        position = browser.time()
        assert 130 < position < 170, position
        browser.snap(evidence / "web-seek.png")
        browser.click_point(38, 24)  # Player's Back arrow in the pinned 1280×900 viewport.
        until("The Web stop request did not complete", lambda: browser.js("true") and any(
            record["path"] == "/Sessions/Playing/Stopped" and record.get("status") == 204
            for record in browser.network))
        ticks = until("No resume point from the Web stop report", lambda: resume_position(server, item))
        stop = next(record["position_ticks"] for record in browser.network
                    if record["path"] == "/Sessions/Playing/Stopped" and "position_ticks" in record)
        assert ticks == stop, (ticks, stop)
        assert abs(ticks / 10_000_000 - position) < 4, (position, ticks)
        stream = [record for record in browser.network if record["path"].startswith(f"/Videos/{item}/")]
        assert any(record.get("status") == 206 and record["content_range"] for record in stream)
        assert any(record["path"] == "/Sessions/Playing" and record.get("method") == "DirectPlay"
                   for record in browser.network)
    return {"movie_id": item, "seek_seconds": position, "stopped_ticks": ticks, "stream": stream}


def android_flow(android, apk, device, server, port, item, evidence, *, title=SIGNAL, before_back=None):
    evidence.mkdir(exist_ok=True)
    device.path = evidence
    device.reset_portrait()
    device.adb("uninstall", android.PACKAGE, check=False)
    device.adb("install", apk)
    device.adb("reverse", f"tcp:{port}", f"tcp:{port}")
    try:
        saved_ms = resume_position(server, item) // TICKS_PER_MS

        def resume_rail():
            from PIL import Image
            from io import BytesIO
            data = device.image()
            with Image.open(BytesIO(data)) as screenshot:
                # The progress strip is just below the first Resume overlay at this viewport.
                if screenshot.size != (864, 1776) or not any(
                    r < 20 and g > 140 and b > 190
                    for r, g, b in screenshot.convert("RGB").crop((100, 1150, 140, 1250)).get_flattened_data()
                ):
                    return None
            return data

        def home_ready():
            try:
                return until(f"{title}'s Continue Watching card did not appear", resume_rail, timeout=12)
            except AssertionError:
                return None

        home = device.login(port, home_ready)
        (evidence / "android-continue-watching.png").write_bytes(home)
        device.tap(538, 1150)
        until(f"Android did not play {title}", lambda: device.playing(title), timeout=20)
        state, position, actual_title = device.media()
        assert saved_ms - 2000 <= position <= saved_ms + 10_000, (state, position, saved_ms)
        android.require_moving_video(device, title, "android-resumed")
        if before_back:
            before_back(device)
        device.key("KEYCODE_BACK")
        return {"saved_ms": saved_ms, "playing_ms": position, "title": actual_title}
    except Exception:
        device.capture("android-failure")
        device.nodes()
        (evidence / "android-failure.xml").write_bytes(
            device.adb("exec-out", "cat", "/data/local/tmp/jellyfin-qa.xml", check=False))
        raise
    finally:
        device.adb("reverse", "--remove", f"tcp:{port}", check=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", help="Chromium executable. Also run stock Web against both servers.")
    parser.add_argument("--apk", type=Path, help="Rust x86_64 Android APK. Requires --browser and the QA Android SDK.")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    args = parser.parse_args()
    if args.apk and not args.browser:
        parser.error("--apk needs the saved position from --browser")
    args.server = args.server.resolve()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    results = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="scratch-", dir=WORK) as directory:
            scratch = Path(directory)
            media = scratch / "media"
            movie = render_assets(media, extra=True)
            results["http"] = http_flow(args.server, scratch, media, movie, evidence)
            print("HTTP playback and restart passed", flush=True)
            if not args.browser:
                return
            (media / "Movies/Second Feature (2025).mp4").unlink()
            reference = evidence / "upstream"
            candidate = evidence / "rust"
            for path in (reference, candidate, scratch / "reference", scratch / "candidate"):
                path.mkdir()
            with upstream(scratch, media) as (baseline, web):
                results["upstream_web"] = web_flow(args.browser, scratch / "reference", reference, baseline)
                print("Pinned stock Web → upstream passed", flush=True)
                data = scratch / "client-db"
                create_accounts(args.server, data)
                port = listen_port()
                with rust_server(args.server, port, data, media / "Movies", web, candidate) as server:
                    results["rust_web"] = web_flow(args.browser, scratch / "candidate", candidate, server)
                    auth = server.auth
                with rust_server(args.server, port, data, media / "Movies", web, candidate) as restarted:
                    restarted.auth = auth
                    result = results["rust_web"]
                    assert resume_position(restarted, result["movie_id"]) == result["stopped_ticks"]
                    print("Pinned stock Web → Rust → restart passed", flush=True)
                    if args.apk:
                        import android
                        android.WORK = scratch / "android"
                        apk = args.apk.resolve()
                        results["apk"] = android.apk_build(apk)
                        with android.emulator(evidence) as device:
                            failures = []
                            for label, host, movie_id, receipt in (
                                ("upstream", baseline, results["upstream_web"]["movie_id"], reference),
                                ("rust", restarted, result["movie_id"], candidate),
                            ):
                                try:
                                    results[f"{label}_android"] = android_flow(
                                        android, apk, device, host, urlsplit(host.origin).port, movie_id, receipt)
                                    print(f"Rust Android → {label} passed", flush=True)
                                except (AssertionError, OSError, subprocess.SubprocessError) as error:
                                    failures.append(f"{label}: {error}")
                            assert not failures, "\n".join(failures)
    finally:
        (evidence / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
