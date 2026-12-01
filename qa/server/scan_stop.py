# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Stop real manual scans from the stock Scheduled Tasks dashboard."""

import argparse
import json
import os
import signal
from pathlib import Path
import shutil
import subprocess
import tempfile
import uuid
from urllib.parse import urlsplit

from episodes import items
from index_cache import ScanProbe
from remux import read
from library_scan import queue_scan, task
from scan_outcomes import (
    ROW, TaskTrace, assert_status, click_run, dashboard, outcome, permissions, validate_result,
    viewer_subscription,
)
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, queue_media_refresh, rust_server, signal_item, until, upstream,
)

WRAPPER = "/usr/lib/jellyfin-ffmpeg/ffprobe"
HOLD = "/tmp/jellyfin-qa-hold"
PID = "/tmp/jellyfin-qa-probe"


class StopTrace(TaskTrace):
    def __init__(self, *args):
        super().__init__(*args)
        self.stop_requests = []

    def observe(self, message):
        super().observe(message)
        if message.get("method") == "Network.requestWillBeSent":
            request = message["params"]["request"]
            path = urlsplit(request["url"]).path
            if request["method"] == "DELETE" and path.lower().startswith("/scheduledtasks/running/"):
                self.stop_requests.append(path)


class PinnedProbe:
    def __init__(self, container, work):
        self.container = container
        wrapper = work / "ffprobe"
        wrapper.write_text(f"""#!/bin/sh
for arg do
    if [ -f {HOLD} ] && [ "${{arg##*/}}" = "$(cat {HOLD})" ]; then
        rm -f {HOLD}
        {WRAPPER}.qa-real "$@"
        result=$?
        printf '%s\\n' "$$" > {PID}
        kill -STOP "$$"
        exit "$result"
    fi
done
exec {WRAPPER}.qa-real "$@"
""")
        wrapper.chmod(0o755)
        self.call("mv", WRAPPER, WRAPPER + ".qa-real")
        fixture.execute("docker", "cp", str(wrapper), f"{container}:{WRAPPER}")

    def call(self, *args, check=True):
        return subprocess.run(["docker", "exec", self.container, *args], capture_output=True, text=True, check=check)

    def arm(self, filename):
        self.call("sh", "-c", f'rm -f "$1"; printf %s "$2" > "$3"', "--", PID, filename, HOLD)

    def held(self):
        result = self.call("sh", "-c", f'test -f {PID} && p=$(cat {PID}) && grep -q "^State:.*T" /proc/"$p"/status && echo "$p"', check=False)
        return int(result.stdout.strip()) if result.returncode == 0 else None

    def alive(self, pid):
        return self.call("test", "-d", f"/proc/{pid}", check=False).returncode == 0

    def release(self, pid):
        if self.alive(pid):
            self.call("sh", "-c", 'kill -CONT "$1"', "--", str(pid), check=False)


def click_stop(browser):
    browser.select(f"""({ROW})?.querySelector('[data-testid="StopIcon"]')?.closest('button')""")
    until("Web did not get 204 when stopping the scan", lambda: browser.js("true") and browser.stop_requests and any(
        row["path"] == browser.stop_requests[-1] and row.get("status") == 204 for row in browser.network))


def active(server):
    row = task(server)
    return row if row["State"] in ("Running", "Cancelling") else None


def visible_status(browser, status):
    return until(f"Web did not render {status}", lambda:
                 (label if status in (label := browser.js(f"({ROW})?.innerText") or "") else None))


def stage_copy(movies, filename):
    media = next(movies.rglob("Signal*.mp4"))
    with (movies / (filename + ".stage")).open("wb") as output, media.open("rb") as source:
        shutil.copyfileobj(source, output)
    (movies / (filename + ".stage")).replace(movies / filename)


def titles(viewer):
    return sorted(row["Name"] for row in items(viewer, "/Items?Recursive=true&IncludeItemTypes=Movie"))


