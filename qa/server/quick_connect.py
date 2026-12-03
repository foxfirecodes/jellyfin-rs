# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Approve a virtual playback device from stock Web and check token ownership."""

import argparse
from contextlib import ExitStack, contextmanager
import json
from pathlib import Path
import re
import tempfile
from urllib.parse import urlencode, urlsplit

from syncplay import control, inspect
from growing_ts import stage_web
from library_changed import root_ids, sign_in_client
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, rust_server, until, upstream, web_login,
)


def web_offer(browser, origin):
    browser.invoke("Page.navigate", url=origin + "/web/")
    control(browser, "Use Quick Connect")

    def displayed_code():
        match = re.search(r"\b[0-9]{6}\b", browser.js("document.body.innerText"))
        return match[0] if match else None

    return until("Stock Web did not display a Quick Connect code", displayed_code)


def web_approve(browser, code):
    browser.invoke("Page.navigate", url=browser.origin + "/web/")
    browser.click("button:has(.MuiAvatar-root), button.headerUserButton")
    control(browser, "Quick Connect")
    controls = inspect(browser)
    browser.select("""[...document.querySelectorAll('input')].find(e =>
        e.checkVisibility() && (e.id.toLowerCase().includes('code') || e.inputMode === 'numeric'))""")
    browser.invoke("Input.insertText", text=code)
    control(browser, "Authorize")
    return controls


def web_replay(executable, work, evidence, admin):
    rows = {}
    with ExitStack() as stack:
        phone = stack.enter_context(chromium(executable, work, evidence / "phone", admin.origin))
        tv = stack.enter_context(chromium(executable, work, evidence / "tv", admin.origin))
        # Keep the signed-in consumer at a phone viewport and the sign-in device at the default large layout.
        phone.invoke("Emulation.setDeviceMetricsOverride", width=430, height=900, deviceScaleFactor=1, mobile=True)
        try:
            web_login(phone, admin, OBSERVER, OBSERVER_PASSWORD)
            code = web_offer(tv, admin.origin)
            rows["phone_controls"] = web_approve(phone, code)

            def approved():
                return tv.js("""[...document.querySelectorAll('a')].some(e=>
                    e.checkVisibility() && e.textContent.trim() === 'Shows')""")

            until("Virtual sign-in device did not open the allowed library", approved)
            rows["tv_allowed_shows"] = True
            assert not tv.js("""[...document.querySelectorAll('a')].some(e=>
                e.checkVisibility() && e.textContent.trim() === 'Movies')""")
            tv.snap(evidence / "allowed-libraries.png")
            rows["restricted_movies"] = True
            phone.js("true")
            rows["http"] = {
                client_name: [row for row in client.network if "quickconnect" in row["path"].lower()]
                for client_name, client in (("phone", phone), ("tv", tv))
            }
            assert any(row["path"] == "/QuickConnect/Authorize" and row["status"] == 200
                       for row in rows["http"]["phone"])
            assert any(row["path"] == "/Users/AuthenticateWithQuickConnect" and row["status"] == 200
                       for row in rows["http"]["tv"])
        finally:
            (evidence / "web.json").write_text(json.dumps(rows, indent=2) + "\n")


def wire_checks(admin, viewer):
    def device(id):
        client = fixture.Server(urlsplit(admin.origin).port)
        client.auth = f'MediaBrowser Client="Quick Connect QA", Device="Synthetic TV", DeviceId="{id}", Version="1"'
        return client

    tv, bystander = device("qc-tv"), device("qc-other")
    assert tv.call("/QuickConnect/Enabled") is True
    offer = tv.call("/QuickConnect/Initiate", method="POST")
    assert offer["Authenticated"] is False and offer["DeviceId"] == "qc-tv"
    code = urlencode({"code": offer["Code"]})
    status = "/QuickConnect/Connect?" + urlencode({"secret": offer["Secret"]})
    redeem = "/Users/AuthenticateWithQuickConnect"
    expect_status(401, tv.call, redeem, {"Secret": offer["Secret"]})
    expect_status(401, bystander.call, f"/QuickConnect/Authorize?{code}", method="POST")
    assert viewer.call(f"/QuickConnect/Authorize?{code}", method="POST") is True
    assert tv.call(status)["Authenticated"]
    expect_status(401, bystander.call, redeem, {"Secret": offer["Secret"]})
    result = tv.call(redeem, {"Secret": offer["Secret"]})
    expect_status(404, tv.call, redeem, {"Secret": offer["Secret"]})
    expect_status(404, tv.call, status)
    assert result["User"]["Id"] == viewer.call("/Users/Me")["Id"]
    assert result["AccessToken"] not in viewer.auth
    tv.auth += f', Token="{result["AccessToken"]}"'
    assert set(root_ids(tv)) == {"Shows"}
    tv.call("/Sessions/Logout", method="POST")
    expect_status(401, tv.call, "/Users/Me")
    assert viewer.call("/Users/Me")["Id"] == result["User"]["Id"]

    stale = tv.call("/QuickConnect/Initiate", method="POST")
    assert viewer.call("/QuickConnect/Authorize?" + urlencode({"code": stale["Code"]}), method="POST")
    viewer.call("/Sessions/Logout", method="POST")
    expect_status(401, tv.call, redeem, {"Secret": stale["Secret"]})
    return {"early": 401, "anonymous_approval": 401, "wrong_device": 401, "reused": 404,
            "revoked_approver": 401, "second_session": True, "allowed_libraries": ["Shows"]}


@contextmanager
def isolated_server(binary, pinned, work, evidence):
    with ExitStack() as stack:
        media = work / "media"
        fixture.make_assets(media)
        if pinned:
            admin, _ = stack.enter_context(upstream(work, media))
            admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
        else:
            web = stage_web(work)
            data = work / "db"
            create_accounts(binary, data, admin=True)
            admin = stack.enter_context(rust_server(binary, listen_port(), data, media / "Movies",
                                                     web, evidence, shows=media / "Shows"))
            admin.sign_in()
        viewer, viewer_id = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        policy = viewer.call("/Users/Me")["Policy"]
        admin.call(f"/Users/{viewer_id}/Policy", policy | {
            "EnableAllFolders": False, "EnabledFolders": [root_ids(admin)["Shows"]],
        })
        yield admin, viewer


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--pinned", action="store_true")
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    for name in ("phone", "tv"):
        (evidence / name).mkdir()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), ExitStack() as stack:
        work = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=WORK, prefix="quick-connect-")))
        admin, viewer = stack.enter_context(isolated_server(args.binary, args.pinned, work, evidence))
        web_replay(args.chromium, work, evidence, admin)
        if not args.pinned:
            (evidence / "http.json").write_text(json.dumps(wire_checks(admin, viewer), indent=2) + "\n")


if __name__ == "__main__":
    main()
