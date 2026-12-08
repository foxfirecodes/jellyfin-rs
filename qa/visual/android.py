# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0"]
# ///
"""Replay real Android playback lifecycle flows against a disposable Jellyfin server."""

import argparse
from contextlib import contextmanager
import fcntl
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import socket
from statistics import median
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory, mkdtemp
from threading import Event, Thread
import time
from urllib.parse import quote, urlsplit
from xml.etree.ElementTree import ParseError, fromstring
from zipfile import ZipFile

from PIL import Image, ImageChops

import fixture
from cleanup import cleanup_on_signal, stop_process_group

ROOT = fixture.ROOT
WORK = ROOT / "target/visual/android"
PACKAGE = "dev.foxfirecodes.jellyfinrs"
COMPONENT = f"{PACKAGE}/.HostActivity"
SDK = Path(os.environ.get("ANDROID_SDK_ROOT") or os.environ.get("ANDROID_HOME")
           or Path.home() / "Android/sdk")
IMAGE = "system-images/android-37.0/google_apis_playstore_ps16k/x86_64"
PORT = 5580
SERIAL = f"emulator-{PORT}"
ADB = [SDK / "platform-tools/adb", "-s", SERIAL]
HANDOFF_DELAY = 2.5
MOVIE = "Playback Lifecycle"
RESUME_MOVIE = "Playback Resume HLS"
RESUME_MS = 60_000


def until(message, read, timeout=12):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = read()
        if value is not None and value is not False:
            return value
        time.sleep(0.2)
    raise AssertionError(message)


def require(condition, message):
    if not condition:
        raise AssertionError(message)


@contextmanager
def emulator(run, port=None, *, native_size=(1080, 2424), tv_image=None, verify_pid=False):
    port = PORT if port is None else port
    image = tv_image.resolve() if tv_image else SDK / IMAGE
    if not (image / "system.img").is_file():
        raise RuntimeError(f"Android SDK image not found at {image}")
    metadata = dict(line.split("=", 1) for line in (image / "source.properties").read_text().splitlines()
                    if "=" in line)
    target = f"android-{metadata['AndroidVersion.ApiLevel']}"
    tag = metadata["SystemImage.TagId"]
    display = (1920, 1080, 320) if tv_image else (*native_size, 420)
    for reserved in (port, port + 1):
        with socket.socket() as probe:
            probe.settimeout(0.5)
            if probe.connect_ex(("127.0.0.1", reserved)) == 0:
                raise RuntimeError(f"Emulator port {reserved} is in use")
    WORK.mkdir(parents=True, exist_ok=True)
    with (
        TemporaryDirectory(prefix="emulator-", dir=WORK) as scratch,
        (run / "emulator.log").open("wb") as log,
    ):
        avds = Path(scratch) / "avds"
        avd = avds / "JellyfinLifecycle.avd"
        avd.mkdir(parents=True)
        (avds / "JellyfinLifecycle.ini").write_text(
            f"avd.ini.encoding=UTF-8\npath={avd}\ntarget={target}\n")
        (avd / "config.ini").write_text(
            f"AvdId=JellyfinLifecycle\nimage.sysdir.1={image}/\n"
            "abi.type=x86_64\nhw.cpu.arch=x86_64\nhw.cpu.ncore=4\n"
            f"tag.id={tag}\nPlayStore.enabled={'false' if tv_image else 'true'}\n"
            f"hw.lcd.width={display[0]}\nhw.lcd.height={display[1]}\nhw.lcd.density={display[2]}\n"
            "hw.keyboard=yes\nhw.mainKeys=no\nhw.accelerometer=yes\nhw.gyroscope=yes\n"
            "hw.gpu.enabled=yes\nvm.heapSize=228\ndisk.dataPartition.size=6442450944\n")
        process = subprocess.Popen([
            SDK / "emulator/emulator", "-avd", "JellyfinLifecycle", "-port", str(port),
            "-memory", "4096", "-no-window", "-gpu", "swiftshader", "-no-audio",
            "-no-boot-anim", "-no-snapshot", "-camera-back", "none", "-camera-front", "none",
            "-crash-report-mode", "disabled",
        ], stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
           env={**os.environ, "ANDROID_AVD_HOME": str(avds), "ANDROID_SDK_ROOT": str(SDK),
                "TMPDIR": scratch, "TMP": scratch, "TEMP": scratch})
        device = Device(run, f"emulator-{port}")
        try:
            if verify_pid:
                def ports_owned():
                    for reserved in (port, port + 1):
                        listeners = subprocess.check_output(
                            ["ss", "-Hltnp", "sport", "=", f":{reserved}"], text=True)
                        if f"pid={process.pid}," not in listeners:
                            return False
                    return True

                until("Both emulator ports must belong to the disposable guest", ports_owned, 25)

            def booted():
                if process.poll() is not None:
                    raise RuntimeError(f"Emulator exited. See {run / 'emulator.log'}")
                try:
                    return device.shell("getprop", "sys.boot_completed", check=False, timeout=4).strip() == "1"
                except subprocess.TimeoutExpired:
                    return False

            until("Android did not finish booting", booted, 150)
            require(device.adb("emu", "avd", "name").splitlines()[0] == b"JellyfinLifecycle",
                    "Device on the QA port is not the disposable emulator")
            device.shell("wm", "size", "1920x1080" if tv_image else "864x1776")
            # WindowManager can reject a second display override while applying the first on cold boot.
            density_error = ""

            def density_set():
                nonlocal density_error
                try:
                    device.shell("wm", "density", display[2], timeout=5)
                    return True
                except subprocess.CalledProcessError as error:
                    density_error = (error.stderr or error.stdout).decode(errors="replace").strip()
                    return False

            try:
                until("Android did not apply the display density", density_set)
            except AssertionError as error:
                raise AssertionError(f"{error}: {density_error}") from error
            device.shell("settings", "put", "secure", "show_ime_with_hard_keyboard", "0")
            device.shell("settings", "put", "secure", "immersive_mode_confirmations", "confirmed")
            device.shell("settings", "put", "system", "screen_off_timeout", "900000")
            device.shell("input", "keyevent", "KEYCODE_WAKEUP")
            device.shell("wm", "dismiss-keyguard")
            device.shell("input", "keyevent", "82")
            yield device
        finally:
            stop_process_group(process, timeout=12)


