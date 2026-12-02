# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Add, scan and remove a separate Shows library using stock Jellyfin Web."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from episodes import detail, items, report_stop, tree
from growing_ts import stage_web
from library_changed import sign_in_client
from library_scan import task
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


def dashboard(browser, admin):
    web_login(browser, admin)
    until("Administrator did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
    browser.invoke("Page.navigate", url=admin.origin + "/web/#/dashboard/libraries")
    until("Libraries dashboard did not load", lambda: browser.js(
        "[...document.querySelectorAll('button')].some(e=>e.checkVisibility() && e.innerText.includes('Scan All Libraries'))"))


def check_response(browser, path, previous):
    return until(f"{path} did not return success", lambda: browser.js("true") and next(
        (row for row in browser.network[previous:]
         if row["path"].lower() == path.lower() and row.get("status") == 204), None))


def add_from_web(browser, folder, *, name="Anime", kind="tvshows"):
    previous = len(browser.network)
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
    browser.insert("#txtDirectoryPickerPath", str(folder))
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--evidence", type=Path, required=True)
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

        def start():
            return rust_server(args.binary, port, data, media / "Movies", web, evidence, shows=media / "Shows")

        exercise(args, work, evidence, start, media)


if __name__ == "__main__":
    main()
