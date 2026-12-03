# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Add and remove a second folder on a stock Web Shows library."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from episodes import detail, items, report_stop, tree
from growing_ts import stage_web
from library_changed import sign_in_client
from library_scan import task
from named_libraries import check_response, control, dashboard, layout, library_views, prepare_anime
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, rust_server, until, web_login,
)


def locations(admin):
    return next(row["Locations"] for row in admin.call("/Library/VirtualFolders") if row["Name"] == "Shows")


def manage(browser, admin, evidence):
    dashboard(browser, admin)
    browser.select("""[...document.querySelectorAll('button')].find(b=>b.checkVisibility() &&
        b.classList.contains('MuiIconButton-root') &&
        b.closest('[data-name="Shows"], .card, .MuiCard-root')?.innerText.includes('Shows'))""")
    layout(browser, evidence / "library-menu.json")
    control(browser, "Manage library")
    until("Manage library form did not open", lambda: browser.js(
        "[...document.querySelectorAll('button')].some(b => b.checkVisibility() && "
        "(b.classList.contains('btnAddFolder') || b.title === 'Add Folder' || b.getAttribute('aria-label') === 'Add Folder'))"))
    layout(browser, evidence / "library-form.json")


def add(browser, admin, evidence, folder):
    manage(browser, admin, evidence)
    browser.select("""[...document.querySelectorAll('button')].find(b=>b.checkVisibility() &&
        (b.classList.contains('btnAddFolder') || b.title === 'Add Folder' || b.getAttribute('aria-label') === 'Add Folder'))""")
    browser.insert("#txtDirectoryPickerPath", str(folder))
    before = len(browser.network)
    browser.click("form:has(#txtDirectoryPickerPath) button[type=submit]", text="OK")
    check_response(browser, "/Library/VirtualFolders/Paths", before)
    until("Stock Web did not save the added location", lambda: str(folder) in locations(admin))


def remove(browser, admin, evidence, folder):
    manage(browser, admin, evidence)
    folder_text = json.dumps(str(folder))
    browser.select(f"""[...document.querySelectorAll('button.btnRemovePath')].find(b => b.checkVisibility() &&
        b.closest('.listItem, li, .MuiListItem-root')?.innerText.includes({folder_text}))""")
    layout(browser, evidence / "remove-dialog.json")
    control(browser, "Delete")
    until("Stock Web did not remove the location", lambda: str(folder) not in locations(admin))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="library-locations-") as scratch:
        work = Path(scratch)
        media, data = work / "media", work / "db"
        fixture.make_assets(media)
        arrival = media / "Shows/Night Shift/Season 01/Night Shift S01E01.mp4"
        extended = work / "arrival.mp4"
        fixture.render("-stream_loop", "-1", "-i", str(arrival), "-t", "360", "-c", "copy", str(extended))
        extended.replace(arrival)
        extra, new_file = prepare_anime(media)
        shutil.copyfile(new_file, new_file.with_name("Aurora S01E02.mp4"))
        web = stage_web(work)
        create_accounts(args.binary, data, admin=True)
        port = listen_port()

        def start():
            return rust_server(args.binary, port, data, media / "Movies", web, evidence, shows=media / "Shows")

        with start() as admin:
            admin.sign_in()
            views = library_views(admin)
            shows = views["Shows"]["Id"]
            viewer, user = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
            admin.call(f"/Users/{user}/Policy", {"EnableAllFolders":False,"EnabledFolders":[shows]})
            baseline = tree(viewer)
            report_stop(viewer, baseline["Arrival"], 217_000_000)
            watched = detail(viewer, baseline["Arrival"])["UserData"]
            assert watched["PlaybackPositionTicks"] == 217_000_000
            expect_status(403, viewer.call, "/Library/VirtualFolders/Paths", {"Name":"Shows","Path":str(extra)})
            with chromium(args.chromium, work, evidence, admin.origin) as browser:
                add(browser, admin, evidence, extra)
                browser.snap(evidence / "added.png")
            until("The second root was not indexed", lambda:
                  {row["Name"] for row in items(viewer, f"/Items?ParentId={shows}&IncludeItemTypes=Series")} == {"Night Shift","Aurora"})
            series = next(row for row in items(viewer, f"/Items?ParentId={shows}&IncludeItemTypes=Series") if row["Name"] == "Aurora")
            episode = items(viewer, f"/Shows/{series['Id']}/Episodes")[0]["Id"]
        with start() as admin:
            admin.sign_in()
            assert library_views(admin)["Shows"]["Id"] == shows
            assert locations(admin) == [str(media / "Shows"), str(extra)]
            assert detail(viewer, baseline["Arrival"])["UserData"] == watched
            assert detail(viewer, episode)["SeriesId"] == series["Id"]
            output = evidence / "viewer"
            output.mkdir()
            with chromium(args.chromium, work, output, viewer.origin) as browser:
                web_login(browser, viewer, OBSERVER, OBSERVER_PASSWORD)
                browser.click("a", text="Shows")
                browser.click("a", text="Aurora")
                browser.invoke("Page.navigate", url=viewer.origin + f"/web/#/details?id={episode}")
                browser.click(".btnPlayOrResume, .btnPlay")
                seconds = until("Extra-root episode did not play", lambda: (browser.time() or 0) > .7 and browser.time())
                browser.snap(output / "playing-extra-root.png")
            until("Scan is still busy", lambda: task(admin)["State"] == "Idle")
            output = evidence / "remove"
            output.mkdir()
            with chromium(args.chromium, work, output, viewer.origin) as browser:
                remove(browser, admin, output, extra)
            expect_status(404, detail, viewer, episode)
            assert new_file.exists() and detail(viewer, baseline["Arrival"])["UserData"] == watched
            assert tree(viewer) == baseline and library_views(admin)["Movies"]["Id"] == views["Movies"]["Id"]
        with start() as admin:
            admin.sign_in()
            assert locations(admin) == [str(media / "Shows")]
            expect_status(404, detail, viewer, episode)
        (evidence / "results.json").write_text(json.dumps({"playback_seconds": seconds,
            "added_and_removed_persist": True, "library_access_and_state": True, "files_preserved": True}, indent=2) + "\n")


if __name__ == "__main__":
    main()
