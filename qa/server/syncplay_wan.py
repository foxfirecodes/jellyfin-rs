# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Measure stock Web and Rust Desktop on a symmetric, delayed loopback path."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from hashlib import file_digest
import json
import os
from pathlib import Path
import tempfile
import time
from urllib.request import Request, urlopen

from syncplay import mouse
from syncplay_native import (
    GROUP, OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, Candidate, Network, SyncTrace,
    audio_session, chromium, cleanup_on_signal, control, create_accounts, create_sink,
    desktop_ui, listen_port, menu, native_click, rust_server, signal_item, stage_web, until, web_login,
)
from smoke import render_assets

WEB_POSITION = """(() => {
    const v = [...document.querySelectorAll('video')].find(v => v.checkVisibility());
    return v && {seconds: v.currentTime, paused: v.paused, seeking: v.seeking,
        ready: v.readyState, frames: v.getVideoPlaybackQuality().totalVideoFrames};
})()"""


class TimedWeb(SyncTrace):
    def click_point(self, x, y):
        self.input_at = time.monotonic()
        super().click_point(x, y)

    def observe(self, message):
        count = len(self.sync)
        super().observe(message)
        if len(self.sync) != count:
            self.sync[-1]["observed_at"] = time.monotonic()


def probe(origin, authorization, path, headers=None):
    request = Request(origin + path, headers={"Authorization": authorization, **(headers or {})})
    started = time.monotonic()
    with urlopen(request, timeout=25) as response:
        first = time.monotonic()
        body = response.read()
        return {"path": path, "status": response.status, "arrival_seconds": first - started,
                "transfer_seconds": time.monotonic() - first, "bytes": len(body)}


def find_control(snapshot, label):
    return next((row for row in snapshot["controls"] if row["name"] == label
                 and row["enabled"] and row["point"]), None)


