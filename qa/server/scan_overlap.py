# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Measure overlapping whole-library scan requests and partial publication."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile
import uuid
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import Request, urlopen

from episodes import detail, items
from index_cache import ScanProbe
from library_scan import queue_scan, task
from remux import read
from scan_outcomes import ROW, assert_status, click_run, dashboard, outcome, permissions
from scan_stop import (
    PinnedProbe, StopTrace, cancelled, check_reaped, click_stop, release_local, stage_copy, titles,
    visible_status, waiting_case,
)
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status,
    fixture, listen_port, rust_server, until, upstream,
)


def executions(log):
    return sum("Validating media library" in line for line in log.splitlines())


def expect_scan_response(server, route, method="POST", *, status=204):
    try:
        request = Request(server.origin + route, method=method, headers={"Authorization": server.auth})
        with urlopen(request, timeout=10) as response:
            actual = response.status
    except HTTPError as error:
        actual = error.code
    assert actual == status, (method, route, actual, status)


def inspect_movie(viewer, title):
    matching = [row for row in items(viewer, "/Items?Recursive=true&IncludeItemTypes=Movie")
                if row["Name"] == title]
    if not matching:
        return {"listed": False}
    item, = matching
    info = detail(viewer, item["Id"])
    source = (viewer.call(f"/Items/{item['Id']}/PlaybackInfo").get("MediaSources") or [{}])[0]
    return {"listed": True, "id": item["Id"], "runtime": info.get("RunTimeTicks"),
            "video": [track.get("Codec") for track in source.get("MediaStreams", [])
                      if track.get("Type") == "Video"]}


def verify_movie(viewer, movies, name):
    item = inspect_movie(viewer, name)
    assert item["listed"] and item["runtime"] == 18 * 10_000_000 and item["video"] == ["h264"], item
    uri = f"{viewer.origin}/Videos/{item['id']}/stream.mp4?Static=true"
    with (movies / f"{name}.mp4").open("rb") as source:
        assert read(uri, Authorization=viewer.auth, Range="bytes=0-63") == source.read(64)
    return item


