# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Observe stock HLS quality switching under constrained delivery or encoding."""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
from urllib.parse import parse_qs, urlencode, urlsplit, urlunsplit

from syncplay import GROUP, SyncTrace, control, menu, mouse
from growing_ts import stage_web
from remux import media_urls, read, scratch_empty
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal,
    create_accounts, expect_status, fixture, listen_port, resume_position, rust_server,
    signal_item, until, web_login,
)

RUNTIME = 306


class Trace(SyncTrace):
    def __init__(self, *args):
        super().__init__(*args)
        self.assets = {}
        self.urls = {}

    def observe(self, message):
        super().observe(message)
        kind = message.get("method")
        params = message.get("params", {})
        key = params.get("requestId")
        if kind == "Network.requestWillBeSent":
            url = urlsplit(params["request"]["url"])
            if ".m3u8" in url.path or "/hls1/" in url.path:
                queries = parse_qs(url.query)
                self.urls[key] = params["request"]["url"]
                self.assets[key] = {
                    "path": url.path.split("/")[-1],
                    "lower": queries.get("Rendition") == ["lower"],
                    "started": time.monotonic(),
                }
        if key in self.assets:
            if kind == "Network.responseReceived":
                self.assets[key]["status"] = params["response"]["status"]
            elif kind == "Network.loadingFinished":
                self.assets[key]["finished"] = time.monotonic()
                self.assets[key]["bytes"] = params["encodedDataLength"]
            elif kind == "Network.loadingFailed":
                self.assets[key]["aborted"] = bool(params.get("canceled"))


def prepare(work, media, *, syncplay):
    fixture.make_assets(media)
    source = next((media / "Movies").rglob("Signal*.mp4"))
    seed = work / "rate-seed.mp4"
    encoder = (
        "-c:v", "libx265", "-tag:v", "hvc1", "-x265-params",
        "pools=4:frame-threads=2:keyint=48:min-keyint=48:scenecut=0:open-gop=0:log-level=error",
    ) if syncplay else ("-c:v", "libx264", "-x264-params", "nal-hrd=cbr")
    fixture.render("-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=24:d=12",
                   "-f", "lavfi", "-i", "sine=frequency=550:sample_rate=48000",
                   "-t", "12", *encoder, "-threads", "4", "-preset", "ultrafast",
                   "-pix_fmt", "yuv420p", "-g", "48", "-b:v", "9M", "-minrate", "9M", "-maxrate", "9M",
                   "-bufsize", "9M", "-c:a", "aac", str(seed))
    fixture.render("-stream_loop", "-1", "-i", str(seed), "-t", str(RUNTIME), "-c", "copy",
                   "-movflags", "+faststart", str(source))
    seed.unlink()


def encoder_delay(work):
    wrapper = work / "bin"
    wrapper.mkdir()
    marker = work / "slow-encoder"
    triggered = work / "slow-jobs"
    ffmpeg = shutil.which("ffmpeg")
    assert ffmpeg
    program = wrapper / "ffmpeg"
    program.write_text(f"""#!/usr/bin/env python3
import os, sys, time
from pathlib import Path

args = sys.argv[1:]
if Path({str(marker)!r}).exists() and '-maxrate:v' in args and 'hls' in args:
    value = args[args.index('-maxrate:v') + 1]
    if value.isdigit() and int(value) >= 1500000:
        with Path({str(triggered)!r}).open('a') as out:
            out.write(f'{{os.getpid()}}\\n')
        time.sleep(11)
os.execv({ffmpeg!r}, [{ffmpeg!r}, *args])
""")
    program.chmod(0o700)
    return {**os.environ, "PATH": str(wrapper) + os.pathsep + os.environ["PATH"]}, marker, triggered


def player(browser):
    return browser.js("""
        (() => {
            const v = [...document.querySelectorAll('video')].find(v => v.checkVisibility() && v.videoWidth);
            return v ? {time: v.currentTime, width: v.videoWidth, height: v.videoHeight,
                        frames: v.getVideoPlaybackQuality().totalVideoFrames, paused: v.paused,
                        ready: v.readyState, buffer: v.buffered.length ? v.buffered.end(v.buffered.length-1) : 0} : null;
        })()
    """)


def lanes(browser):
    return {row["lower"]: browser.urls[key] for key, row in browser.assets.items()
            if row["path"] == "main.m3u8" and row.get("status") == 200}


