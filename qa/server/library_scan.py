# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Exercise the manual library scan with unmodified Web and on-disk changes."""

import argparse
import json
import os
from pathlib import Path
import shutil
import signal
import tempfile
import uuid
from urllib.parse import urlsplit

from episodes import SERIES, detail, items, report_stop, tree
from index_cache import ScanProbe
from long_remux import frame, seek
from remux import read
from smoke import (
    Browser, OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal,
    create_accounts, expect_status, fixture, listen_port, queue_media_refresh, render_assets,
    resume_position, rust_server, signal_item, until, upstream, web_login,
)

ADDITION = "Aftermath"
ADDED_MOVIE = "Foxtrot"
ADDED_EPISODE_STEM = "Night Shift - S01E04 - Aftermath"


class ScanTrace(Browser):
    def __init__(self, *args):
        super().__init__(*args)
        self.scan_requests = []
        self.socket_events = []

    def observe(self, message):
        super().observe(message)
        event = message.get("method")
        if event == "Network.requestWillBeSent":
            request = message["params"]["request"]
            path = urlsplit(request["url"]).path
            if path.lower().startswith("/scheduledtasks/running/"):
                self.scan_requests.append({"method": request["method"], "path": path})
        elif event == "Network.webSocketFrameReceived":
            payload = message["params"]["response"]["payloadData"]
            try:
                event_type = json.loads(payload).get("MessageType")
            except (json.JSONDecodeError, AttributeError):
                return
            if event_type:
                self.socket_events.append(event_type)


def open_season(browser, ids, expected):
    browser.click("a", text="Shows")
    browser.click(f"a[href*='{ids['series']}']", text=SERIES)
    browser.click(f"a[href*='{ids['season']}']", text="Season 1")
    until("Stock Web did not show the expected season", lambda: browser.js(
        "[...document.querySelectorAll('.listItem[data-type=Episode]')]"
        ".filter(row => row.checkVisibility()).map(row => row.dataset.id)") == expected)


def stop(browser):
    count = sum(row["path"] == "/Sessions/Playing/Stopped" and row.get("status") == 204
                for row in browser.network)
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=21, y=26)
    browser.click('button[aria-label="Back"]')
    until("Stock Web did not stop", lambda: browser.js("true") and sum(
        row["path"] == "/Sessions/Playing/Stopped" and row.get("status") == 204
        for row in browser.network) > count)
    return [row for row in browser.network
            if row["path"] == "/Sessions/Playing/Stopped" and "position_ticks" in row][-1]


