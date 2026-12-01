# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Measure explicit metadata refresh events with stock Web's item details open."""

import argparse
from contextlib import closing
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
import time

from catalog_refresh import NEW, OLD, RefreshTrace, descriptors, details, make_assets, matches, play, render_tracks
from index_cache import ScanProbe
from library_changed import (
    LIMITED, LIMITED_PASSWORD, WINDOW, LibraryTrace, collect, open_socket, receive_pending,
    restricted_viewer, root_ids, sign_in_client,
)
from remux import TITLE, relay
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, listen_port,
    queue_media_refresh, rust_server, until, upstream, web_login,
)


class ItemTrace(RefreshTrace, LibraryTrace):
    """Observe the item action, normal Web requests and the existing socket."""


def details_ui(browser):
    return browser.js("""({
        hash: location.hash,
        visible: [...document.querySelectorAll('.itemMiscInfo, .mediaInfoItem, .mediaInfoContent, .trackSelectionField')]
            .filter(e => e.checkVisibility()).map(e => e.innerText.trim()).filter(Boolean)
    })""")


def runtime_label(snapshot, minutes):
    return f"{minutes}m" in snapshot["visible"]


def open_details(browser, server, item, *, viewer=False):
    if viewer:
        web_login(browser, server, OBSERVER, OBSERVER_PASSWORD)
    else:
        web_login(browser, server)
    browser.open_movie(item, TITLE)
    until("The initial item view or socket did not open", lambda:
          browser.connected and item in details_ui(browser)["hash"] and details_ui(browser)["visible"])


def click_refresh(browser, item, screenshot=None):
    browser.select("[...document.querySelectorAll('[data-action=menu], .btnMoreCommands')].find(e => e.checkVisibility())")
    browser.click("button, [role=option]", text="Refresh metadata")
    until("The scan-for-changes option did not open", lambda: browser.js(
        "document.querySelector('#selectMetadataRefreshMode')?.value") == "scan")
    if screenshot:
        browser.snap(screenshot)
    count = len(browser.network)
    since = time.monotonic()
    browser.click(".formDialogFooter button", text="Refresh")
    until("The Web refresh did not receive 204", lambda: browser.js("true") and any(
        entry["path"].lower() == f"/items/{item}/refresh" and entry.get("status") == 204
        for entry in browser.network[count:]))
    return since


def update_frames(browser, item, since):
    return [row for row in browser.library_events if row["time"] >= since
            and item in (row["frame"].get("Data", {}).get("ItemsUpdated") or [])]


def changed_frame(admin, viewer, restricted, item, since):
    denies = []
    def ready():
        viewer.js("true")
        admin.js("true")
        denies.extend(receive_pending(restricted))
        return update_frames(viewer, item, since) and update_frames(admin, item, since)
    until("Item update did not arrive on both Web sockets", ready, WINDOW + 20)
    return denies


def phase(admin, viewer, item, since, restricted):
    moment = lambda rows: [row | {"time": round(row["time"] - since, 3)}
                           for row in rows if row["time"] >= since]
    def summary(browser):
        ui = details_ui(browser)
        return {"events": moment(update_frames(browser, item, since)),
                "requests": moment(browser.requests), "ui": ui}
    return {"admin": summary(admin), "viewer": summary(viewer), "restricted": restricted}