def pinned_case(args, work, media, evidence, admin, viewer, container):
    evidence.mkdir()
    probe = PinnedProbe(container, work)
    def log():
        return fixture.execute("docker", "logs", container, capture_output=True).stdout
    task_id = task(admin)["Id"]
    route = f"/ScheduledTasks/Running/{task_id}"
    permissions(admin, task_id, viewer)
    for entry in admin.call("/ScheduledTasks"):
        if entry["Id"] != task_id and entry.get("Triggers"):
            admin.call(f"/ScheduledTasks/{entry['Id']}/Triggers", [])
    until("Pinned tasks did not settle", lambda:
          all(entry["State"] == "Idle" for entry in admin.call("/ScheduledTasks")), 30)
    movies = media / "Movies"
    result = {}
    with chromium(args.browser, work / "browser", evidence, admin.origin, browser_type=StopTrace) as browser:
        dashboard(browser, admin)
        initial = task(admin)["LastExecutionResult"]
        before_count = executions(log())
        stage_copy(movies, "Alpha Ready.mp4")
        stage_copy(movies, "Beta Gate.mp4")
        probe.arm("Beta Gate.mp4")
        click_run(browser)
        pid = until("Pinned scheduled start did not reach the probe gate", probe.held)
        try:
            # Ordinary GET item/PlaybackInfo evidence distinguishes fully indexed media from a listing.
            early = until("Earlier movie did not finish its metadata probe", lambda:
                          item if (item := inspect_movie(viewer, "Alpha Ready"))["listed"]
                          and item.get("runtime") and item.get("video") else None, 20)
            gate = inspect_movie(viewer, "Beta Gate")
            assert verify_movie(viewer, movies, "Alpha Ready") == early
            expect_scan_response(admin, route)
            expect_scan_response(admin, route)
            assert task(admin)["State"] == "Running"
            assert task(admin)["LastExecutionResult"] == initial
            assert executions(log()) - before_count == 1
            click_stop(browser)
            visible_status(browser, "Stopping")
            assert task(admin)["State"] == "Cancelling"
            expect_scan_response(admin, route)
            expect_scan_response(admin, route, "DELETE", status=500)
            assert task(admin)["LastExecutionResult"] == initial
            browser.snap(evidence / "scheduled-stopping.png")
        finally:
            probe.release(pid)
        stopped = until("Pinned scheduled scan did not stop", lambda: outcome(admin, initial))
        assert_status(stopped, "Cancelled")
        visible_status(browser, "(Cancelled)")
        after_stop = [verify_movie(viewer, movies, "Alpha Ready"), inspect_movie(viewer, "Beta Gate")]
        assert after_stop[0] == early
        result["scheduled_only"] = {"executions": executions(log()) - before_count,
                                    "last_before": initial, "result": stopped, "before_stop": [early, gate],
                                    "after_stop": after_stop,
                                    "stop_while_cancelling": 500}
        assert result["scheduled_only"]["executions"] == 1
        (evidence / "scheduled.json").write_text(json.dumps(result["scheduled_only"], indent=2) + "\n")

        before_count = executions(log())
        stage_copy(movies, "First Mixed Gate.mp4")
        probe.arm("First Mixed Gate.mp4")
        click_run(browser)
        first = until("Pinned mixed scan did not reach its held probe", probe.held)
        try:
            expect_scan_response(admin, route)
            stage_copy(movies, "Second Mixed Gate.mp4")
            probe.arm("Second Mixed Gate.mp4")
            expect_scan_response(admin, "/Library/Refresh")
            first_cancelling = task(admin)
            assert first_cancelling["State"] == "Cancelling"
            expect_scan_response(admin, "/Library/Refresh")
            expect_scan_response(admin, route)
            expect_scan_response(admin, "/Library/Refresh")
            assert task(admin)["LastExecutionResult"] == stopped
            assert executions(log()) - before_count == 1
            expect_scan_response(admin, route, "DELETE", status=500)
            browser.snap(evidence / "mixed-http.png")
        finally:
            probe.release(first)
        second = until("Pinned replacement did not reach its held probe", probe.held, 30)
        try:
            replacement = task(admin)
            assert replacement["State"] == "Running"
            assert_status(replacement["LastExecutionResult"], "Cancelled")
            assert not probe.alive(first)
            assert executions(log()) - before_count == 2
        finally:
            probe.release(second)
        completed = until("Pinned replacement did not finish", lambda: outcome(admin, replacement["LastExecutionResult"]), 35)
        assert_status(completed, "Completed")
        until("Pinned replacement probe did not exit", lambda: not probe.alive(second))
        assert executions(log()) - before_count == 2
        result["mixed"] = {"executions": 2, "cancelling": first_cancelling,
                           "replacement": replacement, "result": completed, "titles": titles(viewer)}

        before_count = executions(log())
        stage_copy(movies, "Stop Then Refresh Gate.mp4")
        probe.arm("Stop Then Refresh Gate.mp4")
        click_run(browser)
        first = until("Pinned Stop-then-Refresh did not reach its held probe", probe.held)
        try:
            click_stop(browser)
            assert task(admin)["State"] == "Cancelling"
            stage_copy(movies, "Stop Then Refresh Replacement.mp4")
            probe.arm("Stop Then Refresh Replacement.mp4")
            expect_scan_response(admin, "/Library/Refresh")
            expect_scan_response(admin, "/Library/Refresh")
            expect_scan_response(admin, route)
            assert task(admin)["LastExecutionResult"] == completed
            expect_scan_response(admin, route, "DELETE", status=500)
            assert executions(log()) - before_count == 1
        finally:
            probe.release(first)
        second = until("Pinned refresh requested after Stop did not run", probe.held, 30)
        try:
            replacement = task(admin)
            assert replacement["State"] == "Running"
            assert_status(replacement["LastExecutionResult"], "Cancelled")
            assert not probe.alive(first)
        finally:
            probe.release(second)
        completed = until("Pinned Stop-then-Refresh replacement did not finish", lambda:
                          outcome(admin, replacement["LastExecutionResult"]), 35)
        assert_status(completed, "Completed")
        assert executions(log()) - before_count == 2
        result["stop_then_refresh"] = {"executions": 2, "replacement": replacement, "result": completed}
        result["dashboard_states"] = [row["State"] for row in browser.events]
    (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


def dashboard_cases(args, work, evidence, admin, viewer, movies, probe):
    log = evidence / "rust-server.log"
    route = f"/ScheduledTasks/Running/{task(admin)['Id']}"
    permissions(admin, task(admin)["Id"], viewer)
    expect_status(401, fixture.Server(urlsplit(admin.origin).port).call, route, method="DELETE")
    expect_status(403, viewer.call, route, method="DELETE")
    queue_scan(admin)
    initial = until("Rust did not finish the initial scan", lambda: outcome(admin))
    assert_status(initial, "Completed")

    with chromium(args.browser, work / "browser", evidence, admin.origin, browser_type=StopTrace) as browser:
        dashboard(browser, admin)
        before_count = executions(log.read_text())
        stage_copy(movies, "Alpha Ready.mp4")
        stage_copy(movies, "Beta Gate.mp4")
        probe.hold.write_text("Beta Gate.mp4")
        click_run(browser)
        pid = until("Rust scheduled start did not reach the probe gate", probe.stopped_worker)
        try:
            early = verify_movie(viewer, movies, "Alpha Ready")
            gate = inspect_movie(viewer, "Beta Gate")
            assert gate == {"listed": False}
            expect_scan_response(admin, route)
            expect_scan_response(admin, route)
            assert task(admin)["LastExecutionResult"] == initial
            assert executions(log.read_text()) - before_count == 1
            click_stop(browser)
            stopped = cancelled(admin, initial)
            check_reaped(pid)
            visible_status(browser, "(Cancelled)")
            browser.snap(evidence / "scheduled-cancelled.png")
        finally:
            release_local(probe, pid)
        assert executions(log.read_text()) - before_count == 1
        after_stop = [verify_movie(viewer, movies, "Alpha Ready"), inspect_movie(viewer, "Beta Gate")]
        assert after_stop == [early, gate]
        scheduled = {"executions": 1, "last_before": initial, "result": stopped,
                     "before_stop": [early, gate], "after_stop": after_stop, "probe_reaped": True}

        before_count = executions(log.read_text())
        stage_copy(movies, "First Mixed Gate.mp4")
        probe.hold.write_text("First Mixed Gate.mp4")
        click_run(browser)
        first = until("Rust mixed scan did not reach its held probe", probe.stopped_worker)
        try:
            expect_scan_response(admin, route)
            assert task(admin)["LastExecutionResult"] == stopped
            stage_copy(movies, "Second Mixed Gate.mp4")
            probe.hold.write_text("Second Mixed Gate.mp4")
            expect_scan_response(admin, "/Library/Refresh")
            second = until("Rust replacement did not reach its held probe", lambda:
                           pid if (pid := probe.stopped_worker()) and pid != first else None)
        except BaseException:
            release_local(probe, first)
            raise
        try:
            check_reaped(first)
            replacement = task(admin)
            assert replacement["State"] == "Running"
            assert_status(replacement["LastExecutionResult"], "Cancelled")
            expect_scan_response(admin, route)
            assert executions(log.read_text()) - before_count == 2
        finally:
            release_local(probe, second)
        completed = until("Rust replacement did not finish", lambda: outcome(admin, replacement["LastExecutionResult"]))
        assert_status(completed, "Completed")
        check_reaped(second)
        assert executions(log.read_text()) - before_count == 2
        for name in ("Beta Gate", "First Mixed Gate", "Second Mixed Gate"):
            verify_movie(viewer, movies, name)
        until("Stock Web did not receive the replacement result", lambda: browser.js("true") and any(
            row["State"] == "Idle" and row.get("LastExecutionResult") == completed for row in browser.events))
        label = until("Stock Web did not show the completed replacement", lambda:
                      text if "Last ran" in (text := browser.js(f"({ROW})?.innerText") or "")
                      and "(Cancelled)" not in text else None)
        browser.snap(evidence / "replacement-completed.png")
        return {"scheduled_only": scheduled, "mixed": {"executions": 2, "replacement": replacement,
                "result": completed, "titles": titles(viewer), "probes_reaped": True, "dashboard_row": label},
                "dashboard_states": [row["State"] for row in browser.events]}


def publication_cases(work, admin, viewer, movies, probe):
    initial = task(admin)["LastExecutionResult"]
    stage_copy(movies, "Stale Gate.mp4")
    probe.hold.write_text("Stale Gate.mp4")
    queue_scan(admin)
    pid = until("Rust did not hold the old file metadata", probe.stopped_worker)
    try:
        incomplete = work / "incomplete"
        incomplete.write_bytes(b"incomplete MP4\n")
        incomplete.replace(movies / "Stale Gate.mp4")
    finally:
        release_local(probe, pid)
    stale = until("Rust stale metadata pass did not finish", lambda: outcome(admin, initial))
    assert_status(stale, "Completed")
    assert inspect_movie(viewer, "Stale Gate") == {"listed": False}
    stage_copy(movies, "Stale Gate.mp4")
    queue_scan(admin)
    retry = until("Rust did not finish retrying the replacement", lambda: outcome(admin, stale))
    assert_status(retry, "Completed")
    verify_movie(viewer, movies, "Stale Gate")
    before = titles(viewer)

    stage_copy(movies, "Before Loss.mp4")
    stage_copy(movies, "Z Root Gate.mp4")
    probe.hold.write_text("Z Root Gate.mp4")
    queue_scan(admin)
    pid = until("Rust scan did not reach the root-loss gate", probe.stopped_worker)
    detached = work / "movies-offline"
    try:
        early = verify_movie(viewer, movies, "Before Loss")
        movies.rename(detached)
        movies.mkdir()
        release_local(probe, pid)
        root_loss = until("Rust did not finish the unavailable-root pass", lambda: outcome(admin, retry))
        assert_status(root_loss, "Completed")
        assert titles(viewer) == sorted(before + ["Before Loss"])
    finally:
        release_local(probe, pid)
        if detached.exists():
            if movies.exists():
                movies.rmdir()
            detached.rename(movies)
    assert verify_movie(viewer, movies, "Before Loss") == early
    queue_scan(admin)
    recovered = until("Rust did not finish scanning the restored root", lambda: outcome(admin, root_loss))
    assert_status(recovered, "Completed")
    verify_movie(viewer, movies, "Z Root Gate")
    return {"stale": stale, "retry": retry, "root_loss": root_loss, "recovered": recovered}


def rust_case(args, work, evidence, web):
    evidence.mkdir()
    binary, data = ROOT / "target/debug/jellyfin-server", work / "db"
    media = work / "media"
    movies = media / "Movies"
    port = listen_port()
    create_accounts(binary, data, admin=True)
    probe = ScanProbe(work, probe_flag="-show_streams")
    with rust_server(binary, port, data, movies, web, evidence, shows=media / "Shows", env=probe.env) as admin:
        admin.sign_in()
        viewer = fixture.Server(port)
        viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
        result = dashboard_cases(args, work, evidence, admin, viewer, movies, probe)
        result["publication"] = publication_cases(work, admin, viewer, movies, probe)
        log = (evidence / "rust-server.log").read_text()
        assert "changed during indexing" in log and "Library scan kept Movies:" in log
    (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", required=True)
    parser.add_argument("--upstream-only", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="scan-overlap-results-", dir=WORK))
    print(evidence, flush=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="scan-overlap-", dir=WORK) as scratch:
        work = Path(scratch)
        media = work / "media"
        container = f"jellyfin-rs-server-qa-{uuid.uuid4().hex[:10]}"
        rust_work = work / "rust"
        with upstream(work, media, container=container) as (admin, web):
            if not args.upstream_only:
                rust_work.mkdir()
                shutil.copytree(media, rust_work / "media")
            admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
            viewer = fixture.Server(urlsplit(admin.origin).port)
            viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
            try:
                pinned_case(args, work, media, evidence / "upstream", admin, viewer, container)
            finally:
                with (evidence / "upstream.log").open("w") as log:
                    fixture.execute("docker", "logs", container, stdout=log)
            print("Pinned overlap and browse observations captured", flush=True)
            if not args.upstream_only:
                rust_case(args, rust_work, evidence / "rust", web)
                print("Rust dashboard overlap, probe reaping, partial publication, and retries passed", flush=True)
        if not args.upstream_only:
            waiting = work / "waiting"
            waiting.mkdir()
            waiting_case(waiting, evidence / "waiting", supersede=True)
            print("Rust replacement left the separately owned item refresh running", flush=True)


if __name__ == "__main__":
    main()