def scan_admin(executable, work, evidence, admin, change):
    evidence.mkdir()
    with chromium(executable, work, evidence, admin.origin, browser_type=ScanTrace) as browser:
        web_login(browser, admin)
        until("Admin did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
        browser.invoke("Page.navigate", url=admin.origin + "/web/#/dashboard/libraries")
        button = """[...document.querySelectorAll('button')].find(e =>
            e.checkVisibility() && e.textContent.trim().includes('Scan All Libraries'))"""
        until("Stock Web did not display Scan All Libraries", lambda: browser.js(f"Boolean({button})"))
        browser.snap(evidence / "scan-all-libraries.png")
        change()
        browser.select(button)
        until("The scan action did not return 204", lambda: browser.js("true") and any(
            row["path"].lower().startswith("/scheduledtasks/running/") and row.get("status") == 204
            for row in browser.network))
        request, = browser.scan_requests
        assert request["method"] == "POST"
        task_id = request["path"].rsplit("/", 1)[-1]
        task, = [task for task in admin.call("/ScheduledTasks") if task["Id"] == task_id]
        return request | {"status": 204, "task_properties": task}


def change_episode(media, staged):
    season = media / "Shows/Night Shift/Season 01"
    for path in season.glob("Night Shift S01E03*"):
        path.unlink()
    new_episode = season / ADDED_EPISODE_STEM
    new_episode.with_suffix(".nfo").write_text(
        f"<episodedetails><title>{ADDITION}</title><showtitle>{SERIES}</showtitle>"
        "<season>1</season><episode>4</episode><lockdata>true</lockdata></episodedetails>\n")
    shutil.copyfile(staged, new_episode.with_suffix(".stage"))
    new_episode.with_suffix(".stage").replace(new_episode.with_suffix(".mp4"))


def queue_scan(server):
    return server.call("/Library/Refresh", method="POST")


def next_up(server, ids):
    return [row["Name"] for row in items(server, f"/Shows/NextUp?SeriesId={ids['series']}&EnableResumable=false")]


def browser_case(executable, work, evidence, media, staged, admin, viewer, *, reference=False):
    evidence.mkdir()
    ids = tree(viewer)
    signal_id = signal_item(viewer)["Id"]
    report_stop(viewer, ids["Arrival"], 17 * 10_000_000)
    report_stop(viewer, ids["Departure"], 17 * 10_000_000)
    assert next_up(viewer, ids) == ["Return"]
    expect_status(401, queue_scan, fixture.Server(urlsplit(admin.origin).port))
    expect_status(403, queue_scan, viewer)
    view_evidence = evidence / "viewer"
    view_evidence.mkdir()
    with chromium(executable, work / "viewer", view_evidence, viewer.origin, browser_type=ScanTrace) as browser:
        web_login(browser, viewer, OBSERVER, OBSERVER_PASSWORD)
        browser.open_movie(signal_id, SIGNAL)
        browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        frame(browser, 0)
        seek(browser, .37)
        frame(browser, 133)
        saved = stop(browser)["position_ticks"]
        assert resume_position(viewer, signal_id) == saved
        open_season(browser, ids, [ids[name] for name in ("Arrival", "Departure", "Return")])
        browser.snap(view_evidence / "before.png")
        def stage_changes():
            change_episode(media, staged)
            shutil.copyfile(staged, media / "Movies" / f"{ADDED_MOVIE}.stage")
            (media / "Movies" / f"{ADDED_MOVIE}.stage").replace(media / "Movies" / f"{ADDED_MOVIE}.mp4")

        trigger = scan_admin(executable, work / "admin", evidence / "admin", admin, stage_changes)

        def updated():
            rows = items(viewer, f"/Shows/{ids['series']}/Episodes?SeasonId={ids['season']}")
            survivors = {ids["Arrival"], ids["Departure"]}
            return rows if len(rows) == 3 and ids["Return"] not in {row["Id"] for row in rows} and (
                survivors <= {row["Id"] for row in rows}) else None

        (evidence / "trigger.json").write_text(json.dumps(trigger, indent=2) + "\n")
        try:
            episodes = until("The viewer never saw the updated episode list", updated, 60)
        finally:
            (evidence / "after-scan-episodes.json").write_text(json.dumps(items(
                viewer, "/Items?Recursive=true&IncludeItemTypes=Episode&Fields=Path"), indent=2) + "\n")
        existing = {ids["Arrival"], ids["Departure"]}
        addition, = [row for row in episodes if row["Id"] not in existing]
        added = addition["Id"]
        if not reference:
            assert [row["IndexNumber"] for row in episodes] == [1, 2, 4]
            assert addition["Name"] == ADDITION
        assert detail(viewer, added)["SeasonId"] == ids["season"]
        assert detail(viewer, added)["SeriesId"] == ids["series"]
        expect_status(404, detail, viewer, ids["Return"])
        suggested = next_up(viewer, ids)
        if not reference or addition.get("IndexNumber") == 4:
            assert suggested == [addition["Name"]]
        assert signal_item(viewer)["Id"] == signal_id and resume_position(viewer, signal_id) == saved
        until("Scheduled scan did not return to idle", lambda: task(admin)["State"] == "Idle")
        before_reload = browser.js(
            "[...document.querySelectorAll('.listItem[data-type=Episode]')]"
            ".filter(row => row.checkVisibility()).map(row => row.dataset.id)")
        messages = browser.socket_events.copy()
        expected_ids = [row["Id"] for row in episodes]
        browser.invoke("Page.reload", ignoreCache=True)
        until("Reloaded season did not show the addition", lambda: browser.js(
            "[...document.querySelectorAll('.listItem[data-type=Episode]')]"
            ".filter(row => row.checkVisibility()).map(row => row.dataset.id)") == expected_ids, 25)
        browser.snap(view_evidence / "after.png")

    movie, = items(viewer, f"/Items?Recursive=true&IncludeItemTypes=Movie&SearchTerm={ADDED_MOVIE}")
    movie_evidence = evidence / "movie"
    movie_evidence.mkdir()
    with chromium(executable, work / "movie", movie_evidence, viewer.origin) as browser:
        web_login(browser, viewer, OBSERVER, OBSERVER_PASSWORD)
        if suggested == [addition["Name"]]:
            next_card = f"""[...document.querySelectorAll('[data-id="{added}"]')].find(card =>
                card.checkVisibility() && card.closest('.verticalSection, .section0, .section1, .section2, .section3')
                ?.querySelector('h2')?.textContent.trim() === 'Next Up')"""
            until("Stock Web did not show the addition in Next Up", lambda: browser.js(
                f"(() => {{ const card = {next_card}; if (!card) return false; "
                "card.scrollIntoView({block:'center'}); return true; })()"))
            browser.snap(movie_evidence / "next-up.png")
        browser.open_movie(movie["Id"], ADDED_MOVIE)
        browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        pictured = frame(browser, 0)
        assert browser.js("document.querySelector('video')?.videoWidth") == 256
        browser.snap(movie_evidence / "addition-playing.png")
        method = stop(browser)["method"]
        assert method == "DirectPlay"
        assert any(row["path"].lower().startswith(f"/videos/{movie['Id']}/") and row.get("status") == 206
                   for row in browser.network)
    episode_evidence = evidence / "episode"
    episode_evidence.mkdir()
    with chromium(executable, work / "episode", episode_evidence, viewer.origin) as browser:
        web_login(browser, viewer, OBSERVER, OBSERVER_PASSWORD)
        open_season(browser, ids, expected_ids)
        browser.click(f".listItem[data-id='{added}'] .listItemImageButton")
        episode_picture = frame(browser, 0)
        assert browser.js("document.querySelector('video')?.videoWidth") == 256
        browser.snap(episode_evidence / "episode-playing.png")
        assert stop(browser)["method"] == "DirectPlay"
        assert any(row["path"].lower().startswith(f"/videos/{added}/") and row.get("status") == 206
                   for row in browser.network)
    return {"trigger": trigger, "signal": signal_id, "signal_saved_ticks": saved, "before": ids,
            "after": expected_ids, "next_up": suggested, "live_visible_ids": before_reload,
            "added_name": addition["Name"], "added_index": addition.get("IndexNumber"),
            "viewer_socket_events": sorted(set(messages)), "added_movie": movie["Id"],
            "movie_picture": pictured, "episode_picture": episode_picture, "method": method}


def task(server):
    scan, = [task for task in server.call("/ScheduledTasks") if task["Key"] == "RefreshLibrary"]
    return scan


def scan_and_wait(admin):
    queue_scan(admin)
    until("The library scan did not finish", lambda: task(admin)["State"] == "Idle")


def http_case(binary, work, evidence):
    media = work / "media"
    path = render_assets(media, False)
    movies, shows = media / "Movies", media / "Shows"
    staged = work / "staged.mp4"
    source = shows / "Night Shift/Season 01/Night Shift S01E03.mp4"
    shutil.copy2(source, staged)
    probe = ScanProbe(work, probe_flag="-show_streams")
    port, data = listen_port(), work / "db"
    create_accounts(binary, data, admin=True)
    log = evidence / "rust-server.log"

    with rust_server(binary, port, data, movies, None, evidence, shows=shows, env=probe.env) as admin:
        admin.sign_in()
        viewer = fixture.Server(port)
        viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
        login = fixture.Server(port)
        ids = tree(viewer)
        movie = signal_item(viewer)["Id"]
        start_uri = f"/ScheduledTasks/Running/{task(admin)['Id']}"
        for route in ("/Library/Refresh", start_uri):
            expect_status(401, login.call, route, method="POST")
            expect_status(403, viewer.call, route, method="POST")
        expect_status(403, viewer.call, "/ScheduledTasks")
        expect_status(403, viewer.call, "/Library/VirtualFolders")
        expect_status(404, admin.call, "/ScheduledTasks/Running/" + "0" * 32, method="POST")
        report_stop(viewer, movie, 1_250_000_000)
        for title in ("Arrival", "Departure"):
            report_stop(viewer, ids[title], 17 * 10_000_000)
        assert next_up(viewer, ids) == ["Return"]
        assert resume_position(admin, movie) == 0
        before = probe.scans()
        assert len(before) == 4
        scan_and_wait(admin)
        assert probe.scans() == before, "unchanged scan ran FFprobe"

        change_episode(media, staged)
        shutil.copy2(staged, movies / "Foxtrot.mp4")
        probe.hold.write_text(f"{ADDED_EPISODE_STEM}.mp4")
        admin.call(start_uri, method="POST")
        pid = until("No completed probe to hold", probe.stopped_worker)
        try:
            assert task(admin)["State"] == "Running" and tree(viewer) == ids
            assert next_up(viewer, ids) == ["Return"]
            expect_status(503, queue_media_refresh, admin, movie)
            backup = work / "shows-offline"
            shows.rename(backup)
            shows.mkdir()  # Simulate a mountpoint falling back to an empty directory.
            admin.call(start_uri, method="POST")
            admin.call(start_uri, method="POST")
            assert tree(viewer) == ids
        finally:
            os.kill(pid, signal.SIGCONT)
        until("Pending pass did not finish", lambda: task(admin)["State"] == "Idle")
        assert log.read_text().count("Library scan complete:") == 2, "scheduled Start ran a follow-up"
        assert "Library scan kept Shows" in log.read_text() and "was replaced" in log.read_text()
        assert tree(viewer) == ids and next_up(viewer, ids) == ["Return"]
        foxtrot, = items(viewer, "/Items?Recursive=true&IncludeItemTypes=Movie&SearchTerm=Foxtrot")
        assert sorted(row["file"] for row in probe.scans()[4:]) == ["Foxtrot.mp4", f"{ADDED_EPISODE_STEM}.mp4"]

        shows.rmdir()
        backup.rename(shows)
        offline_movies = work / "movies-offline"
        movies.rename(offline_movies)
        scan_and_wait(admin)
        assert signal_item(viewer)["Id"] == movie and detail(viewer, foxtrot["Id"])["Id"] == foxtrot["Id"]
        expect_status(409, viewer.call, f"/Items/{movie}/PlaybackInfo")
        episodes = items(viewer, f"/Shows/{ids['series']}/Episodes?SeasonId={ids['season']}")
        assert [row["Name"] for row in episodes] == ["Arrival", "Departure", ADDITION]
        assert [row["IndexNumber"] for row in episodes] == [1, 2, 4]
        added = episodes[-1]["Id"]
        assert next_up(viewer, ids) == [ADDITION]
        for route in (f"/Items/{ids['Return']}", f"/Items/{ids['Return']}/PlaybackInfo",
                      f"/Videos/{ids['Return']}/stream.mp4?Static=true"):
            expect_status(404, viewer.call, route)
        assert not items(viewer, f"/Items?Ids={ids['Return']}")
        assert resume_position(viewer, movie) == 1_250_000_000

        offline_movies.rename(movies)
        # A whole-library scan also waits for a running item refresh, then reuses the result.
        fixture.render("-f", "lavfi", "-i", "testsrc2=s=256x144:r=12",
                       "-t", "362", "-c:v", "libx264", "-threads", "2", "-preset", "ultrafast",
                       "-pix_fmt", "yuv420p", str(work / "signal-new.mp4"))
        (work / "signal-new.mp4").replace(path)
        probe.ready.unlink()
        probe.hold.touch()
        queue_media_refresh(admin, movie)
        pid = until("Item refresh did not start", probe.stopped_worker)
        try:
            queue_scan(admin)
            assert task(admin)["State"] == "Running"
            assert detail(viewer, movie)["RunTimeTicks"] < 3_610_000_000
            assert probe.scans()[-1]["file"] == path.name and probe.scans()[-1]["mode"] == "hold"
            count = len(probe.scans())
        finally:
            os.kill(pid, signal.SIGCONT)
        until("Scan waiting on media refresh did not finish", lambda: task(admin)["State"] == "Idle")
        assert len(probe.scans()) == count, "whole scan repeated the item refresh probe"
        assert detail(viewer, movie)["RunTimeTicks"] == 3_620_000_000
        assert resume_position(viewer, movie) == 1_250_000_000
        new_path = shows / "Night Shift/Season 01" / f"{ADDED_EPISODE_STEM}.mp4"
        uri = f"{viewer.origin}/Videos/{added}/stream.mp4?Static=true"
        assert read(uri, Authorization=viewer.auth, Range="bytes=0-63") == new_path.read_bytes()[:64]
        assert signal_item(viewer)["Id"] == movie

        for file in movies.rglob("*.mp4"):
            file.unlink()
        scan_and_wait(admin)
        assert not items(viewer, "/Items?Recursive=true&IncludeItemTypes=Movie")
        expect_status(404, detail, viewer, movie)
        assert ids["library"] in [view["Id"] for view in items(viewer, "/UserViews")]
        assert detail(viewer, added)["SeasonId"] == ids["season"]
        scans = probe.scans()
        assert sorted(row["file"] for row in scans[4:6]) == ["Foxtrot.mp4", f"{ADDED_EPISODE_STEM}.mp4"]
        assert [row["file"] for row in scans[6:]] == [f"{ADDED_EPISODE_STEM}.mp4", path.name]
        task_id = task(admin)["Id"]
        completed = log.read_text().count("Library scan complete:")
        probe.ready.unlink()
        probe.hold.touch()
        shutil.copy2(staged, movies / "On Shutdown.mp4")
        queue_scan(admin)
        stopped = until("Shutdown case did not hold a probe", probe.stopped_worker)

    try:
        until("Server shutdown left a library probe running", lambda: not Path(f"/proc/{stopped}").exists())
    finally:
        if probe.stopped_worker() == stopped:
            os.kill(stopped, signal.SIGKILL)
    assert log.read_text().count("Library scan complete:") == completed
    return {"startup_probes": before, "all_probes": scans, "unchanged_scan_probes": 0,
            "duplicate_scheduled_starts_ignored": True, "empty_mountpoint_preserved": True, "missing_movies_preserved": True,
            "empty_accessible_movies_published": True, "next_up": ADDITION, "episode_id": added,
            "cancelled_scan_probe_reaped": True,
            "saved_ticks": 1_250_000_000, "movie_id": movie, "scan_task": task_id}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser")
    parser.add_argument("--upstream-only", action="store_true")
    args = parser.parse_args()
    if args.upstream_only and not args.browser:
        parser.error("--upstream-only requires --browser")
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="library-scan-results-", dir=WORK))
    print(evidence, flush=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="library-scan-", dir=WORK) as scratch:
        work = Path(scratch)
        binary = ROOT / "target/debug/jellyfin-server"
        if not args.upstream_only:
            http_work, http_evidence = work / "http", evidence / "http"
            http_work.mkdir()
            http_evidence.mkdir()
            result = http_case(binary, http_work, http_evidence)
            (evidence / "http.json").write_text(json.dumps(result, indent=2) + "\n")
            print("Rust HTTP manual scans, retained roots, overlap and counted probes passed", flush=True)
        if not args.browser:
            return
        media = work / "media"
        render_assets(media, False)
        staged = work / "addition.mp4"
        fixture.render("-f", "lavfi", "-i", "testsrc2=s=256x144:r=12",
                       "-f", "lavfi", "-i", "sine=frequency=550:sample_rate=48000",
                       "-t", "18", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac",
                       "-movflags", "+faststart", str(staged))
        rust_media = work / "rust-media"
        if not args.upstream_only:
            shutil.copytree(media, rust_media)
        container = f"jellyfin-rs-server-qa-{uuid.uuid4().hex[:10]}"
        with upstream(work, media, container=container) as (admin, web):
            admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
            viewer = fixture.Server(urlsplit(admin.origin).port)
            viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
            try:
                result = browser_case(args.browser, work / "upstream", evidence / "upstream",
                                      media, staged, admin, viewer, reference=True)
            finally:
                with (evidence / "upstream-server.log").open("w") as log:
                    fixture.execute("docker", "logs", container, stdout=log)
            (evidence / "upstream.json").write_text(json.dumps(result, indent=2) + "\n")
            print("Stock Web → pinned upstream scanned and played the addition", flush=True)
            if not args.upstream_only:
                port, data = listen_port(), work / "rust-db"
                create_accounts(binary, data, admin=True)
                with rust_server(binary, port, data, rust_media / "Movies", web, evidence,
                                 shows=rust_media / "Shows") as rust:
                    rust.sign_in()
                    viewer = fixture.Server(port)
                    viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
                    result = browser_case(args.browser, work / "rust", evidence / "rust",
                                          rust_media, staged, rust, viewer)
                (evidence / "rust.json").write_text(json.dumps(result, indent=2) + "\n")
                print("Stock Web → Rust scanned and played the addition", flush=True)


if __name__ == "__main__":
    main()
