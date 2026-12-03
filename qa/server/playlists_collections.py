# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Verify persistent lists, sharing, occurrence identity and fresh-directory restore."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path
import sqlite3
import stat
import subprocess
from tempfile import TemporaryDirectory
from urllib.parse import urlencode, urlsplit

from smoke import (OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, cleanup_on_signal, create_accounts,
                   chromium, expect_status, fixture, listen_port, rust_server, signal_item, until,
                   upstream, web_login)
from growing_ts import stage_web
from flow_desktop import Candidate, DISPLAY_SIZE
from writable_desktop import control, page, search, tap


PASSWORD = "synthetic-list-password"


def request(server, path, body=None, method=None, **query):
    return server.call(path + ("?" + urlencode(query) if query else ""), body, method=method)


def login(server, *credentials):
    other = fixture.Server(urlsplit(server.origin).port)
    return other, other.sign_in(*credentials)


def ids(result):
    return [row["Id"] for row in result["Items"]]


def view(server, label):
    return next(row["Id"] for row in server.call("/UserViews")["Items"] if row["Name"] == label)


def resolve(server, kind, title):
    page = request(server, "/Items", IncludeItemTypes=kind, Recursive="true", SearchTerm=title)
    return next((row["Id"] for row in page["Items"] if row["Name"] == title), None)


def capture(server, data, schema):
    report = server.call("/Backup/Create", {})
    assert report["DatabaseSchema"] == schema, report
    path = Path(report["Path"])
    assert path.is_file() and path.parent == data / "backups"
    return path


def restore(binary, archive, destination):
    subprocess.run([binary, "restore", "--archive", archive, "--data", destination], check=True)
    with sqlite3.connect(f"file:{destination/'server.db'}?mode=ro", uri=True) as db:
        assert db.execute("PRAGMA user_version").fetchone() == (10,)
        assert db.execute("PRAGMA foreign_key_check").fetchall() == []
        assert db.execute("SELECT count(*) FROM tokens").fetchone() == (0,)


def members(server, playlist):
    return server.call(playlist + "/Items")


