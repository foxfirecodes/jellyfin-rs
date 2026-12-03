# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Check per-viewer episode autoplay through stock Web Playback settings."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import tempfile
import time

from syncplay import control, position
from episode_srt import on_episode
from episodes import tree
from growing_ts import stage_web
from library_changed import sign_in_client
from library_scan import open_season
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, rust_server, until, upstream, web_login,
)

AUTOPLAY = "EnableNextEpisodeAutoPlay"
CHECKBOX = """[...document.querySelectorAll('label')].find(e =>
    e.checkVisibility() && e.textContent.includes('Play next episode automatically'))"""


def save(executable, work, evidence, account, username, password, enabled):
    evidence.mkdir()
    with chromium(executable, work, evidence, account.origin) as browser:
        web_login(browser, account, username, password)
        browser.click("button:has(.MuiAvatar-root), button.headerUserButton")
        control(browser, "Settings")
        browser.click("a", text="Playback")
        checked = account.call("/Users/Me")["Configuration"][AUTOPLAY]
        until("Autoplay checkbox did not load from the account", lambda:
              browser.js(f"({CHECKBOX})?.querySelector('input').checked") is checked)
        if checked != enabled:
            browser.select(CHECKBOX)
        browser.snap(evidence / "playback-setting.png")
        browser.click('button[type="submit"]', text="Save")
        until("The server did not save autoplay", lambda:
              account.call("/Users/Me")["Configuration"][AUTOPLAY] is enabled)
    return checked


def play(executable, work, evidence, account, username, password, ids, enabled):
    evidence.mkdir()
    with chromium(executable, work, evidence, account.origin) as browser:
        web_login(browser, account, username, password)
        open_season(browser, ids, [ids[name] for name in ("Arrival", "Departure", "Return")])
        browser.click(f".listItem[data-id='{ids['Arrival']}'] .listItemImageButton")
        until("Arrival did not play", lambda: on_episode(browser, ids["Arrival"]))
        started = position(browser)
        if enabled:
            until("Departure did not autoplay", lambda: on_episode(browser, ids["Departure"]), timeout=26)
            advanced = until("The successor video did not advance", lambda:
                             (sample := position(browser)) and sample["seconds"] > 0.7 and sample)
            browser.snap(evidence / "departure.png")
        else:
            until("The stopped viewer did not finish the episode", lambda: (sample := position(browser))
                  and sample["seconds"] > 16 or None, timeout=25)
            until("Playback with autoplay off did not close after Arrival", lambda: position(browser) is None)
            deadline = time.monotonic() + 2
            def stayed_stopped():
                assert not on_episode(browser, ids["Departure"])
                return time.monotonic() >= deadline
            until("Off did not stay stopped", stayed_stopped, timeout=4)
            advanced = None
    return {"arrival": started, "departure": advanced}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--pinned", action="store_true")
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    rows = {}
    with cleanup_on_signal(), ExitStack() as stack:
        work = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=WORK, prefix="autoplay-")))
        media = work / "media"
        fixture.make_assets(media)
        data = work / "db"

        def start_rust():
            return rust_server(args.server, listen_port(), data, media / "Movies", web, evidence,
                               shows=media / "Shows")

        with ExitStack() as service:
            if args.pinned:
                admin, _ = service.enter_context(upstream(work, media))
                admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
            else:
                web = stage_web(work)
                create_accounts(args.server, data, admin=True)
                admin = service.enter_context(start_rust())
                admin.sign_in()
            viewer, viewer_id = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
            admin_id = admin.call("/Users/Me")["Id"]
            rows["prior"] = {
                "on": save(args.chromium, work, evidence / "save-on", viewer, OBSERVER, OBSERVER_PASSWORD, True),
                "off": save(args.chromium, work, evidence / "save-off", admin, fixture.USER, fixture.PASSWORD, False),
            }
            if not args.pinned:
                expect_status(403, viewer.call, f"/Users/{admin_id}/Configuration", {AUTOPLAY: True})
                viewer.call("/Users/Configuration", {"SubtitleMode": "None"})
                assert viewer.call("/Users/Me")["Configuration"][AUTOPLAY] is True
                service.close()
                admin = service.enter_context(start_rust())
                assert admin.sign_in() == admin_id
                viewer, same_viewer_id = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
                assert same_viewer_id == viewer_id
            assert viewer.call("/Users/Me")["Configuration"][AUTOPLAY] is True
            assert admin.call("/Users/Me")["Configuration"][AUTOPLAY] is False
            ids = tree(admin)
            rows["on"] = play(args.chromium, work, evidence / "plays-on", viewer, OBSERVER, OBSERVER_PASSWORD, ids, True)
            rows["off"] = play(args.chromium, work, evidence / "plays-off", admin, fixture.USER, fixture.PASSWORD, ids, False)
    (evidence / "results.json").write_text(json.dumps(rows, indent=2) + "\n")


if __name__ == "__main__":
    main()