class Device:
    def __init__(self, path, serial=None):
        self.path = path
        self.adb_command = [*ADB[:-1], serial] if serial else ADB

    def adb(self, *args, check=True, timeout=60):
        return subprocess.run([*self.adb_command, *map(str, args)],
                              check=check, timeout=timeout, capture_output=True).stdout

    def shell(self, *args, **options):
        return self.adb("shell", *args, **options).decode(errors="replace")

    def tap(self, x, y):
        self.shell("input", "tap", x, y)

    def key(self, code):
        self.shell("input", "keyevent", code)

    def text(self, value):
        self.shell("input", "text", value.replace(" ", "%s"))

    def image(self):
        return self.adb("exec-out", "screencap", "-p")

    def capture(self, name):
        path = self.path / f"{name}.png"
        path.write_bytes(self.image())
        return path

    def size(self):
        return struct.unpack(">II", self.image()[16:24])

    def landscape(self):
        width, height = self.size()
        return width > height

    def nodes(self):
        path = "/data/local/tmp/jellyfin-qa.xml"
        self.shell("rm", "-f", path)
        self.shell("uiautomator", "dump", path, check=False)
        try:
            return list(fromstring(self.adb("exec-out", "cat", path, check=False)).iter("node"))
        except ParseError:
            return []

    @staticmethod
    def bounds(node):
        return tuple(map(int, re.findall(r"\d+", node.get("bounds"))))

    def find(self, name, *, widget=None, package=None):
        return next((node for node in self.nodes()
                     if name.casefold() in ((node.get("text") or "").casefold(),
                                            (node.get("content-desc") or "").casefold())
                     and node.get("enabled") == "true"
                     and (widget is None or widget == node.get("class"))
                     and (package is None or package == node.get("package"))), None)

    def control(self, name, **scope):
        return until(f"Control missing: {name}", lambda: self.find(name, **scope))

    def click(self, node):
        x0, y0, x1, y1 = self.bounds(node)
        self.tap((x0 + x1) // 2, (y0 + y1) // 2)

    def activities(self):
        return self.shell("dumpsys", "activity", "-a", "activities")

    def pinned(self):
        return "mode=pinned" in self.activities()

    def player_dialog(self):
        windows = self.shell("dumpsys", "window", "windows")
        for part in re.split(r"^  Window #\d+ ", windows, flags=re.M)[1:]:
            header = part.splitlines()[0]
            if PACKAGE in header and "ty=APPLICATION " in part and "isOnScreen=true" in part:
                return header
        return None

    def media(self):
        dump = self.shell("dumpsys", "media_session")
        if PACKAGE not in dump:
            return None, -1, ""
        session = dump.partition(f"package={PACKAGE}")[2] or dump
        state = re.search(r"state=PlaybackState \{state=(\w+)\(\d+\), position=(\d+)", session)
        title = re.search(r"description=([^,\n]+)", session)
        return state[1] if state else None, int(state[2]) if state else -1, title[1] if title else ""

    def playing(self, title):
        state, _, actual = self.media()
        return state == "PLAYING" and title == actual

    def dispatch(self, action):
        self.shell("cmd", "media_session", "dispatch", action)
        expected = "PLAYING" if action == "play" else "PAUSED"
        until(f"Media session did not become {expected}", lambda: self.media()[0] == expected)

    def resume(self):
        self.shell("am", "start", "-W", "-n", COMPONENT)

    def reset_portrait(self):
        self.shell("am", "force-stop", PACKAGE)
        self.key("KEYCODE_HOME")
        self.shell("wm", "user-rotation", "lock", 0)
        until("Android launcher did not reset to portrait", lambda: not self.landscape())

    def launch_portrait(self):
        # Android can reuse the last fullscreen rotation when it launches a new task.
        # Fix the display during fixture setup, then give orientation control back to the app.
        self.shell("wm", "fixed-to-user-rotation", "enabled")
        try:
            self.resume()
            until("Android did not launch the app in portrait", lambda: not self.landscape())
        finally:
            self.shell("wm", "fixed-to-user-rotation", "default")
        until("Android did not keep the browse screen in portrait", lambda: not self.landscape())

    def login(self, port, ready=None, *, username=fixture.USER, password=fixture.PASSWORD):
        for _ in range(1 if ready is None else 2):
            self.launch_portrait()
            time.sleep(1.2)
            self.tap(432, 733)
            for label, value in [("Server address", f"http://127.0.0.1:{port}"),
                                 ("Username", username), ("Password", password)]:
                field = self.control(label, widget="android.widget.EditText")
                self.click(field)
                time.sleep(0.35)
                self.shell("input", "keycombination", "KEYCODE_CTRL_LEFT", "KEYCODE_A")
                self.text(value)
            self.click(self.control("Connect", widget="android.widget.Button"))
            home = True if ready is None else ready()
            if home:
                time.sleep(2.5)
                return home
        raise AssertionError("Sign-in did not load the fixture Home page")

    def open(self, title, *, wait_for_playback=True):
        self.shell("am", "force-stop", PACKAGE)
        self.shell("wm", "user-rotation", "lock", 0)
        self.launch_portrait()
        time.sleep(2.5)
        self.tap(518, 125)
        self.click(self.control("Movies, shows, episodes"))
        time.sleep(0.35)
        self.text(title)
        self.click(self.control("Search", widget="android.widget.Button"))
        time.sleep(0.8)
        result = self.capture("search-result")
        if title == "Arrival":
            self.tap(247, 904)
            time.sleep(0.8)
            self.capture("episode-details")
            self.tap(98, 961)
        else:
            # Locate the white Play glyph on its dark circle. The cutout shifts the card down.
            with Image.open(result) as screenshot:
                pixels = screenshot.convert("RGB")
                rows = [y for y in range(1200, 1430)
                        if min(pixels.getpixel((551, y))) > 225
                        and max(pixels.getpixel((525, y))) < 40
                        and max(pixels.getpixel((578, y))) < 40]
            self.tap(551, round(median(rows)) if rows else 1250)
        if wait_for_playback:
            until(f"{title} did not begin playing", lambda: self.playing(title), 18)

    def show_player_control(self, name):
        control = self.find(name)
        if control is None:
            width, height = self.size()
            self.tap(width // 3, height // 2)
            control = self.control(name)
        return control

    def fullscreen(self):
        self.click(self.show_player_control("Full screen"))
        until("Fullscreen did not rotate", self.landscape)
        confirmation = self.find("Got it", package="com.android.systemui")
        if confirmation is not None:
            self.click(confirmation)


@contextmanager
def fixture_server(port, movie, episodes=False, resume_stream=False):
    container = fixture.CONTAINER + "-android"
    media = WORK / ("media-audio-episodes" if episodes else "media")
    if fixture.container_info(container):
        fixture.execute("docker", "stop", container, stdout=subprocess.DEVNULL)
    if movie:
        film = media / "Movies/Playback Lifecycle (2024)"
        film.mkdir(parents=True, exist_ok=True)
        (film / "movie.nfo").write_text("<movie><title>Playback Lifecycle</title><year>2024</year></movie>")
        video = film / "Playback Lifecycle (2024).mp4"
        if not video.exists():
            temporary = film / "rendering.mp4"
            fixture.render("-f", "lavfi", "-i", "testsrc2=s=320x180:r=15",
                           "-f", "lavfi", "-i", "sine=frequency=220", "-t", "180",
                           "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac",
                           "-movflags", "+faststart", str(temporary))
            temporary.replace(video)
        if resume_stream:
            stream = media / f"Movies/{RESUME_MOVIE} (2024)"
            stream.mkdir(parents=True, exist_ok=True)
            (stream / "movie.nfo").write_text(f"<movie><title>{RESUME_MOVIE}</title><year>2024</year></movie>")
            # Media3 can Direct Play MKV. Use AVI to exercise the HLS delivery path.
            avi = stream / f"{RESUME_MOVIE} (2024).avi"
            if not avi.exists():
                temporary = avi.with_suffix(".rendering.avi")
                fixture.render("-i", str(video), "-map", "0", "-c", "copy", str(temporary))
                temporary.replace(avi)
    if episodes:
        season = media / "Shows/Night Shift/Season 01"
        season.mkdir(parents=True, exist_ok=True)
        # Give Android an active audio track for routing the media keys in this flow.
        for number, color in enumerate(("0x275651", "0x43594b", "0x534d67"), 1):
            video = season / f"Night Shift S01E{number:02d}.mp4"
            if not video.exists():
                temporary = video.with_suffix(".rendering.mp4")
                fixture.render("-f", "lavfi", "-i", f"color=c={color}:s=320x180:r=24",
                               "-f", "lavfi", "-i", "sine=frequency=220:sample_rate=48000",
                               "-t", "18", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac",
                               "-movflags", "+faststart", str(temporary))
                temporary.replace(video)
    server = fixture.Server(port)
    try:
        fixture.start(port, container=container, media=media)
        server.sign_in()
        if movie:
            until("Fixture did not index playback lifecycle video", lambda: movie_item(server), 45)
        if resume_stream:
            until("Fixture did not index the resume stream", lambda: movie_item(server, RESUME_MOVIE), 45)
        yield server
    finally:
        if fixture.container_info(container):
            fixture.execute("docker", "stop", container, stdout=subprocess.DEVNULL)


def movie_item(server, title=MOVIE):
    return next((item for item in server.call(
        "/Items?recursive=true&includeItemTypes=Movie&searchTerm=" + quote(title))["Items"]
        if item["Name"] == title), None)


@contextmanager
def proxy(fixture_port, *, resume_requested=None, stream_requested=None, direct_failures=None):
    delayed = Event()

    class Handler(BaseHTTPRequestHandler):
        def relay(self):
            path = urlsplit(self.path).path
            rejected = direct_failures.get(path) if direct_failures is not None else None
            if rejected is not None:
                rejected.set()
                self.send_error(404)
                return
            if resume_requested is not None and self.command == "GET" and path == "/UserItems/Resume":
                resume_requested.set()
            if stream_requested is not None and self.command == "GET":
                path_lower = path.lower()
                if path_lower.endswith("/stream"):
                    stream_requested["direct"].set()
                elif path_lower.endswith(".m3u8"):
                    stream_requested["hls"].set()
            if path == "/Sessions/Playing/Stopped":
                delayed.set()
                time.sleep(HANDOFF_DELAY)
            body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            upstream = HTTPConnection("127.0.0.1", fixture_port, timeout=12)
            excluded = {"connection", "transfer-encoding", "server", "date"}
            try:
                upstream.request(self.command, self.path, body, {
                    key: value for key, value in self.headers.items()
                    if key.lower() not in excluded | {"host"}
                })
                with upstream.getresponse() as response:
                    self.send_response(response.status)
                    for key, value in response.getheaders():
                        if key.lower() not in excluded:
                            self.send_header(key, value)
                    self.end_headers()
                    if self.command != "HEAD":
                        while data := response.read(65536):
                            self.wfile.write(data)
            except (BrokenPipeError, ConnectionResetError):
                pass
            finally:
                upstream.close()

        do_GET = do_POST = do_HEAD = relay

        def log_message(self, *_):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server.server_port, delayed
        finally:
            server.shutdown()
            thread.join()


def background_refresh(device, server, resume_requested):
    require(resume_requested.wait(12), "Home did not load Continue Watching")
    time.sleep(1)
    before = device.capture("before-background")
    pid = device.shell("pidof", PACKAGE)
    resume_requested.clear()
    device.key("KEYCODE_HOME")
    time.sleep(2)
    device.resume()
    require(not resume_requested.wait(2), "A brief background visit refreshed Home")

    device.key("KEYCODE_HOME")
    item = next(item for item in server.call("/Items?recursive=true&includeItemTypes=Movie&searchTerm=Signal")["Items"]
                if item["Name"] == "Signal")
    server.call(f"/UserItems/{item['Id']}/UserData",
                {"PlaybackPositionTicks": 0, "Played": False, "PlayCount": 0})
    time.sleep(62)
    device.resume()
    require(device.shell("pidof", PACKAGE) == pid, "The app restarted during the background hold")
    require(resume_requested.wait(12), "Home did not request fresh Continue Watching after the background hold")
    time.sleep(1)
    after = device.capture("refreshed-home")
    with Image.open(before) as a, Image.open(after) as b:
        width, height = a.size
        region = (0, height // 7, width, (height * 6) // 7)
        diff = ImageChops.difference(a.convert("L").crop(region), b.convert("L").crop(region))
        changed = sum(diff.histogram()[18:]) / (diff.width * diff.height)
    require(changed > 0.05, "Home still looked stale after clearing the fixture's watch progress")
    return {"background_seconds": 62, "changed_fraction": round(changed, 3)}


def background_wake(device, idle_seconds, _):
    device.open(MOVIE)
    device.dispatch("pause")
    position = device.media()[1]
    pid = device.shell("pidof", PACKAGE)
    device.shell("cmd", "appops", "set", PACKAGE, "PICTURE_IN_PICTURE", "ignore")
    try:
        device.shell("am", "start", "-W", "-a", "android.settings.SETTINGS")
        require(not device.pinned(), "Android unexpectedly entered PiP")
        device.shell("dumpsys", "battery", "unplug")
        device.key("KEYCODE_SLEEP")
        device.shell("dumpsys", "deviceidle", "force-idle")
        is_idle = lambda: device.shell("dumpsys", "deviceidle", "get", "deep").strip() == "IDLE"
        until("Android did not enter deep idle", is_idle)
        time.sleep(idle_seconds)
        require(is_idle(), "Android left deep idle during the hold")
        device.shell("dumpsys", "deviceidle", "unforce")
        device.key("KEYCODE_WAKEUP")
        device.shell("wm", "dismiss-keyguard")
        device.resume()
        state, resumed, _ = device.media()
        require(device.shell("pidof", PACKAGE) == pid, "Player process restarted on wake")
        require(state == "PAUSED" and abs(resumed - position) < 1200, "Paused position changed on wake")
        device.capture("returned-paused")
        device.dispatch("play")
        until("Loading spinner stayed visible on wake",
              lambda: (nodes := device.nodes()) and not any(n.get("content-desc") == "Loading" for n in nodes))
        frames = []
        for index in range(3):
            require(device.playing(MOVIE), "Media session stopped playing")
            with Image.open(device.capture(f"resumed-{index + 1}")) as frame:
                # Sample across the fixture video, away from the header and transport.
                frames.append(frame.convert("L").crop((32, 680, 832, 1020)))
            time.sleep(0.45)
        for before, after in zip(frames, frames[1:]):
            changed = sum(ImageChops.difference(before, after).histogram()[18:])
            require(changed / (before.width * before.height) > .05, "Decoded video frames did not advance")
        return {"idle_seconds": idle_seconds, "resumed_position_ms": resumed}
    finally:
        device.shell("dumpsys", "deviceidle", "unforce")
        device.shell("dumpsys", "battery", "reset")
        device.key("KEYCODE_WAKEUP")
        device.shell("cmd", "appops", "set", PACKAGE, "PICTURE_IN_PICTURE", "allow")


def initial_resume(device, server, stream_requested):
    positions = {}
    for title, route in ((MOVIE, "direct"), (RESUME_MOVIE, "hls")):
        stream_requested[route].clear()
        item = movie_item(server, title)
        server.call(f"/UserItems/{item['Id']}/UserData",
                    {"PlaybackPositionTicks": RESUME_MS * 10_000, "Played": False, "PlayCount": 0})
        device.open(title)
        require(stream_requested[route].is_set(), f"{title} did not request the {route} stream")
        until("Loading spinner stayed visible after resuming",
              lambda: (nodes := device.nodes()) and not any(n.get("content-desc") == "Loading" for n in nodes))
        position = device.media()[1]
        require(RESUME_MS - 2000 <= position < RESUME_MS + 12_000,
                f"{title} resumed at {position} ms instead of near {RESUME_MS} ms")
        require_moving_video(device, title, route)
        positions[route] = position
    return {"resumed_positions_ms": positions}


def require_moving_video(device, title, label):
    first = device.capture(f"{label}-first")
    time.sleep(1)
    second = device.capture(f"{label}-second")
    require(device.playing(title), f"{title} stopped playing after resuming")
    with Image.open(first) as before, Image.open(second) as after:
        region = (32, 680, 832, 1020)
        diff = ImageChops.difference(before.convert("L").crop(region), after.convert("L").crop(region))
        require(sum(diff.histogram()[18:]) / (diff.width * diff.height) > .05,
                f"{title} did not render changing video frames")


def audio_focus_start(device, _idle, _delayed):
    device.shell("cmd", "appops", "set", PACKAGE, "TAKE_AUDIO_FOCUS", "ignore")
    try:
        device.open(MOVIE, wait_for_playback=False)
        until("The player did not prepare while audio focus was denied", lambda: device.media()[2] == MOVIE)
        state, position, _ = device.media()
        require(state == "PAUSED", "The emulator did not deny audio focus")
        require(abs(position - RESUME_MS) < 2000, "The paused player lost the saved position")
        device.capture("audio-focus-denied")
        nodes = until("The paused player could not be inspected", device.nodes)
        loading = any(node.get("content-desc") == "Loading" for node in nodes)
    finally:
        device.shell("cmd", "appops", "set", PACKAGE, "TAKE_AUDIO_FOCUS", "allow")
    device.click(device.show_player_control("Play"))
    until("One tap did not start playback after audio focus returned", lambda: device.playing(MOVIE))
    require(not loading, "The startup spinner stayed visible after audio focus was denied")
    until("Loading spinner stayed visible after focus returned",
          lambda: (nodes := device.nodes()) and not any(n.get("content-desc") == "Loading" for n in nodes))
    require_moving_video(device, MOVIE, "after-focus-denial")
    return {"started_with_one_tap": True}


def pip_bounds(device):
    bounds = re.search(r"mode=pinned.*?taskBounds=Rect\((\d+), (\d+) - (\d+), (\d+)\)",
                       device.activities(), re.S)
    return tuple(map(int, bounds.groups())) if bounds else None


def open_pip_menu(device):
    def ready():
        bounds = pip_bounds(device)
        if bounds is None:
            return None
        shell = device.shell("cmd", "window", "shell", "dump")
        if re.search(r"PipTouchHandler\s+mMenuState=[1-9]", shell):
            # System UI can move the window up to make room for the menu.
            return bounds
        x0, y0, x1, y1 = bounds
        device.tap((x0 + x1) // 2, (y0 + y1) // 2)
        time.sleep(0.7)
        return None

    return until("PiP transport controls did not open", ready, 5)


@contextmanager
def record_pip(device, name):
    path = device.path.resolve() / f"{name}.webm"
    # Record the physical emulator display so the video canvas survives a display rotation.
    response = device.adb("emu", "screenrecord", "start", "--size", "720x720",
                          "--fps", "60", "--time-limit", "8", path)
    require(b"OK" in response and b"KO" not in response, response.decode(errors="replace"))
    try:
        time.sleep(0.7)
        yield
        time.sleep(1.2)
    finally:
        device.adb("emu", "screenrecord", "stop", check=False)


def check_pip_recording(path):
    raw = subprocess.check_output([
        "ffmpeg", "-v", "error", "-i", path, "-vf", "scale=96:96", "-pix_fmt", "rgb24",
        "-f", "rawvideo", "-",
    ])
    frame_bytes = 96 * 96 * 3
    colors = []
    for offset in range(0, len(raw), frame_bytes):
        frame = raw[offset:offset + frame_bytes]
        # The fixture is highly saturated. The launcher and app icon occupy very few such pixels.
        colors.append(sum(max(r, g, b) - min(r, g, b) > 96
                          for r, g, b in zip(frame[::3], frame[1::3], frame[2::3])))
    require(len(colors) >= 16, f"Too few frames in {path.name}")
    small, large = sorted((median(colors[:8]), median(colors[-8:])))
    require(small > 100 and large > small * 3, f"{path.name} did not capture both player sizes")
    require(any(small * 1.5 < color < large * .9 for color in colors),
            f"{path.name} did not capture the animated resize")
    obscured = sum(color < small / 2 for color in colors)
    require(obscured == 0, f"{path.name} lost the video image in {obscured} frames")
    return {"frames": len(colors), "obscured_frames": obscured}


def pip_transition(device, _idle, _delayed):
    device.open(MOVIE)
    device.dispatch("pause")
    device.fullscreen()
    device.dispatch("play")
    window = device.player_dialog()
    require(window, "Fullscreen player window is missing")
    device.capture("fullscreen-before")
    device.shell("cmd", "window", "shell", "protolog", "enable-text", "WM_SHELL_PICTURE_IN_PICTURE")
    device.adb("logcat", "-c")
    try:
        with record_pip(device, "enter"):
            width, height = device.size()
            # The first swipe can reveal Android's bars when the player is immersive.
            for _ in range(2):
                device.shell("input", "swipe", width // 2, height - 3, width // 2, height // 5, 105)
                time.sleep(0.3)
                if device.pinned():
                    break
            until("Fullscreen video did not enter PiP", device.pinned)
        until("The launcher did not return to portrait", lambda: not device.landscape())
        require(device.playing(MOVIE), "Entering PiP paused the video")
        require(device.player_dialog() == window, "Entering PiP replaced the player window")
        entry_log = device.adb("logcat", "-d", "-s", "WindowManagerShell:V", "ShellProtoLog:V")
        device.capture("pinned")
        x0, y0, x1, y1 = open_pip_menu(device)
        device.capture("expand-menu")
        with record_pip(device, "expand"):
            # The expand control is above the media controls in the system PiP menu.
            device.tap((x0 + x1) // 2, y0 + (y1 - y0) * 42 // 100)
            until("The PiP Expand button did not restore landscape", lambda: not device.pinned() and device.landscape())
        require(device.playing(MOVIE), "Expanding PiP paused the video")
        require(device.player_dialog() == window, "Expanding PiP replaced the player window")
        device.capture("fullscreen-after")
    finally:
        log = device.adb("logcat", "-d", "-s", "WindowManagerShell:V", "ShellProtoLog:V")
        (device.path / "transitions.log").write_bytes(log)
        device.shell("cmd", "window", "shell", "protolog", "disable-text", "WM_SHELL_PICTURE_IN_PICTURE")
    require(b"isSourceRectHintValidForEnterPip=false" not in entry_log,
            "Android rejected the fullscreen video bounds and used its PiP fallback")
    require(b"swipe_to_pip_overlay=Surface" not in entry_log,
            "Launcher overlaid the moving video with the app icon during PiP entry")
    return {name: check_pip_recording(device.path / f"{name}.webm") for name in ("enter", "expand")}


def pip_dismiss_resume(device, _idle, _delayed):
    device.open(MOVIE)
    device.dispatch("pause")
    device.fullscreen()
    device.dispatch("play")
    device.key("KEYCODE_HOME")
    until("Fullscreen playback did not continue in PiP", lambda: device.pinned() and device.playing(MOVIE))
    until("PiP did not settle into portrait", lambda: not device.landscape())
    time.sleep(0.6)
    device.capture("floating-playing")
    _, y0, x1, _ = open_pip_menu(device)
    device.capture("floating-controls")
    device.tap(x1 - 63, y0 + 60)
    until("Dismissed PiP did not pause playback",
          lambda: not device.pinned() and device.media()[0] == "PAUSED")
    device.shell("cmd", "statusbar", "expand-notifications")
    try:
        device.capture("media-notification")
        device.click(device.control("Play", package="com.android.systemui"))
        until("Notification Play did not resume the video", lambda: device.playing(MOVIE))
        require(not device.pinned(), "Notification Play reopened the floating window")
    finally:
        device.shell("cmd", "statusbar", "collapse")
    device.resume()
    until("Returning from PiP did not restore fullscreen", device.landscape)
    require(device.playing(MOVIE), "Fullscreen playback stopped after PiP dismissal")
    device.capture("returned-fullscreen")
    device.dispatch("pause")
    device.click(device.show_player_control("Exit full screen"))
    until("Exiting fullscreen did not restore portrait", lambda: not device.landscape())
    device.capture("returned-portrait")
    return {"restored_fullscreen": True}


def pip_episode_handoff(device, _idle, delayed):
    device.open("Arrival")
    device.key("KEYCODE_HOME")
    until("Arrival did not continue in PiP", lambda: device.pinned() and device.playing("Arrival"))
    time.sleep(0.6)
    window = device.player_dialog()
    require(window, "PiP video window is missing")

    def media_actions():
        session = device.shell("dumpsys", "media_session").partition(f"package={PACKAGE}")[2]
        actions = re.search(r"state=PlaybackState [^\n]+?actions=(\d+)", session)
        return int(actions[1]) if actions else 0

    for direction, fraction, destination, action_bit in (
        ("next", 80, "Departure", 1 << 5), ("previous", 20, "Arrival", 1 << 4),
    ):
        until(f"The media session did not enable {direction} in PiP",
              lambda: bool(media_actions() & action_bit))
        x0, y0, x1, y1 = open_pip_menu(device)
        device.capture(f"{direction}-menu")
        delayed.clear()
        device.tap(x0 + (x1 - x0) * fraction // 100, y0 + (y1 - y0) * 78 // 100)
        require(delayed.wait(8), f"PiP {direction} did not request an episode change")
        require(device.pinned() and device.player_dialog() == window,
                f"PiP closed its video window during {direction}")
        until(f"{destination} did not play in PiP",
              lambda: device.pinned() and device.playing(destination), 30)
        require(device.player_dialog() == window, f"PiP replaced its video window after {direction}")
        device.capture(f"{direction}-playing")
    skip_previous, skip_next = 1 << 4, 1 << 5
    until("PiP did not restore Next-only availability on the first episode",
          lambda: media_actions() & (skip_previous | skip_next) == skip_next)
    return {"same_window_handoffs": 2}


def episode_handoff(device, delayed, server, direct_failures):
    device.open("Arrival")
    device.dispatch("pause")

    def handoff(step, action, destination=None):
        window = device.player_dialog()
        landscape = device.landscape()
        require(window, f"Player window missing before {step}")
        delayed.clear()
        action()
        require(delayed.wait(8), "The expected playback stop report did not reach the delay proxy")
        if destination:
            require(device.player_dialog() == window and device.landscape() == landscape,
                    f"Player window or orientation changed while waiting for {step}")
            device.capture(f"{step}-waiting")
            until(f"{destination} did not start playing", lambda: device.playing(destination), 30)
            device.dispatch("pause")
            require(device.player_dialog() == window and device.landscape() == landscape,
                    f"Player window or orientation changed after {step}")
        else:
            device.key(4)
            time.sleep(HANDOFF_DELAY + 0.5)
            require(not device.landscape() and not device.player_dialog(),
                    "Back during handoff did not cancel playback and restore portrait browsing")
        device.capture(f"{step}-settled")

    def next_while_playing():
        next_track = device.control("Next track")
        device.dispatch("play")
        device.click(next_track)

    handoff("portrait-next", next_while_playing, "Departure")
    handoff("portrait-previous", lambda: device.click(device.control("Previous track")), "Arrival")
    device.fullscreen()
    departure = next(item for item in server.call(
        "/Items?recursive=true&includeItemTypes=Episode&searchTerm=Departure")["Items"]
        if item["Name"] == "Departure" and item.get("SeriesName") == "Night Shift")
    direct_path = f"/Videos/{departure['Id']}/stream"
    rejected = Event()
    direct_failures[direct_path] = rejected
    try:
        handoff("next-with-fallback", lambda: device.click(device.control("Next track")), "Departure")
        require(rejected.is_set(), "The fixture did not reject the destination's direct stream")
    finally:
        del direct_failures[direct_path]
    handoff("previous", lambda: device.click(device.control("Previous track")), "Arrival")
    _, y0, x1, y1 = device.bounds(device.control("Seek"))
    device.tap(x1 - 35, (y0 + y1) // 2)
    handoff("natural-end", lambda: device.dispatch("play"), "Departure")
    handoff("back", lambda: device.click(device.control("Next track")))
    return {"stop_report_delay_seconds": HANDOFF_DELAY, "transitions": 6, "transcode_fallback": True}


FLOWS = {
    "initial-resume": initial_resume,
    "audio-focus-start": audio_focus_start,
    "background-wake": background_wake,
    "pip-transition": pip_transition,
    "pip-dismiss-resume": pip_dismiss_resume,
    "pip-episode-handoff": pip_episode_handoff,
    "episode-handoff": episode_handoff,
    "background-refresh": background_refresh,
}


def apk_build(apk):
    tools = Path(os.environ.get("ANDROID_BUILD_TOOLS", SDK / "build-tools/36.1.0"))
    with ZipFile(apk) as archive:
        if "lib/x86_64/libjellyfin_rs.so" not in archive.namelist():
            raise ValueError(f"{apk} does not contain an x86_64 build")
    output = subprocess.check_output([tools / "aapt2", "dump", "badging", apk], text=True)
    package = re.search(r"package: name='([^']+)' versionCode='([^']+)' versionName='([^']+)'", output)
    if not package or package[1] != PACKAGE:
        raise ValueError(f"{apk} is not a {PACKAGE} APK")
    return f"{package[3]} ({package[2]})"


def archived(code):
    base = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share")
    data = Path(os.environ.get("JELLYFIN_CONTROL_DATA") or base / "jellyfin-rs-control")
    return data / "android" / f"{code}.apk"


def run_suite(args, run):
    selected = list(dict.fromkeys(args.flow or FLOWS))
    candidate = args.apk or (archived(args.build) if args.build else None)
    if candidate is None:
        candidate = run / "candidate.apk"
        subprocess.run([ROOT / "scripts/build-android.sh", "x86_64"], cwd=ROOT,
                       env={**os.environ, "JELLYFIN_APK_OUTPUT": str(candidate)}, check=True)
    baseline = args.baseline or (archived(args.baseline_build) if args.baseline_build else None)
    apks = {"candidate": candidate}
    if baseline is not None:
        apks = {"baseline": baseline, **apks}
    builds = {role: apk_build(apk) for role, apk in apks.items()}
    needs_movie = any(name in ("initial-resume", "audio-focus-start", "background-wake",
                              "pip-transition", "pip-dismiss-resume")
                      for name in selected)
    needs_episodes = any(name in ("episode-handoff", "pip-episode-handoff") for name in selected)
    results = []
    resume_requested = Event()
    stream_requested = {"direct": Event(), "hls": Event()} if "initial-resume" in selected else None
    direct_failures = {}
    with (
        fixture_server(args.fixture_port, needs_movie, episodes=needs_episodes,
                       resume_stream="initial-resume" in selected) as server,
        proxy(args.fixture_port, resume_requested=resume_requested,
              stream_requested=stream_requested, direct_failures=direct_failures) as (port, delayed),
    ):
        with emulator(run, args.emulator_port) as device:
            if args.pip_cutout:
                cutout = "com.android.internal.display.cutout.emulation.hole"
                device.shell("cmd", "overlay", "enable-exclusive", "--category", cutout)
                until("Android did not enable the emulated camera cutout",
                      lambda: "[x] " + cutout in device.shell("cmd", "overlay", "list"))
            device.adb("reverse", f"tcp:{port}", f"tcp:{port}")
            for role, apk in apks.items():
                for flow in selected:
                    path = run / role / flow
                    path.mkdir(parents=True)
                    device.path = path
                    start = time.monotonic()
                    result = {"flow": flow, "role": role, "build": builds[role], "status": "failed"}
                    try:
                        device.reset_portrait()
                        device.adb("uninstall", PACKAGE, check=False)
                        device.adb("install", apk.resolve())
                        if flow in ("episode-handoff", "pip-episode-handoff"):
                            server.reset_episode_progress()
                        elif flow == "background-refresh":
                            server.reset_signal_progress()
                        elif flow != "initial-resume":
                            item = movie_item(server)
                            position = RESUME_MS if flow == "audio-focus-start" else 0
                            server.call(f"/UserItems/{item['Id']}/UserData",
                                        {"PlaybackPositionTicks": position * 10_000, "Played": False, "PlayCount": 0})
                        resume_requested.clear()
                        device.login(port, lambda: resume_requested.wait(12))
                        if flow == "initial-resume":
                            result.update(initial_resume(device, server, stream_requested))
                        elif flow == "background-refresh":
                            result.update(background_refresh(device, server, resume_requested))
                        elif flow == "episode-handoff":
                            result.update(episode_handoff(device, delayed, server, direct_failures))
                        else:
                            result.update(FLOWS[flow](device, args.idle_seconds, delayed))
                        result["status"] = "passed"
                    except (AssertionError, OSError, subprocess.SubprocessError) as error:
                        detail = getattr(error, "stderr", None)
                        result["error"] = (detail.decode(errors="replace").strip() if detail else str(error))[-500:]
                        try:
                            device.capture("failure")
                        except (OSError, subprocess.SubprocessError):
                            pass
                    result["seconds"] = round(time.monotonic() - start, 1)
                    result["screenshots"] = [str(p.relative_to(run)) for p in sorted(path.glob("*.png"))]
                    results.append(result)
                    (run / "results.json").write_text(json.dumps(results, indent=2) + "\n")
                    print(f"{role} {builds[role]} · {flow} · {result['status']}"
                          + (f" · {result['error']}" if "error" in result else ""), flush=True)
    return any(row["status"] == "failed" and row["role"] == "candidate" for row in results)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--flow", action="append", choices=FLOWS)
    candidate = parser.add_mutually_exclusive_group()
    candidate.add_argument("--apk", type=Path)
    candidate.add_argument("--build", type=int)
    baseline = parser.add_mutually_exclusive_group()
    baseline.add_argument("--baseline", type=Path)
    baseline.add_argument("--baseline-build", type=int)
    parser.add_argument("--idle-seconds", type=int, default=60)
    parser.add_argument("--fixture-port", type=int, default=18098)
    parser.add_argument("--emulator-port", type=int, default=PORT)
    parser.add_argument("--pip-cutout", action="store_true",
                        help="Enable the camera cutout for a signed/candidate PiP transition replay")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.idle_seconds < 1:
        parser.error("--idle-seconds must be positive")
    if not 5554 <= args.emulator_port <= 5682 or args.emulator_port % 2:
        parser.error("--emulator-port must be even and between 5554 and 5682")
    if args.pip_cutout and args.flow != ["pip-transition"]:
        parser.error("--pip-cutout requires --flow pip-transition")
    WORK.mkdir(parents=True, exist_ok=True)
    with (WORK / ".lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            parser.error("An Android lifecycle replay is already using the disposable emulator")
        run = args.output or Path(mkdtemp(prefix="run-", dir=WORK))
        if args.output:
            run.mkdir(parents=True)
        print(f"Android QA evidence: {run}", flush=True)
        try:
            return run_suite(args, run)
        except (AssertionError, OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
            print(f"Android QA: {error}", file=sys.stderr)
            return 1


if __name__ == "__main__":
    with cleanup_on_signal():
        sys.exit(main())
