# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Record the manual scan's scheduled-task results in HTTP and stock Web."""

import argparse
from datetime import datetime
import json
from pathlib import Path
import os
import shutil
import signal
import time
import tempfile
import uuid
from urllib.parse import urlencode, urlsplit

from episodes import detail, items
from index_cache import ScanProbe
from library_scan import queue_scan, task
from smoke import (
    Browser, OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, rust_server, signal_item, until, upstream, web_login,
)

ROW = """[...document.querySelectorAll('li, .MuiListItem-root, .listItem')].find(e =>
    e.checkVisibility() && e.innerText.includes('Scan Media Library'))"""


class TaskTrace(Browser):
    def __init__(self, *args):
        super().__init__(*args)
        self.events = []
        self.subscriptions = []

    def observe(self, message):
        super().observe(message)
        if message.get("method") not in ("Network.webSocketFrameReceived", "Network.webSocketFrameSent"):
            return
        response = message["params"]["response"]
        try:
            frame = json.loads(response["payloadData"])
        except json.JSONDecodeError:
            return
        if not isinstance(frame, dict):
            return
        kind = frame.get("MessageType")
        if kind in ("ScheduledTasksInfoStart", "ScheduledTasksInfoStop"):
            self.subscriptions.append(frame)
        if kind == "ScheduledTasksInfo":
            for current in frame["Data"]:
                if current.get("Key") == "RefreshLibrary":
                    self.events.append(current)


def outcome(server, old=None):
    current = task(server)
    recent = current.get("LastExecutionResult")
    if current["State"] == "Idle" and recent and recent != old:
        return recent
    return None


def validate_result(result, task_id):
    assert result["Key"] == "RefreshLibrary" and result["Id"] == task_id
    assert result["Name"] == "Scan Media Library"
    start = datetime.fromisoformat(result["StartTimeUtc"])
    end = datetime.fromisoformat(result["EndTimeUtc"])
    assert start.utcoffset().total_seconds() == 0 and end.utcoffset().total_seconds() == 0
    assert start <= end