def pinned_case(args, work, media, evidence, admin, viewer, container):
    evidence.mkdir()
    probe = PinnedProbe(container, work)
    movies = media / "Movies"
    task_id = task(admin)["Id"]
    endpoint = f"/ScheduledTasks/Running/{task_id}"
    permissions(admin, task_id, viewer)
    initial = task(admin)["LastExecutionResult"]
    start_titles = titles(viewer)
    with chromium(args.browser, work / "upstream-browser", evidence, admin.origin, browser_type=StopTrace) as browser:
        dashboard(browser, admin)
        stage_copy(movies, "Early Feature.mp4")
        stage_copy(movies, "Probe Gate.mp4")
        probe.arm("Probe Gate.mp4")
        click_run(browser)
        pid = until("Pinned Jellyfin did not reach the owned FFprobe gate", probe.held, 25)
        try:
            before = active(admin)
            assert before["State"] == "Running" and before["LastExecutionResult"] == initial
            expect_status(401, fixture.Server(urlsplit(admin.origin).port).call, endpoint, method="DELETE")
            expect_status(403, viewer.call, endpoint, method="DELETE")
            # Observe whether the scheduled task's own Start queues while it is already running.
            admin.call(endpoint, method="POST")
            during_titles = titles(viewer)
            browser.snap(evidence / "running.png")
            click_stop(browser)
            stopping = task(admin)
            still_held = probe.alive(pid)
            after_stop_titles = titles(viewer)
            if stopping["State"] == "Cancelling":
                visible_status(browser, "Stopping")
                browser.snap(evidence / "cancelling.png")
        finally:
            probe.release(pid)
        ended = until("Pinned task never finished stopping", lambda: outcome(admin, initial), 35)
        assert_status(ended, "Cancelled")
        validate_result(ended, task_id)
        expect_status(500, admin.call, endpoint, method="DELETE")
        until("Pinned probe did not exit", lambda: not probe.alive(pid))
        visible_status(browser, "(Cancelled)")
        browser.snap(evidence / "cancelled.png")
        stage_one = {"initial": initial, "running": before, "after_delete": stopping,
                     "after": ended, "probe_alive_after_delete": still_held, "initial_titles": start_titles,
                     "running_titles": during_titles, "after_delete_titles": after_stop_titles,
                     "terminal_titles": titles(viewer), "request": browser.stop_requests,
                     "events": browser.events}
    fixture.execute("docker", "restart", container)
    admin.wait_until_ready()
    resumed = admin.call(f"/ScheduledTasks/{task_id}")
    assert resumed["State"] == "Idle" and resumed["LastExecutionResult"] == ended
    stage_one["restart"] = resumed
    (evidence / "stop.json").write_text(json.dumps(stage_one, indent=2) + "\n")

    # Keep unrelated scheduled completions out of the queue experiment.
    for entry in admin.call("/ScheduledTasks"):
        if entry["Id"] != task_id and entry.get("Triggers"):
            admin.call(f"/ScheduledTasks/{entry['Id']}/Triggers", [])
    until("Pinned startup tasks did not finish", lambda:
          all(entry["State"] == "Idle" for entry in admin.call("/ScheduledTasks")), 30)
    stage_copy(movies, "First Queue Gate.mp4")
    probe.arm("First Queue Gate.mp4")
    admin.call(endpoint, method="POST")
    first = until("Pinned run did not reach the first queue probe", probe.held)
    try:
        stage_copy(movies, "Second Queue Gate.mp4")
        probe.arm("Second Queue Gate.mp4")
        queue_scan(admin)
        state_while_queued = task(admin)
        assert state_while_queued["State"] == "Cancelling", state_while_queued
        expect_status(500, admin.call, endpoint, method="DELETE")
    finally:
        probe.release(first)
    second = until("Pinned queued scan did not start", probe.held, 30)
    try:
        follow_up = task(admin)
        assert follow_up["State"] == "Running", follow_up
        assert_status(follow_up["LastExecutionResult"], "Cancelled")
    finally:
        probe.release(second)
    retry = until("Pinned follow-up did not finish", lambda: outcome(admin, follow_up["LastExecutionResult"]), 30)
    assert_status(retry, "Completed")
    stage_two = {"queued": state_while_queued, "follow_up": follow_up, "terminal": retry,
                 "movies": titles(viewer), "stop_while_cancelling": 500, "stop_while_idle": 500}
    (evidence / "queued.json").write_text(json.dumps(stage_two, indent=2) + "\n")

    stage_copy(movies, "Shutdown Gate.mp4")
    probe.arm("Shutdown Gate.mp4")
    admin.call(endpoint, method="POST")
    shutdown_probe = until("Pinned shutdown probe did not start", probe.held)
    before_shutdown = task(admin)
    assert before_shutdown["State"] == "Running"
    fixture.execute("docker", "restart", "--time", "12", container)
    admin.wait_until_ready()
    after_shutdown = task(admin)
    assert after_shutdown["State"] == "Idle"
    assert_status(after_shutdown["LastExecutionResult"], "Aborted")
    (evidence / "shutdown.json").write_text(json.dumps(
        {"before": before_shutdown, "after": after_shutdown, "held_probe": shutdown_probe}, indent=2) + "\n")
    return stage_one


def check_reaped(pid):
    assert not Path(f"/proc/{pid}").exists(), f"probe {pid} still exists after the task reached its terminal state"


