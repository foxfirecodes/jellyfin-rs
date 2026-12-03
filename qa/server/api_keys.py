# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Exercise the stock API Keys dashboard and Rust's service credential boundary."""

import argparse
from datetime import datetime
from io import BytesIO
import json
from pathlib import Path
import shutil
import sqlite3
import stat
import subprocess
import tarfile
import tempfile
from urllib.error import HTTPError
from urllib.parse import urlencode, urlsplit, urlunsplit
from urllib.request import Request, urlopen

import websocket

from growing_ts import stage_web
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, Browser, chromium, cleanup_on_signal, create_accounts,
    fixture, listen_port, rust_server, signal_item, until, web_login,
)

KEYS = "/Auth/Keys"
WEB_APP = "QA Web maintenance"
ACTIVE_APP = "QA scheduled maintenance"


def redacted_path(path):
    if path.casefold().startswith(KEYS.casefold() + "/"):
        return KEYS + "/{key}"
    return path


class KeysBrowser(Browser):
    def observe(self, message):
        if message.get("method") == "Network.responseReceived":
            response = message["params"]["response"]
            address = urlsplit(response["url"])
            path = redacted_path(address.path)
            if path != address.path:
                response["url"] = urlunsplit((address.scheme, address.netloc, path, "", ""))
        super().observe(message)


def request(server, path, status=200, *, method="GET", headers=None):
    auth = {"Authorization": server.auth} if headers is None else headers
    url = server.origin + path
    try:
        response = urlopen(Request(url, method=method, headers=auth), timeout=8)
    except HTTPError as error:
        response = error
    except OSError:
        raise AssertionError(f"{method} {redacted_path(urlsplit(path).path)} could not connect") from None
    with response:
        actual = response.code
        assert actual == status, (
            method, redacted_path(urlsplit(path).path), actual, status,
        )
        payload = response.read()
        if response.headers.get_content_type() == "application/json":
            payload = json.loads(payload)
        return payload, response.headers


def list_keys(server):
    body, headers = request(server, KEYS)
    assert headers["Cache-Control"] == "no-store"
    assert body["TotalRecordCount"] == len(body["Items"]) and body["StartIndex"] == 0
    return body["Items"]


def get_key(server, label):
    return next((row for row in list_keys(server) if row["AppName"] == label), None)


def create_path(label):
    return KEYS + "?" + urlencode({"app": label})


def web_management(args, work, server):
    with tempfile.TemporaryDirectory(prefix="jfkeys-") as temp:
        alias = Path(temp) / "run"
        alias.symlink_to(work, target_is_directory=True)
        with chromium(args.chromium, alias, work, server.origin, browser_type=KeysBrowser,
                      final_snapshot=False, temporary=alias) as browser:
            web_login(browser, server)
            until("Stock Web did not finish sign-in", lambda: browser.js(
                "document.body.textContent.includes('My Media')"))
            browser.invoke("Page.navigate", url=server.origin + "/web/#/dashboard/keys")
            browser.click("button", text="New API Key")
            browser.insert('[role="dialog"] input', WEB_APP)
            browser.click('[role="dialog"] button', text="Create")

            def row_visible():
                return browser.js(rf"""
                    [...document.querySelectorAll('tr')].some(row =>
                        row.checkVisibility() && row.innerText.includes({json.dumps(WEB_APP)})
                        && /\b[a-f0-9]{{64}}\b/.test(row.innerText))
                """)

            until("Web did not list the new usable key", row_visible)
            row = get_key(server, WEB_APP)
            assert row is not None
            datetime.fromisoformat(row["DateCreated"])
            key = row["AccessToken"]
            request(server, "/System/Info", headers={"X-Emby-Token": key})
            browser.select(f"""
                [...document.querySelectorAll('tr')].find(row =>
                    row.innerText.includes({json.dumps(WEB_APP)}))?.querySelector('button')
            """)
            browser.click('[role="dialog"] button', text="Delete")
            until("Web still shows the revoked key", lambda: not row_visible())
            until("The revoked key is still listed", lambda: get_key(server, WEB_APP) is None)
            request(server, "/System/Info", 401, headers={"X-Emby-Token": key})
            assert any(row["path"] == KEYS and row["status"] == 204 for row in browser.network)
            assert any(row["path"] == KEYS + "/{key}" and row["status"] == 204 for row in browser.network)
    assert key not in (work / "web-network.json").read_text()
    print("Pinned Web created, displayed and revoked a usable service key", flush=True)
    return key