def dashboard(browser, server):
    web_login(browser, server)
    until("The administrator did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
    browser.invoke("Page.navigate", url=server.origin + "/web/#/dashboard/tasks")
    return until("Scheduled Tasks did not show the scan task", lambda: browser.js(f"({ROW})?.outerHTML"))


def click_run(browser):
    browser.select(f"""({ROW})?.querySelector('[data-testid="PlayArrowIcon"]')?.closest('button')""")


def permissions(admin, task_id, viewer):
    anonymous = fixture.Server(urlsplit(admin.origin).port)
    for route, method in (("/ScheduledTasks", "GET"), (f"/ScheduledTasks/{task_id}", "GET"),
                          (f"/ScheduledTasks/Running/{task_id}", "POST"), ("/Library/Refresh", "POST")):
        expect_status(401, anonymous.call, route, method=method)
        expect_status(403, viewer.call, route, method=method)


def take_run(server, launch, evidence, label, browser=None):
    before = task(server)
    launch()
    running = []
    def check():
        now = task(server)
        if now["State"] == "Running" and not running:
            running.append(now)
        return now["State"] == "Idle" and now.get("LastExecutionResult") != before.get("LastExecutionResult") and now
    after = until(f"{label} scan did not finish", check, 45)
    result = after["LastExecutionResult"]
    assert server.call(f"/ScheduledTasks/{after['Id']}") == after
    validate_result(result, after["Id"])
    record = {"before": before, "running": running, "after": after}
    if browser:
        def websocket_result():
            browser.js("true")
            return any(event["State"] == "Idle" and event.get("LastExecutionResult") == result
                       for event in browser.events)
        until("The open dashboard did not receive the completed task result", websocket_result)
        def visible_result():
            row = browser.js(f"({ROW})?.innerText")
            failed = result["Status"] == "Failed"
            return row if row and "Last ran" in row and ("(Failed)" in row) == failed else None
        record["row"] = until("The dashboard did not render the task result", visible_result)
        browser.snap(evidence / f"{label}.png")
    (evidence / f"{label}.json").write_text(json.dumps(record, indent=2) + "\n")
    return result


def capture_details(browser, evidence, task_id):
    browser.select(f"({ROW})?.querySelector('a')")
    route = f"/ScheduledTasks/{task_id}".lower()
    until("The task details page did not read the task", lambda: browser.js("true") and any(
        row["path"].lower() == route and row.get("status") == 200 for row in browser.network))
    text = until("Task details did not render", lambda: browser.js(
        "document.body.innerText.includes('Add Trigger') && document.body.innerText"))
    (evidence / "task-details.txt").write_text(text + "\n")
    browser.snap(evidence / "task-details.png")


def add_daily_trigger(browser, admin, evidence):
    task_id = task(admin)["Id"]
    capture_details(browser, evidence, task_id)
    browser.click("button", text="Add Trigger")
    browser.snap(evidence / "trigger-dialog.png")
    (evidence / "trigger-dialog.txt").write_text(browser.js("document.body.innerText"))
    browser.click("button", text="Add")
    row = until("Web did not save a recurring library scan", lambda:
                next((t for t in task(admin)["Triggers"] if t["Type"] == "DailyTrigger"), None))
    path = f"/ScheduledTasks/{task_id}/Triggers".lower()
    until("Stock Web did not receive 204 when saving its trigger", lambda: browser.js("true") and any(
        request["path"].lower() == path and request.get("status") == 204 for request in browser.network))
    browser.snap(evidence / "trigger-saved.png")
    return row


def measure_upstream(args, parent, media, evidence, admin, viewer, container):
    evidence.mkdir()
    task_id = task(admin)["Id"]
    permissions(admin, task_id, viewer)
    permission_result = viewer_subscription(viewer)
    with chromium(args.browser, parent / "reference-browser", evidence, admin.origin,
                  browser_type=TaskTrace) as browser:
        row = dashboard(browser, admin)
        (evidence / "row-before.html").write_text(row)
        browser.snap(evidence / "dashboard-before.png")
        good = take_run(admin, lambda: click_run(browser), evidence, "unchanged", browser)
        assert good["Status"] == "Completed"
        assert "ErrorMessage" not in good
        shows = media / "Shows"
        detached = media / "Shows-offline"
        shows.rename(detached)
        shutil_source = next((media / "Movies").rglob("*.mp4"))
        (media / "Movies" / "New Feature.mp4").write_bytes(shutil_source.read_bytes())
        try:
            root = take_run(admin, lambda: click_run(browser), evidence, "unavailable-root", browser)
            assert root["Status"] == "Completed" and "ErrorMessage" not in root
        finally:
            detached.rename(shows)
        (media / "Movies" / "Unreadable.mp4").write_bytes(b"incomplete MP4\n")
        try:
            probe = take_run(admin, lambda: queue_scan(admin), evidence, "bad-probe", browser)
            assert probe["Status"] == "Completed" and "ErrorMessage" not in probe
        finally:
            (media / "Movies" / "Unreadable.mp4").unlink()
        (evidence / "events.json").write_text(json.dumps(
            {"subscriptions": browser.subscriptions, "messages": browser.events,
             "viewer_subscription": permission_result}, indent=2) + "\n")
        capture_details(browser, evidence, task_id)
    fixture.execute("docker", "restart", container)
    admin.wait_until_ready()
    after = admin.call(f"/ScheduledTasks/{task_id}")
    assert after["State"] == "Idle" and after["LastExecutionResult"] == probe, after
    (evidence / "restart.json").write_text(json.dumps(after, indent=2) + "\n")


def task_socket(server):
    import websocket

    token = server.auth.rsplit('Token="', 1)[1][:-1]
    query = urlencode({"api_key": token, "deviceId": "visual-qa-seed"})
    socket = websocket.create_connection(server.origin.replace("http://", "ws://") + "/socket?" + query,
                                         timeout=2, suppress_origin=True, header={"Authorization": server.auth})
    socket.send(json.dumps({"MessageType": "ScheduledTasksInfoStart", "Data": "0,1000"}))
    return socket


def viewer_subscription(viewer):
    import websocket

    try:
        socket = task_socket(viewer)
    except websocket.WebSocketBadStatusException as error:
        assert error.status_code in (401, 403)
        return "HTTP denial"
    try:
        deadline = time.monotonic() + 2
        while time.monotonic() < deadline:
            socket.settimeout(max(.01, deadline - time.monotonic()))
            try:
                raw = socket.recv()
            except websocket.WebSocketTimeoutException:
                break
            if not raw:
                break
            if json.loads(raw).get("MessageType") == "ScheduledTasksInfo":
                return "Received task update"
        return "No task update"
    finally:
        socket.close()


def assert_status(result, status):
    assert result["Status"] == status, result
    assert ("ErrorMessage" in result) == (status == "Failed"), result
    assert ("LongErrorMessage" in result) == (status == "Failed"), result


def measure_rust(args, work, media, web, evidence):
    binary, data = ROOT / "target/debug/jellyfin-server", work / "db"
    port = listen_port()
    evidence.mkdir()
    create_accounts(binary, data, admin=True)
    probe = ScanProbe(work, probe_flag="-show_streams")
    start = lambda: rust_server(binary, port, data, media / "Movies", web, evidence,
                                shows=media / "Shows", env=probe.env)
    with start() as admin:
        admin.sign_in()
        viewer = fixture.Server(port)
        viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
        task_id = task(admin)["Id"]
        permissions(admin, task_id, viewer)
        assert "LastExecutionResult" not in task(admin)
        permission_result = viewer_subscription(viewer)
        assert permission_result != "Received task update"
        with chromium(args.browser, work / "candidate-browser", evidence, admin.origin,
                      browser_type=TaskTrace) as browser:
            before = dashboard(browser, admin)
            (evidence / "row-before.html").write_text(before)
            browser.snap(evidence / "dashboard-before.png")
            scans = probe.scans()
            good = take_run(admin, lambda: click_run(browser), evidence, "unchanged", browser)
            assert_status(good, "Completed")
            assert scans == probe.scans()
            assert "Last ran" in browser.js(f"({ROW})?.innerText")

            shows = media / "Shows"
            detached = media / "Shows-offline"
            episode_ids = {row["Id"] for row in items(viewer, "/Items?Recursive=true&IncludeItemTypes=Episode")}
            shows.rename(detached)
            source = next((media / "Movies").rglob("*.mp4"))
            shutil.copyfile(source, media / "Movies" / "New Feature.mp4")
            probe.hold.touch()

            def launch_held():
                click_run(browser)
                held = until("No new-file metadata probe to hold", probe.stopped_worker)
                try:
                    assert task(admin)["State"] == "Running"
                    assert task(admin)["LastExecutionResult"] == good
                    until("The open dashboard did not see Running with the previous result", lambda:
                          browser.js("true") and any(event["State"] == "Running" and
                                                    event.get("LastExecutionResult") == good
                                                    for event in browser.events))
                    until("The dashboard did not render the running task", lambda:
                          browser.js(f"Boolean(({ROW})?.querySelector('[data-testid=StopIcon]'))"))
                    browser.snap(evidence / "running.png")
                    (evidence / "running.json").write_text(json.dumps(task(admin), indent=2) + "\n")
                finally:
                    os.kill(held, signal.SIGCONT)

            try:
                root = take_run(admin, launch_held, evidence, "unavailable-root", browser)
                assert_status(root, "Completed")
                assert "Library scan kept Shows" in (evidence / "rust-server.log").read_text()
                seen = items(viewer, "/Items?Recursive=true&IncludeItemTypes=Episode")
                assert {row["Id"] for row in seen} == episode_ids
                fresh, = items(viewer, "/Items?Recursive=true&IncludeItemTypes=Movie&SearchTerm=New+Feature")
                assert fresh["RunTimeTicks"] > 0
            finally:
                detached.rename(shows)

            original = signal_item(viewer)
            invalid = media / "Movies" / "Unreadable.mp4"
            invalid.write_bytes(b"incomplete MP4\n")
            backup = work / "original.mp4"
            source.rename(backup)
            source.write_bytes(b"invalid replacement\n")
            try:
                failed_probe = take_run(admin, lambda: queue_scan(admin), evidence, "bad-probe", browser)
                assert_status(failed_probe, "Completed")
                log = (evidence / "rust-server.log").read_text()
                assert "kept previous descriptors" in log and "skipped new file" in log
                assert "moov atom not found" in log
                assert detail(viewer, original["Id"])["RunTimeTicks"] == original["RunTimeTicks"]
                assert not items(viewer, "/Items?Recursive=true&IncludeItemTypes=Movie&SearchTerm=Unreadable")
                assert str(media) not in json.dumps(failed_probe)
            finally:
                backup.replace(source)
                invalid.unlink()
            (evidence / "events.json").write_text(json.dumps(
                {"subscriptions": browser.subscriptions, "messages": browser.events,
                 "viewer_subscription": permission_result}, indent=2) + "\n")

    with start() as admin:
        admin.sign_in()
        after = admin.call(f"/ScheduledTasks/{task_id}")
        assert after["State"] == "Idle" and after["LastExecutionResult"] == failed_probe
        (evidence / "restart.json").write_text(json.dumps(after, indent=2) + "\n")
        with chromium(args.browser, work / "restarted-browser", evidence, admin.origin,
                      browser_type=TaskTrace) as browser:
            row = dashboard(browser, admin)
            assert "Last ran" in row and "(Failed)" not in row
            (evidence / "row-after-restart.html").write_text(row)
            browser.snap(evidence / "dashboard-after-restart.png")
            capture_details(browser, evidence, task_id)


def http_case(work, evidence):
    media = work / "media"
    fixture.make_assets(media)
    movies, shows = media / "Movies", media / "Shows"
    source = next(movies.rglob("*.mp4"))
    binary, data = ROOT / "target/debug/jellyfin-server", work / "db"
    port = listen_port()
    probe = ScanProbe(work, probe_flag="-show_streams")
    create_accounts(binary, data, admin=True)
    start = lambda: rust_server(binary, port, data, movies, None, evidence, shows=shows, env=probe.env)
    with start() as admin:
        admin.sign_in()
        observer = fixture.Server(port)
        observer.sign_in(OBSERVER, OBSERVER_PASSWORD)
        old = take_run(admin, lambda: queue_scan(admin), evidence, "first")
        assert_status(old, "Completed")
        task_id = task(admin)["Id"]
        permissions(admin, task_id, observer)
        task_uri = f"/ScheduledTasks/{task_id}"
        task_start = f"/ScheduledTasks/Running/{task_id}"
        expect_status(404, admin.call, "/ScheduledTasks/" + "0" * 32)

        broken = movies / "00 Unreadable.mp4"
        broken.write_bytes(b"incomplete MP4\n")
        shutil.copyfile(source, movies / "Z First Pass.mp4")
        probe.hold.write_text("Z First Pass.mp4")
        queue_scan(admin)
        first = until("The first pass did not reach the held probe", probe.stopped_worker)
        try:
            during = admin.call(task_uri)
            assert during["State"] == "Running" and during["LastExecutionResult"] == old
            assert not items(observer, "/Items?Recursive=true&IncludeItemTypes=Movie&SearchTerm=First+Pass")
            broken.unlink()
            shutil.copyfile(source, movies / "ZZ Follow Up.mp4")
            admin.call(task_start, method="POST")
            probe.hold.write_text("ZZ Follow Up.mp4")
            queue_scan(admin)
        except BaseException:
            if probe.stopped_worker() == first:
                os.kill(first, signal.SIGCONT)
            raise
        second = until("The follow-up did not reach its held probe", lambda:
                       pid if (pid := probe.stopped_worker()) and pid != first else None)
        try:
            follow_up = admin.call(task_uri)
            assert follow_up["State"] == "Running"
            assert not Path(f"/proc/{first}").exists()
            superseded = follow_up["LastExecutionResult"]
            assert_status(superseded, "Cancelled")
            validate_result(superseded, task_id)
            assert "skipped new file" in (evidence / "rust-server.log").read_text()
            assert items(observer, "/Items?Recursive=true&IncludeItemTypes=Movie&SearchTerm=First+Pass")
            assert not items(observer, "/Items?Recursive=true&IncludeItemTypes=Movie&SearchTerm=Follow+Up")
        finally:
            os.kill(second, signal.SIGCONT)
        newest = until("The follow-up scan did not finish", lambda: outcome(admin, superseded))
        assert_status(newest, "Completed")
        validate_result(newest, task_id)
        assert datetime.fromisoformat(newest["StartTimeUtc"]) >= datetime.fromisoformat(superseded["EndTimeUtc"])
        assert (evidence / "rust-server.log").read_text().count("Library scan complete:") == 2
        assert items(observer, "/Items?Recursive=true&IncludeItemTypes=Movie&SearchTerm=Follow+Up")
        shutil.copyfile(source, movies / "Shutdown.mp4")
        probe.hold.touch()
        admin.call(task_start, method="POST")
        stopped = until("Shutdown scan did not reach its held probe", lambda:
                        pid if (pid := probe.stopped_worker()) and pid != second else None)
        admin.call(task_start, method="POST")
        assert task(admin)["LastExecutionResult"] == newest

    try:
        until("Shutdown left the probe running", lambda: not Path(f"/proc/{stopped}").exists())
    finally:
        if probe.stopped_worker() == stopped:
            os.kill(stopped, signal.SIGKILL)
    with start() as admin:
        admin.sign_in()
        after = admin.call(task_uri)
        assert after["State"] == "Idle"
        aborted = after["LastExecutionResult"]
        assert_status(aborted, "Aborted")
        validate_result(aborted, task_id)
        assert datetime.fromisoformat(aborted["StartTimeUtc"]) >= datetime.fromisoformat(newest["EndTimeUtc"])
        assert sql_result_count(data) == 1
    return {"first": old, "running": during, "follow_up_running": follow_up,
            "follow_up_completed": newest, "after_interrupted_restart": after,
            "metadata_probes": probe.scans()}


def sql_result_count(data):
    from sqlite3 import connect
    with connect(data / "server.db") as db:
        return db.execute("SELECT count(*) FROM library_scan").fetchone()[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser")
    parser.add_argument("--upstream-only", action="store_true")
    args = parser.parse_args()
    if args.upstream_only and not args.browser:
        parser.error("--upstream-only requires --browser")
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="scan-outcomes-results-", dir=WORK))
    print(evidence, flush=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="scan-outcomes-", dir=WORK) as scratch:
        work, media = Path(scratch), Path(scratch) / "media"
        if not args.upstream_only:
            http_work, http_evidence = work / "http", evidence / "http"
            http_work.mkdir()
            http_evidence.mkdir()
            result = http_case(http_work, http_evidence)
            (evidence / "http.json").write_text(json.dumps(result, indent=2) + "\n")
            print("Rust HTTP scan outcomes, coalescing and shutdown persistence passed", flush=True)
        if not args.browser:
            return
        container = f"jellyfin-rs-server-qa-{uuid.uuid4().hex[:10]}"
        rust_work = work / "candidate"
        with upstream(work, media, container=container) as (admin, web):
            if not args.upstream_only:
                rust_work.mkdir()
                shutil.copytree(media, rust_work / "media")
            admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
            viewer = fixture.Server(urlsplit(admin.origin).port)
            viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
            try:
                measure_upstream(args, work, media, evidence / "upstream", admin, viewer, container)
            finally:
                with (evidence / "upstream.log").open("w") as log:
                    fixture.execute("docker", "logs", container, stdout=log)
            print("Pinned Scheduled Tasks, warnings and restart passed", flush=True)
            if not args.upstream_only:
                measure_rust(args, rust_work, rust_work / "media", web, evidence / "rust")
                print("Rust Scheduled Tasks, localized error parity and restart passed", flush=True)


if __name__ == "__main__":
    main()
