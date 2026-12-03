# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Exercise provider saves and Stop during a held warm startup in stock Web."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile
import time

from episodes import detail, report_stop
from growing_ts import stage_web
from index_cache import ScanProbe
from library_scan import task
from named_libraries import check_response, dashboard, episode
from scan_outcomes import click_run
from scan_stop import StopTrace, check_reaped, click_stop, release_local
from series_metadata import manage_anime
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, rust_server, until,
)

SAVE = "/Library/VirtualFolders/LibraryOptions"
TASKS = "/web/#/dashboard/tasks"
SAVED = 240_000_000


def save(browser, *, change=None):
    manage_anime(browser)
    until("Provider choices did not load", lambda: browser.js(
        "Boolean(document.querySelector('.dlg-libraryeditor .chkMetadataFetcher'))"))
    if change:
        kind, provider = change
        browser.click(f'.dlg-libraryeditor [data-type="{kind}"] label:has(input[data-pluginname="{provider}"])')
    before = len(browser.network)
    started = time.monotonic()
    browser.click(".dlg-libraryeditor .btnSubmit")
    result = until("Web did not send the save", lambda: browser.js("true") and next(
        (row for row in browser.network[before:] if row["path"].lower() == SAVE.lower()), None))
    assert result["status"] == 204, result
    return round((time.monotonic() - started) * 1000)


def episode_numbers(server, library):
    route = f"/Items?ParentId={library}&Recursive=true&IncludeItemTypes=Episode"
    return sorted(item["IndexNumber"] for item in server.call(route)["Items"])


def providers(server):
    folder, = server.call("/Library/VirtualFolders")
    return {row["Type"]: row["MetadataFetchers"] for row in folder["LibraryOptions"]["TypeOptions"]}


def execution(server, status):
    def finished():
        scan = task(server)
        result = scan.get("LastExecutionResult")
        return result if scan["State"] == "Idle" and result and result["Status"] == status else None
    return until(f"Scan did not become idle with {status}", finished)


def exercise(binary, work):
    anime, data, extra = (work / name for name in ("Anime", "db", "extra"))
    series = anime / "Copper Orbit"
    series.mkdir(parents=True)
    extra.mkdir()
    first = series / "Copper Orbit S01E01.mp4"
    fixture.render("-f", "lavfi", "-i", "color=blue:s=160x90:r=4", "-t", "330",
                   "-c:v", "libx264", "-threads", "1", first)
    create_accounts(binary, data, admin=True)
    web = stage_web(work)
    probe = ScanProbe(work, probe_flag="-show_streams")
    env = {key: value for key, value in probe.env.items() if not key.startswith("JELLYFIN_RS_")}
    env.update(HTTPS_PROXY="http://127.0.0.1:0", https_proxy="http://127.0.0.1:0",
               NO_PROXY="localhost,127.0.0.1", no_proxy="localhost,127.0.0.1")
    port = listen_port()

    def start(label, *, wait=True):
        output = work / label
        output.mkdir()
        return output, rust_server(binary, port, data, None, web, output, env=env,
                                   wait_for_catalog=wait)

    _, registered = start("registration")
    with registered as admin:
        admin.sign_in()
        admin.call("/Library/VirtualFolders?name=Anime&collectionType=tvshows",
                   {"LibraryOptions": {"PathInfos": [{"Path": str(anime)}]}})
        library, = admin.call("/Library/VirtualFolders")
        identity = library["ItemId"]

    def enable_anilist(admin):
        admin.call(SAVE, {"Id": identity, "LibraryOptions": {"TypeOptions": [
            {"Type": "Series", "MetadataFetchers": ["AniList"]}]}})

    _, seeded = start("seed")
    with seeded as admin:
        admin.sign_in()
        enable_anilist(admin)
        initial = episode(admin, identity, 1)["Id"]
        viewer = fixture.Server(port)
        viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
        report_stop(viewer, initial, SAVED)
        assert detail(viewer, initial)["UserData"]["PlaybackPositionTicks"] == SAVED

    def warm(label, filename):
        path = series / filename
        shutil.copyfile(first, path)
        probe.hold.write_text(path.name)
        return start(label, wait=False)

    result = {}
    cases = [
        ("save", "Copper Orbit - 012.mp4", ("Series", "AniList"), False, [1]),
        ("queued", "Copper Orbit - 014.mp4", ("Series", "AniList"), True, [1, 2]),
        ("stop", "Copper Orbit S01E03.mp4", None, False, [1, 2]),
    ]
    for label, filename, change, queued, expected in cases:
        if queued:
            shutil.copyfile(first, series / "Copper Orbit S01E02.mp4")
        output, running = warm(label, filename)
        with running as admin:
            admin.sign_in()
            pid = until("Warm startup did not reach the FFprobe gate", probe.stopped_worker)
            try:
                scan = task(admin)
                assert scan["State"] == "Running"
                endpoint = f"/ScheduledTasks/Running/{scan['Id']}"
                assert detail(viewer, initial)["UserData"]["PlaybackPositionTicks"] == SAVED
                if label == "save":
                    body = {"Id": identity, "LibraryOptions": {"PathInfos": [
                        {"Path": str(anime)}, {"Path": str(extra)}]}}
                    expect_status(409, admin.call, SAVE, body)
                    expect_status(403, viewer.call, SAVE, {"Id": identity, "LibraryOptions": {}})
                if queued:
                    for _ in range(3):
                        admin.call(endpoint, method="POST")
                    assert probe.stopped_worker() == pid
                with chromium(shutil.which("chromium"), output, output, admin.origin,
                              browser_type=StopTrace, final_snapshot=False) as browser:
                    dashboard(browser, admin)
                    result[f"{label}_save_ms"] = save(browser, change=change)
                    if change is None:
                        assert probe.stopped_worker() == pid and task(admin)["State"] == "Running"
                        browser.invoke("Page.navigate", url=admin.origin + TASKS)
                        click_stop(browser)
                    if queued:
                        execution(admin, "Completed")
                    else:
                        execution(admin, "Cancelled")
                    check_reaped(pid)
                    assert episode_numbers(admin, identity) == expected
                    if label == "save":
                        assert providers(admin)["Series"] == []
                        assert "INFO Validating media library" not in (output / "rust-server.log").read_text()
                        browser.invoke("Page.navigate", url=admin.origin + TASKS)
                        before = len(browser.network)
                        click_run(browser)
                        check_response(browser, endpoint, before)
                        execution(admin, "Completed")
                        assert episode_numbers(admin, identity) == expected
                    if queued:
                        assert providers(admin)["Series"] == []
                assert detail(viewer, initial)["UserData"]["PlaybackPositionTicks"] == SAVED
                if label == "save":
                    (series / filename).unlink()
                    enable_anilist(admin)
            finally:
                release_local(probe, pid)
        log = (output / "rust-server.log").read_text()
        assert log.count("Initial library scan finished status=Cancelled") == 1
        assert log.count("INFO Validating media library") == int(queued or label == "save")
        assert log.count("INFO Scheduled library scan queued after startup reconciliation") == int(queued)
        assert all("provider_requests=0" in row for row in log.splitlines() if "provider_requests=" in row)
        result[label] = {"startup": "Cancelled", "online_passes": int(queued or label == "save"),
                         "episodes": expected, "resume_ticks": SAVED}
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="startup-providers-") as run:
        print(json.dumps(exercise(args.binary.resolve(), Path(run)), indent=2))


if __name__ == "__main__":
    main()
