# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay stock Web user administration and a disposable Docker database upgrade."""

import argparse
from contextlib import closing, contextmanager
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import uuid
from urllib.error import HTTPError

from episodes import report_stop
from library_access import set_check, view_names
from library_changed import open_socket
from named_libraries import library_views
from smoke import (
    WORK, Browser, chromium, cleanup_on_signal, expect_status, fixture, render_assets,
    resume_position, signal_item, until, upstream, web_login,
)

LEGACY_IMAGE = "ghcr.io/foxfirecodes/jellyfin-rs:sha-d26b6ebb1ece0b1758a20ab19cf3a6f20df2ebca"
VIEWER = "Playback Tester"
RENAMED = "Renamed Viewer"
PASSWORD = "initial-synthetic-viewer-password"
NEW_PASSWORD = "updated-synthetic-viewer-password"
MIGRATED = "Existing Viewer"
SAVED = 913_000_000


def docker(*args, **options):
    return subprocess.run(["docker", *args], text=True, check=True, timeout=75, **options)


def binds(work, data):
    return ["--user", f"{os.getuid()}:{os.getgid()}",
            "-v", f"{data}:/data", "-v", f"{work / 'cache'}:/transcodes",
            "-v", f"{work / 'media'}:/library:ro"]


@contextmanager
def running(image, work, data, evidence, *, legacy=False):
    name = "jellyfin-account-qa-" + uuid.uuid4().hex[:10]
    config = ["--data", "/data", "--web", "/usr/share/jellyfin/web", "--transcode-dir", "/transcodes"]
    docker("run", "-d", "--name", name, "-p", "127.0.0.1::8096", *binds(work, data), image,
           "serve", "--listen", "0.0.0.0:8096", "--movies", "/library/Movies",
           "--shows", "/library/Shows", *(config if legacy else []), stdout=subprocess.DEVNULL)
    try:
        port = int(docker("port", name, "8096/tcp", capture_output=True).stdout.strip().rsplit(":", 1)[1])
        server = fixture.Server(port)

        def ready():
            try:
                return server.call("/System/Info/Public")
            except OSError:
                return None

        until("Disposable image did not become ready", ready, timeout=25)
        yield server
    finally:
        with (evidence / (("legacy" if legacy else "rust") + "-server.log")).open("a") as log:
            docker("logs", name, stdout=log, stderr=log)
        docker("stop", "--time", "12", name, stdout=subprocess.DEVNULL)
        docker("rm", name, stdout=subprocess.DEVNULL)


def connect(origin, username, password):
    server = fixture.Server(0)
    server.origin = origin
    server.sign_in(username, password)
    return server


def role(server, user):
    return server.call(f"/Users/{user}")["Policy"]


def password_change(browser, replacement):
    browser.click("button[role=tab]", text="Password")
    browser.insert("#txtNewPassword", replacement)
    browser.insert("#txtNewPasswordConfirm", replacement)
    browser.click(".updatePasswordForm button[type=submit]")


def select_profile(browser, admin, user):
    browser.invoke("Page.navigate", url=admin.origin + "/web/#/dashboard/users")
    browser.click(f"a[href*='/users/{user}/profile']")
    until("User profile did not populate", lambda: browser.js(
        "document.querySelector('#txtUserName')?.value && "
        "document.querySelector('#selectSyncPlayAccess')?.value"))


def save_profile(browser, admin, user):
    browser.click(".editUserProfileForm button[type=submit]")
    until("User profile save did not return to the user list", lambda: browser.js(
        f"location.hash === '#/dashboard/users' && Boolean(document.querySelector('[data-userid=\"{user}\"]'))"))