def replay(args, work, evidence, server):
    server.sign_in()
    movie = signal_item(server)["Id"]
    rows = []
    actions = []
    polls = []
    probes = []

    def group():
        return next((g for g in server.call("/SyncPlay/List") if g["GroupName"] == GROUP), None)

    with ExitStack() as stack:
        net = Network(stack, int(server.origin.rsplit(":", 1)[1]), 0, trace=True)
        browser = stack.enter_context(chromium(args.chromium, work, evidence, server.origin, browser_type=TimedWeb))
        desktop = Candidate(stack, args.native, evidence, (1280, 900), net.origin,
                            username=OBSERVER, password=OBSERVER_PASSWORD, profile=work / "desktop")
        workers = stack.enter_context(ThreadPoolExecutor(2))
        web_login(browser, server)
        browser.open_movie(movie, SIGNAL)
        desktop_ui(desktop, "home")
        native_click(desktop, "SyncPlay")
        until("Warm desktop did not open the control socket", lambda: any(
            e.get("status") == 101 for e in net.events))
        menu(browser)
        control(browser, "Create a new group", within="#app-sync-play-menu")
        until("Web did not create a group", group)

        def sample(label):
            before = time.monotonic()
            snap = desktop.snapshot() or {}
            desktop_at = time.monotonic()
            web = browser.js(WEB_POSITION)
            web_at = time.monotonic()
            g = group()
            row = {"phase": label, "desktop_at": (before + desktop_at) / 2, "web_at": (desktop_at + web_at) / 2,
                   "web": web, "desktop": snap.get("playback"),
                   "desktop_screen": snap.get("screen"), "desktop_title": snap.get("title"),
                   "desktop_modal_open": bool(find_control(snap, "Close")),
                   "group": g["State"] if g else None, "participants": g["Participants"] if g else []}
            rows.append(row)
            return row, snap

        def phase(label, side, action, seconds, *, done=None):
            sample(label)
            previous_input = getattr(browser, "input_at", None)
            started = time.monotonic()
            entry = {"phase": label, "side": side, "input_at": started}
            actions.append(entry)
            action()
            if side == "web" and browser.input_at != previous_input:
                entry["input_at"] = browser.input_at
            deadline = entry["input_at"] + seconds
            while True:
                row, snap = sample(label)
                if done and done(row, snap):
                    entry["observed"] = True
                    break
                if time.monotonic() >= deadline:
                    entry["observed"] = False if done else None
                    break
                time.sleep(.23)
            entry["last_sample_at"] = row["web_at"]
            print(label, entry["observed"], row["group"], row["web"], row["desktop"], flush=True)
            return entry["observed"]

        def desktop_click(label):
            button = find_control(desktop.snapshot(), label)
            if button is None:
                raise AssertionError(f"Desktop control unavailable: {label}")
            desktop.act("click", button)

        def start():
            browser.click(".btnPlayOrResume, .btnPlay")

        def web_toggle():
            mouse(browser)
            browser.click(".btnPause")

        def dismiss_desktop_error():
            # An HTTP error can bring up the SyncPlay modal during the preceding phase.
            if find_control(desktop.snapshot(), "Leave group"):
                desktop_click("Close")
                until("The desktop SyncPlay modal stayed open",
                      lambda: not find_control(desktop.snapshot(), "Leave group"))

        def desktop_toggle():
            desktop.window.xdo("key", "space")

        def both_playing(row, _snap):
            return (row["group"] == "Playing" and row["desktop"] and not row["desktop"]["paused"]
                    and row["web"] and not row["web"]["paused"] and row["web"]["ready"] >= 2
                    and row["desktop"]["position_ms"] > 700 and row["web"]["seconds"] > .7)

        def join():
            return phase("delayed join", "desktop", lambda: desktop_click(join_label), 22,
                         done=lambda row, _: OBSERVER in row["participants"]
                         and not row["desktop_modal_open"])

        join_label = f"Join {GROUP}"
        try:
            net.set_rtt(args.rtt_ms)
            if args.reconnect:
                net.set_socket(False)
                time.sleep(.4)
                net.set_socket(True)
            probes = [
                workers.submit(probe, net.origin, server.auth, "/GetUtcTime"),
                workers.submit(probe, net.origin, server.auth, f"/Videos/{movie}/stream?Static=true",
                               {"Range": "bytes=0-2097151"}),
            ]
            if args.reconnect:
                phase("delayed socket handshake", "observer", lambda: None, 25, done=lambda *_:
                      sum(e.get("status") == 101 for e in net.events) >= 2)

            found = phase("delayed discovery", "desktop", lambda: desktop_click("Refresh groups"), 16,
                          done=lambda _, s: find_control(s, join_label))
            joined = found and join()
            if not joined:
                (evidence / "desktop-delayed-join.png").write_bytes(desktop.screenshot())
                # Warm membership allows a separate start and transport measurement.
                net.set_rtt(0)
                native_click(desktop, "Refresh groups")
                native_click(desktop, join_label)
                until("Warm desktop did not join", lambda: OBSERVER in group()["Participants"])
                time.sleep(.5)
                net.set_rtt(args.rtt_ms)

            # A delayed Ping is sent only after the desktop has sampled the server clock.
            def delayed_ping(*_):
                return any(e.get("path") == "/SyncPlay/Ping"
                           and e["time"] - e["received_at"] >= args.rtt_ms / 2000 - .05
                           for e in net.events)

            phase("clock and idle membership", "observer", lambda: None, 43 if args.reconnect else 8,
                  done=delayed_ping if args.reconnect else None)
            started = phase("delayed start", "web", start, 78 if args.reconnect else 28, done=both_playing)
            if not started:
                (evidence / "desktop-delayed-start.png").write_bytes(desktop.screenshot())
                net.set_rtt(0)
                menu(browser)
                control(browser, "Stop local playback")
                until("Warm stop did not clear Web", lambda: browser.js(WEB_POSITION) is None)
                browser.open_movie(movie, SIGNAL)
                phase("warm start fallback", "web", start, 18, done=both_playing)
                net.set_rtt(args.rtt_ms)

            phase("advance before transport", "observer", lambda: None, 12)
            for side, toggle in (("web", web_toggle), ("desktop", desktop_toggle)):
                for action, seconds in (("pause", 18), ("resume", 29)):
                    if side == "desktop":
                        dismiss_desktop_error()
                    phase(f"{side} {action}", side, toggle, seconds)
            mouse(browser)
            phase("web playing seek", "web", lambda: browser.click(".osdPositionSlider", fraction=.76), 50)
        finally:
            for name, data in (
                ("samples", rows), ("actions", actions), ("network", net.events), ("wire", browser.sync),
                ("web-network", browser.network),
            ):
                (evidence / f"{name}.json").write_text(json.dumps(data, indent=2) + "\n")
            (evidence / "desktop.png").write_bytes(desktop.screenshot())
            browser.snap(evidence / "web.png")
            for future in probes:
                try:
                    polls.append(future.result(timeout=30))
                except Exception as error:
                    polls.append({"error": str(error)})
            (evidence / "probes.json").write_text(json.dumps(polls, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--native", type=Path, default=ROOT / "target/release/jellyfin-rs")
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--rtt-ms", type=int, required=True)
    parser.add_argument("--reconnect", action="store_true", help="Reopen the desktop socket after applying delay")
    args = parser.parse_args()
    if args.rtt_ms <= 0:
        parser.error("--rtt-ms must be positive")
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    builds = {}
    for name, binary in (("server", args.binary), ("desktop", args.native)):
        with binary.open("rb") as stream:
            builds[name] = file_digest(stream, "sha256").hexdigest()
    (evidence / "builds.json").write_text(json.dumps(builds, indent=2) + "\n")
    WORK.mkdir(parents=True, exist_ok=True)
    os.environ["JELLYFIN_SYNCPLAY_TRACE"] = "1"
    with cleanup_on_signal(), ExitStack() as stack:
        work = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=WORK, prefix="syncplay-wan-")))
        audio_scratch = ROOT / "target/tmp"
        audio_scratch.mkdir(parents=True, exist_ok=True)
        audio_session(stack, evidence, scratch_parent=audio_scratch)
        create_sink("syncplay-qa")
        media = work / "media"
        render_assets(media, False)
        web = stage_web(work)
        data = work / "db"
        create_accounts(args.binary, data, admin=True)
        with rust_server(args.binary, listen_port(), data, media / "Movies", web, evidence) as server:
            replay(args, work, evidence, server)


if __name__ == "__main__":
    main()