def rust_checks(admin):
    admin.sign_in()
    owner, owner_id = login(admin, OBSERVER, OBSERVER_PASSWORD)
    def create_viewer(name):
        admin.call("/Users/New", {"Name": name, "Password": PASSWORD})
        return login(admin, name, PASSWORD)

    editor, editor_id = create_viewer("List Editor")
    viewer, viewer_id = create_viewer("List Viewer")
    outside, _ = create_viewer("List Outsider")
    movie = signal_item(admin)["Id"]
    show = resolve(admin, "Series", "Night Shift")
    movies, shows = view(admin, "Movies"), view(admin, "Shows")
    for user, roots in [(editor_id, [movies]), (viewer_id, [shows])]:
        admin.call(f"/Users/{user}/Policy", {"EnableAllFolders": False, "EnabledFolders": roots})
    playlist_id = owner.call("/Playlists", {"Name": "Private cuts", "UserId": owner_id,
        "Ids": [movie, show, movie]})["Id"]
    playlist = f"/Playlists/{playlist_id}"
    expect_status(403, owner.call, "/Users")
    expect_status(404, viewer.call, f"/Items/{playlist_id}")
    assert resolve(viewer, "Playlist", "Private cuts") is None
    assert "Playlists" not in [row["Name"] for row in viewer.call("/UserViews")["Items"]]
    assert playlist_id in ids(request(owner, "/Items", ParentId=view(owner, "Playlists")))
    original = members(owner, playlist)
    first, *episodes, last = original["Items"]
    assert first["Id"] == last["Id"] == movie
    assert len({row["PlaylistItemId"] for row in original["Items"]}) == 5
    owner.call(playlist + "/Share", {"Username": "list editor", "CanEdit": True})
    owner.call(playlist + "/Share", {"Username": "List Viewer"})
    assert owner.call(playlist)["OpenAccess"] is False
    assert viewer.call(playlist)["ItemIds"] == [row["Id"] for row in episodes]
    assert viewer.call(f"/Items/{playlist_id}")["ChildCount"] == 3
    assert editor.call(f"/Items/{playlist_id}")["ChildCount"] == 2
    for path in [f"/Items/{movie}", "/Items?Ids=" + movie]:
        if "?" not in path:
            expect_status(404, viewer.call, path)
        else:
            assert ids(viewer.call(path)) == []
    expect_status(403, viewer.call, playlist, {"Name": "Forbidden"})
    expect_status(403, editor.call, playlist, {"Users": []})
    expect_status(403, editor.call, playlist + f"/Users/{viewer_id}", method="DELETE")
    expect_status(403, editor.call, f"/Items/{playlist_id}", method="DELETE")
    expect_status(404, editor.call, playlist + "/Items?ids=" + show, {})
    expect_status(404, editor.call, playlist + "/Items?entryIds=" + episodes[0]["PlaylistItemId"], method="DELETE")
    expected = members(editor, playlist)["JellyfinRustOrder"]
    editor.call(playlist, {"Name": "Shared cuts", "IsPublic": True})
    assert outside.call(playlist)["OpenAccess"] is True
    owner.call(playlist, {"IsPublic": False})
    expect_status(404, outside.call, playlist)
    owner_order = original["JellyfinRustOrder"]
    move = playlist + f'/Items/{last["PlaylistItemId"]}/Move/0'
    request(editor, move, method="POST", expectedOrder=expected)
    expect_status(409, request, owner, playlist + f'/Items/{episodes[0]["PlaylistItemId"]}/Move/0',
                  method="POST", expectedOrder=owner_order)
    assert members(owner, playlist)["Items"][0]["PlaylistItemId"] == last["PlaylistItemId"]
    editor_order = members(editor, playlist)["JellyfinRustOrder"]
    admin.call(f"/Users/{editor_id}/Policy", {"EnableAllFolders": True})
    expect_status(409, request, editor, move, method="POST", expectedOrder=editor_order)
    admin.call(f"/Users/{editor_id}/Policy", {"EnableAllFolders": False, "EnabledFolders": [movies]})
    for _ in range(2):
        request(editor, playlist + "/Items", method="DELETE", entryIds=first["PlaylistItemId"])
    with ThreadPoolExecutor(max_workers=2) as pool:
        for result in pool.map(lambda _: request(editor, playlist + "/Items", {}, ids=movie), range(2)):
            assert result is None
    inserted = [row["PlaylistItemId"] for row in members(editor, playlist)["Items"]]
    assert len(inserted) == len(set(inserted)) == 3 and inserted[0] == last["PlaylistItemId"]
    owner.call(playlist + f"/Users/{viewer_id}", method="DELETE")
    expect_status(404, viewer.call, playlist + "/Items")
    assert resolve(viewer, "Playlist", "Shared cuts") is None

    expect_status(403, request, editor, "/Collections", {}, name="Denied")
    admin.call(f"/Users/{editor_id}/Policy", {"EnableCollectionManagement": True})
    box = request(editor, "/Collections", {}, name="Managed collection", ids=f"{movie},{movie}")["Id"]
    box_route = f"/Collections/{box}/Items"
    expect_status(404, request, editor, box_route, {}, ids=show)
    request(admin, box_route, {}, ids=show)
    assert ids(request(viewer, "/Items", ParentId=box)) == [show]
    assert ids(request(editor, "/Items", ParentId=box)) == [movie]
    assert editor.call(f"/Items/{box}")["ChildCount"] == 1
    expect_status(403, viewer.call, f"/Items/{box}", {"Name": "Forbidden"})
    editor.call(f"/Items/{box}", {"Name": "Paired collection"})
    request(editor, box_route, method="DELETE", ids=movie)
    request(editor, box_route, {}, ids=movie)
    assert box in ids(request(editor, "/Items", ParentId=movies, IncludeItemTypes="BoxSet", Recursive="true"))
    assert ids(editor.call(f"/Items/{movie}/Collections")) == [box]
    assert box not in ids(request(viewer, "/Items", ParentId=shows, IncludeItemTypes="Playlist", Recursive="true"))
    admin.call(f"/Users/{editor_id}/Policy", {"EnableCollectionManagement": False})
    expect_status(403, editor.call, f"/Items/{box}", method="DELETE")
    delete = owner.call("/Playlists", {"Name": "Delete list", "Ids": [movie]})["Id"]
    owner.call(f"/Items/{delete}", method="DELETE")
    expect_status(404, owner.call, f"/Items/{delete}")
    assert owner.call(f"/Items/{movie}")["Id"] == movie
    expect_status(404, admin.call, f"/Items/{movie}", method="DELETE")
    print("Rust verified duplicates, reorder, stale order, concurrent adds, three sharing roles, revocation and independent collection permission.",
          flush=True)
    return playlist_id, box, movie, show, inserted


