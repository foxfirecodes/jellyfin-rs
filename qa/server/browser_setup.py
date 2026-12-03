# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Run the fresh Rust bootstrap with pinned Web and verify its setup boundary over HTTP."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
import os
from pathlib import Path
import shlex
import shutil
import stat
import subprocess
import tempfile
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

from growing_ts import stage_web
from named_libraries import add_from_web
from smoke import (
    ROOT, SIGNAL, WORK, chromium, cleanup_on_signal, expect_status, fixture,
    listen_port, rust_server, signal_item, until, web_login,
)

ADMIN = "setup-admin"
PASSWORD = "local synthetic setup password"
COOKIE = "jellyfin_rust_setup"


def request(server, path, status, data=None, *, method=None, origin=None, cookie=None, headers=None):
    headers = {"Content-Type": "application/json", **(headers or {})}
    if origin is not None:
        headers["Origin"] = origin
    if cookie is not None:
        headers["Cookie"] = cookie
    body = None if data is None else json.dumps(data).encode()
    try:
        response = urlopen(Request(server.origin + path, body, headers, method=method), timeout=12)
    except HTTPError as error:
        response = error
    with closing(response):
        raw = response.read()
        assert response.code == status, (path, response.code, raw)
        return (json.loads(raw) if raw and response.headers.get_content_type() == "application/json"
                else raw), response.headers


def capability(data):
    path = data / "setup-capability"
    assert stat.S_IMODE(path.stat().st_mode) == 0o600
    return path.read_text().strip()


def ready(server, indexing=False):
    return request(server, "/health/ready", 200)[0] == {"Status": "Ready", "Indexing": indexing}


def empty_server(server):
    assert request(server, "/health", 200)[0] == b"Healthy"
    assert request(server, "/health/ready", 503)[0] == {"Status": "SetupRequired", "Indexing": False}
    for method in ("GET", "POST"):
        assert request(server, "/System/Ping", 200, method=method)[0] == b"Jellyfin Server"


def unclaimed(server):
    assert request(server, "/setup", 200)[1]["Cache-Control"] == "no-store"
    assert request(server, "/System/Info/Public", 200)[0]["StartupWizardCompleted"]
    request(server, "/Startup/FirstUser", 401)
    request(server, "/Startup/User", 401, {"Name": ADMIN, "Password": PASSWORD},
            origin=server.origin, headers={"X-Forwarded-For": "127.0.0.1"})
    request(server, "/setup", 422, {}, origin=server.origin)
    request(server, "/setup", 403, {"Capability": "0" * 64})
    assert request(server, "/setup", 401, {"Capability": "0" * 64},
                   origin=server.origin)[1]["Cache-Control"] == "no-store"


def scope_checks(server, media, cookie):
    auth = {"cookie": cookie, "origin": server.origin}
    request(server, "/Startup/Complete", 403, {}, cookie=cookie, origin="http://off-origin.test",
            headers={"X-Forwarded-Host": "off-origin.test"})
    request(server, "/Users/New", 401, {"Name": "outside-setup", "Password": PASSWORD}, **auth)
    request(server, "/Items", 401, **auth)
    drives = request(server, "/Environment/Drives", 200, **auth)[0]
    assert [row["Path"] for row in drives] == [str(media)], drives
    parent = "/Environment/ParentPath?" + urlencode({"path": media})
    assert request(server, parent, 200, **auth)[0] is None
    folders = "/Library/VirtualFolders?" + urlencode({"name": "Escape", "collectionType": "movies"})
    for path in (media.parent, media / "../media/Shows", media / "Escape"):
        contents = "/Environment/DirectoryContents?" + urlencode({"path": path})
        request(server, contents, 404, **auth)
        request(server, "/Environment/ValidatePath", 404, {"Path": str(path)}, **auth)
        request(server, folders, 404, {"LibraryOptions": {"PathInfos": [{"Path": str(path)}]}}, **auth)
    request(server, "/Environment/ValidatePath", 204, {"Path": str(media / "Movies")}, **auth)


def hold_ffprobe(work):
    directory = work / "bin"
    directory.mkdir()
    waiting, release = work / "probe-waiting", work / "release-probe"
    probe = directory / "ffprobe"
    probe.write_text(f"""#!/bin/sh
for arg do
    case "$arg" in
        */'Signal (2024).mp4')
            : > {shlex.quote(str(waiting))}
            while [ ! -f {shlex.quote(str(release))} ]; do sleep 0.1; done
            ;;
    esac
done
exec {shlex.quote(shutil.which("ffprobe"))} "$@"
""")
    probe.chmod(0o700)
    env = {**os.environ, "PATH": str(directory) + os.pathsep + os.environ["PATH"]}
    return env, waiting, release