def run_web(args, scratch, evidence, admin, source, replacement, *, reference):
    evidence.mkdir()
    (evidence / "admin").mkdir()
    (evidence / "viewer").mkdir()
    (evidence / "fresh").mkdir()
    if reference:
        limited = restricted_viewer(admin, True)
    else:
        limited, user = sign_in_client(admin, LIMITED, LIMITED_PASSWORD)
        admin.call(f"/Users/{user}/Policy", {"EnableAllFolders": False, "EnabledFolders": [root_ids(admin)["Shows"]]})
    viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
    item = relay(viewer)["Id"]
    assert matches(descriptors(details(viewer, item)), OLD)

    with closing(open_socket(limited)) as restricted, chromium(
            args.browser, scratch / "operator", evidence / "admin", admin.origin, browser_type=ItemTrace) as op, chromium(
            args.browser, scratch / "viewer", evidence / "viewer", viewer.origin, browser_type=ItemTrace) as web:
        open_details(op, admin, item)
        open_details(web, viewer, item, viewer=True)
        before = {"viewer": details_ui(web), "admin": details_ui(op)}
        web.snap(evidence / "before.png")
        if reference:
            # The fixture's initial library scan can still have a batch pending.
            collect(web, op, WINDOW + 1, restricted=restricted)

        os.replace(replacement, source)
        assert matches(descriptors(details(viewer, item)), OLD)
        started = click_refresh(op, item, evidence / "refresh-dialog.png")
        def published():
            candidate = descriptors(details(viewer, item))
            return candidate if matches(candidate, NEW) else None
        after = until("The changed media was not published", published, 30)
        published_after = round(time.monotonic() - started, 3)
        restricted_events = changed_frame(op, web, restricted, item, started)
        at_frame = {"viewer": details_ui(web), "admin": details_ui(op)}
        web.snap(evidence / "at-event.png")
        restricted_events.extend(collect(web, op, 14, restricted=restricted))
        change = phase(op, web, item, started, restricted_events)
        change.update({"api_detail": after, "published_after": published_after, "ui_at_frame": at_frame})
        web.snap(evidence / "after-observation.png")
        op.snap(evidence / "administrator-after-observation.png")
        result = {"item": item, "before": before, "changed": change}
        (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")

        # Open a fresh batch window for unchanged media. A second refresh probes
        # whether identical requests produce separate frames.
        unchanged = click_refresh(op, item)
        queue_media_refresh(admin, item)
        restricted_events = collect(web, op, WINDOW + 14, restricted=restricted)
        result["unchanged"] = phase(op, web, item, unchanged, restricted_events)
        result["unchanged"]["request_count"] = 2
        assert matches(descriptors(details(viewer, item)), NEW)
        (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")

        result["refresh_requests"] = op.refresh_requests
        result["playback"] = play(web, viewer, item, evidence, scratch / "received.mp4", "playing", NEW)
        assert relay(viewer)["Id"] == item
    with chromium(args.browser, scratch / "fresh", evidence / "fresh", viewer.origin,
                  browser_type=ItemTrace) as fresh:
        open_details(fresh, viewer, item, viewer=True)
        result["fresh"] = until("A fresh Web details page did not show the new runtime", lambda:
                                ui if runtime_label(ui := details_ui(fresh), 7) else None)
        fresh.snap(evidence / "fresh-details.png")
    (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    validate_web(result)
    return result


def validate_web(result):
    item = result["item"]
    detail_route = "/items/" + item.lower()
    change = result["changed"]
    for role in ("viewer", "admin"):
        assert runtime_label(result["before"][role], 6)
        assert runtime_label(change["ui_at_frame"][role], 6)
        assert runtime_label(change[role]["ui"], 6)
        event, = change[role]["events"]
        assert_update(event["frame"], item)
        assert event["time"] >= change["published_after"]
        for phase_name in ("changed", "unchanged"):
            assert not any(req["method"] == "GET" and req["path"].lower().endswith(detail_route)
                           for req in result[phase_name][role]["requests"])
        assert not result["unchanged"][role]["events"]
    for phase_name in ("changed", "unchanged"):
        assert not any(item in (frame["Data"].get("ItemsUpdated") or [])
                       for frame in result[phase_name]["restricted"])
    assert runtime_label(result["fresh"], 7)


def collect_socket(socket, seconds):
    received = []
    deadline = time.monotonic() + seconds
    def pump():
        received.extend(receive_pending(socket))
        return time.monotonic() >= deadline
    until("The observation window did not finish", pump, seconds + 5)
    return received


def failed_refreshes(work, evidence):
    evidence.mkdir()
    movies = work / "Movies"
    movies.mkdir()
    source = movies / "Probe Check.mp4"
    render_tracks(source, 18, 160)
    failed, stale, final = [work / f"{version}.mp4" for version in ("failed", "stale", "final")]
    render_tracks(failed, 24, 192)
    render_tracks(stale, 30, 224)
    render_tracks(final, 42, 256, two_tracks=True)
    binary = ROOT / "target/debug/jellyfin-server"
    data = work / "db"
    create_accounts(binary, data, admin=True)
    probe = ScanProbe(work, probe_flag="-show_streams")
    with rust_server(binary, listen_port(), data, movies, None, evidence, env=probe.env) as admin:
        admin.sign_in()
        movie, = admin.call("/Items?Recursive=true&IncludeItemTypes=Movie")["Items"]
        item = movie["Id"]
        initial = descriptors(details(admin, item))
        log = evidence / "rust-server.log"
        with closing(open_socket(admin)) as socket:
            failed.replace(source)
            probe.fail.touch()
            queue_media_refresh(admin, item)
            until("The controlled probe failure was not logged", lambda:
                  f"Media refresh for {item}:" in log.read_text())
            assert descriptors(details(admin, item)) == initial
            expect_status(409, admin.call, f"/Items/{item}/PlaybackInfo")

            stale.replace(source)
            probe.hold.touch()
            queue_media_refresh(admin, item)
            pid = until("The superseded probe did not start", probe.stopped_worker)
            try:
                final.replace(source)
                assert descriptors(details(admin, item)) == initial
            finally:
                os.kill(pid, signal.SIGCONT)
            until("The superseded probe was not rejected", lambda:
                  "changed during media refresh" in log.read_text())
            assert descriptors(details(admin, item)) == initial
            expect_status(409, admin.call, f"/Items/{item}/PlaybackInfo")
            rejected_frames = collect_socket(socket, WINDOW + 2)
            assert not rejected_frames, rejected_frames

            queue_media_refresh(admin, item)
            queue_media_refresh(admin, item)
            def published():
                current = descriptors(details(admin, item))
                return current if current["runtime"] == 42 and len(current["streams"]) == 3 else None
            current = until("The valid replacement was not published", published)
            confirmed = collect_socket(socket, WINDOW + 2)
            update, = confirmed
            assert_update(update, item)
    (evidence / "result.json").write_text(json.dumps(
        {"initial": initial, "after_rejected": rejected_frames, "after_retry": current,
         "retry_frame": update, "probes": probe.scans()}, indent=2) + "\n")


def assert_update(frame, item):
    assert frame["MessageType"] == "LibraryChanged"
    assert len(frame["MessageId"]) == 32
    data = frame["Data"]
    assert data == {"ItemsUpdated": [item], "ItemsAdded": [], "ItemsRemoved": [],
                    "FoldersAddedTo": [], "FoldersRemovedFrom": [], "CollectionFolders": [],
                    "IsEmpty": False}, data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser")
    side = parser.add_mutually_exclusive_group()
    side.add_argument("--upstream-only", action="store_true")
    side.add_argument("--rust-only", action="store_true")
    side.add_argument("--failure-only", action="store_true")
    args = parser.parse_args()
    if not args.browser and not args.failure_only:
        parser.error("--browser is required for the stock Web replay")
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="item-refresh-events-results-", dir=WORK))
    print(evidence, flush=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="item-refresh-events-", dir=WORK) as parent:
        scratch = Path(parent)
        if args.failure_only:
            failed_refreshes(scratch, evidence / "failures")
            print("Rust failed and superseded refreshes stayed quiet and a valid retry notified once", flush=True)
            return
        media = scratch / "media"
        source, replacement = make_assets(scratch, media)
        if not args.upstream_only:
            rust_media = scratch / "rust-media"
            shutil.copytree(media, rust_media)
            spare = scratch / "rust-replacement.flv"
            shutil.copy2(replacement, spare)
        with upstream(scratch, media) as (admin, web):
            if not args.rust_only:
                admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
                run_web(args, scratch / "upstream-browser", evidence / "upstream", admin, source, replacement, reference=True)
                print("Pinned explicit refresh and stock Web observation captured", flush=True)
            if not args.upstream_only:
                binary, data = ROOT / "target/debug/jellyfin-server", scratch / "db"
                create_accounts(binary, data, admin=True)
                subprocess.run([binary, "add-user", "--data", data, LIMITED], input=LIMITED_PASSWORD + "\n",
                               text=True, check=True, stdout=subprocess.DEVNULL)
                with rust_server(binary, listen_port(), data, rust_media / "Movies", web, evidence, shows=rust_media / "Shows") as rust:
                    rust.sign_in()
                    run_web(args, scratch / "rust-browser", evidence / "rust", rust,
                            rust_media / source.relative_to(media), spare, reference=False)
                    print("Rust explicit refresh and stock Web observation captured", flush=True)


if __name__ == "__main__":
    main()