def check_lanes(work, server, urls, ordinal):
    high, low = urls[False], urls[True]
    play = "PlaySessionId"
    assert parse_qs(urlsplit(high).query)[play] == parse_qs(urlsplit(low).query)[play]
    other = fixture.Server(urlsplit(server.origin).port)
    login = other.call("/Users/AuthenticateByName", {"Username": OBSERVER, "Pw": OBSERVER_PASSWORD})
    parts = urlsplit(low)
    query = parse_qs(parts.query) | {"ApiKey": [login["AccessToken"]]}
    expect_status(404, read, urlunsplit(parts._replace(query=urlencode(query, doseq=True))))

    timings = []
    audio = []
    for url in (high, low):
        manifest = read(url).decode()
        timings.append([line for line in manifest.splitlines() if line.startswith("#EXTINF:")])
        init, fragments = media_urls(url, manifest)
        output = work / "rendition.mp4"
        output.write_bytes(read(init) + read(fragments[ordinal]))
        packets = json.loads(subprocess.check_output([
            "ffprobe", "-v", "error", "-select_streams", "a", "-show_packets",
            "-show_data_hash", "sha256", "-show_entries", "packet=pts,duration,data_hash",
            "-of", "json", str(output),
        ]))["packets"]
        assert packets
        audio.append(packets)
    assert timings[0] == timings[1] and audio[0] == audio[1]
    return {"same_play_session_and_timeline": True, "identical_audio_packets": len(audio[0]),
            "tested_ordinal": ordinal, "other_account_status": 404}


def stop_player(browser):
    browser.commands(("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": 800, "y": 90}))
    browser.click('button[aria-label="Back"]')
    until("Stopped playback did not exit the player", lambda: player(browser) is None)


def join_group(browser, peer, server, item):
    menu(browser)
    control(browser, "Create a new group", within="#app-sync-play-menu")
    group = until("Browser did not create a watch party", lambda:
                  next((row for row in server.call("/SyncPlay/List") if row["GroupName"] == GROUP), None))
    peer.open_movie(item, SIGNAL)
    menu(peer)
    peer.select(f"""[...document.querySelectorAll('#app-sync-play-menu li')].find(
        e => e.innerText.includes({json.dumps(GROUP)}))?.querySelector('button') ??
        [...document.querySelectorAll('#app-sync-play-menu [role=menuitem]')].find(
        e => e.innerText.includes({json.dumps(GROUP)}))""")
    until("Peer did not join the watch party", lambda:
          len(server.call(f"/SyncPlay/{group['GroupId']}")["Participants"]) == 2)
    return group["GroupId"]