def allowlist(server, port, source, item, key):
    header = {"X-Emby-Token": key}
    media_browser = {"Authorization": fixture.AUTH + f', Token="{key}"'}
    assert request(server, "/System/Info", headers=media_browser)[0]["Id"]
    request(server, "/System/Info?" + urlencode({"api_key": key}), 401, headers={})
    request(server, "/System/Info?userId=00000000000000000000000000000001", 401, headers=header)
    viewer = fixture.Server(port)
    viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
    viewer_id = viewer.call("/Users/Me")["Id"]
    target = "0" * 32
    request(viewer, "/System/Info")
    request(viewer, "/ScheduledTasks", 403)
    for path, method in ((KEYS, "GET"), (create_path("Denied"), "POST"), (KEYS + "/" + key, "DELETE")):
        request(viewer, path, 403, method=method)
        request(server, path, 401, method=method, headers=header)
    for path, method in (
        ("/Users/Me", "GET"), ("/Users", "GET"), ("/Items", "GET"),
        (f"/Items/{item}/PlaybackInfo", "GET"), (f"/Items/{item}/Download", "GET"),
        ("/Devices", "GET"), ("/SyncPlay/List", "GET"), ("/Sessions/Logout", "POST"),
        (f"/Sessions?ControllableByUserId={viewer_id}", "GET"),
        ("/Sessions/Capabilities?playableMediaTypes=Video&supportsMediaControl=true", "POST"),
        ("/Sessions/Capabilities/Full", "POST"),
        (f"/Sessions/{target}/Playing?itemIds={item}&playCommand=PlayNow", "POST"),
        (f"/Sessions/{target}/Playing/Pause", "POST"),
        ("/Backup", "GET"),
    ):
        request(server, path, 401, method=method, headers=header)
    try:
        socket = websocket.create_connection(server.origin.replace("http:", "ws:") + "/socket",
                                             header=header, timeout=5, suppress_origin=True)
    except websocket.WebSocketBadStatusException as error:
        assert error.status_code == 401
    else:
        socket.close()
        raise AssertionError("A service key opened an authenticated socket")

    tasks, _ = request(server, "/ScheduledTasks", headers=header)
    task = next(row for row in tasks if row["Key"] == "RefreshLibrary")
    task_path = "/ScheduledTasks/" + task["Id"]
    assert request(server, task_path, headers=header)[0]["Key"] == "RefreshLibrary"
    trigger_path = "/ScheduledTasks/Running/" + task["Id"]
    request(server, trigger_path, 401, method="POST", headers=header)
    request(server, trigger_path, 401, method="DELETE", headers=header)
    request(server, task_path + "/Triggers", 401, method="POST", headers=header)
    video = source.parents[1] / "Late Feature (2025).mp4"
    shutil.copyfile(source, video)
    request(server, "/Library/Refresh", 204, method="POST", headers=header)
    until("The key-triggered scan did not index the new movie", lambda: any(
        row["Name"] == "Late Feature" for row in server.call(
            "/Items?Recursive=true&IncludeItemTypes=Movie")["Items"]))
    until("The key could not observe a completed scan", lambda: request(
        server, task_path, headers=header)[0].get("LastExecutionResult", {}).get("Status") == "Completed")
    print("Header-only key ran and monitored a real scan with account and socket routes denied", flush=True)


