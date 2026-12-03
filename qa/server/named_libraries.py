# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Add, scan and remove a separate Shows library using stock Jellyfin Web."""

import argparse
import json
from pathlib import Path
import shutil
import sqlite3
import tempfile
from contextlib import closing
from urllib.parse import urlencode

from episodes import detail, items, report_stop, tree
from growing_ts import stage_web
from index_cache import ScanProbe
from library_changed import sign_in_client
from library_scan import task
from remux import read
from scan_outcomes import assert_status, outcome
from scan_stop import check_reaped, release_local, stage_copy
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal,
    create_accounts, expect_status, listen_port, rust_server, signal_item, until, web_login,
)
from user_data import prepare


def library_views(server):
    return {item["Name"]: item for item in items(server, "/UserViews")}


def layout(browser, path):
    controls = browser.js("""[...document.querySelectorAll('button,input,select,[role=menuitem]')]
        .filter(e=>e.checkVisibility()).map(e=>[e.tagName, e.id, e.className, e.title,
            e.getAttribute('aria-label'), e.innerText.trim().slice(0,120)])""")
    path.write_text(json.dumps(controls, indent=2) + "\n")


def control(browser, text, selector="button,[role=menuitem]"):
    browser.select(
        f"[...document.querySelectorAll({json.dumps(selector)})].find(e => e.checkVisibility() && "
        f"[e.innerText.trim(), e.title, e.getAttribute('aria-label')].includes({json.dumps(text)}))")