def replay(browser_path, admin, work, evidence, *, pinned=False):
    evidence.mkdir(exist_ok=True)
    views = library_views(admin)
    with chromium(browser_path, work, evidence, admin.origin) as browser:
        web_login(browser, admin)
        until("Dashboard admin did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
        browser.invoke("Page.navigate", url=admin.origin + "/web/#/dashboard/users")
        browser.click("#btnAddUser")
        browser.insert("#txtUsername", VIEWER)
        browser.insert("#txtPassword", PASSWORD)
        set_check(browser, "Enable access to all libraries", False)
        set_check(browser, "Shows", True)
        browser.click(".newUserProfileForm button[type=submit]")
        user = until("Stock Web did not create the viewer and reach Profile", lambda: browser.js(
            r"location.hash.match(/users\/([^/]+)\/profile/)?.[1]"))
        assert not role(admin, user)["EnableAllFolders"]
        assert role(admin, user)["EnabledFolders"] == [views["Shows"]["Id"]]
        first = connect(admin.origin, VIEWER, PASSWORD)
        assert first.call("/Users/Me")["Id"] == user
        with chromium(browser_path, work, evidence, admin.origin) as viewer:
            web_login(viewer, first, VIEWER, PASSWORD)
            until("New viewer did not see just Shows", lambda: view_names(viewer) == ["Shows"])
            viewer.snap(evidence / "restricted-home.png")
        if not pinned:
            expect_status(404, first.call, f"/Items/{signal_item(admin)['Id']}")
            expect_status(403, first.call, "/Users/New", {"Name": "Unauthorized user"})
            expect_status(403, first.call, f"/Users/{user}/Policy", {"IsAdministrator": True})
            expect_status(403, first.call, f"/Users/{user}", method="DELETE")
            expect_status(403, first.call, f"/Users/Password?userId={admin.call('/Users/Me')['Id']}",
                          {"NewPw": NEW_PASSWORD})
            expect_status(400, admin.call, "/Users/New", {"Name": VIEWER.upper(), "Password": PASSWORD})
            expect_status(403, first.call, "/Users/Password", {"CurrentPw": "wrong", "NewPw": NEW_PASSWORD})

        select_profile(browser, admin, user)
        browser.click("#txtUserName")
        browser.js("document.querySelector('#txtUserName').select()")
        browser.invoke("Input.insertText", text=RENAMED)
        browser.click("label:has(.chkIsAdmin)", fraction=.1)
        browser.js("""(() => {
            const field = document.querySelector('#selectSyncPlayAccess');
            field.value = 'JoinGroups';
            field.dispatchEvent(new Event('change', {bubbles: true}));
        })()""")
        save_profile(browser, admin, user)
        assert first.call("/Users/Me")["Name"] == RENAMED
        assert role(admin, user)["IsAdministrator"]
        assert role(admin, user)["SyncPlayAccess"] == "JoinGroups"
        assert first.call("/Users")
        select_profile(browser, admin, user)
        browser.click("label:has(.chkIsAdmin)", fraction=.1)
        save_profile(browser, admin, user)
        assert not role(admin, user)["IsAdministrator"]
        if not pinned:
            expect_status(403, first.call, "/Users")

        select_profile(browser, admin, user)
        password_change(browser, NEW_PASSWORD)
        until("Old viewer session was not revoked by password change",
              lambda: status(first, "/Users/Me") == 401)
        expect_status(401, connect, admin.origin, RENAMED, PASSWORD)
        changed = connect(admin.origin, RENAMED, NEW_PASSWORD)
        browser.snap(evidence / "password.png")
        browser.click("#btnResetPassword")
        browser.select("""[...document.querySelectorAll('button')].find(b=>b.checkVisibility()
            && ['ok','yes'].includes(b.textContent.trim().toLowerCase()))""")
        browser.click("button", text="Got It")
        assert changed.call("/Users/Me")["Id"] == user
        expect_status(401, connect, admin.origin, RENAMED, NEW_PASSWORD)
        blank = connect(admin.origin, RENAMED, "")
        if not pinned:
            assert not admin.call(f"/Users/{user}")["HasConfiguredPassword"]

        select_profile(browser, admin, user)
        with closing(open_socket(blank)) as socket:
            browser.click("label:has(.chkDisabled)", fraction=.1)
            save_profile(browser, admin, user)
            assert role(admin, user)["IsDisabled"]
            expect_status(403, connect, admin.origin, RENAMED, "")
            expect_status(401, blank.call, "/UserViews")
            if not pinned:
                import websocket
                socket.send(json.dumps({"MessageType": "KeepAlive"}))
                try:
                    until("Revoked WebSocket stayed open", lambda: not socket.recv())
                except (websocket.WebSocketConnectionClosedException, BrokenPipeError):
                    pass
        select_profile(browser, admin, user)
        browser.click("label:has(.chkDisabled)", fraction=.1)
        save_profile(browser, admin, user)
        expect_status(401, blank.call, "/Users/Me")
        enabled = connect(admin.origin, RENAMED, "")

        if not pinned:
            own = admin.call("/Users/Me")["Id"]
            expect_status(403, admin.call, f"/Users/{own}/Policy", {"IsAdministrator": False})
            expect_status(403, admin.call, f"/Users/{own}/Policy", {"IsDisabled": True})
            expect_status(403, admin.call, f"/Users/{own}/Password", {"ResetPassword": True})
            expect_status(400, admin.call, f"/Users/{own}", method="DELETE")
            assert admin.call("/Users/Me")["Id"] == own
            expect_status(403, admin.call, f"/Users/{user}/Policy", {"IsAdministrator": True})
            episode, *_ = enabled.call("/Items?Recursive=true&IncludeItemTypes=Episode")["Items"]
            enabled.call(f"/Users/{user}/FavoriteItems/{episode['Id']}", method="POST")
            enabled.call("/DisplayPreferences/qa-user?client=qa", {"ViewType": "List"}, method="POST")

        browser.click(f'[data-userid="{user}"] .btnUserMenu')
        browser.click("button", text="Delete")
        browser.click("button", text="Delete")
        until("Deleted user remained visible", lambda: status(admin, f"/Users/{user}") == 404)
        expect_status(401, enabled.call, "/Users/Me")
        expect_status(401, connect, admin.origin, RENAMED, "")
        browser.snap(evidence / "users-after-delete.png")
    return {"user_id": user, "old_session_revoked_on_change": True,
            "old_session_preserved_on_reset": True, "disabled": True, "removed": True}


def status(server, route):
    try:
        server.call(route)
    except HTTPError as error:
        return error.code
    return 200


def version(data):
    with closing(sqlite3.connect(data / "server.db")) as db:
        return db.execute("PRAGMA user_version").fetchone()[0]


def upgrade(args, work, evidence):
    old, data, explicit = (work / path for path in ("old", "data", "explicit"))
    for path in (old, data, explicit, work / "cache"):
        path.mkdir()
    for user, admin in ((fixture.USER, True), (MIGRATED, False)):
        docker("run", "--rm", "-i", *binds(work, old), args.legacy, "add-user", "--data", "/data",
               *(["--admin"] if admin else []), user, input=fixture.PASSWORD + "\n")

    with running(args.legacy, work, old, evidence, legacy=True) as server:
        admin_id = server.sign_in()
        viewer = connect(server.origin, MIGRATED, fixture.PASSWORD)
        account = viewer.call("/Users/Me")
        shows = library_views(server)["Shows"]["Id"]
        server.call(f"/Users/{account['Id']}/Policy",
                    {"EnableAllFolders": False, "EnabledFolders": [shows], "SyncPlayAccess": "JoinGroups"})
        signal = signal_item(server)["Id"]
        server_id = server.call("/System/Info/Public")["Id"]
        report_stop(server, signal, SAVED)
        assert resume_position(server, signal) == SAVED
    assert version(old) == 5
    with closing(sqlite3.connect(old / "server.db")) as source, closing(sqlite3.connect(data / "server.db")) as copy:
        source.backup(copy)

    docker("run", "--rm", "-i", *binds(work, explicit), args.image, "add-user", "--admin",
           "Environment Bootstrap", input=fixture.PASSWORD + "\n")
    current_schema = version(explicit)
    assert current_schema >= 6
    docker("run", "--rm", "-i", *binds(work, data), "-e", "JELLYFIN_RS_DATA_DIR=/unused",
           args.image, "add-user", "--data", "/data", "Explicit Override", input=fixture.PASSWORD + "\n")

    with running(args.image, work, data, evidence) as new:
        server.origin = viewer.origin = new.origin
        assert server.call("/Users/Me")["Id"] == admin_id
        assert server.call("/System/Info/Public")["Id"] == server_id
        assert signal_item(server)["Id"] == signal
        assert resume_position(server, signal) == SAVED
        assert viewer.call("/Users/Me")["Id"] == account["Id"]
        assert viewer.call("/Users/Me")["Policy"]["SyncPlayAccess"] == "JoinGroups"
        assert set(library_views(viewer)) == {"Shows"}
        assert not viewer.call("/Users/Me")["Policy"]["IsDisabled"]
        assert connect(new.origin, "Explicit Override", fixture.PASSWORD)
        result = replay(args.chromium, server, work, evidence / "rust")
        peer = connect(new.origin, MIGRATED, fixture.PASSWORD)
        viewer.call("/Users/Password", {"CurrentPw": fixture.PASSWORD, "NewPw": NEW_PASSWORD})
        assert viewer.call("/Users/Me")["Id"] == account["Id"]
        expect_status(401, peer.call, "/Users/Me")
    assert version(old) == 5 and version(data) == current_schema
    with closing(sqlite3.connect(data / "server.db")) as db:
        for table in ("users", "tokens", "watch", "preferences"):
            column = "id" if table == "users" else "user_id"
            assert not db.execute(f"SELECT 1 FROM {table} WHERE {column} = ?", [result["user_id"]]).fetchone()
    return result | {"old_schema": 5, "new_schema": current_schema, "preserved_resume_ticks": SAVED}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image")
    parser.add_argument("--legacy", default=LEGACY_IMAGE)
    parser.add_argument("--pinned", action="store_true")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    args.evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="accounts-", dir=WORK) as tmp:
        work = Path(tmp)
        render_assets(work / "media", False)
        result = {"rust": upgrade(args, work, args.evidence)}
        if args.pinned:
            with upstream(work, work / "media") as (admin, _):
                result["pinned"] = replay(args.chromium, admin, work, args.evidence / "pinned", pinned=True)
    (args.evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
