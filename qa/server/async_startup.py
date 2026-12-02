# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Measure readiness, indexing and shutdown with a media probe held in Docker."""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
from urllib.parse import urlencode
from urllib.request import Request, urlopen
from uuid import uuid4

from docker_image import docker, snapshot
from episodes import detail, report_stop
from library_changed import sign_in_client
from library_scan import task
from named_libraries import episode, library_views
from scan_outcomes import TaskTrace, dashboard, outcome
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, WORK, chromium, cleanup_on_signal, fixture, render_assets,
    signal_item, until,
)


GATE = "Signal (2024).mp4"
SAVED = 1_200_000_000


def elapsed(start):
    return round((time.monotonic() - start) * 1_000)


def logs(name):
    result = docker("logs", name, capture_output=True)
    return result.stderr + result.stdout


def booting(server):
    try:
        return server.call("/System/Info/Public")
    except OSError:
        return None


def idle(admin):
    return until("Initial scan did not become idle", lambda: task(admin)["State"] == "Idle", timeout=60)


@contextmanager
def running(args, mounts, label, *, docker_args=(), command=()):
    name = f"jellyfin-startup-qa-{uuid4().hex[:10]}"
    before = time.monotonic()
    try:
        docker("run", "-d", "--pull", "never", "--name", name, "--user", f"{os.getuid()}:{os.getgid()}",
               "-e", "PATH=/qa/bin:/usr/lib/jellyfin-ffmpeg:/usr/bin:/bin",
               "-p", "127.0.0.1::8096", *mounts, *docker_args, args.image, *command,
               stdout=subprocess.DEVNULL)
        port = int(docker("port", name, "8096/tcp", capture_output=True).stdout.strip().rsplit(":", 1)[1])
        server = fixture.Server(port)
        info = until("HTTP did not respond", lambda: booting(server), timeout=25)
        http_ms = elapsed(before)
        with urlopen(f"{server.origin}/web/", timeout=8) as web:
            assert web.status == 200 and b"jellyfin" in web.read().lower()
        web_ms = elapsed(before)
        server.sign_in()
        assert server.call("/Users/Me")["Policy"]["IsAdministrator"]
        yield server, name, info["Id"], {"http_200_ms": http_ms, "web_200_ms": web_ms,
                                        "admin_login_ms": elapsed(before)}
    finally:
        subprocess.run(["docker", "stop", "--time", "10", name], stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL, check=False, timeout=16)
        try:
            (args.evidence / f"{label}.log").write_text(logs(name))
        finally:
            subprocess.run(["docker", "rm", "-f", name], stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, check=False, timeout=15)


def hold_probe(qa):
    bin_dir = qa / "bin"
    bin_dir.mkdir()
    script = bin_dir / "ffprobe"
    script.write_text(r"""#!/bin/sh
if [ -e /qa/fail-version ] && [ "$1" = "-version" ]; then
    exit 2
fi
for arg do
    if [ -r /qa/hold ] && [ "${arg##*/}" = "$(cat /qa/hold)" ]; then
        printf '%s\n' "$$" > /qa/probe.pid
        kill -STOP "$$"
        break
    fi
done
exec /usr/lib/jellyfin-ffmpeg/ffprobe "$@"
""")
    script.chmod(0o755)


def stopped_probe(name, path):
    if not path.exists() or not (value := path.read_text().strip()):
        return None
    check = subprocess.run(["docker", "exec", name, "grep", "-Eq", "^State:.*T", f"/proc/{value}/status"],
                           check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=8)
    return int(value) if check.returncode == 0 else None


def play_range(server, item, file):
    source, = server.call(f"/Items/{item}/PlaybackInfo")["MediaSources"]
    assert source["SupportsDirectPlay"]
    uri = f"{server.origin}/Videos/{item}/stream.mp4?Static=true"
    request = Request(uri, headers={"Authorization": server.auth, "Range": "bytes=0-63"})
    with urlopen(request, timeout=8) as response, file.open("rb") as media:
        assert response.status == 206 and response.read() == media.read(64)


