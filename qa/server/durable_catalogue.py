# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Verify upgrade, incremental episodes and warm catalogue reconciliation in Docker."""

import argparse
from collections import Counter
from contextlib import closing
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import time
from types import SimpleNamespace
from urllib.parse import urlencode

from async_startup import idle, play_range, running, stopped_probe
from docker_image import docker
from episodes import detail, items, report_stop
from library_changed import LibraryTrace, sign_in_client
from library_scan import queue_scan, task
from named_libraries import episode, library_views
from scan_outcomes import outcome
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, WORK, chromium, cleanup_on_signal, expect_status, fixture,
    render_assets, signal_item, until, web_login,
)


SAVED = 1_200_000_000
SECOND = "Night Shift S01E02.mp4"
GATE = "00 New Feature.mp4"


def wrapper(qa):
    folder = qa / "bin"
    folder.mkdir()
    script = folder / "ffprobe"
    script.write_text(r"""#!/bin/sh
streams=
for arg do
    if [ "$arg" = "-show_streams" ]; then streams=yes; fi
    source=$arg
done
if [ "$streams" = "yes" ]; then
    printf '%s\n' "${source##*/}" >> /qa/media-probes
    if [ -r /qa/hold ] && [ "${source##*/}" = "$(cat /qa/hold)" ]; then
        printf '%s\n' "$$" > /qa/probe.pid
        kill -STOP "$$"
    fi
fi
exec /usr/lib/jellyfin-ffmpeg/ffprobe "$@"
""")
    script.chmod(0o755)


def add_library(admin, name, kind):
    query = urlencode(dict(name=name, collectionType=kind, paths=f"/library/{name}", refreshLibrary="false"))
    admin.call(f"/Library/VirtualFolders?{query}", {}, method="POST")


def movie(server, title):
    found, = items(server, f"/Items?Recursive=true&IncludeItemTypes=Movie&{urlencode({'SearchTerm': title})}")
    assert found["Name"] == title
    return found


def listing(browser):
    return browser.js("[...document.querySelectorAll('.listItem[data-type=Episode]')]"
                      ".filter(row=>row.checkVisibility()).map(row=>row.dataset.id)")


def open_season(browser, row):
    browser.click("a", text="Shows")
    browser.click(f"a[href*='{row['SeriesId']}']", text="Night Shift")
    browser.click(f"a[href*='{row['SeasonId']}']", text="Season 1")
    until("Verified first episode was not visible", lambda: listing(browser) == [row["Id"]])