def private_storage(server, data):
    directory = data / "api-keys"
    db = directory / "keys.sqlite"
    assert stat.S_IMODE(directory.stat().st_mode) == 0o700
    assert stat.S_IMODE(db.stat().st_mode) == 0o600
    with sqlite3.connect(db) as connection:
        connection.execute("UPDATE service_keys SET app = app || ' test'")
        assert stat.S_IMODE(db.with_name(db.name + "-journal").stat().st_mode) == 0o600
        connection.rollback()
    db.chmod(0o640)
    try:
        request(server, KEYS, 500)
    finally:
        db.chmod(0o600)
    sentinel = data / "rollback-sentinel"
    sentinel.write_text("unrelated synthetic data")
    journal = db.with_name(db.name + "-journal")
    journal.symlink_to(sentinel)
    try:
        request(server, KEYS, 500)
        assert sentinel.read_text() == "unrelated synthetic data"
    finally:
        journal.unlink()
        sentinel.unlink()


def manifest_archive(server, path, keys):
    manifest = server.call("/Backup/Create", {"Metadata": False, "Subtitles": False, "Trickplay": False})
    blob, _ = request(server, "/Backup/Download?" + urlencode({"path": manifest["Path"]}))
    with tarfile.open(fileobj=BytesIO(blob)) as backup:
        for member in backup.getmembers():
            assert "api-keys" not in member.name
            if member.isfile():
                data = backup.extractfile(member).read()
                assert all(key.encode() not in data for key in keys)
    path.write_bytes(blob)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="api-keys-", dir=WORK) as scratch:
        work = Path(scratch)
        media = work / "media"
        fixture.make_assets(media)
        source = next((media / "Movies").rglob("Signal*.mp4"))
        archive = work / "backup.tar.gz"
        data = work / "data"
        create_accounts(args.server, data, admin=True)
        web = stage_web(work)
        port = listen_port()
        with rust_server(args.server, port, data, media / "Movies", web, work) as server:
            server.sign_in()
            assert list_keys(server) == [] and not (data / "api-keys").exists()
            for path in (KEYS, create_path(" "), create_path("a" * 65)):
                request(server, path, 400, method="POST")
            request(server, KEYS + "/" + "a" * 65, 400, method="DELETE")
            old = web_management(args, work, server)
            _, headers = request(server, create_path(ACTIVE_APP), 204, method="POST")
            assert headers["Cache-Control"] == "no-store"
            current = get_key(server, ACTIVE_APP)["AccessToken"]
            assert old != current
            allowlist(server, port, source, signal_item(server)["Id"], current)
            private_storage(server, data)
            manifest_archive(server, archive, (old, current))
        with rust_server(args.server, listen_port(), data, media / "Movies", None, work) as server:
            server.sign_in()
            assert get_key(server, ACTIVE_APP)["AccessToken"] == current
            assert get_key(server, WEB_APP) is None
            request(server, "/System/Info", 401, headers={"X-Emby-Token": old})
            request(server, "/System/Info", headers={"X-Emby-Token": current})
            for _ in range(2):
                _, headers = request(server, KEYS + "/" + current, 204, method="DELETE")
                assert headers["Cache-Control"] == "no-store"
                request(server, "/System/Info", 401, headers={"X-Emby-Token": current})
        with rust_server(args.server, listen_port(), data, media / "Movies", None, work) as server:
            server.sign_in()
            assert list_keys(server) == []
            request(server, "/System/Info", 401, headers={"X-Emby-Token": current})

        restored = work / "restored"
        subprocess.run([args.server, "restore", "--archive", archive, "--data", restored],
                       check=True, stdout=subprocess.DEVNULL)
        with rust_server(args.server, listen_port(), restored, media / "Movies", None, work) as server:
            server.sign_in()
            assert list_keys(server) == [] and not (restored / "api-keys").exists()
            for key in (old, current):
                request(server, "/System/Info", 401, headers={"X-Emby-Token": key})
        for key in (old, current):
            assert key not in (work / "rust-server.log").read_text()
            assert key not in (work / "chromium.log").read_text()
        print("Restricted storage, restart, repeated revoke, fresh restore and redacted logs passed", flush=True)


if __name__ == "__main__":
    main()