def dashboard(browser, admin, **credentials):
    web_login(browser, admin, **credentials)
    until("Administrator did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
    browser.invoke("Page.navigate", url=admin.origin + "/web/#/dashboard/libraries")
    until("Libraries dashboard did not load", lambda: browser.js(
        "[...document.querySelectorAll('button')].some(e=>e.checkVisibility() && e.innerText.includes('Scan All Libraries'))"))


def check_response(browser, path, previous):
    return until(f"{path} did not return success", lambda: browser.js("true") and next(
        (row for row in browser.network[previous:]
         if row["path"].lower() == path.lower() and row.get("status") == 204), None))


def add_from_web(browser, folder, *, name="Anime", kind="tvshows", selector=None):
    previous = len(browser.network)
    if selector:
        browser.click(selector)
    else:
        control(browser, "Add Media Library")
    browser.click("select")
    browser.js(f"""(() => {{
        const kind = {json.dumps(kind)};
        const select = [...document.querySelectorAll('select')].find(e=>e.checkVisibility()
            && [...e.options].some(o=>o.value === kind));
        select.value = kind;
        select.dispatchEvent(new Event('change', {{bubbles: true}}));
    }})()""")
    browser.js(f"""(() => {{
        const name = document.querySelector('#txtValue');
        name.value = {json.dumps(name)};
        name.dispatchEvent(new Event('input', {{bubbles: true}}));
    }})()""")
    browser.select("""[...document.querySelectorAll('button')].find(e=>e.checkVisibility() &&
        (e.classList.contains('btnAddFolder') || e.title === 'Add Folder'
         || e.getAttribute('aria-label') === 'Add Folder'))""")
    browser.click("#txtDirectoryPickerPath")
    browser.js("document.querySelector('#txtDirectoryPickerPath').select()")
    browser.invoke("Input.insertText", text=str(folder))
    browser.click("form:has(#txtDirectoryPickerPath) button[type=submit]", text="OK")
    browser.click("button.btnSubmit[type=submit]", text="OK")
    check_response(browser, "/Library/VirtualFolders", previous)


def remove_from_web(browser):
    previous = len(browser.network)
    browser.select("""[...document.querySelectorAll('button')].find(b=>b.checkVisibility() &&
        b.classList.contains('MuiIconButton-root') &&
        b.closest('[data-name="Anime"], .card, .MuiCard-root')?.innerText.includes('Anime'))""")
    control(browser, "Remove")
    control(browser, "Delete")
    check_response(browser, "/Library/VirtualFolders", previous)


def episode(server, library, number):
    rows = items(server, f"/Items?ParentId={library}&Recursive=true&IncludeItemTypes=Episode")
    return next((row for row in rows if row.get("IndexNumber") == number), None)


def prepare_anime(media):
    root = media / "Anime"
    season = root / "Aurora" / "Season 01"
    season.mkdir(parents=True)
    source = media / "Shows/Night Shift/Season 01/Night Shift S01E01.mp4"
    first = season / "Aurora S01E01.mp4"
    shutil.copyfile(source, first)
    return root, first


def viewer_flow(executable, work, evidence, server, episode_id):
    evidence.mkdir(exist_ok=True)
    with chromium(executable, work, evidence, server.origin) as browser:
        web_login(browser, server, OBSERVER, OBSERVER_PASSWORD)
        browser.click("a", text="Anime")
        assert not browser.js("[...document.querySelectorAll('a')].some(a=>a.checkVisibility() && a.innerText.trim()==='Shows')")
        browser.click("a", text="Aurora")
        browser.invoke("Page.navigate", url=server.origin + f"/web/#/details?id={episode_id}")
        browser.click(".btnPlayOrResume, .btnPlay")
        until("The added episode did not play in Web", lambda: (browser.time() or 0) > 1)
        browser.snap(evidence / "anime-playback.png")


def exercise(args, work, evidence, start, media):
    root, first = prepare_anime(media)
    result = {}
    with start() as admin:
        admin_id = admin.sign_in()
        viewer, viewer_id = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        base = {name: row["Id"] for name, row in library_views(admin).items()}
        movie = signal_item(admin)["Id"]
        show = tree(admin)
        report_stop(admin, movie, 1_200_000_000)
        saved = detail(admin, movie)["UserData"]
        expect_status(403, viewer.call, "/Library/VirtualFolders?name=Anime", {}, method="POST")
        obs = evidence / "add-scan"
        obs.mkdir(exist_ok=True)
        with chromium(args.chromium, work, obs, admin.origin) as browser:
            try:
                dashboard(browser, admin)
                add_from_web(browser, root)
                anime = until("Anime view was not published", lambda: library_views(admin).get("Anime"))
                assert anime["CollectionType"] == "tvshows" and anime["Id"] not in base.values()
                anime_id = anime["Id"]
                until("First Anime episode did not scan", lambda: episode(admin, anime_id, 1))
                until("Initial scan is still running", lambda: task(admin)["State"] == "Idle")
                second = first.with_name("Aurora S01E02.mp4")
                shutil.copyfile(first, second)
                previous = len(browser.network)
                control(browser, "Scan All Libraries")
                until("Dashboard Scan All Libraries did not start", lambda: browser.js("true") and any(
                    row["path"].lower().startswith("/scheduledtasks/running/") and row.get("status") == 204
                    for row in browser.network[previous:]))
                second_id = until("New Anime episode did not scan", lambda: episode(admin, anime_id, 2))["Id"]
            finally:
                layout(browser, obs / "controls.json")

        admin.call(f"/Users/{viewer_id}/Policy", {"EnableAllFolders": False, "EnabledFolders": [anime_id]})
        assert set(library_views(viewer)) == {"Anime"}
        expect_status(404, detail, viewer, movie)
        expect_status(404, viewer.call, f"/Items/{show['Departure']}/PlaybackInfo")
        viewer_flow(args.chromium, work, evidence / "viewer", viewer, second_id)

    with start() as admin:
        assert admin.sign_in() == admin_id
        assert library_views(admin)["Anime"]["Id"] == anime_id
        assert episode(admin, anime_id, 2)["Id"] == second_id
        assert set(library_views(viewer)) == {"Anime"}
        obs = evidence / "remove"
        obs.mkdir(exist_ok=True)
        with chromium(args.chromium, work, obs, admin.origin) as browser:
            try:
                dashboard(browser, admin)
                remove_from_web(browser)
            finally:
                layout(browser, obs / "controls.json")
        assert {name: row["Id"] for name, row in library_views(admin).items()} == base
        assert not library_views(viewer)
        expect_status(404, detail, admin, second_id)
        assert first.is_file() and second.is_file()
        assert detail(admin, movie)["UserData"] == saved and tree(admin) == show
    with start() as admin:
        admin.sign_in()
        assert {name: row["Id"] for name, row in library_views(admin).items()} == base
        assert detail(admin, movie)["UserData"] == saved
    result.update(anime_id=anime_id, new_episode_id=second_id, existing_library_ids=base,
                  existing_movie_ticks=saved["PlaybackPositionTicks"], restarted=True, removed=True)
    (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")


def add_during_scan(args, work, media, web, data, port, evidence):
    movies, shows = media / "Movies", media / "Shows"
    probe = ScanProbe(work, probe_flag="-show_streams")

    def start():
        return rust_server(args.binary, port, data, movies, web, evidence, env=probe.env)

    def add_url(name, root):
        return "/Library/VirtualFolders?" + urlencode({
            "name": name, "collectionType": "tvshows", "paths": str(root), "refreshLibrary": "true",
        })

    with start() as admin:
        admin.sign_in()
        viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        original = library_views(viewer)["Movies"]["Id"]
        movie = signal_item(admin)["Id"]
        report_stop(admin, movie, 1_200_000_000)
        previous = task(admin).get("LastExecutionResult")
        with chromium(args.chromium, work, evidence, admin.origin) as browser:
            dashboard(browser, admin)
            stage_copy(movies, "Busy Add Gate.mp4")
            probe.hold.write_text("Busy Add Gate.mp4")
            control(browser, "Scan All Libraries")
            first = until("Movies scan did not stop at its probe gate", probe.stopped_worker)
            try:
                expect_status(403, viewer.call, add_url("Shows", shows), {}, method="POST")
                add_from_web(browser, shows, name="Shows")
                assert task(admin)["State"] == "Running" and probe.stopped_worker() == first
                view = library_views(viewer)["Shows"]["Id"]
                assert not episode(viewer, view, 1)
                expect_status(409, admin.call, add_url("shows", movies), {}, method="POST")
                expect_status(409, admin.call, add_url("Same Path", shows), {}, method="POST")
                browser.snap(evidence / "shows-added-while-movies-probe-held.png")
                probe.hold.write_text("Night Shift S01E01.mp4")
            finally:
                release_local(probe, first)
            second = until("The queued scan did not reach Shows", lambda: (
                pid if (pid := probe.stopped_worker()) and pid != first else None))
            try:
                scanning = task(admin)
                first_result = scanning["LastExecutionResult"]
                assert scanning["State"] == "Running" and first_result != previous
                assert_status(first_result, "Completed")
                check_reaped(first)
                assert library_views(viewer)["Shows"]["Id"] == view
                assert any(row["Name"] == "Busy Add Gate" for row in items(viewer,
                           f"/Items?ParentId={original}"))
            finally:
                release_local(probe, second)
            finished = until("The automatic follow-up did not finish", lambda: outcome(admin, first_result))
            assert_status(finished, "Completed")
            check_reaped(second)
            added = episode(viewer, view, 1)["Id"]

    with start() as admin:
        admin.sign_in()
        assert library_views(viewer)["Shows"]["Id"] == view
        assert library_views(viewer)["Movies"]["Id"] == original
        assert signal_item(admin)["Id"] == movie and detail(admin, movie)["UserData"]["PlaybackPositionTicks"] == 1_200_000_000
        assert episode(viewer, view, 1)["Id"] == added
        for item, path in (
            (movie, next(movies.rglob("Signal*.mp4"))),
            (added, shows / "Night Shift/Season 01/Night Shift S01E01.mp4"),
        ):
            source, = viewer.call(f"/Items/{item}/PlaybackInfo")["MediaSources"]
            assert source["SupportsDirectPlay"]
            uri = f"{viewer.origin}/Videos/{item}/stream.mp4?Static=true"
            with path.open("rb") as file:
                assert read(uri, Authorization=viewer.auth, Range="bytes=0-63") == file.read(64)
    with closing(sqlite3.connect(data / "server.db")) as db:
        assert db.execute("SELECT name FROM managed_libraries").fetchall() == [("Shows",)]
    log = (evidence / "rust-server.log").read_text()
    assert log.count("Validating media library") == 2
    result = {"movie": movie, "movies": original, "shows": view, "first_episode": added,
              "passes": [first_result, finished], "startup_after_restart": True}
    (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--during-scan", action="store_true")
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="named-libraries-", dir=WORK) as scratch:
        work = Path(scratch)
        media = work / "media"
        prepare(media)
        web = stage_web(work)
        data, port = work / "db", listen_port()
        create_accounts(args.binary, data, admin=True)

        if args.during_scan:
            add_during_scan(args, work, media, web, data, port, evidence)
            return

        def start():
            return rust_server(args.binary, port, data, media / "Movies", web, evidence, shows=media / "Shows")

        exercise(args, work, evidence, start, media)


if __name__ == "__main__":
    main()
