# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Revoke one signed-in device through stock Web while a second stays usable."""

import argparse
from contextlib import closing
import json
from pathlib import Path
import tempfile
import websocket
from urllib.parse import urlencode, urlsplit
from urllib.request import urlopen

from growing_ts import stage_web
from library_changed import open_socket
from remux import negotiate
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal,
    create_accounts, expect_status, fixture, listen_port, rust_server, signal_item,
    until, upstream, web_login,
)
from transcode_policy import FORCE_VIDEO, activate, prepare


def device(admin, name):
    viewer = fixture.Server(urlsplit(admin.origin).port)
    auth = f'MediaBrowser Client="Device QA", Device="{name}", DeviceId="{name}", Version="1"'
    viewer.auth = auth
    response = viewer.call("/Users/AuthenticateByName", {"Username": OBSERVER, "Pw": OBSERVER_PASSWORD})
    viewer.auth += f', Token="{response["AccessToken"]}"'
    return viewer


def exercise(args, work, evidence, admin, target, sibling):
    devices = admin.call("/Devices")["Items"]
    target_name = "Synthetic Phone"
    entry = next(row for row in devices if row["Name"] == target_name)
    me = target.call("/Users/Me")["Id"]
    expect_status(403, target.call, "/Devices")
    expect_status(403, target.call, "/Devices?" + urlencode({"id": entry["Id"]}), method="DELETE")
    item = signal_item(sibling)["Id"]
    routes = [] if args.pinned else activate(admin.origin, negotiate(target, item, **FORCE_VIDEO))
    healthy = [] if args.pinned else activate(admin.origin, negotiate(sibling, item, **FORCE_VIDEO))
    with closing(open_socket(target)) as socket, chromium(args.chromium, work, evidence, admin.origin) as browser:
        web_login(browser, admin)
        until("Admin did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
        browser.invoke("Page.navigate", url=admin.origin + "/web/#/dashboard/devices")
        until("Stock Web did not show both devices", lambda: browser.js(
            "document.body.innerText.includes('Synthetic Phone') && document.body.innerText.includes('Synthetic Desktop')"))
        browser.snap(evidence / "devices.png")
        rows = browser.js("[...document.querySelectorAll('tr, li, .card')].filter(e => "
                          "e.checkVisibility() && e.innerText.includes('Synthetic Phone')).map(e => e.outerHTML)")
        (evidence / "device-row.html").write_text("\n".join(rows))
        browser.select("""
            (() => {
                const target = [...document.querySelectorAll('tr, li, .card')].find(e =>
                    e.checkVisibility() && e.innerText.includes('Synthetic Phone') && e.querySelector('button'));
                return target?.querySelector('[data-testid=DeleteIcon], [data-testid=MoreVertIcon]')?.closest('button')
                    || target?.querySelector('button');
            })()
        """)
        until("Revoke control did not open", lambda: browser.js(
            "[...document.querySelectorAll('button, [role=menuitem]')].some(e => e.checkVisibility() "
            "&& /^(delete|remove|revoke)$/i.test(e.textContent.trim()))"))
        browser.select("[...document.querySelectorAll('button, [role=menuitem]')].find(e => "
                       "e.checkVisibility() && /^(delete|remove|revoke)$/i.test(e.textContent.trim()))")
        until("Stock Web did not revoke the device", lambda: browser.js("true") and any(
            row["path"].lower() == "/devices" and row.get("status") == 204 for row in browser.network))
        until("Revoked device stayed on the dashboard", lambda: browser.js(
            "!document.body.innerText.includes('Synthetic Phone') && document.body.innerText.includes('Synthetic Desktop')"))
        if not args.pinned:
            socket.settimeout(2)
            try:
                while (message := socket.recv()):
                    assert json.loads(message)["MessageType"] == "KeepAlive"
            except websocket.WebSocketConnectionClosedException:
                pass
    expect_status(401, target.call, "/Users/Me")
    for url in routes:
        expect_status(401, urlopen, url)
    for url in healthy:
        with urlopen(url, timeout=10) as response:
            assert response.read(1)
    assert sibling.call("/Users/Me")["Id"] == me
    assert signal_item(sibling)["Id"] == item
    result = {"revoked_device_disappeared": True, "sibling_account": True}
    if not args.pinned:
        result.update(socket_closed=True, revoked_hls_routes_denied=len(routes), sibling_routes_usable=len(healthy))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--pinned", action="store_true")
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="devices-") as scratch:
        work = Path(scratch)
        media, data = work / "media", work / "db"
        prepare(media)
        if args.pinned:
            with upstream(work, media) as (admin, _):
                admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
                result = exercise(args, work, evidence, admin, device(admin, "Synthetic Phone"),
                                  device(admin, "Synthetic Desktop"))
        else:
            web = stage_web(work)
            create_accounts(args.binary, data, admin=True)
            port = listen_port()

            def start():
                return rust_server(args.binary, port, data, media / "Movies", web, evidence)

            with start() as admin:
                admin.sign_in()
                target, sibling = (device(admin, name) for name in ("Synthetic Phone", "Synthetic Desktop"))
            with start() as admin:
                admin.sign_in()
                result = exercise(args, work, evidence, admin, target, sibling)
                result["device_sessions_persisted"] = True
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