def web_setup(args, work, media, web):
    data = work / "browser-data"
    env, waiting, release = hold_ffprobe(work)
    with rust_server(args.server, listen_port(), data, None, web, work, env=env,
                     serve_args=["--setup", "--setup-media-root", media]) as server:
        token = capability(data)
        empty_server(server)
        unclaimed(server)
        request(server, "/setup", 403, {"Capability": token}, origin="http://off-origin.test")
        # Chromium's Unix-domain sockets need a short profile path.
        with tempfile.TemporaryDirectory(prefix="jfsetup-") as temporary:
            alias = Path(temporary) / "run"
            alias.symlink_to(work, target_is_directory=True)
            with chromium(args.chromium, alias, work, server.origin, temporary=alias) as browser:
                browser.invoke("Page.navigate", url=server.origin + "/setup#" + token)
                until("Pinned wizard did not open", lambda: browser.js("location.hash.includes('/wizard/start')"))
                cookies = browser.invoke("Network.getCookies", urls=[server.origin + "/"])["cookies"]
                session = next(row for row in cookies if row["name"] == COOKIE)
                assert session["httpOnly"] and session["sameSite"] == "Strict"
                cookie = COOKIE + "=" + session["value"]
                assert not (data / "setup-capability").exists()
                request(server, "/setup", 404, {"Capability": token}, origin=server.origin)
                request(server, "/Library/VirtualFolders", 403, cookie=cookie)

                browser.click(".wizardStartForm button[type=submit]")
                browser.click("#txtUsername")
                browser.js("document.querySelector('#wizardUserPage #txtUsername').select()")
                browser.invoke("Input.insertText", text=ADMIN)
                browser.insert("#txtManualPassword", PASSWORD)
                browser.insert("#txtPasswordConfirm", PASSWORD)
                browser.click(".wizardUserForm button[type=submit]")
                until("Library step did not open", lambda: browser.js("location.hash.includes('/wizard/library')"))
                assert ready(server)
                scope_checks(server, media, cookie)
                for name, kind in (("Movies", "movies"), ("Shows", "tvshows")):
                    add_from_web(browser, media / name, name=name, kind=kind, selector="#addLibrary")
                assert {f["Name"] for f in request(server, "/Library/VirtualFolders", 200, cookie=cookie)[0]} == {
                    "Movies", "Shows"
                }
                assert ready(server)
                browser.click("#wizardLibraryPage .wizardNavigation button.button-submit")
                browser.click("form:has(#selectCountry) button[type=submit]")
                browser.click("form:has(#chkRemoteAccess) button[type=submit]")
                browser.click("#wizardFinishPage .btnWizardNext")
                until("Wizard did not begin indexing", waiting.exists, timeout=45)
                assert ready(server, indexing=True)
                assert request(server, "/health", 200)[0] == b"Healthy"
                assert request(server, "/System/Info/Public", 200, cookie=cookie)[0]["StartupWizardCompleted"]
                request(server, "/Startup/User", 404, cookie=cookie)
                request(server, "/Environment/Drives", 401, cookie=cookie)
                release.touch()
                until("Wizard scan did not settle", lambda: ready(server), timeout=45)
                web_login(browser, server, ADMIN, PASSWORD)
                server.sign_in(ADMIN, PASSWORD)
                movie = signal_item(server)["Id"]
                assert server.call("/Users/Me")["Policy"]["EnableContentDownloading"] is True
                assert server.call(f"/Items/{movie}")["CanDownload"] is True
                _, attachment = request(server, f"/Items/{movie}/Download", 200, method="HEAD",
                                        headers={"Authorization": server.auth})
                original = media / "Movies/Signal (2024)/Signal (2024).mp4"
                assert attachment.get_content_disposition() == "attachment"
                assert attachment.get_filename() == original.name
                assert int(attachment["Content-Length"]) == original.stat().st_size
                browser.open_movie(movie, SIGNAL)
                browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
                until("Newly indexed movie did not play in Web", lambda: (browser.time() or 0) > 1)
                assert len(server.call("/Items?Recursive=true&IncludeItemTypes=Episode")["Items"]) == 3
        log = (work / "rust-server.log").read_text()
        assert token not in log and session["value"] not in log

    with rust_server(args.server, listen_port(), data, None, web, work,
                     serve_args=["--setup", "--setup-media-root", media]) as server:
        assert ready(server)
        request(server, "/setup", 404)
        server.sign_in(ADMIN, PASSWORD)
        assert signal_item(server)["Id"] == movie
        assert {row["Name"] for row in server.call("/Library/VirtualFolders")} == {"Movies", "Shows"}
    print("Pinned Web 12.4 completed setup, indexed Movies and Shows, played a movie and kept IDs on restart",
          flush=True)
    print("The wizard-created admin received download permission and the movie attachment headers.", flush=True)