def persisted(server, expected, *, delete=False):
    playlist_id, box, movie, show, entries = expected
    server.sign_in()
    owner, _ = login(server, OBSERVER, OBSERVER_PASSWORD)
    editor, _ = login(server, "List Editor", PASSWORD)
    viewer, _ = login(server, "List Viewer", PASSWORD)
    route = f"/Playlists/{playlist_id}"
    assert owner.call(f"/Items/{playlist_id}")["Name"] == "Shared cuts"
    assert [row["PlaylistItemId"] for row in members(editor, route)["Items"]] == entries
    expect_status(404, viewer.call, route)
    assert server.call(f"/Items/{box}")["Name"] == "Paired collection"
    assert set(ids(request(server, "/Items", ParentId=box))) == {movie, show}
    if delete:
        server.call(f"/Items/{box}", method="DELETE")
        expect_status(404, server.call, f"/Items/{box}")
        assert server.call(f"/Items/{movie}")["Id"] == movie and server.call(f"/Items/{show}")["Id"] == show


def edit_text(client, group, value):
    client.act("click", control(client, name="Name", role="text", group=group))
    client.window.xdo("key", "ctrl+a")
    client.window.xdo("type", "--clearmodifiers", "--", value)


def desktop(binary, server, work, *, pinned=False):
    desktop_dir = work / "desktop"
    desktop_dir.mkdir()
    with ExitStack() as stack:
        client = Candidate(stack, binary, desktop_dir, DISPLAY_SIZE, server.origin, profile=desktop_dir / "profile")
        page(client, "home")
        search(client, "Signal")
        tap(client, "More", role="button")
        tap(client, "Add to playlist")
        edit_text(client, "Add to list", "Native playlist")
        tap(client, "Save", group="Add to list")
        page(client, "browse", "Native playlist")
        playlist_id = resolve(server, "Playlist", "Native playlist")
        route = f"/Playlists/{playlist_id}"
        show = resolve(server, "Series", "Night Shift")
        request(server, route + "/Items", {}, ids=show)
        tap(client, "Manage playlist")
        tap(client, "Move up", group="Arrival")
        control(client, name="Move up", group="Signal")
        assert members(server, route)["Items"][0]["Name"] == "Arrival"
        tap(client, "Remove", group="Departure")
        control(client, name="Remove", group="Return")
        assert [row["Name"] for row in members(server, route)["Items"]] == ["Arrival", "Signal", "Return"]
        edit_text(client, "Manage list", "Native renamed")
        tap(client, "Save changes", group="Manage list")
        page(client, "browse", "Native renamed")
        if pinned:
            tap(client, "Choose an account", group="Manage list")
            tap(client, "second-viewer", group="Share with")
        else:
            client.act("click", control(client, name="Account username", role="text", group="Manage list"))
            client.window.xdo("type", "--clearmodifiers", "--", "second-viewer")
        tap(client, "Share", group="Manage list")
        control(client, name="Make editor", group="second-viewer")
        viewer, _ = login(server, OBSERVER, OBSERVER_PASSWORD)
        assert viewer.call(route)["OpenAccess"] is False
        if pinned:
            tap(client, "Close", group="Manage list")
            request(server, route + "/Items", {}, ids=signal_item(server)["Id"])
            tap(client, "Manage playlist")
            control(client, name="Remove", group="Return")
            assert not any(row["name"] in ("Move up", "Move down") or
                           (row["name"] == "Remove" and row["group"] == "Signal")
                           for row in client.snapshot()["controls"])
        tap(client, "Delete playlist", group="Manage list")
        tap(client, "Delete permanently", group="Manage list")
        page(client, "details", "Signal")
        tap(client, "More", role="button")
        tap(client, "Add to collection")
        edit_text(client, "Add to list", "Native collection")
        tap(client, "Save", group="Add to list")
        page(client, "browse", "Native collection")
        tap(client, "Manage collection")
        edit_text(client, "Manage list", "Native collection renamed")
        tap(client, "Save changes", group="Manage list")
        page(client, "browse", "Native collection renamed")
        tap(client, "Remove", group="Signal")
        control(client, name="Delete collection", group="Manage list")
        tap(client, "Delete collection", group="Manage list")
        tap(client, "Delete permanently", group="Manage list")
        page(client, "details", "Signal")
    print("Linux Desktop verified creation, rename, private sharing, reorder, remove and deletion.", flush=True)