def release_local(probe, pid):
    if probe.stopped_worker() == pid:
        os.kill(pid, signal.SIGCONT)


def cancelled(server, old):
    result = until("Rust did not save the cancellation", lambda: outcome(server, old))
    assert_status(result, "Cancelled")
    validate_result(result, task(server)["Id"])
    return result


def rust_case(args, work, media, web, evidence):
    evidence.mkdir()
    binary, data = ROOT / "target/debug/jellyfin-server", work / "db"
    movies, shows = media / "Movies", media / "Shows"
    port = listen_port()
    create_accounts(binary, data, admin=True)
    probe = ScanProbe(work, probe_flag="-show_streams")
    start = lambda: rust_server(binary, port, data, movies, web, evidence, shows=shows, env=probe.env)
    with start() as admin:
        admin.sign_in()
        viewer = fixture.Server(port)
        viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
        task_id = task(admin)["Id"]
        endpoint = f"/ScheduledTasks/Running/{task_id}"
        permissions(admin, task_id, viewer)
        assert viewer_subscription(viewer) == "No task update"
        queue_scan(admin)
        initial = until("The initial scan did not finish", lambda: outcome(admin))
        initial_titles = titles(viewer)
        with chromium(args.browser, work / "browser", evidence, admin.origin, browser_type=StopTrace) as browser:
            dashboard(browser, admin)
            stage_copy(movies, "Early Feature.mp4")
            stage_copy(movies, "Probe Gate.mp4")
            probe.hold.write_text("Probe Gate.mp4")
            click_run(browser)
            pid = until("Web scan did not reach the owned probe gate", probe.stopped_worker)
            try:
                before = task(admin)
                assert before["State"] == "Running" and before["LastExecutionResult"] == initial
                assert [row["file"] for row in probe.scans()[-2:]] == ["Early Feature.mp4", "Probe Gate.mp4"]
                assert titles(viewer) == sorted(initial_titles + ["Early Feature"])
                expect_status(401, fixture.Server(port).call, endpoint, method="DELETE")
                expect_status(403, viewer.call, endpoint, method="DELETE")
                expect_status(404, admin.call, "/ScheduledTasks/Running/" + "0" * 32, method="DELETE")
                until("Web did not show the running task", lambda: browser.js(
                    f"Boolean(({ROW})?.querySelector('[data-testid=StopIcon]'))"))
                browser.snap(evidence / "running.png")
                click_stop(browser)
                ended = cancelled(admin, initial)
                check_reaped(pid)
                label = visible_status(browser, "(Cancelled)")
                assert any(row["State"] == "Idle" and row.get("LastExecutionResult") == ended
                           for row in browser.events)
                assert titles(viewer) == sorted(initial_titles + ["Early Feature"])
                browser.snap(evidence / "cancelled.png")
                expect_status(500, admin.call, endpoint, method="DELETE")
            finally:
                release_local(probe, pid)
            record = {"initial": initial, "running": before, "after": ended, "probe_reaped": True,
                      "initial_titles": initial_titles, "terminal_titles": titles(viewer), "label": label,
                      "request": browser.stop_requests, "events": browser.events}
        # Startup indexes the current disk. Remove these staged files so the next startup
        # isolates persistence of the manual task result from discovery.
        for filename in ("Early Feature.mp4", "Probe Gate.mp4"):
            (movies / filename).unlink()

    with start() as admin:
        admin.sign_in()
        reopened = task(admin)
        assert reopened["State"] == "Idle" and reopened["LastExecutionResult"] == ended
        with chromium(args.browser, work / "restarted-browser", evidence, admin.origin,
                      browser_type=StopTrace) as browser:
            dashboard(browser, admin)
            visible_status(browser, "(Cancelled)")
            browser.snap(evidence / "cancelled-after-restart.png")
        record["restart"] = reopened
        (evidence / "stop.json").write_text(json.dumps(record, indent=2) + "\n")
        stage_copy(movies, "Early Feature.mp4")
        stage_copy(movies, "Probe Gate.mp4")
        queue_scan(admin)
        retried = until("The stopped scan could not be retried", lambda: outcome(admin, ended))
        assert_status(retried, "Completed")
        early, = items(viewer, "/Items?Recursive=true&IncludeItemTypes=Movie&SearchTerm=Early+Feature")
        uri = f"{viewer.origin}/Videos/{early['Id']}/stream.mp4?Static=true"
        assert read(uri, Authorization=viewer.auth, Range="bytes=0-63") == (movies / "Early Feature.mp4").read_bytes()[:64]
        stable = titles(viewer)
        stage_copy(movies, "First Queue Gate.mp4")
        probe.hold.write_text("First Queue Gate.mp4")
        admin.call(endpoint, method="POST")
        first = until("The first queue gate was not reached", probe.stopped_worker)
        try:
            stage_copy(movies, "Second Queue Gate.mp4")
            probe.hold.write_text("Second Queue Gate.mp4")
            admin.call(endpoint, method="POST")
            assert task(admin)["LastExecutionResult"] == retried
            queue_scan(admin)
            second = until("The already queued follow-up did not start", lambda:
                           pid if (pid := probe.stopped_worker()) and pid != first else None)
        except BaseException:
            release_local(probe, first)
            raise
        try:
            check_reaped(first)
            follow_up = task(admin)
            assert follow_up["State"] == "Running"
            first_result = follow_up["LastExecutionResult"]
            assert_status(first_result, "Cancelled")
            assert titles(viewer) == sorted(stable + ["First Queue Gate"])
        finally:
            release_local(probe, second)
        second_result = until("The follow-up did not finish", lambda: outcome(admin, first_result))
        assert_status(second_result, "Completed")
        check_reaped(second)
        assert "First Queue Gate" in titles(viewer) and "Second Queue Gate" in titles(viewer)
        log = (evidence / "rust-server.log").read_text()
        assert log.count("Library scan complete:") == 3
        (evidence / "queued.json").write_text(json.dumps(
            {"retry": retried, "follow_up": follow_up, "terminal": second_result,
             "healthy_movies": titles(viewer), "probes": probe.scans()}, indent=2) + "\n")