def exercise(args, work):
    media, data, scratch, qa = (work / part for part in ("media", "data", "transcodes", "probe"))
    movie = render_assets(media, False)
    for directory in (data, scratch, qa):
        directory.mkdir()
    hold_probe(qa)
    original = snapshot(media)
    mounts = [
        "--mount", f"type=bind,source={data},target=/data",
        "--mount", f"type=bind,source={scratch},target=/transcodes",
        "--mount", f"type=bind,source={media},target=/library,readonly",
        "--mount", f"type=bind,source={qa},target=/qa",
    ]
    for user, password, flags in [(fixture.USER, fixture.PASSWORD, ["--admin"]), (OBSERVER, OBSERVER_PASSWORD, [])]:
        docker("run", "--rm", "-i", "--pull", "never", "--user", f"{os.getuid()}:{os.getgid()}",
               *mounts, args.image, "add-user", *flags, user, input=password + "\n", stdout=subprocess.DEVNULL)

    def view_ids(admin):
        return {name: row["Id"] for name, row in library_views(admin).items()}

    with running(args, mounts, "register") as (admin, _, server_id, _):
        for title, kind in (("Movies", "movies"), ("Shows", "tvshows")):
            query = urlencode(dict(name=title, collectionType=kind, paths=f"/library/{title}", refreshLibrary="false"))
            admin.call(f"/Library/VirtualFolders?{query}", {}, method="POST")
        roots = view_ids(admin)
        assert set(roots) == {"Movies", "Shows"}
        viewer, user = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        admin.call(f"/Users/{user}/Policy", {"EnableAllFolders": False, "EnabledFolders": [roots["Shows"]]})

    gate, pid_file = qa / "hold", qa / "probe.pid"
    gate.write_text(GATE)
    with running(args, mounts, "startup") as (admin, name, restored, timing):
        assert server_id == restored
        pid = until("Startup media probe was not held", lambda: stopped_probe(name, pid_file))
        assert timing["admin_login_ms"] < 10_000
        assert view_ids(admin) == roots
        assert not admin.call(f"/Items?ParentId={roots['Movies']}&SearchTerm=Signal")["Items"]
        viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        assert view_ids(viewer) == {"Shows": roots["Shows"]}
        status = task(admin)
        assert status["State"] == "Running"
        admin.call(f"/ScheduledTasks/Running/{status['Id']}", method="POST")
        assert stopped_probe(name, pid_file) == pid
        with chromium(args.chromium, work, args.evidence, admin.origin, browser_type=TaskTrace) as browser:
            before = time.monotonic()
            dashboard(browser, admin)
            until("Stock Web did not show the running scan's Stop button", lambda: browser.js(
                "[...document.querySelectorAll('button')].some(e=>e.checkVisibility() && e.querySelector('[data-testid=StopIcon]'))"))
            timing["stock_web_login_and_dashboard_ms"] = elapsed(before)
            browser.snap(args.evidence / "dashboard-running.png")
            until("Held scan did not log a progress tick", lambda: "Library scan progress " in logs(name), timeout=18)
            assert stopped_probe(name, pid_file) == pid
            gate.unlink()
            docker("exec", name, "sh", "-c", 'kill -CONT "$1"', "--", str(pid))
            idle(admin)
        movie_id = signal_item(admin)["Id"]
        ep_id = episode(viewer, roots["Shows"], 1)["Id"]
        play_range(admin, movie_id, movie)
        play_range(viewer, ep_id, next((media / "Shows").rglob("*S01E01.mp4")))
        report_stop(admin, movie_id, SAVED)
        assert detail(admin, movie_id)["UserData"]["PlaybackPositionTicks"] == SAVED
        startup_log = logs(name)
        assert startup_log.count("Scheduled library scan queued after startup reconciliation") == 1
        assert startup_log.count("INFO Library scan complete:") == 1
        markers = ("Listening address=", "Initial library scan started", "Library scan progress ",
                   "Initial library scan finished status=Completed")
        assert [startup_log.index(marker) for marker in markers] == sorted(startup_log.index(marker) for marker in markers)
        timing["process_startup_ms"] = int(re.search(r"startup_ms=(\d+)", startup_log)[1])
        timing["initial_scan_ms"] = int(re.search(r"Initial library scan finished status=Completed elapsed_ms=(\d+)", startup_log)[1])
        assert "/library/" not in startup_log

    pid_file.unlink()
    # Unchanged sources survive restart without probing. Change only the
    # fixture's source identity so the shutdown run owns a real pending probe.
    movie.touch()
    gate.write_text(GATE)
    with running(args, mounts, "shutdown-held",) as (admin, name, _, _):
        pid = until("Restart did not reach the held probe", lambda: stopped_probe(name, pid_file))
        assert task(admin)["State"] == "Running" and view_ids(admin) == roots
        processes = docker("top", name, "-eo", "pid,args", capture_output=True).stdout.splitlines()
        host_pid, = [int(line.split()[0]) for line in processes if "/qa/bin/ffprobe" in line]
        before = time.monotonic()
        docker("stop", "--time", "30", name, stdout=subprocess.DEVNULL)
        timing["shutdown_held_ms"] = elapsed(before)
        assert timing["shutdown_held_ms"] < 30_000 and not Path(f"/proc/{host_pid}").exists()
        assert docker("inspect", "--format", "{{.State.ExitCode}} {{.State.OOMKilled}}", name,
                      capture_output=True).stdout.strip() == "0 false"
        shutdown_log = logs(name)
        markers = ("Shutdown requested signal=SIGTERM", "Initial library scan finished status=Aborted", "Shutdown complete")
        assert [shutdown_log.index(marker) for marker in markers] == sorted(shutdown_log.index(marker) for marker in markers)
        assert not list(scratch.iterdir())
        assert pid_file.read_text().strip() == str(pid)
    gate.unlink()
    with running(args, mounts, "restart") as (admin, _, restored, _):
        idle(admin)
        assert server_id == restored and view_ids(admin) == roots
        assert task(admin)["LastExecutionResult"]["Status"] == "Aborted"
        assert signal_item(admin)["Id"] == movie_id
        assert detail(admin, movie_id)["UserData"]["PlaybackPositionTicks"] == SAVED
        viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        assert view_ids(viewer) == {"Shows": roots["Shows"]} and episode(viewer, roots["Shows"], 1)["Id"] == ep_id

    fail_version = qa / "fail-version"
    fail_version.touch()
    with running(args, mounts, "failed-probe") as (admin, name, _, _):
        failed = until("Preflight failure did not reach the dashboard", lambda: outcome(admin))
        assert failed["Status"] == "Failed" and "FFprobe" in failed["LongErrorMessage"], failed
        assert view_ids(admin) == roots and "/library/" not in logs(name)
        fail_version.unlink()
        admin.call(f"/ScheduledTasks/Running/{failed['Id']}", method="POST")
        recovered = until("Manual retry did not finish", lambda: outcome(admin, failed))
        assert recovered["Status"] == "Completed" and signal_item(admin)["Id"] == movie_id

    assert snapshot(media) == original and not list(scratch.iterdir())
    return {"image": args.image, **timing, "retained_watch_ticks": SAVED, "stable_ids": roots,
            "local_media_unchanged": True, "ffprobe_failure_and_manual_retry": True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    args.evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="async-startup-", dir=WORK) as scratch:
        result = exercise(args, Path(scratch))
    (args.evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
