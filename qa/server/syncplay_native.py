# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Replay a Rust Desktop and stock Web watch party on an isolated server."""

import argparse
from contextlib import ExitStack
from io import BytesIO
import json
import os
from pathlib import Path
import tempfile
import time

from PIL import Image

from syncplay import SyncTrace, control, menu, mouse, position
from episodes import tree
from movie_srt import LABEL, caption_at, image_text, web_select
from pgs import write_pgs
from growing_ts import stage_web
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal,
    create_accounts, fixture, listen_port, rust_server, signal_item, until, upstream, web_login,
)
from user_data import prepare
from audio_switch import audio_session, create_sink
from flow_desktop import Candidate, wait_for
from syncplay_network import Network

GROUP = f"{fixture.USER}'s group"
SUBTITLE_CUE = "SYNTHETIC WATCH PARTY CAPTION"
EMBEDDED_CUE = "NATIVE SUBTITLE CHECK"
LATE_CUE = "WATCH PARTY LATE CAPTION"
BITMAP_TITLE = "Synthetic bitmap"


def native_caption(screenshot):
    # Tesseract's sparse-text mode can miss white text in the letterbox.
    with Image.open(screenshot) as image:
        region = image.crop((0, 3 * image.height // 4, image.width, image.height)).convert("L")
        with BytesIO() as raster:
            region.point(lambda shade: 0 if shade > 140 else 255).save(raster, format="PNG")
            return image_text(raster.getvalue())


def native_click(client, label, *, group=None):
    def target():
        snapshot = client.snapshot() or {}
        return next((item for item in snapshot.get("controls", [])
                     if item["name"] == label and item["point"] and item["enabled"]
                     and (group is None or item["group"] == group)), None)
    client.act("click", wait_for(target, bool, label, timeout=12))


def desktop_ui(client, label):
    return wait_for(client.snapshot, lambda s: s["screen"] == label and s["ready"],
                    f"Desktop {label}", timeout=18, settle=False)


def show_transport(client):
    window = client.window.window
    client.window.xdo("mousemove", "--window", window, 550, 840, "sleep", .12,
                      "mousemove", "--window", window, 850, 840)


def subtitle_party(args, work, evidence, server):
    server.sign_in()
    if args.pinned:
        guest = server.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
        guest["Policy"]["SyncPlayAccess"] = "CreateAndJoinGroups"
        server.call(f"/Users/{guest['Id']}/Policy", guest["Policy"])
    movie = signal_item(server)["Id"]
    rows = {}

    def group():
        return next((g for g in server.call("/SyncPlay/List") if g["GroupName"] == GROUP), None)

    with ExitStack() as stack:
        browser = stack.enter_context(chromium(args.chromium, work, evidence, server.origin, browser_type=SyncTrace))
        net = (Network(stack, int(server.origin.rsplit(":", 1)[1]), 0, trace=True)
               if args.subtitle_text and not args.pinned else None)
        desktop = Candidate(stack, args.native, evidence, (1280, 900), net.origin if net else server.origin,
                            username=OBSERVER, password=OBSERVER_PASSWORD, profile=work / "desktop")
        web_login(browser, server)
        browser.open_movie(movie, SIGNAL)
        desktop_ui(desktop, "home")
        menu(browser)
        control(browser, "Create a new group", within="#app-sync-play-menu")
        initial = until("Stock Web did not create a group", group)
        native_click(desktop, "SyncPlay")
        native_click(desktop, f"Join {GROUP}")
        until("Desktop did not join", lambda: OBSERVER in (group() or {}).get("Participants", []))

        def playing_peer():
            start = until("Web did not start the episode", lambda: (p := position(browser))
                          and p["width"] and not p["paused"] and p)
            return until("Web did not advance", lambda: (p := position(browser))
                         and p["frames"] > start["frames"] and p["seconds"] > start["seconds"] + .25 and p)

        def available(label):
            return next((c for c in desktop.snapshot()["controls"]
                         if c["name"] == label and c["enabled"] and c["point"]), None)

        def start_selected_track():
            if args.subtitle_retry == "fixed":
                native_click(desktop, "Movies", group="header")
                native_click(desktop, SIGNAL)
            else:
                native_click(desktop, "Shows", group="header")
                native_click(desktop, "Night Shift")
                native_click(desktop, "Season 1", group="Seasons")
                native_click(desktop, "Arrival")
            native_click(desktop, "Subtitles", group="Playback options")
            if args.subtitle_retry == "fixed":
                def bitmap():
                    return next((c["name"] for c in desktop.snapshot()["controls"]
                                 if c["group"] == "Subtitles" and BITMAP_TITLE in c["name"] and c["point"]), None)
                native_click(desktop, until("Bitmap track missing", bitmap), group="Subtitles")
            else:
                native_click(desktop, LABEL, group="Subtitles")
            actions = "" if args.subtitle_retry == "fixed" else "Details actions"
            native_click(desktop, "Resume" if available("Resume") else "Play", group=actions)

        if args.subtitle_text:
            start_selected_track()
            subtitle_text(browser, desktop, group, initial, playing_peer, evidence, net)
            return

        try:
            baseline = args.subtitle_retry == "baseline"
            resume = "Resume local playback" if baseline else "Resume without subtitles"
            start_selected_track()
            until("Desktop did not report a rejected selection", lambda: available(resume))
            rows["peer_after_rejection"] = playing_peer()
            (evidence / "subtitle-rejected.png").write_bytes(desktop.screenshot())
            web_select(browser, LABEL)
            rows["web_caption"] = caption_at(browser, 1, SUBTITLE_CUE, margin=75)
            if not baseline:
                native_click(desktop, "Close")
                native_click(desktop, "Home", group="header")
                desktop_ui(desktop, "home")
                rows["home_after_rejection"] = True
                native_click(desktop, "SyncPlay")
            log = evidence / "candidate.log"
            ignores = log.read_text().count("SyncPlay request SetIgnoreWait")
            native_click(desktop, resume)
            if baseline:
                until("The original client did not get stuck retrying the rejected choice",
                      lambda: log.read_text().count("SyncPlay request SetIgnoreWait") >= ignores + 2
                      and available(resume))
                rows["peer_after_repeat"] = playing_peer()
                assert not desktop.snapshot()["playback"]
                native_click(desktop, "Close")
            else:
                desktop_ui(desktop, "playback")
                start = desktop.snapshot()["playback"]["position_ms"]
                rows["native_after_recovery"] = until("Desktop did not advance after retry", lambda:
                    (p := desktop.snapshot()["playback"]) and not p["paused"]
                    and p["position_ms"] >= start + 300 and p)
                rows["web_at_recovery"] = position(browser)
                rows["gap_at_recovery_s"] = round(abs(
                    rows["web_at_recovery"]["seconds"] - rows["native_after_recovery"]["position_ms"]/1000), 3)
                assert rows["gap_at_recovery_s"] < 1.5, rows["gap_at_recovery_s"]
                recovered = evidence / "subtitle-recovered.png"
                recovered.write_bytes(desktop.screenshot())
                assert EMBEDDED_CUE not in native_caption(recovered), "Retry showed the embedded default track"
                show_transport(desktop)
                native_click(desktop, "Subtitles")
                native_click(desktop, EMBEDDED_CUE, group="Subtitles")
                embedded = evidence / "native-embedded-caption.png"

                def has_embedded_cue():
                    embedded.write_bytes(desktop.screenshot())
                    return EMBEDDED_CUE in native_caption(embedded)

                until("The supported embedded subtitle did not render", has_embedded_cue)
                rows["native_embedded_caption"] = True
                desktop.window.xdo("key", "Escape")
                rows["back_after_retry"] = True
            if baseline:
                native_click(desktop, "Home", group="header")
            desktop_ui(desktop, "home")
            assert group()["GroupId"] == initial["GroupId"] and OBSERVER in group()["Participants"]
            browser.js("true")
            member_events = [event["Data"] for event in browser.sync
                             if event.get("Data", {}).get("Type") in {"UserJoined", "UserLeft"}
                             and event["Data"].get("Data") == OBSERVER]
            assert [event["Type"] for event in member_events] == ["UserJoined"], member_events
            rows["membership_before_leave"] = member_events
            native_click(desktop, "SyncPlay")
            native_click(desktop, "Leave group")
            until("Desktop did not leave", lambda: OBSERVER not in group()["Participants"])
            rows["peer_after_leave"] = playing_peer()
            if not baseline:
                native_click(desktop, "SyncPlay")
                native_click(desktop, f"Join {GROUP}")
                desktop_ui(desktop, "playback")
                desktop.window.xdo("key", "Escape")
                desktop_ui(desktop, "home")
                start_selected_track()
                until("Second refusal did not open the retry menu", lambda: available(resume))
                rows["quit_from_rejected_selection"] = True
            desktop.window.close_window()
            until("Desktop did not quit", lambda: desktop.window.process.poll() is not None, timeout=5)
            rows["quit_exit"] = desktop.window.process.returncode
            if not baseline:
                rows["peer_after_quit"] = playing_peer()
        finally:
            (evidence / "subtitle-retry.json").write_text(json.dumps(rows, indent=2) + "\n")


def subtitle_text(browser, desktop, group, initial, playing_peer, evidence, net):
    rows = {}

    def cue(name, wanted, lo, hi, *, excluded=None):
        file = evidence / f"{name}.png"
        def visible():
            sample = (desktop.snapshot() or {}).get("playback")
            if not sample or sample["paused"] or not lo < sample["position_ms"] < hi:
                return None
            file.write_bytes(desktop.screenshot())
            words = native_caption(file)
            if (wanted is None or wanted in words) and (excluded is None or excluded not in words):
                return sample
        return until(name, visible, timeout=18)

    def select(label):
        show_transport(desktop)
        native_click(desktop, "Subtitles")
        native_click(desktop, label, group="Subtitles")

    def start_fetch():
        net.stall_subtitles(True)
        before = len(net.events)
        select("French - SUBRIP - External")
        return until("Desktop did not request the held subtitle", lambda: next((
            e for e in net.events[before:] if e.get("direction") == "upstream"
            and "/subtitles/" in e.get("path", "").lower()), None))

    try:
        rows["first"] = cue("external-first", SUBTITLE_CUE, 1000, 13_000)
        rows["peer"] = playing_peer()
        mouse(browser)
        browser.click(".osdPositionSlider", fraction=.36)
        rows["sought"] = cue("external-seek", LATE_CUE, 29_000, 65_000)
        rows["web_at_seek"] = position(browser)
        assert abs(rows["web_at_seek"]["seconds"] - rows["sought"]["position_ms"] / 1000) < 1.5
        select("Off")
        rows["off"] = cue("external-off", None, 29_000, 65_000, excluded=LATE_CUE)
        select(LABEL)
        rows["reselected"] = cue("external-reselected", LATE_CUE, 29_000, 65_000)

        if net:
            held = start_fetch()
            select("Off")
            net.stall_subtitles(False)
            delivery = until("Held subtitle response did not arrive", lambda: next((
                e for e in net.events if e.get("connection") == held["connection"]
                and e.get("status") == 200 and e["time"] > held["time"]), None))
            until("No playback sample after subtitle delivery", lambda: time.monotonic() >= delivery["time"] + .35)
            rows["off_after_pending"] = cue("external-late-off", None, 29_000, 65_000, excluded="FRENCH QA CONTROL")
            start_fetch()
            started = time.monotonic()
            desktop.window.xdo("key", "Escape")
            until("Back did not leave the player while a subtitle was held",
                  lambda: desktop.snapshot()["screen"] == "details", timeout=4)
            rows["held_back_s"] = round(time.monotonic() - started, 3)
            rows["peer_after_back"] = playing_peer()
            net.stall_subtitles(False)
            native_click(desktop, "SyncPlay")
            native_click(desktop, "Resume local playback")
            assert desktop_ui(desktop, "playback")
            start_fetch()
            started = time.monotonic()
        assert group()["GroupId"] == initial["GroupId"] and OBSERVER in group()["Participants"]
        browser.js("true")
        member_events = [event["Data"]["Type"] for event in browser.sync
                         if event.get("Data", {}).get("Type") in {"UserJoined", "UserLeft"}
                         and event["Data"].get("Data") == OBSERVER]
        assert member_events == ["UserJoined"], member_events
        rows["membership"] = member_events
        desktop.window.close_window()
        until("Desktop did not quit", lambda: desktop.window.process.poll() is not None, timeout=5)
        rows["quit_exit"] = desktop.window.process.returncode
        if net:
            rows["held_quit_s"] = round(time.monotonic() - started, 3)
            net.stall_subtitles(False)
            rows["peer_after_quit"] = playing_peer()
    finally:
        (evidence / "subtitle-text.json").write_text(json.dumps(rows, indent=2) + "\n")
        (evidence / "web-sync.json").write_text(json.dumps(browser.sync, indent=2) + "\n")
        if net:
            connections = {e["connection"] for e in net.events
                           if "/subtitles/" in e.get("path", "").lower() and "connection" in e}
            routes = [e for e in net.events if e.get("connection") in connections]
            (evidence / "subtitle-requests.json").write_text(json.dumps(routes, indent=2) + "\n")


def queue_replay(browser, desktop, server, checkpoint, evidence):
    shows = tree(server)
    observations = {}

    def update(reason):
        def latest():
            browser.js("true")
            return next((frame["Data"]["Data"] for frame in reversed(browser.sync)
                         if frame.get("Data", {}).get("Type") == "PlayQueue"
                         and frame["Data"]["Data"].get("Reason") == reason), None)
        return until(f"Web has no queue update for {reason}", latest)

    def names(update):
        titles = {item: title for title, item in shows.items()}
        return [titles.get(entry["ItemId"], SIGNAL) for entry in update["Playlist"]]

    try:
        browser.click(".btnPlayOrResume, .btnPlay")
        observations["initial"] = checkpoint("Both clients start Signal", False, .3, 20)
        initial = update("NewPlaylist")
        current = initial["Playlist"][0]["PlaylistItemId"]
        desktop.window.xdo("key", "Escape")
        native_click(desktop, "Shows", group="header")
        native_click(desktop, "Night Shift")
        native_click(desktop, "Season 1", group="Seasons")
        native_click(desktop, "Departure")
        native_click(desktop, "More")
        native_click(desktop, "Add to play queue")
        appended = update("Queue")
        assert names(appended) == [SIGNAL, "Departure"], names(appended)
        native_click(desktop, "Back", group="header")
        native_click(desktop, "Return")
        native_click(desktop, "More")
        native_click(desktop, "Add to play queue")
        until("Second queued item did not reach stock Web", lambda: names(update("Queue")) == [SIGNAL, "Departure", "Return"])
        appended = update("Queue")
        assert appended["Playlist"][appended["PlayingItemIndex"]]["PlaylistItemId"] == current
        observations["append"] = names(appended)
        observations["peer_after_append"] = position(browser)
        assert not observations["peer_after_append"]["paused"]
        native_click(desktop, "SyncPlay")
        native_click(desktop, "Resume local playback")
        resumed = checkpoint("Desktop rejoins the unchanged playback clock", False, 0, 70)

        show_transport(desktop)
        native_click(desktop, "SyncPlay", group="header")

        def native_queue(expected):
            def displayed():
                return [c["name"] for c in (desktop.snapshot() or {}).get("controls", [])
                        if c["group"] == "SyncPlay queue" and c["role"] == "label"] == expected
            until(f"Desktop did not display {expected}", displayed)

        native_queue([SIGNAL, "Departure", "Return"])
        native_click(desktop, "Move up Return", group="SyncPlay queue")
        moved = update("MoveItem")
        assert names(moved) == [SIGNAL, "Return", "Departure"]
        assert moved["Playlist"][moved["PlayingItemIndex"]]["PlaylistItemId"] == current
        native_queue(names(moved))
        observations["after_move"] = checkpoint("Both keep playing through reorder", False, 0, 80)
        assert observations["after_move"]["web"]["seconds"] > resumed["web"]["seconds"]

        native_click(desktop, "Remove Departure", group="SyncPlay queue")
        removed = update("RemoveItems")
        assert names(removed) == [SIGNAL, "Return"]
        assert removed["Playlist"][removed["PlayingItemIndex"]]["PlaylistItemId"] == current
        native_queue(names(removed))
        (evidence / "desktop-edited-queue.png").write_bytes(desktop.screenshot())
        observations["after_remove"] = checkpoint("Both keep playing through removal", False, 0, 80)
        assert observations["after_remove"]["web"]["seconds"] > observations["after_move"]["web"]["seconds"]
        native_click(desktop, "Close")
        show_transport(desktop)
        native_click(desktop, "Skip to next")
        observations["successor"] = checkpoint("Both advance to the edited successor", False, .3, 4)
        assert observations["successor"]["title"].endswith("Return"), observations["successor"]
        assert names(update("NextItem")) == [SIGNAL, "Return"]
        assert browser.js("""[...document.querySelectorAll('video')].some(v =>
            v.checkVisibility() && new URL(v.currentSrc).pathname.toLowerCase().includes('/videos/"""
            + shows["Return"].lower() + "/'))")
    finally:
        observations["wire"] = browser.sync
        (evidence / "queue.json").write_text(json.dumps(observations, indent=2) + "\n")


def replay(args, work, evidence, server, *, pinned):
    server.sign_in()
    if pinned:
        guest = server.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
        guest["Policy"]["SyncPlayAccess"] = "CreateAndJoinGroups"
        server.call(f"/Users/{guest['Id']}/Policy", guest["Policy"])
    movie = signal_item(server)["Id"]

    def group():
        return next((g for g in server.call("/SyncPlay/List") if g["GroupName"] == GROUP), None)

    rows = []
    with ExitStack() as stack:
        browser = stack.enter_context(chromium(args.chromium, work, evidence, server.origin, browser_type=SyncTrace))
        latency = (70, 250, 370) if args.jitter else args.rtt_ms
        net = Network(stack, int(server.origin.rsplit(":", 1)[1]), latency,
                      media_bytes_per_second=750_000 if args.impair else None)
        desktop = Candidate(stack, args.native, evidence, (1280, 900), net.origin,
                            username=OBSERVER, password=OBSERVER_PASSWORD, profile=work / "desktop")
        web_login(browser, server)
        browser.open_movie(movie, SIGNAL)
        desktop_ui(desktop, "home")

        def checkpoint(label, paused, lo, hi, *, advancing=True, timeout=18):
            start = time.monotonic()
            previous = None

            def read():
                nonlocal previous
                web = position(browser)
                snap = desktop.snapshot() or {}
                native = snap.get("playback")
                g = group()
                if not web or not native or not g:
                    return None
                expected = "Paused" if paused else "Playing"
                n = native["position_ms"] / 1000
                w = web["seconds"]
                if (g["State"] != expected or not lo < w < hi or not lo < n < hi
                        or web["paused"] != paused or native["paused"] != paused or abs(w - n) > 1.25):
                    return None
                if not paused and advancing:
                    if previous is None:
                        previous = n, w, web["frames"]
                        return None
                    if n - previous[0] < .3 or w - previous[1] < .3 or web["frames"] <= previous[2]:
                        return None
                return {
                    "label": label, "web": web, "native": native, "title": snap["title"],
                    "group": g["State"], "gap_seconds": round(abs(w - n), 3),
                    "elapsed_seconds": round(time.monotonic() - start, 3),
                }

            row = until(label, read, timeout=timeout)
            rows.append(row)
            print(row, flush=True)
            return row

        try:
            menu(browser)
            control(browser, "Create a new group", within="#app-sync-play-menu")
            until("Stock Web did not create a group", group)
            native_click(desktop, "SyncPlay")
            native_click(desktop, f"Join {GROUP}")
            until("Desktop did not join", lambda: OBSERVER in (group() or {}).get("Participants", []))
            if args.queue_edits:
                queue_replay(browser, desktop, server, checkpoint, evidence)
                return
            browser.click(".btnPlayOrResume, .btnPlay")
            checkpoint("Web starts desktop", False, .5, 15)
            if args.impair:
                net.stall_media(True)
                mouse(browser)
                browser.click(".osdPositionSlider", fraction=.76)
                until("Deep seek did not wait for the impaired desktop",
                      lambda: group()["State"] == "Waiting")
                time.sleep(3)
                assert group()["State"] == "Waiting", "The target was already buffered"
                net.stall_media(False)
                checkpoint("Both recover from a short media stall", False, 265, 295)
                (evidence / "desktop-after-stall.png").write_bytes(desktop.screenshot())
                browser.snap(evidence / "web-after-stall.png")
            desktop.window.xdo("key", "space")
            pause_window = (265, 310) if args.impair else (.5, 20)
            checkpoint("Desktop pauses both", True, *pause_window)
            mouse(browser)
            browser.click(".osdPositionSlider", fraction=.34)
            row = checkpoint("Web seeks while paused", True, 113, 132)
            time.sleep(.6)
            assert abs(position(browser)["seconds"] - row["web"]["seconds"]) < .3
            if args.impair:
                net.set_socket(False)
                until("Desktop did not notice control socket closure",
                      lambda: not (desktop.snapshot() or {}).get("playback"))
                time.sleep(1.5)
                net.set_socket(True)
                checkpoint("Desktop recovers an interrupted control socket while paused", True, 113, 132)
            desktop.window.xdo("key", "space")
            checkpoint("Desktop resumes both", False, 113, 145)
            desktop.window.xdo("mousemove", "--window", desktop.window.window, 780, 800)
            native_click(desktop, "Seek")
            checkpoint("Desktop seeks while playing", False, 174, 201)
            if args.impair:
                net.stall_media(True)
                mouse(browser)
                browser.click(".osdPositionSlider", fraction=.93)
                until("Deep seek did not hold the group after media stopped", lambda: group()["State"] == "Waiting")
                stuck = time.monotonic()
                recovered = until("Healthy browser did not advance after desktop remained stuck", lambda:
                    group()["State"] == "Playing" and not (desktop.snapshot() or {}).get("playback")
                    and (v := position(browser)) and not v["paused"] and v["seconds"] > 332 and v,
                    timeout=32)
                assert OBSERVER in group()["Participants"]
                rows.append({"label": "Healthy browser released after stuck desktop", "web": recovered,
                             "group": group()["State"], "elapsed_seconds": round(time.monotonic() - stuck, 3)})
                net.stall_media(False)
                native_click(desktop, "Resume local playback")
                checkpoint("Desktop recovers after a persistent stall", False, 328, 354)

            desktop.window.xdo("mousemove", "--window", desktop.window.window, 1242, 26)
            native_click(desktop, "SyncPlay")
            native_click(desktop, "Stop group playback")
            until("Stop did not clear both players", lambda: position(browser) is None
                  and not (desktop.snapshot() or {}).get("playback"))
            desktop.close_sidebar()
            native_click(desktop, "Shows", group="header")
            native_click(desktop, "Night Shift")
            native_click(desktop, "Play")
            checkpoint("Desktop starts Web with the episode queue", False, .5, 15)
            desktop.window.xdo("mousemove", "--window", desktop.window.window, 850, 800)
            native_click(desktop, "Skip to next")
            row = checkpoint("Desktop advances both to the next episode", False, .5, 14)
            assert row["title"].endswith(" - Departure"), row
            if args.mixed:
                plays = [event["Data"]["Data"] for event in browser.sync
                         if event.get("Data", {}).get("Type") == "PlayQueue"]
                current = plays[-1]["Playlist"][plays[-1]["PlayingItemIndex"]]["ItemId"]
                hls = any(row["path"].lower() == f"/videos/{current}/master.m3u8" and row.get("status") == 200
                          for row in browser.network)
                if not pinned:
                    assert hls, "Web did not use HLS for the DTS episode"
                assert any(event.get("path") == f"/videos/{current}/stream" for event in net.events), (
                    "Desktop did not request the original DTS episode")
                web_direct = any(r["path"].lower() == f"/videos/{current}/stream.mkv" and r.get("status") == 206
                                 for r in browser.network)
                assert hls or web_direct
                row["transport"] = {"web": "HLS" if hls else "DirectPlay", "desktop": "DirectPlay"}

            desktop.window.xdo("mousemove", "--window", desktop.window.window, 1242, 26)
            native_click(desktop, "SyncPlay")
            native_click(desktop, "Leave group")
            until("Desktop membership persisted after leave", lambda: OBSERVER not in group()["Participants"])
            native_click(desktop, "SyncPlay")
            native_click(desktop, f"Join {GROUP}")
            checkpoint("Desktop rejoined the active episode", False, .5, 28)
            if args.impair:
                net.set_socket(False)
                until("Desktop did not detach from the old episode", lambda: not (desktop.snapshot() or {}).get("playback"))
                preceding = sum(e.get("Data", {}).get("Type") == "PlayQueue" for e in browser.sync)
                mouse(browser)
                browser.click(".btnNextTrack")
                until("Web did not advance the group while Desktop was disconnected", lambda:
                      browser.js("true") and sum(e.get("Data", {}).get("Type") == "PlayQueue"
                                                 for e in browser.sync) > preceding)
                net.set_socket(True)
                row = checkpoint("Desktop reconnects on the successor episode", False, .5, 15)
                assert row["title"].endswith(" - Return"), row
            menu(browser)
            control(browser, "Leave group")
            desktop.window.xdo("mousemove", "--window", desktop.window.window, 1242, 26)
            native_click(desktop, "SyncPlay")
            native_click(desktop, "Leave group")
            until("Last leave did not remove group", lambda: group() is None)
        finally:
            (evidence / "positions.json").write_text(json.dumps(rows, indent=2) + "\n")
            (evidence / "last-state.json").write_text(json.dumps({
                "group": group(), "web": position(browser), "native": desktop.snapshot(),
            }, indent=2) + "\n")
            (evidence / "network.json").write_text(json.dumps({"rtt_ms": latency, "events": net.events}, indent=2) + "\n")
            (evidence / "wire.json").write_text(json.dumps(browser.sync, indent=2) + "\n")
            (evidence / "desktop.png").write_bytes(desktop.screenshot())


def native_pair(args, work, evidence, server):
    server.sign_in()
    name = "Native watch party"
    samples = []

    def group():
        return next((g for g in server.call("/SyncPlay/List") if g["GroupName"] == name), None)

    with ExitStack() as stack:
        clients = []
        networks = []
        for i, (username, password) in enumerate(((fixture.USER, fixture.PASSWORD), (OBSERVER, OBSERVER_PASSWORD))):
            folder = evidence / f"desktop-{i + 1}"
            folder.mkdir(exist_ok=True)
            net = Network(stack, int(server.origin.rsplit(":", 1)[1]), 0)
            networks.append(net)
            clients.append(Candidate(stack, args.native, folder, (1280, 900), net.origin,
                                     username=username, password=password, profile=work / f"desktop-{i + 1}"))
            desktop_ui(clients[-1], "home")
        leader, peer = clients

        def checkpoint(label, paused):
            def sample():
                states = [(client.snapshot() or {}).get("playback") for client in clients]
                if all(p and p["paused"] == paused and p["position_ms"] > 500 for p in states):
                    if abs(states[0]["position_ms"] - states[1]["position_ms"]) < 800:
                        return states
            positions = until(label, sample)
            samples.append({"label": label, "players": positions})
            return positions

        try:
            native_click(leader, "SyncPlay")
            native_click(leader, "Group name")
            leader.window.xdo("key", "ctrl+a", "type", "--clearmodifiers", "--", name)
            native_click(leader, "Create group")
            until("Native leader did not create group", group)
            native_click(peer, "SyncPlay")
            native_click(peer, f"Join {name}")
            until("Native guest did not join", lambda: len(group()["Participants"]) == 2)
            native_click(leader, "Movies", group="header")
            native_click(leader, SIGNAL)
            native_click(leader, "Play")
            initial = checkpoint("Native leader started both native players", False)
            time.sleep(.5)
            later = checkpoint("Both MPV players advanced", False)
            assert all(b["position_ms"] > a["position_ms"] + 200 for a, b in zip(initial, later))
            peer.window.xdo("key", "space")
            checkpoint("Native guest paused both players", True)
            for client in clients:
                client.window.xdo("mousemove", "--window", client.window.window, 1242, 26)
                native_click(client, "SyncPlay")
                native_click(client, "Leave group")
            until("Native group's last leave did not remove it", lambda: group() is None)
        finally:
            (evidence / "positions.json").write_text(json.dumps(samples, indent=2) + "\n")
            (evidence / "network.json").write_text(json.dumps([net.events for net in networks], indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--native", type=Path, default=ROOT / "target/release/jellyfin-rs")
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--pinned", action="store_true")
    parser.add_argument("--rtt-ms", type=int, default=0)
    parser.add_argument("--impair", action="store_true")
    parser.add_argument("--jitter", action="store_true")
    parser.add_argument("--mixed", action="store_true")
    parser.add_argument("--native-pair", action="store_true")
    focus = parser.add_mutually_exclusive_group()
    focus.add_argument("--subtitle-retry", choices=("baseline", "fixed"))
    focus.add_argument("--subtitle-text", action="store_true")
    focus.add_argument("--queue-edits", action="store_true")
    args = parser.parse_args()
    if args.native_pair and (args.pinned or args.rtt_ms or args.impair or args.jitter or args.mixed):
        parser.error("--native-pair is a focused Rust-hosted loopback check")
    if (args.subtitle_retry or args.subtitle_text or args.queue_edits) and (args.native_pair or args.rtt_ms or args.impair or args.jitter or args.mixed):
        parser.error("focused replays use an isolated loopback pairing")
    if args.subtitle_retry and args.pinned:
        parser.error("--subtitle-retry uses the Rust server's unsupported bitmap combination")
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    os.environ["JELLYFIN_SYNCPLAY_TRACE"] = "1"
    with cleanup_on_signal(), ExitStack() as stack:
        work = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=WORK, prefix="syncplay-native-")))
        # Use the same private sink as the desktop audio QA, with a short disk-backed socket path.
        audio_scratch = ROOT / "target/tmp"
        audio_scratch.mkdir(parents=True, exist_ok=True)
        audio_session(stack, evidence, scratch_parent=audio_scratch)
        create_sink("syncplay-qa")
        media = work / "media"
        prepare(media)
        if args.subtitle_retry or args.subtitle_text:
            video = (next((media / "Movies").rglob("Signal*.mp4")) if args.subtitle_retry == "fixed"
                     else next((media / "Shows").rglob("*S01E01.mp4")))
            embedded = work / "embedded.srt"
            embedded.write_text(f"1\n00:00:00,500 --> 00:01:20,000\n{EMBEDDED_CUE}\n")
            extended = video.with_suffix(".mkv")
            sources = ["-stream_loop", "-1", "-i", str(video), "-i", str(embedded)]
            maps = ["-map", "0:v:0", "-map", "1:s:0"]
            bitmap = []
            if args.subtitle_retry == "fixed":
                pgs = work / "bitmap.sup"
                write_pgs(pgs, ((1, 10, "gold"),))
                sources += ["-i", str(pgs)]
                maps += ["-map", "2:s:0"]
                bitmap = ["-c:v", "libx265", "-preset", "ultrafast", "-threads:v", "2",
                          "-x265-params", "pools=2:frame-threads=2:log-level=error",
                          "-color_range", "tv", "-colorspace", "bt709", "-color_trc", "bt709",
                          "-color_primaries", "bt709", "-metadata:s:s:1", f"title={BITMAP_TITLE}"]
            fixture.render(*sources, *maps, "-t", "90", "-c", "copy", *bitmap,
                           "-metadata:s:s:0", f"title={EMBEDDED_CUE}", "-disposition:s:0", "default",
                           str(extended))
            video.unlink()
            video.with_suffix(".eng.srt").write_text(
                f"1\n00:00:01,000 --> 00:00:13,000\n{SUBTITLE_CUE}\n\n"
                f"2\n00:00:29,000 --> 00:01:20,000\n{LATE_CUE}\n")
            if args.subtitle_text:
                video.with_suffix(".fre.srt").write_text("1\n00:00:01,000 --> 00:01:20,000\nFRENCH QA CONTROL\n")
        if args.impair:
            signal = next((media / "Movies").rglob("Signal*.mp4"))
            replacement = signal.with_suffix(".heavy.mp4")
            fixture.render("-f", "lavfi", "-i", "testsrc2=s=320x180:r=24",
                           "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
                           "-t", "360", "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2",
                           "-b:v", "2M", "-maxrate", "2M", "-bufsize", "1M", "-x264-params", "nal-hrd=cbr",
                           "-g", "48", "-c:a", "aac", "-movflags", "+faststart", str(replacement))
            replacement.replace(signal)
        if args.mixed:
            departure = next((media / "Shows").rglob("*S01E02.mp4"))
            fixture.render("-i", str(departure), "-f", "lavfi", "-i", "sine=frequency=880:sample_rate=48000",
                           "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "dca", "-strict", "-2", "-shortest",
                           str(departure.with_suffix(".mkv")))
            departure.unlink()
        if args.pinned:
            with upstream(work, media) as (server, _):
                if args.subtitle_text:
                    subtitle_party(args, work, evidence, server)
                else:
                    replay(args, work, evidence, server, pinned=True)
        else:
            web = None if args.native_pair else stage_web(work)
            data = work / "db"
            create_accounts(args.binary, data, admin=True)
            with rust_server(args.binary, listen_port(), data, media / "Movies", web, evidence,
                             shows=media / "Shows") as server:
                if args.native_pair:
                    native_pair(args, work, evidence, server)
                elif args.subtitle_retry or args.subtitle_text:
                    subtitle_party(args, work, evidence, server)
                else:
                    replay(args, work, evidence, server, pinned=False)


if __name__ == "__main__":
    main()