def waiting_case(work, evidence, *, supersede=False):
    evidence.mkdir()
    media = work / "media"
    fixture.make_assets(media)
    movies = media / "Movies"
    binary, data = ROOT / "target/debug/jellyfin-server", work / "db"
    create_accounts(binary, data, admin=True)
    probe = ScanProbe(work, probe_flag="-show_streams")
    with rust_server(binary, listen_port(), data, movies, None, evidence, env=probe.env) as admin:
        admin.sign_in()
        movie = signal_item(admin)["Id"]
        path = next(movies.rglob("Signal*.mp4"))
        staging = work / "new.mp4"
        shutil.copyfile(path, staging)
        staging.replace(path)
        probe.hold.write_text(path.name)
        queue_media_refresh(admin, movie)
        pid = until("The item refresh did not hold its probe", probe.stopped_worker)
        try:
            count = len(probe.scans())
            queue_scan(admin)
            info = task(admin)
            assert info["State"] == "Running" and "LastExecutionResult" not in info
            if supersede:
                queue_scan(admin)
                replacement = until("The replacement did not wait for the item refresh", lambda:
                                    row if (row := task(admin))["State"] == "Running"
                                    and row.get("LastExecutionResult") else None)
                result = replacement["LastExecutionResult"]
                assert_status(result, "Cancelled")
            else:
                admin.call(f"/ScheduledTasks/Running/{info['Id']}", method="DELETE")
                result = cancelled(admin, None)
            assert probe.stopped_worker() == pid and len(probe.scans()) == count
        finally:
            release_local(probe, pid)

        def ready():
            from urllib.error import HTTPError
            try:
                return admin.call(f"/Items/{movie}/PlaybackInfo")
            except HTTPError as error:
                if error.code != 409:
                    raise
                return None

        until("The independent item refresh did not finish", ready)
        if not supersede:
            queue_scan(admin)
        clean = until("A scan could not run after cancelling a waiting pass", lambda: outcome(admin, result))
        assert_status(clean, "Completed")
        assert len(probe.scans()) == count
        (evidence / "waiting.json").write_text(json.dumps(
            {"cancelled": result, "retry": clean, "item_refresh_probe_kept": True,
             "superseded": supersede}, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser")
    parser.add_argument("--upstream-only", action="store_true")
    args = parser.parse_args()
    if args.upstream_only and not args.browser:
        parser.error("--upstream-only requires --browser")
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="scan-stop-results-", dir=WORK))
    print(evidence, flush=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="scan-stop-", dir=WORK) as scratch:
        work, media = Path(scratch), Path(scratch) / "media"
        if not args.upstream_only:
            waiting = work / "waiting"
            waiting.mkdir()
            waiting_case(waiting, evidence / "waiting")
            print("Rust HTTP cancellation while waiting on an item refresh passed", flush=True)
        if not args.browser:
            return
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
            print("Pinned Web Stop, persistence and queued follow-up passed", flush=True)
            if not args.upstream_only:
                rust_case(args, rust_work, rust_work / "media", web, evidence / "rust")
                print("Rust Web Stop, probe reaping, persistence and queued follow-up passed", flush=True)


if __name__ == "__main__":
    main()