def exercise(args, work, data, evidence, server, delay):
    server.sign_in()
    item = signal_item(server)["Id"]
    samples = []
    with ExitStack() as stack:
        browser = stack.enter_context(chromium(args.chromium, work, evidence, server.origin, browser_type=Trace))
        try:
            web_login(browser, server)
            browser.open_movie(item, SIGNAL)
            group, peer = None, None
            if args.syncplay:
                peer_evidence = evidence / "peer"
                peer_evidence.mkdir(exist_ok=True)
                peer = stack.enter_context(chromium(args.chromium, work, peer_evidence, server.origin,
                                                     browser_type=SyncTrace))
                web_login(peer, server, OBSERVER, OBSERVER_PASSWORD)
                group = join_group(browser, peer, server, item)
                browser.sync.clear()
            browser.click(".btnPlayOrResume, .btnPlay")
            if peer:
                until("Watch party peer did not start", lambda: (peer.time() or 0) > 1.2)
            else:
                until("Initial stock playback did not start", lambda: (browser.time() or 0) > .4)
                assert any(row["path"].endswith("/stream.mp4") and row["status"] == 206
                           for row in browser.network)
                assert not browser.assets
                browser.commands(("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": 540, "y": 790}))
                browser.click(".btnVideoOsdSettings")
                browser.select("[...document.querySelectorAll('button')].find(e => e.checkVisibility() && e.innerText.startsWith('Quality'))")
                browser.click("button", text="8 Mbps")
            until("Web did not start the primary 1080p HLS rendition", lambda:
                  (browser.time() or 0) > 1.2 and False in lanes(browser))
            high = player(browser)
            assert high["height"] >= 720, high
            if peer:
                mouse(browser)
                browser.click(".osdPositionSlider", fraction=37 / RUNTIME)
            else:
                browser.js("document.querySelector('video').currentTime = 37")
            start = until("Healthy deep seek did not resume at high quality", lambda:
                          (point if (point := player(browser)) and 37.3 <= point["time"] < 42
                           and point["height"] == high["height"] else None))
            browser.snap(evidence / "healthy.png")
            if delay:
                marker, triggered = delay
                marker.touch()
            else:
                # Keep delivery above the lower rendition's actual media rate
                # and below the primary's delivered rate.
                browser.invoke("Network.emulateNetworkConditions", offline=False, latency=20,
                               downloadThroughput=165_000, uploadThroughput=10_000_000)
            changed_at = time.monotonic()
            deadline = changed_at + 65
            small = None
            while time.monotonic() < deadline:
                if (point := player(browser)):
                    samples.append({"at": round(time.monotonic() - changed_at, 3)} | point)
                    if point["height"] < high["height"] and point["time"] >= start["time"] + 3:
                        small = point
                        break
                time.sleep(.25)
            assert small, "No automatic lower-rendition presentation during the impaired window"
            advanced = until("Lower rendition did not keep advancing", lambda:
                             (point if (point := player(browser)) and point["time"] >= small["time"] + 3
                              and point["frames"] > small["frames"] else None))
            assert all(point["time"] >= start["time"] - .3 for point in samples), samples
            low_segments = [row for row in browser.assets.values() if row["lower"] and row["path"].endswith(".mp4")
                            and row["path"] != "-1.mp4" and row.get("finished")]
            assert low_segments and advanced["height"] < high["height"]
            urls = lanes(browser)
            if delay:
                assert triggered.exists(), "The delayed high-quality FFmpeg worker never ran"
                marker.unlink()
                delayed_pids = [int(pid) for pid in triggered.read_text().splitlines()]
            else:
                browser.invoke("Network.emulateNetworkConditions", offline=False, latency=0,
                               downloadThroughput=-1, uploadThroughput=-1)
            same_stream = check_lanes(work, server, urls, int(low_segments[0]["path"].split(".")[0]))
            browser.snap(evidence / "adaptive.png")
            watched_together = None
            if peer:
                def aligned():
                    primary, observer = player(browser), player(peer)
                    if (primary and observer and not primary["paused"] and not observer["paused"]
                            and abs(primary["time"] - observer["time"]) < .8):
                        return primary, observer

                primary, observer = until("Adaptive player did not converge with its SyncPlay peer", aligned, timeout=20)
                assert primary["height"] < high["height"] and observer["height"] == high["height"]
                assert len(server.call(f"/SyncPlay/{group}")["Participants"]) == 2
                assert not any(row.get("request") in ("/SyncPlay/Leave", "/SyncPlay/Join")
                               for row in browser.sync)
                watched_together = {"positions": [primary["time"], observer["time"]],
                                    "heights": [primary["height"], observer["height"]], "members": 2}
            before_stop = player(browser)["time"]
            if peer:
                for client in (browser, peer):
                    menu(client)
                    control(client, "Stop local playback")
                    until("Local player did not stop", lambda: player(client) is None)
                for client in (browser, peer):
                    menu(client)
                    control(client, "Leave group")
            else:
                stop_player(browser)
            expect_status(404, read, urls[True])
            until("Stopped playback did not clean up transcoding scratch", lambda: scratch_empty(data))
            resume = resume_position(server, item) / 10_000_000
            assert abs(before_stop - resume) < 2, (before_stop, resume)
            if delay:
                until("Slow FFmpeg subprocess was left behind", lambda:
                      not any(Path(f"/proc/{pid}").exists() for pid in delayed_pids))
            return {"initial": high, "after_healthy_seek": start, "lower": small, "advancing": advanced,
                    "impaired_seconds": samples[-1]["at"], "low_ready_samples": sum(s["ready"] < 3 for s in samples),
                    "selected_stream": same_stream, "syncplay": watched_together, "saved_position": resume}
        finally:
            (evidence / "samples.json").write_text(json.dumps(samples, indent=2))
            (evidence / "assets.json").write_text(json.dumps(list(browser.assets.values()), indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--impairment", choices=("bandwidth", "encoder"), default="bandwidth")
    parser.add_argument("--syncplay", action="store_true")
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="adaptive-quality-") as scratch:
        work = Path(scratch)
        media, data = work / "media", work / "db"
        prepare(work, media, syncplay=args.syncplay)
        web = stage_web(work)
        create_accounts(args.binary, data, admin=True)
        env, delay = None, None
        if args.impairment == "encoder":
            env, marker, triggered = encoder_delay(work)
            delay = marker, triggered
        with rust_server(args.binary, listen_port(), data, media / "Movies", web, evidence, env=env) as server:
            result = exercise(args, work, data, evidence, server, delay)
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
