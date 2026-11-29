"""Desktop observers and X11 input for the two clients."""

from contextlib import ExitStack, suppress
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import time
from urllib.request import urlopen

import websocket

from fixture import PASSWORD, SERVER_NAME, USER
from visual import HERE, QAError, checked_output, read_png
from x11 import x11_session


DISPLAY_SIZE = (1440, 1000)


def wait_for(observe, expected, label, *, timeout=10, settle=True):
    deadline = time.monotonic() + timeout
    previous = None
    last = None
    while time.monotonic() < deadline:
        last = observe()
        if last and expected(last):
            if not settle or last == previous:
                return last
            previous = last
        else:
            previous = None
        time.sleep(0.14)
    if isinstance(last, dict) and "screen" in last:
        detail = f" (last screen {last['screen']!r}, title {last.get('title')!r})"
    else:
        detail = ""
    raise QAError(f"Timed out waiting for {label}{detail}")


class X11:
    def __init__(self, stack: ExitStack, command, log, title, size, extra_env=None):
        with log.open("wb") as output:
            self.process = stack.enter_context(x11_session(
                command, stdout=output, stderr=subprocess.STDOUT, env={**os.environ, **(extra_env or {})},
            ))
        self.window = None
        self.env = os.environ.copy()
        stack.callback(self.close_window)
        self.env["DISPLAY"] = wait_for(
            lambda: self.display_in(log), bool, f"X11 display in {log}", timeout=10, settle=False,
        )
        wait_for(
            lambda: checked_output(["xprop", "-root", "_NET_SUPPORTED"], env=self.env),
            lambda supported: b"_NET_ACTIVE_WINDOW" in supported,
            "the X11 window manager to start", settle=False,
        )
        self.window = wait_for(lambda: self.find_window(title), bool, f"{title} window", timeout=15, settle=False)
        self.xdo("windowactivate", "--sync", self.window, "windowsize", "--sync", self.window, *size)
        self.xdo("windowmove", self.window, 64, 48)
        self.park()

    def display_in(self, log):
        match = re.search(r"^Display (:[0-9]+)", log.read_text(errors="replace"), re.MULTILINE)
        if self.process.poll() is not None:
            raise QAError(f"The desktop session exited. See {log}")
        return match[1] if match else None

    def find_window(self, title):
        result = subprocess.run(
            ["xdotool", "search", "--onlyvisible", "--name", title], env=self.env,
            capture_output=True, text=True, timeout=4,
        )
        windows = result.stdout.split()
        if len(windows) > 1:
            raise QAError(f"Multiple client windows match {title}")
        return windows[0] if windows else None

    def xdo(self, *args):
        checked_output(["xdotool", *map(str, args)], env=self.env)

    def park(self):
        self.xdo("mousemove", 1430, 980)

    def pointer(self, point):
        x, y = map(round, point)
        self.xdo("mousemove", "--window", self.window, x, y)

    def act(self, gesture, control):
        name = control["name"]
        if not control["enabled"] or control["point"] is None:
            raise QAError(f"{name!r} has no enabled pointer target")
        self.pointer(control["point"])
        if gesture == "click":
            self.xdo("sleep", 0.09, "click", 1)
        elif gesture == "context":
            self.xdo("sleep", 0.09, "click", 3)
        elif gesture in ("scroll-down", "scroll-up"):
            self.xdo("click", "--repeat", 3, "--delay", 45, 5 if gesture == "scroll-down" else 4)
        elif gesture != "hover":
            raise QAError(f"Unsupported desktop gesture {gesture!r}")
        if gesture != "hover":
            time.sleep(0.13)
            self.park()

    def type_into(self, control, value):
        self.act("click", control)
        self.xdo("type", "--clearmodifiers", "--delay", 28, "--", value)
        time.sleep(0.15)

    def screenshot(self, display=False):
        target = "root" if display else self.window
        return checked_output(["magick", "import", "-silent", "-window", target, "png:-"], env=self.env)

    def windows(self):
        env = {**self.env, "LC_ALL": "C.UTF-8"}
        root = checked_output(["xprop", "-root", "_NET_CLIENT_LIST"], env=env).decode()
        ids = re.findall(r"0x[0-9a-f]+", root)
        # Some window managers omit the EWMH list. ICCCM window state still
        # identifies managed client windows without counting their child surfaces.
        if not ids:
            tree = checked_output(["xwininfo", "-root", "-tree"], env=env).decode(errors="replace")
            ids = re.findall(r"^\s+(0x[0-9a-f]+) ", tree, re.MULTILINE)
        windows = []
        for id_ in dict.fromkeys(ids):
            info = checked_output(
                ["xprop", "-id", id_, "WM_STATE", "_NET_WM_PID", "_NET_WM_WINDOW_TYPE", "WM_TRANSIENT_FOR"],
                env=env,
            ).decode(errors="replace")
            if not re.search(r"window state:\s+Normal\b", info):
                continue
            geometry = checked_output(["xwininfo", "-id", id_], env=env).decode(errors="replace")
            if "Map State: IsViewable" not in geometry:
                continue
            bounds = [re.search(rf"^\s*{field}:\s+(-?\d+)", geometry, re.MULTILINE)
                      for field in ("Absolute upper-left X", "Absolute upper-left Y", "Width", "Height")]
            if not all(bounds):
                raise QAError(f"Could not read window geometry for {id_}")
            kind = re.search(r"_NET_WM_WINDOW_TYPE_(\w+)", info)
            pid = re.search(r"_NET_WM_PID\(CARDINAL\) = (\d+)", info)
            name = re.search(r'^xwininfo: Window id: 0x[0-9a-f]+ "(.*)"$', geometry, re.MULTILINE)
            windows.append({
                "id": int(id_, 0),
                "title": name[1] if name else "",
                "pid": int(pid[1]) if pid else None,
                "kind": kind[1].lower() if kind else "normal",
                "transient": bool(re.search(r"^WM_TRANSIENT_FOR\(WINDOW\): window id # 0x[1-9a-f]", info, re.MULTILINE)),
                "bounds": [int(field[1]) for field in bounds],
            })
        return sorted(windows, key=lambda item: item["id"])

    def close_window(self):
        if self.window and self.process.poll() is None:
            with suppress(OSError, subprocess.SubprocessError):
                subprocess.run(["xdotool", "windowactivate", "--sync", self.window, "key", "alt+F4"],
                               env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                               timeout=3, check=True)
                self.process.wait(timeout=4)