def web(executable, server, work):
    movie = signal_item(server)["Id"]
    show = resolve(server, "Series", "Night Shift")

    def open_item(browser, item, title):
        same = browser.js(f"new URLSearchParams(location.hash.split('?')[1]).get('id') === {item!r}")
        if same:
            browser.invoke("Page.reload")
        else:
            browser.invoke("Page.navigate", url=f"{server.origin}/web/#/details?id={item}")
        until(f"Stock Web did not show {title}", lambda: browser.js(
            f"location.hash.includes({item!r}) && document.body.innerText.includes({title!r}) "
            "&& [...document.querySelectorAll('.btnMoreCommands, [data-action=menu]')].some(e=>e.checkVisibility())"))

    def more(browser):
        browser.select("[...document.querySelectorAll('.btnMoreCommands, [data-action=menu]')]"
                       ".find(e=>e.checkVisibility())")

    def fill(browser, selector, text, *, current=None):
        target = f"document.querySelector({selector!r})"
        until(f"Stock Web did not load {selector}", lambda: browser.js(
            f"{target}?.checkVisibility()" if current is None else
            f"{target}?.checkVisibility() && {target}.value === {current!r}"))
        browser.js(f"{target}.value = {text!r}")

    def menu(browser, label):
        browser.click("button, [role=option]", text=label)

    def select_list(browser, field, list_id):
        selector = f"#{field}"
        until("Web did not list the editable destination", lambda: browser.js(
            f"""!!document.querySelector('{selector} option[value="{list_id}"]')"""))
        browser.js(f"""(() => {{
            const field = document.querySelector('{selector}');
            field.value = '{list_id}';
            field.dispatchEvent(new Event('change', {{bubbles:true}}));
        }})()""")

    def item_menu(browser, name, *, section):
        row = ("[...document.querySelectorAll(" + repr(section + " .listItem, " + section + " .card") + ")]"
               f".find(e=>e.checkVisibility() && e.textContent.includes({name!r}))")
        point = until(f"Could not find visible {name} member row", lambda: browser.js(f"""(() => {{
            const row = {row};
            if (!row) return null;
            row.scrollIntoView({{block:'center', inline:'center'}});
            const rect = row.getBoundingClientRect();
            return [Math.round(rect.x + rect.width / 2), Math.round(rect.y + rect.height / 2)];
        }})()"""))
        browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=point[0], y=point[1])
        browser.select(row + "?.querySelector('.btnMoreCommands, [data-action=menu]')")

    with TemporaryDirectory(prefix="jflist-") as temporary:
        alias = Path(temporary) / "work"
        alias.symlink_to(work, target_is_directory=True)
        with chromium(executable, alias, work, server.origin, final_snapshot=False, temporary=alias) as browser:
            web_login(browser, server)
            until("Stock Web did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
            open_item(browser, movie, "Signal")
            more(browser)
            menu(browser, "Add to playlist")
            fill(browser, "#txtNewPlaylistName", "Web playlist")
            browser.click(".playlistEditorForm button.btnSubmit, .formDialogFooter button.btnSubmit", text="Add")
            playlist = until("Web playlist was not created", lambda: resolve(server, "Playlist", "Web playlist"))
            route = f"/Playlists/{playlist}"
            open_item(browser, playlist, "Web playlist")
            open_item(browser, show, "Night Shift")
            more(browser)
            menu(browser, "Add to playlist")
            select_list(browser, "selectPlaylistToAddTo", playlist)
            browser.click(".formDialogFooter button.btnSubmit", text="Add")
            until("Web did not add the show's episodes", lambda: members(server, route)["TotalRecordCount"] == 4)
            open_item(browser, playlist, "Web playlist")
            more(browser)
            menu(browser, "Edit")
            fill(browser, "#txtNewPlaylistName", "Web playlist renamed", current="Web playlist")
            browser.click(".formDialogFooter button.btnSubmit", text="Save")
            until("Web did not rename the playlist",
                  lambda: server.call(f"/Items/{playlist}")["Name"] == "Web playlist renamed")
            open_item(browser, playlist, "Web playlist renamed")
            item_menu(browser, "Arrival", section="#childrenContent")
            menu(browser, "Move to top")
            until("Web did not reorder the playlist", lambda: members(server, route)["Items"][0]["Name"] == "Arrival")
            item_menu(browser, "Departure", section="#childrenContent")
            menu(browser, "Remove from playlist")
            until("Web did not remove the playlist entry", lambda: members(server, route)["TotalRecordCount"] == 3)
            more(browser)
            menu(browser, "Delete")
            menu(browser, "Delete")
            until("Web did not delete the playlist", lambda: resolve(server, "Playlist", "Web playlist renamed") is None)

            open_item(browser, movie, "Signal")
            more(browser)
            menu(browser, "Add to collection")
            fill(browser, "#txtNewCollectionName", "Web collection")
            browser.click(".newCollectionForm .btnSubmit")
            box = until("Web collection was not created", lambda: resolve(server, "BoxSet", "Web collection"))
            open_item(browser, box, "Web collection")
            open_item(browser, show, "Night Shift")
            more(browser)
            menu(browser, "Add to collection")
            select_list(browser, "selectCollectionToAddTo", box)
            browser.click(".newCollectionForm .btnSubmit")
            until("Web did not add the show to the collection",
                  lambda: show in ids(request(server, "/Items", ParentId=box)))
            open_item(browser, box, "Web collection")
            more(browser)
            menu(browser, "Edit metadata")
            fill(browser, "#txtName", "Web collection renamed", current="Web collection")
            browser.click("form:has(#txtName) button[type=submit]")
            until("Web did not rename the collection",
                  lambda: server.call(f"/Items/{box}")["Name"] == "Web collection renamed")
            open_item(browser, box, "Web collection renamed")
            assert movie in ids(request(server, "/Items", ParentId=box))
            item_menu(browser, "Signal", section=".collectionItems")
            menu(browser, "Remove from collection")
            until("Web did not remove the collection member",
                  lambda: ids(request(server, "/Items", ParentId=box)) == [show])
            more(browser)
            menu(browser, "Delete")
            menu(browser, "Delete")
            until("Web did not delete the collection", lambda: resolve(server, "BoxSet", "Web collection renamed") is None)
            assert server.call(f"/Items/{movie}")["Id"] == movie
    print("Pinned stock Web verified playlist and collection management.", flush=True)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--desktop", type=Path)
    parser.add_argument("--predecessor", type=Path)
    parser.add_argument("--pinned", action="store_true")
    parser.add_argument("--web", type=Path, help="Chromium executable for stock Web replay")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), ExitStack() as stack:
        work = Path(stack.enter_context(TemporaryDirectory(dir=WORK, prefix="lists-")))
        media = work / "media"
        fixture.make_assets(media)
        for path in [media, *media.rglob("*")]:
            mode = stat.S_IMODE(path.stat().st_mode)
            path.chmod(mode & ~0o222)
            stack.callback(path.chmod, mode)
        if args.pinned:
            with upstream(work, media, prepared=True) as (server, _):
                server.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
                if args.web:
                    web(args.web, server, work)
                if args.desktop:
                    desktop(args.desktop, server, work, pinned=True)
            return
        data = work / "db"
        assets = stage_web(work) if args.web else None

        def serve(binary, data):
            return rust_server(binary, listen_port(), data, media / "Movies", assets, work, shows=media / "Shows")

        if args.predecessor:
            old = work / "old"
            create_accounts(args.predecessor, old, admin=True)
            with serve(args.predecessor, old) as predecessor:
                predecessor.sign_in()
                archived_id = signal_item(predecessor)["Id"]
                legacy = capture(predecessor, old, 9)
            restore(args.binary, legacy, data)
            with serve(args.binary, data) as migrated:
                migrated.sign_in()
                assert signal_item(migrated)["Id"] == archived_id
            print("Restored a real schema-9 archive into staging and verified the migrated catalog identity.", flush=True)
        else:
            create_accounts(args.binary, data, admin=True)
        with serve(args.binary, data) as server:
            expected = rust_checks(server)
            if args.desktop:
                desktop(args.desktop, server, work)
            if args.web:
                web(args.web, server, work)
            archive = capture(server, data, 10)
        with serve(args.binary, data) as restarted:
            persisted(restarted, expected)
        recovered = work / "recovered"
        restore(args.binary, archive, recovered)
        with serve(args.binary, recovered) as restored:
            persisted(restored, expected, delete=True)
        print("Library roots, media, lists, permissions and occurrence IDs survived restart and fresh restore.", flush=True)


if __name__ == "__main__":
    main()
