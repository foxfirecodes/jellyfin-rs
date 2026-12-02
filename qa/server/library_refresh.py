# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay one library's stock Web Scan library action against an isolated server."""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from urllib.parse import parse_qs, urlencode, urlsplit

from async_startup import docker, hold_probe, idle, logs, play_range, running, stopped_probe
from durable_catalogue import listing
from episodes import detail
from library_changed import sign_in_client
from library_scan import task
from named_libraries import control, dashboard, episode, library_views, prepare_anime
from smoke import (
    Browser, OBSERVER, OBSERVER_PASSWORD, WORK, chromium, cleanup_on_signal,
    expect_status, fixture, signal_item, until, upstream,
)


class Trace(Browser):
    def __init__(self, *args):
        super().__init__(*args)
        self.refreshes = []

    def observe(self, message):
        super().observe(message)
        if message.get("method") == "Network.requestWillBeSent":
            request = message["params"]["request"]
            url = urlsplit(request["url"])
            if request["method"] == "POST" and url.path.lower().endswith("/refresh"):
                self.refreshes.append({"path": url.path, "options": {
                    key.lower(): values[0] for key, values in parse_qs(url.query).items()
                    if key.lower() in {"recursive", "imagerefreshmode", "metadatarefreshmode",
                                       "replaceallimages", "replaceallmetadata", "regeneratetrickplay"}
                }})


def click_scan(browser, name):
    start = len(browser.network)
    browser.select(fr"""[...document.querySelectorAll('button.MuiIconButton-root')].find(
        e => e.checkVisibility() &&
        e.closest('.card, .MuiCard-root')?.innerText.split('\n').includes({json.dumps(name)}))""")
    control(browser, "Scan library")
    # The same menu on pinned Web can transition through the regular refresh dialog.
    def action():
        if browser.js("document.querySelector('#selectMetadataRefreshMode')?.checkVisibility()"):
            return "dialog"
        return "posted" if browser.refreshes else None
    if until("The library action did not open or submit", action) == "dialog":
        browser.click(".formDialogFooter button", text="Refresh")
    until("The library action did not post a refresh", lambda: browser.js("true") and browser.refreshes)
    request = browser.refreshes[-1]
    response = until("The library action did not return", lambda: browser.js("true") and next(
        (row for row in browser.network[start:] if row["path"].lower() == request["path"].lower()
         and "status" in row), None))
    return request | {"status": response["status"]}


def register(admin, root, mount):
    route = "/Library/VirtualFolders?" + urlencode({
        "name": "Anime", "collectionType": "tvshows", "paths": f"{mount}/{root.name}",
        "refreshLibrary": "false",
    })
    config = {"EnableRealtimeMonitor": False, "EnableInternetProviders": False,
              "DisabledMetadataFetchers": ["TheMovieDb"], "DisabledImageFetchers": ["TheMovieDb"]}
    admin.call(route, {"LibraryOptions": config})
    idle(admin)
    admin.call("/Library/Refresh", method="POST")
    anime = library_views(admin)["Anime"]["Id"]
    first = until("Initial Anime episode did not index", lambda: episode(admin, anime, 1))
    idle(admin)
    return anime, first["Id"]


def movie(admin, root, title):
    rows = admin.call("/Items?" + urlencode({
        "ParentId": root, "IncludeItemTypes": "Movie", "Recursive": "true", "SearchTerm": title
    }))["Items"]
    return next((item for item in rows if item["Name"] == title), None)


@contextmanager
def server(args, work, media):
    if args.pinned:
        with upstream(work, media) as (admin, _):
            yield admin, None, None
        return
    data, scratch, qa = (work / part for part in ("data", "transcodes", "probe"))
    for path in (data, scratch, qa):
        path.mkdir()
    hold_probe(qa)
    mounts = [
        "--mount", f"type=bind,src={data},dst=/data",
        "--mount", f"type=bind,src={scratch},dst=/transcodes",
        "--mount", f"type=bind,src={media},dst=/library,readonly",
        "--mount", f"type=bind,src={qa},dst=/qa",
    ]
    for user, password, flags in [(fixture.USER, fixture.PASSWORD, ["--admin"]), (OBSERVER, OBSERVER_PASSWORD, [])]:
        docker("run", "--rm", "-i", "--pull", "never", "--user", f"{os.getuid()}:{os.getgid()}",
               *mounts, args.image, "add-user", *flags, user, input=password + "\n",
               stdout=subprocess.DEVNULL)
    with running(args, mounts, "scoped") as (admin, name, _, _):
        for title, kind in [("Movies", "movies"), ("Shows", "tvshows")]:
            route = "/Library/VirtualFolders?" + urlencode({
                "name": title, "collectionType": kind, "paths": f"/library/{title}",
                "refreshLibrary": "false",
            })
            admin.call(route, {})
        yield admin, name, qa