class DevTools:
    def __init__(self, stack, port):
        def page():
            try:
                with urlopen(f"http://127.0.0.1:{port}/json/list", timeout=2) as response:
                    return next((tab for tab in json.load(response) if tab.get("type") == "page"), None)
            except OSError:
                return None

        tab = wait_for(page, bool, "official Desktop DevTools page", timeout=15, settle=False)
        self.socket = websocket.create_connection(
            f"ws://127.0.0.1:{port}/devtools/page/{tab['id']}", timeout=8, suppress_origin=True,
        )
        self.sequence = 0
        stack.callback(self.socket.close)

    def call(self, method, params):
        self.sequence += 1
        self.socket.send(json.dumps({"id": self.sequence, "method": method, "params": params}))
        while True:
            reply = json.loads(self.socket.recv())
            if reply.get("id") == self.sequence:
                if "error" in reply:
                    raise QAError(f"{method}: {reply['error']['message']}")
                return reply["result"]

    def eval(self, expression):
        result = self.call("Runtime.evaluate", {"expression": expression, "returnByValue": True})
        if "exceptionDetails" in result:
            details = result["exceptionDetails"]
            message = details.get("exception", {}).get("description", details["text"])
            raise QAError(f"Official control observer: {message}")
        return result["result"].get("value")


class Desktop:
    def act(self, gesture, control):
        self.window.act(gesture, control)

    def screenshot(self, display=False):
        return self.window.screenshot(display)

    def window_inventory(self):
        return int(self.window.window), self.window.windows()

    def close_sidebar(self):
        def open_sidebar(snapshot):
            return snapshot and any(c["group"] == "sidebar" and c["point"] for c in snapshot["controls"])

        if open_sidebar(self.snapshot()):
            self.window.xdo("key", "Escape")
            wait_for(self.snapshot, lambda snapshot: not open_sidebar(snapshot), "sidebar closed", settle=False)