def interrupted_setup(args, work, media, web):
    data = work / "interrupted-data"
    start = ["--setup"]  # Explicit CLI library provides the only trusted browsing root.
    with rust_server(args.server, listen_port(), data, media / "Movies", web, work,
                     serve_args=start) as server:
        token = capability(data)
        _, headers = request(server, "/setup", 204, {"Capability": token}, origin=server.origin)
        cookie = headers["Set-Cookie"].split(";", 1)[0]
        auth = {"cookie": cookie, "origin": server.origin}
        assert request(server, "/Startup/FirstUser", 200, **auth)[0]["Name"] == "admin"
        request(server, "/Startup/User", 403, {"Name": "missing-origin", "Password": PASSWORD}, cookie=cookie)
        request(server, "/Startup/User", 400, {"Name": ADMIN, "Password": ""}, **auth)

        def submit(name):
            payload = {"Name": name, "Password": name + PASSWORD}
            try:
                with urlopen(Request(server.origin + "/Startup/User", json.dumps(payload).encode(), headers={
                    "Content-Type": "application/json", "Origin": server.origin, "Cookie": cookie,
                }), timeout=12) as response:
                    return response.code
            except HTTPError as error:
                with closing(error):
                    return error.code

        with ThreadPoolExecutor(max_workers=2) as clients:
            names = [ADMIN, "competing-admin"]
            outcomes = list(clients.map(submit, names))
        assert sorted(outcomes) == [204, 409], outcomes
        winner = names[outcomes.index(204)]
        request(server, "/Startup/User", 409, {"Name": winner, "Password": "replacement"}, **auth)
        assert request(server, "/Startup/User", 200, **auth)[0] == {"Name": winner}
        assert [drive["Path"] for drive in request(server, "/Environment/Drives", 200, **auth)[0]] == [
            str(media / "Movies")
        ]

    with rust_server(args.server, listen_port(), data, media / "Movies", web, work, serve_args=start) as server:
        request(server, "/setup", 404, {"Capability": token}, origin=server.origin)
        request(server, "/Startup/Complete", 404, {}, origin=server.origin, cookie=cookie)
        request(server, "/Startup/User", 404, cookie=cookie)
        expect_status(401, server.sign_in, winner, "replacement")
        server.sign_in(winner, winner + PASSWORD)
        assert server.call("/Users/Me")["Policy"]["IsAdministrator"]
        assert len(server.call("/Users")) == 1


def cli_setup(args, work, media):
    data = work / "cli-data"
    for name, policy in (("operator", ["--admin"]), ("viewer", [])):
        subprocess.run([args.server, "add-user", "--data", data, name, *policy],
                       input=PASSWORD + "\n", text=True, check=True, stdout=subprocess.DEVNULL)
    with rust_server(args.server, listen_port(), data, media / "Movies", None, work) as server:
        assert ready(server)
        assert request(server, "/System/Info/Public", 200)[0]["StartupWizardCompleted"]
        request(server, "/setup", 404)
        server.sign_in("operator", PASSWORD)
        assert server.call("/Users/Me")["Policy"]["IsAdministrator"] and signal_item(server)
        server.sign_in("viewer", PASSWORD)
        expect_status(403, server.call, "/Environment/Drives")
        expect_status(403, server.call, "/Library/VirtualFolders")
        expect_status(404, server.call, "/Startup/User", {"Name": ADMIN, "Password": PASSWORD})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--web-dir", type=Path, help="use these pinned Web assets instead of Docker")
    args = parser.parse_args()
    args.server = args.server.resolve()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="browser-setup-", dir=WORK) as temporary:
        work = Path(temporary).resolve()
        media = work / "media"
        fixture.make_assets(media)
        (media / "Escape").symlink_to(work, target_is_directory=True)
        web = args.web_dir.resolve() if args.web_dir else stage_web(work)
        web_setup(args, work, media, web)
        interrupted_setup(args, work, media, web)
        cli_setup(args, work, media)
    print("Setup capabilities, admin concurrency, path boundaries, interrupted recovery and CLI bootstrap passed")


if __name__ == "__main__":
    main()