def run(args, work):
    media = work / "media"
    fixture.make_assets(media)
    root, first = prepare_anime(media)
    with server(args, work, media) as (admin, name, qa):
        anime, first_id = register(admin, root, "/media" if args.pinned else "/library")
        movies = library_views(admin)["Movies"]["Id"]
        signal_movie = signal_item(admin)["Id"]
        initial_task = task(admin)
        if not args.pinned and not args.expect_unsupported:
            admin.call(f"/UserFavoriteItems/{first_id}", {})
        with chromium(args.chromium, work, args.evidence, admin.origin, browser_type=Trace) as browser:
            dashboard(browser, admin)
            shutil.copyfile(first, first.with_name("Aurora S01E02.mp4"))
            shutil.copyfile(first, media / "Movies/Other Feature.mp4")
            prior_log = logs(name) if name else ""
            result = click_scan(browser, "Anime")
            assert result["path"].lower() == f"/items/{anime}/refresh"
            assert result["status"] == (501 if args.expect_unsupported else 204), result
            if args.expect_unsupported:
                return result
            second = until("The Anime-only scan did not index episode 2", lambda: episode(admin, anime, 2))
            if name:
                finished = until("The Anime-only scan did not finish", lambda: (
                    current if f"Item refresh finished item={anime} result=completed"
                    in (current := logs(name).removeprefix(prior_log)) else None))
                assert 'Library scan started library="Movies"' not in finished
            assert episode(admin, anime, 1)["Id"] == first_id
            assert movie(admin, movies, "Other Feature") is None
            assert task(admin)["State"] == "Idle"
            assert task(admin).get("LastExecutionResult") == initial_task.get("LastExecutionResult")
            result.update(episode=second["Id"], other_library_unchanged=True, scheduled_task_unchanged=True)
            browser.snap(args.evidence / "anime-library-action.png")
            browser.invoke("Page.navigate", url=admin.origin + "/web/#/home")
            browser.click("a", text="Anime")
            browser.click(f"a[href*='{second['SeriesId']}']")
            browser.click(f"a[href*='{second['SeasonId']}']")
            until("The new episode did not appear in the season", lambda: second["Id"] in listing(browser))
            browser.snap(args.evidence / "anime-episode-visible.png")
        if not args.pinned:
            viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
            result["overlap"] = check_overlap(admin, viewer, media, first, movies, anime, name, qa, signal_movie)
            assert detail(admin, first_id)["UserData"]["IsFavorite"]
            play_range(admin, second["Id"], first.with_name("Aurora S01E02.mp4"))
        return result


def check_overlap(admin, viewer, media, first, movies, anime, name, qa, signal_movie):
    anime_scan = f"/Items/{anime}/Refresh?MetadataRefreshMode=Default&ImageRefreshMode=Default"
    movie_scan = f"/Items/{movies}/Refresh?MetadataRefreshMode=Default&ImageRefreshMode=Default"
    signal_refresh = f"/Items/{signal_movie}/Refresh?MetadataRefreshMode=Default&ImageRefreshMode=Default"
    expect_status(403, viewer.call, anime_scan, method="POST")
    expect_status(501, admin.call, anime_scan + "&ReplaceAllMetadata=true", method="POST")
    prior_log = logs(name)
    third = first.with_name("Aurora S01E03.mp4")
    shutil.copyfile(first, third)
    gate, pid_file = qa / "hold", qa / "probe.pid"
    gate.write_text(third.name)
    admin.call(anime_scan, method="POST")
    pid = until("Scoped Anime scan did not reach its held probe", lambda: stopped_probe(name, pid_file))
    fourth = first.with_name("Aurora S01E04.mp4")
    try:
        shutil.copyfile(first, fourth)
        admin.call(anime_scan, method="POST")
        admin.call(anime_scan, method="POST")
        admin.call(movie_scan, method="POST")
        admin.call(signal_refresh, method="POST")
        assert stopped_probe(name, pid_file) == pid
        assert movie(admin, movies, "Other Feature") is None
        assert task(admin)["State"] == "Idle"
    finally:
        gate.unlink(missing_ok=True)
        docker("exec", name, "sh", "-c", 'kill -CONT "$1"', "--", str(pid))

    def complete():
        result = logs(name).removeprefix(prior_log)
        if result.count(f"Item refresh finished item={anime} result=completed") != 2:
            return None
        if f"Item refresh finished item={movies} result=completed" not in result:
            return None
        if f"Item refresh finished item={signal_movie} result=" not in result:
            return None
        return result

    finished = until("The scoped follow-up, movie scan, or item refresh did not finish", complete)
    assert finished.count(f"Item refresh coalesced item={anime} mode=Scan") == 1
    assert episode(admin, anime, 3) and episode(admin, anime, 4)
    assert movie(admin, movies, "Other Feature")
    assert not stopped_probe(name, pid_file)

    shutil.copyfile(first, media / "Movies/Scan All Feature.mp4")
    before = task(admin).get("LastExecutionResult")
    admin.call(f"/ScheduledTasks/Running/{task(admin)['Id']}", method="POST")
    until("Scan All did not discover its new movie", lambda: movie(admin, movies, "Scan All Feature"))
    idle(admin)
    assert task(admin)["LastExecutionResult"] != before
    return {"anime_passes": 2, "duplicate_coalesced": True, "other_scoped_scan": True,
            "queued_movie_refresh": True, "scan_all": True, "viewer_forbidden": True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", nargs="?")
    parser.add_argument("--pinned", action="store_true")
    parser.add_argument("--expect-unsupported", action="store_true")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    if not args.pinned and not args.image:
        parser.error("supply the Rust server image or use --pinned")
    args.evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="scoped-refresh-", dir=WORK) as scratch:
        result = run(args, Path(scratch))
    (args.evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