def exercise(args, work):
    media, data, transcodes, qa = (work / name for name in ("media", "db", "transcodes", "probe"))
    signal = render_assets(media, True)
    second_movie = media / "Movies/Second Feature (2025).mp4"
    for directory in (data, transcodes, qa):
        directory.mkdir()
    wrapper(qa)
    season = next((media / "Shows").rglob("Season 01"))
    first_file = next(season.glob("*S01E01.mp4"))
    backup = qa / "held-episode"
    gate, pid_file, counts = (qa / name for name in ("hold", "probe.pid", "media-probes"))
    mounts = [
        "--mount", f"type=bind,source={data},target=/data",
        "--mount", f"type=bind,source={transcodes},target=/transcodes",
        "--mount", f"type=bind,source={media},target=/library,readonly",
        "--mount", f"type=bind,source={qa},target=/qa",
    ]
    for user, password, flags in [(fixture.USER, fixture.PASSWORD, ["--admin"]), (OBSERVER, OBSERVER_PASSWORD, [])]:
        docker("run", "--rm", "-i", "--pull", "never", "--user", f"{os.getuid()}:{os.getgid()}",
               *mounts, args.legacy, "add-user", *flags, user, input=password + "\n", stdout=subprocess.DEVNULL)
    legacy = SimpleNamespace(image=args.legacy, evidence=args.evidence)
    with running(legacy, mounts, "legacy") as (admin, _, server_id, _):
        add_library(admin, "Movies", "movies")
        add_library(admin, "Shows", "tvshows")
        roots = {name: row["Id"] for name, row in library_views(admin).items()}
        viewer, viewer_id = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        set_access = f"/Users/{viewer_id}/Policy"
        admin.call(set_access, {"EnableAllFolders": False, "EnabledFolders": [roots["Shows"]]})
        queue_scan(admin)
        assert until("Legacy scan did not finish", lambda: outcome(admin))["Status"] == "Completed"
        original = signal_item(admin)["Id"]
        replaced = movie(admin, "Second Feature")["Id"]
        first = episode(viewer, roots["Shows"], 1)
        removed = episode(viewer, roots["Shows"], 3)["Id"]
        report_stop(admin, original, SAVED)
        admin.call(f"/UserFavoriteItems/{original}", {}, method="POST")
        viewer.call(f"/UserFavoriteItems/{first['Id']}", {}, method="POST")
    with closing(sqlite3.connect(data / "server.db")) as db:
        assert db.execute("PRAGMA user_version").fetchone() == (6,)
    first_id = first["Id"]

    def arm(filename):
        gate.write_text(filename)
        pid_file.unlink(missing_ok=True)
        counts.write_text("")

    def held(name):
        return until("Media probe did not reach the gate", lambda: stopped_probe(name, pid_file))

    def release(name, pid):
        gate.unlink()
        docker("exec", name, "sh", "-c", 'kill -CONT "$1"', "--", str(pid))

    def probes():
        return Counter(counts.read_text().splitlines())

    arm(SECOND)
    with running(args, mounts, "cold") as (admin, name, restored, _):
        assert restored == server_id
        held(name)
        assert task(admin)["State"] == "Running"
        viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        assert episode(viewer, roots["Shows"], 1)["Id"] == first_id
        assert not episode(viewer, roots["Shows"], 2)
        assert detail(viewer, first_id)["UserData"]["IsFavorite"]
        assert detail(viewer, first["SeasonId"])["SeriesId"] == first["SeriesId"]
        assert [row["Id"] for row in items(viewer, f"/Shows/NextUp?SeriesId={first['SeriesId']}")] == [first_id]
        admin.call(set_access, {"EnableAllFolders": False, "EnabledFolders": [roots["Movies"]]})
        expect_status(404, viewer.call, f"/Items/{first_id}/PlaybackInfo")
        expect_status(404, viewer.call, f"/Items/{first_id}/Images/Primary")
        admin.call(set_access, {"EnableAllFolders": False, "EnabledFolders": [roots["Shows"]]})
        with chromium(args.chromium, work, args.evidence, viewer.origin) as browser:
            web_login(browser, viewer, OBSERVER, OBSERVER_PASSWORD)
            open_season(browser, first)
            browser.click(f".listItem[data-id='{first_id}'] .listItemImageButton")
            still_playing = until("Stock Web could not play the first verified episode", lambda: (
                seconds if (seconds := browser.time() or 0) > 1 else None))
            assert task(admin)["State"] == "Running" and stopped_probe(name, pid_file)
            browser.snap(args.evidence / "early-episode.png")
    assert "status=Aborted" in (args.evidence / "cold.log").read_text()
    with closing(sqlite3.connect(data / "server.db")) as db:
        assert db.execute("PRAGMA user_version").fetchone() == (7,)
        saved = {row[0] for row in db.execute("SELECT item_id FROM catalogue_v1 WHERE library_id = ?", (roots["Shows"],))}
        assert saved == {roots["Shows"], first["SeriesId"], first["SeasonId"], first_id}

    arm(SECOND)
    with running(args, mounts, "warm-partial") as (admin, name, _, recovered_timing):
        pid = held(name)
        viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        play_range(viewer, first_id, first_file)
        assert first_file.name not in probes()
        with chromium(args.chromium, work, args.evidence, viewer.origin, browser_type=LibraryTrace) as browser:
            web_login(browser, viewer, OBSERVER, OBSERVER_PASSWORD)
            open_season(browser, first)
            assert task(admin)["State"] == "Running"
            release(name, pid)
            idle(admin)
            successor = episode(viewer, roots["Shows"], 2)["Id"]
            sent = until("No LibraryChanged for new episodes", lambda: browser.js("true") and next(
                (event for event in browser.library_events if successor in event["frame"]["Data"]["ItemsAdded"]), None),
                timeout=39)
            assert first["SeasonId"] in sent["frame"]["Data"]["FoldersAddedTo"]
            until("Open Web season observation did not finish", lambda: (
                successor in listing(browser) or time.monotonic() >= sent["time"] + 6), timeout=10)
            after = [row["path"] for row in browser.requests if row["time"] >= sent["time"]]
            visible_after_event = listing(browser)
            browser.snap(args.evidence / "open-season-after-event.png")
            browser.invoke("Page.reload")
            until("Fresh season did not show all ordered episodes", lambda: listing(browser) == [first_id, successor, removed])
        viewer.call(f"/UserPlayedItems/{first_id}", {}, method="POST")
        assert [row["Id"] for row in items(viewer, f"/Shows/NextUp?SeriesId={first['SeriesId']}")] == [successor]

    fixture.render("-f", "lavfi", "-i", "testsrc2=s=160x90:r=15", "-t", "4",
                   "-c:v", "libx264", "-pix_fmt", "yuv420p", "-threads", "1", str(backup.with_suffix(".mp4")))
    backup.with_suffix(".mp4").replace(second_movie)
    shutil.copyfile(first_file, media / "Movies" / GATE)
    next(season.glob("*S01E03.mp4")).unlink()
    arm(GATE)
    with running(args, mounts, "reconcile") as (admin, name, _, warm_timing):
        pid = held(name)
        viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        play_range(admin, original, signal)
        play_range(viewer, first_id, first_file)
        expect_status(404, viewer.call, f"/Items/{original}/PlaybackInfo")
        expect_status(409, admin.call, f"/Items/{replaced}/PlaybackInfo")
        expect_status(409, admin.call, f"/Videos/{replaced}/stream.mp4?Static=true")
        expect_status(409, viewer.call, f"/Items/{removed}/PlaybackInfo")
        release(name, pid)
        idle(admin)
        assert probes() == Counter({GATE: 1, second_movie.name: 1}), probes()
        assert movie(admin, "Second Feature")["Id"] == replaced
        assert detail(admin, replaced)["RunTimeTicks"] < 50_000_000
        play_range(admin, replaced, second_movie)
        assert movie(admin, "00 New Feature")
        expect_status(404, viewer.call, f"/Items/{removed}")
        assert detail(admin, original)["UserData"]["IsFavorite"]
        assert detail(admin, original)["UserData"]["PlaybackPositionTicks"] == SAVED

    missing = work / "offline"
    (media / "Shows").rename(missing)
    (media / "Shows").mkdir()
    counts.write_text("")
    with running(args, mounts, "offline") as (admin, _, _, _):
        idle(admin)
        viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        assert episode(viewer, roots["Shows"], 1)["Id"] == first_id
        expect_status(409, viewer.call, f"/Items/{first_id}/PlaybackInfo")
        expect_status(404, viewer.call, f"/Items/{first_id}/Images/Primary")
        assert not probes()
        (media / "Shows").rmdir()
        missing.rename(media / "Shows")
        play_range(viewer, first_id, first_file)
        expect_status(404, viewer.call, f"/Items/{removed}")
        admin.call("/Library/VirtualFolders?name=Shows&refreshLibrary=false", method="DELETE")
        add_library(admin, "Shows", "tvshows")
        assert not episode(viewer, roots["Shows"], 1)
        expect_status(404, viewer.call, f"/Items/{first_id}")
    with closing(sqlite3.connect(data / "server.db")) as db:
        assert db.execute("SELECT count(*) FROM catalogue_v1 WHERE library_id = ?", (roots["Shows"],)).fetchone() == (0,)
        db.execute("UPDATE catalogue_v1 SET payload = X'FF' WHERE item_id = ?", (replaced,))
        db.commit()
    counts.write_text("")
    with running(args, mounts, "corrupt-row") as (admin, _, _, _):
        idle(admin)
        assert movie(admin, "Second Feature")["Id"] == replaced
        assert probes()[second_movie.name] == 1 and probes()[signal.name] == 0
    assert "unreadable catalogue records" in (args.evidence / "corrupt-row.log").read_text()
    assert not list(transcodes.iterdir())
    return {"image": args.image, "legacy": args.legacy, "early_episode_seconds": still_playing,
            "partial_restart": recovered_timing, "warm_reconcile": warm_timing,
            "visible_after_notification": visible_after_event, "requests_after_notification": after,
            "notification_added": sent["frame"]["Data"]["ItemsAdded"],
            "reconcile_probes": [GATE, second_movie.name], "retained_watch_ticks": SAVED}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image")
    parser.add_argument("--legacy", required=True)
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    args.evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="durable-catalogue-", dir=WORK) as temporary:
        result = exercise(args, Path(temporary))
    (args.evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