class Official(Desktop):
    def __init__(self, stack, path, run, size, origin):
        with socket.socket() as reservation:
            reservation.bind(("127.0.0.1", 0))
            port = reservation.getsockname()[1]
        self.window = X11(stack, [path, "--desktop", "--windowed", "--scale-factor", "1", "--disable-gpu",
                                 "--remote-debugging-port", port, "--log-level", "info"], run / "reference.log", "^Jellyfin", size)
        self.cdp = DevTools(stack, port)
        self.observe = (HERE / "web_controls.js").read_text()
        # Bootstrap the disposable account, then use X11 input exclusively for flow steps.
        wait_for(lambda: self.cdp.eval("!!document.querySelector('#address')"), bool, "official server form")
        self.cdp.eval(f"""(() => {{
            const field = document.querySelector('#address');
            field.value = {json.dumps(origin)};
            field.dispatchEvent(new Event('input', {{bubbles:true}}));
            document.querySelector('#connect-button').click();
        }})()""")
        wait_for(lambda: self.cdp.eval("!!document.querySelector('#txtManualPassword')"), bool, "official login form")
        self.cdp.eval(f"""(() => {{
            const name = document.querySelector('#txtManualName'), pass = document.querySelector('#txtManualPassword');
            const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
            set.call(name, {json.dumps(USER)}); set.call(pass, {json.dumps(PASSWORD)});
            for (const field of [name, pass]) field.dispatchEvent(new Event('input', {{bubbles:true}}));
            pass.form.querySelector('button[type=submit]').click();
        }})()""")

    def snapshot(self):
        return self.cdp.eval(self.observe)

    def reset(self):
        self.close_sidebar()
        self.window.park()
        self.cdp.eval("location.hash='/home'")


class Candidate(Desktop):
    def __init__(self, stack, path, run, size, origin, *, username=USER, password=PASSWORD, profile=None):
        self.probe = run / "candidate-state.json"
        env = {"JELLYFIN_QA_SNAPSHOT": str(self.probe)}
        if profile is not None:
            env["JELLYFIN_QA_CONFIG_HOME"] = str(profile.resolve())
        self.window = X11(stack, [path], run / "candidate.log", "^Jellyfin Rust$", size,
                          env)
        login = wait_for(self.snapshot, lambda s: s["ready"] and (
            s["screen"] == "home" or s["screen"] == "login" and len(s["controls"]) >= 4),
                         "Rust login inventory")
        if login["screen"] == "home":
            return
        for label, value in (("Server address", origin), ("Username", username), ("Password", password)):
            self.window.type_into(next(c for c in login["controls"] if c["name"] == label), value)
        self.window.act("click", next(c for c in login["controls"] if c["name"] == "Connect"))

    def snapshot(self):
        try:
            return json.loads(self.probe.read_bytes())
        except FileNotFoundError:
            return None

    def reset(self):
        self.close_sidebar()
        self.window.park()
        current = self.snapshot()
        if current and current["screen"] != "home":
            home = next((c for c in current["controls"] if c["name"] == "Home"
                         and c["role"] == "navigation" and c["point"]), None)
            if home:
                self.window.act("click", home)
                return
            menu = next((c for c in current["controls"] if c["name"] == "Open Menu" and c["point"]), None)
            if not menu:
                raise QAError("Rust did not expose the navigation menu for reset")
            self.window.act("click", menu)

            def home_link(snapshot):
                return snapshot and next((c for c in snapshot["controls"]
                                          if c["group"] == "sidebar" and c["name"] == "Home" and c["point"]), None)

            drawer = wait_for(self.snapshot, home_link, "Home link in sidebar")
            self.window.act("click", home_link(drawer))


def verify_fixture(origin):
    with urlopen(origin + "/System/Info/Public", timeout=5) as response:
        info = json.load(response)
    if info.get("ServerName") != SERVER_NAME or info.get("Version") != "12.4.0":
        raise QAError("Start the pinned Jellyfin fixture with mise run visual:fixture up")


def stable_png(client, size):
    for _ in range(8):
        first = read_png(client.screenshot())
        time.sleep(0.18)
        data = client.screenshot()
        second = read_png(data)
        if first.size != size or second.size != size:
            raise QAError(f"Expected a {size[0]}×{size[1]} client window, got {second.size}")
        if first.tobytes() == second.tobytes():
            return data
    raise QAError("The window pixels kept changing at the checkpoint")
