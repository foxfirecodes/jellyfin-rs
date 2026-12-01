# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay a local movie title and overview refresh with unmodified stock Web."""

import argparse
from contextlib import closing, nullcontext
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
from xml.etree import ElementTree

from catalog_refresh import descriptors
from episodes import detail, items, report_stop
from index_cache import ScanProbe
from item_refresh_events import ItemTrace, assert_update, click_refresh, collect_socket, update_frames
from library_changed import LIMITED, LIMITED_PASSWORD, WINDOW, cards, open_socket, receive_pending, restricted_viewer, root_ids, sign_in_client
from library_scan import stop
from long_remux import click_resume, frame
from remux import read
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts, fixture, listen_port,
    queue_media_refresh, resume_position, rust_server, until, upstream, web_login,
)

STEM = "Cedar Circuit (2024)"
INITIAL = ("Cedar Folder", "A local overview from the folder sidecar.")
STEM_FALLBACK = ("Cedar Stem", "A local overview from the matching filename.")
UPDATED = ("Cedar Revised", "A revised overview & a synthetic signal.")
SAVED_TICKS = 1_250_000_000


def write_nfo(path, title=None, plot=None):
    root = ElementTree.Element("movie")
    for name, value in (("title", title), ("plot", plot)):
        if value is not None:
            ElementTree.SubElement(root, name).text = value
    staged = path.with_suffix(".stage")
    ElementTree.ElementTree(root).write(staged, encoding="utf-8", xml_declaration=True)
    staged.replace(path)


def prepare(media, browser):
    fixture.make_assets(media)
    source = next((media / "Movies").rglob("Signal*.mp4"))
    folder = media / "Movies" / STEM
    folder.mkdir()
    movie = folder / (STEM + ".mp4")
    if browser:
        fixture.render("-stream_loop", "-1", "-i", str(source), "-t", "360", "-c", "copy", str(movie))
    else:
        shutil.copyfile(source, movie)
    write_nfo(movie.with_suffix(".nfo"), *STEM_FALLBACK)
    write_nfo(folder / "movie.nfo", *INITIAL)
    flat = media / "Movies" / "Pine Flat (2021).mp4"
    shutil.copyfile(source, flat)
    write_nfo(flat.with_suffix(".nfo"), "Pine Exact", "The flat movie uses its own sidecar.")
    write_nfo(flat.parent / "movie.nfo", "Shared Root", "The root sidecar is a decoy.")
    if not browser:
        shared = media / "Movies" / "Shared Folder"
        shared.mkdir()
        for name in ("Birch Own", "Elm Own"):
            path = shared / (name + ".mp4")
            shutil.copyfile(source, path)
            write_nfo(path.with_suffix(".nfo"), name, "Use the file-sidecar in a shared directory.")
        write_nfo(shared / "movie.nfo", "Shared Decoy", "The shared folder sidecar is a decoy.")
    return movie


def fields(server, item):
    data = detail(server, item)
    return data["Name"], data.get("Overview")


def media_snapshot(server, item):
    info = detail(server, item)
    source, = info["MediaSources"]
    assert info["RunTimeTicks"] == source["RunTimeTicks"]
    assert descriptors(info) == descriptors(source)
    return descriptors(source) | {"id": source["Id"], "size": source.get("Size"),
                                  "default_audio": source.get("DefaultAudioStreamIndex")}


def listed(server):
    return {item["Name"]: item["Id"] for item in items(server, "/Items?Recursive=true&IncludeItemTypes=Movie")}


def visible_details(browser, item):
    return browser.js(f"""(() => {{
        const text = document.body.innerText;
        return {{item: location.hash.includes({json.dumps(item)}),
            title_before: text.includes({json.dumps(INITIAL[0])}),
            plot_before: text.includes({json.dumps(INITIAL[1])}),
            title_after: text.includes({json.dumps(UPDATED[0])}),
            plot_after: text.includes({json.dumps(UPDATED[1])})}};
    }})()""")


def open_detail(browser, server, item, title, *, viewer=False):
    if viewer:
        web_login(browser, server, OBSERVER, OBSERVER_PASSWORD)
    else:
        web_login(browser, server)
    browser.open_movie(item, title)
    until("The item page did not open", lambda: visible_details(browser, item)["item"] and browser.connected)


def wait_on_browsers(browsers, restricted, seconds):
    received = []
    deadline = time.monotonic() + seconds
    def pump():
        for browser in browsers:
            browser.js("true")
        received.extend(receive_pending(restricted))
        return time.monotonic() >= deadline
    until("The observation period did not finish", pump, seconds + 5)
    return received


def phase(browsers, item, since, restricted):
    result = {}
    for role, browser in browsers.items():
        browser.js("true")
        def relative(rows):
            return [row | {"time": round(row["time"] - since, 3)} for row in rows if row["time"] >= since]
        result[role] = {"events": relative(update_frames(browser, item, since)),
                        "requests": relative(browser.requests),
                        "ui": cards(browser) if role == "listing" else visible_details(browser, item)}
    result["restricted"] = restricted
    return result


def nfo_web(args, scratch, evidence, admin, movie, *, reference, probe=None):
    evidence.mkdir()
    for role in ("administrator", "viewer", "listing", "fresh"):
        (evidence / role).mkdir()
    if reference:
        restricted = restricted_viewer(admin, True)
    else:
        restricted, user = sign_in_client(admin, LIMITED, LIMITED_PASSWORD)
        admin.call(f"/Users/{user}/Policy", {"EnableAllFolders": False, "EnabledFolders": [root_ids(admin)["Shows"]]})
    viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
    def indexed():
        return listed(viewer).get(INITIAL[0])
    item = until("Cedar did not import the preferred folder sidecar", indexed, 30)
    assert fields(viewer, item) == INITIAL
    initial_names = listed(viewer)
    assert "Pine Exact" in initial_names and STEM_FALLBACK[0] not in initial_names
    initial_probe_count = len(probe.scans()) if probe else None
    before_video = media_snapshot(viewer, item)
    file_before = movie.stat()
    report_stop(viewer, item, SAVED_TICKS)
    assert resume_position(viewer, item) == SAVED_TICKS
    watch_state = detail(viewer, item)["UserData"]
    stream = f"{viewer.origin}/Videos/{item}/stream.mp4?Static=true&MediaSourceId={item}"
    initial_bytes = read(stream, Authorization=viewer.auth, Range="bytes=0-63")
    result = {"item": item, "initial": INITIAL, "listing_initial": initial_names,
              "watch_position": SAVED_TICKS, "video": before_video}
    if reference:
        movie_library = next(row["LibraryOptions"] for row in admin.call("/Library/VirtualFolders") if row["Name"] == "Movies")
        result["reference_options"] = {field: movie_library.get(field) for field in (
            "EnableInternetProviders", "MetadataSavers", "DisabledMetadataFetchers", "EnableRealtimeMonitor")}
    with closing(open_socket(restricted)) as denied, chromium(
            args.browser, scratch / "operator", evidence / "administrator", admin.origin, browser_type=ItemTrace) as op, chromium(
            args.browser, scratch / "viewer", evidence / "viewer", viewer.origin, browser_type=ItemTrace) as web, chromium(
            args.browser, scratch / "listing", evidence / "listing", viewer.origin, browser_type=ItemTrace) as grid:
        open_detail(op, admin, item, INITIAL[0])
        open_detail(web, viewer, item, INITIAL[0], viewer=True)
        until("The initial overview did not render", lambda: visible_details(web, item)["plot_before"])
        web_login(grid, viewer, OBSERVER, OBSERVER_PASSWORD)
        grid.click("a", text="Movies")
        until("The initial listing did not render", lambda: grid.connected and INITIAL[0] in cards(grid))
        browsers = {"admin": op, "viewer": web, "listing": grid}
        web.snap(evidence / "before-details.png")
        grid.snap(evidence / "before-listing.png")
        if reference:
            # Jellyfin's NFO provider compares its mtime to DateLastSaved plus
            # one minute. Let the original record age and drain startup events.
            wait_on_browsers(browsers.values(), denied, 64)
        write_nfo(movie.parent / "movie.nfo", *UPDATED)
        assert fields(viewer, item) == INITIAL
        started = click_refresh(op, item, evidence / "refresh-dialog.png")
        until("The changed title and plot did not publish", lambda: fields(viewer, item) == UPDATED, 25)
        assert listed(viewer).get(UPDATED[0]) == item and INITIAL[0] not in listed(viewer)
        published_after = round(time.monotonic() - started, 3)
        changed_denied = []
        def notified():
            for browser in browsers.values():
                browser.js("true")
            changed_denied.extend(receive_pending(denied))
            return all(update_frames(browser, item, started) for browser in browsers.values())
        until("The changed item did not reach all authorized browsers", notified, WINDOW + 20)
        at_event = phase(browsers, item, started, changed_denied)
        changed_denied.extend(wait_on_browsers(browsers.values(), denied, 14))
        result["changed"] = phase(browsers, item, started, changed_denied)
        result["changed"]["published_after"] = published_after
        result["changed"]["ui_at_event"] = {role: at_event[role]["ui"] for role in browsers}
        web.snap(evidence / "live-details.png")
        grid.snap(evidence / "live-listing.png")
        assert media_snapshot(viewer, item) == before_video
        assert detail(viewer, item)["UserData"] == watch_state
        assert read(stream, Authorization=viewer.auth, Range="bytes=0-63") == initial_bytes
        if probe:
            assert len(probe.scans()) == initial_probe_count

        unchanged = click_refresh(op, item)
        result["unchanged"] = phase(browsers, item, unchanged,
                                    wait_on_browsers(browsers.values(), denied, WINDOW + 3))
        assert fields(viewer, item) == UPDATED
        result["refresh_requests"] = op.refresh_requests
        (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")

    with chromium(args.browser, scratch / "fresh", evidence / "fresh", viewer.origin, browser_type=ItemTrace) as fresh:
        web_login(fresh, viewer, OBSERVER, OBSERVER_PASSWORD)
        fresh.click("a", text="Movies")
        result["fresh_listing"] = until("A freshly opened Movies grid did not show the new title",
                                        lambda: current if UPDATED[0] in (current := cards(fresh)) else None)
        fresh.snap(evidence / "fresh-listing.png")
        fresh.click(f"#moviesPage .itemsContainer a[href*='{item}']", text=UPDATED[0])
        result["fresh_details"] = until("A fresh detail page did not display the new overview", lambda:
                                        snapshot if (snapshot := visible_details(fresh, item))["plot_after"] else None)
        fresh.snap(evidence / "fresh-details.png")
        fresh.invoke("Page.navigate", url=viewer.origin + "/web/#/home")
        click_resume(fresh, item)
        result["resumed_frame"] = frame(fresh, SAVED_TICKS / 10_000_000)
        fresh.snap(evidence / "resumed-playback.png")
        result["play_method"] = stop(fresh)["method"]
    if probe:
        result["metadata_probe_count"] = len(probe.scans()) - initial_probe_count
    assert movie.stat().st_ino == file_before.st_ino and movie.stat().st_mtime_ns == file_before.st_mtime_ns
    (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    validate(result)
    return result


def validate(result):
    item = result["item"]
    assert result["play_method"] == "DirectPlay"
    assert result["fresh_details"]["item"] and result["fresh_details"]["title_after"]
    assert INITIAL[0] not in result["fresh_listing"]
    for role in ("admin", "viewer", "listing"):
        changed = result["changed"][role]
        entry, = changed["events"]
        assert_update(entry["frame"], item)
        assert entry["time"] > result["changed"]["published_after"]
        assert not result["unchanged"][role]["events"]
        assert not any(row["method"] == "GET" and row["path"].lower().endswith("/items/" + item)
                       for row in changed["requests"])
        if role != "listing":
            assert changed["ui"]["item"] and changed["ui"]["title_before"] and changed["ui"]["plot_before"]
        else:
            assert INITIAL[0] in changed["ui"] and UPDATED[0] not in changed["ui"]
            assert not any(row["method"] == "GET" and row["path"].lower() == "/items"
                           for row in changed["requests"])
    assert not result["changed"]["restricted"]
    assert not result["unchanged"]["restricted"]
    assert result.get("metadata_probe_count", 0) == 0


def add_limited(binary, data):
    subprocess.run([binary, "add-user", "--data", data, LIMITED], input=LIMITED_PASSWORD + "\n",
                   text=True, check=True, stdout=subprocess.DEVNULL)


def nfo_fields(admin, movie, evidence, probe=None):
    item = until("The initial title did not index", lambda: listed(admin).get(INITIAL[0]))
    original = fields(admin, item)
    assert original == INITIAL
    initial_names = listed(admin)
    assert {"Birch Own", "Elm Own", "Pine Exact"} <= set(initial_names)
    assert not {"Shared Decoy", "Shared Root", STEM_FALLBACK[0]} & set(initial_names)
    initial_video = media_snapshot(admin, item)
    preferred = movie.parent / "movie.nfo"
    exact = movie.with_suffix(".nfo")
    scans = len(probe.scans()) if probe else None
    evidence.mkdir()

    def dated(path):
        if probe is None:
            # The browser replay waits out the normal guard. This HTTP matrix
            # moves only the sidecar mtime to test each field in a short run.
            stamp = time.time() + 180
            os.utime(path, (stamp, stamp))

    with closing(open_socket(admin)) as socket:
        preferred.write_text("<movie><title>Unsafe prefix</title><plot>unfinished")
        dated(preferred)
        queue_media_refresh(admin, item)
        if probe:
            log = evidence.parent / "rust-server.log"
            until("The malformed sidecar was not rejected", lambda: "Movie NFO for " in log.read_text())
        invalid_events = collect_socket(socket, WINDOW + 2)
        assert not any(item in update["Data"]["ItemsUpdated"] for update in invalid_events)
        assert fields(admin, item) == original

        write_nfo(preferred, *UPDATED)
        dated(preferred)
        queue_media_refresh(admin, item)
        until("The valid retry did not publish", lambda: fields(admin, item) == UPDATED)
        retry_events = collect_socket(socket, WINDOW + 2)
        retry, = [event for event in retry_events if item in event["Data"]["ItemsUpdated"]]
        assert_update(retry, item)

    snapshots = {"initial": original, "invalid": original, "recovered": UPDATED}
    changes = [
        ("missing_plot", "Cedar Title Only", None, ("Cedar Title Only", UPDATED[1])),
        ("empty_plot", "Cedar Empty Plot", "", ("Cedar Empty Plot", UPDATED[1])),
        ("blank_title", "  ", "Overview with a blank title.", ("Cedar Empty Plot", "Overview with a blank title.")),
        ("missing_title", None, "Overview with a missing title.", ("Cedar Empty Plot", "Overview with a missing title.")),
        ("whitespace_plot", "Cedar Blank Plot", "  ", ("Cedar Blank Plot", "Overview with a missing title.")),
    ]
    for label, title, plot, expected in changes:
        write_nfo(preferred, title, plot)
        dated(preferred)
        queue_media_refresh(admin, item)
        until(f"{label} did not preserve the appropriate field", lambda: fields(admin, item) == expected)
        snapshots[label] = fields(admin, item)
    preferred.unlink()
    dated(exact)
    queue_media_refresh(admin, item)
    until("The filename sidecar did not take over", lambda: fields(admin, item) == STEM_FALLBACK)
    snapshots["fallback"] = fields(admin, item)
    exact.unlink()
    queue_media_refresh(admin, item)
    if probe:
        assert len(probe.scans()) == scans
    assert fields(admin, item) == STEM_FALLBACK
    assert media_snapshot(admin, item) == initial_video
    snapshots["removed"] = fields(admin, item)
    data = {"initial_names": initial_names, "fields": snapshots, "platform_mtime_injected": probe is None,
            "rejected_target_frames": [], "retry_event": retry, "added_media_probes": 0 if probe else None}
    (evidence / "fields.json").write_text(json.dumps(data, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser")
    parser.add_argument("--fields-only", action="store_true")
    side = parser.add_mutually_exclusive_group()
    side.add_argument("--upstream-only", action="store_true")
    side.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    if not args.browser and not args.fields_only:
        parser.error("--browser is required for the paired Web replay")
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="movie-nfo-results-", dir=WORK))
    print(evidence, flush=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="movie-nfo-", dir=WORK) as parent:
        scratch = Path(parent)
        media = scratch / "media"
        movie = prepare(media, browser=not args.fields_only)
        if not args.upstream_only:
            rust_media = scratch / "rust-media"
            shutil.copytree(media, rust_media)
        reference = nullcontext((None, None)) if args.fields_only and args.rust_only else upstream(scratch, media)
        with reference as (admin, web):
            if not args.rust_only:
                if args.fields_only:
                    nfo_fields(admin, movie, evidence / "upstream")
                    print("Pinned NFO precedence, fields and malformed retry passed", flush=True)
                else:
                    admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
                    nfo_web(args, scratch / "upstream-browser", evidence / "upstream", admin, movie, reference=True)
                    print("Pinned stock Web NFO refresh replay passed", flush=True)
            if not args.upstream_only:
                binary, data = ROOT / "target/debug/jellyfin-server", scratch / "db"
                create_accounts(binary, data, admin=True)
                add_limited(binary, data)
                probe = ScanProbe(scratch, probe_flag="-show_streams")
                with rust_server(binary, listen_port(), data, rust_media / "Movies", web, evidence,
                                 shows=rust_media / "Shows", env=probe.env) as rust:
                    rust.sign_in()
                    path = rust_media / movie.relative_to(media)
                    if args.fields_only:
                        nfo_fields(rust, path, evidence / "rust", probe)
                        print("Rust NFO precedence, fields and malformed retry passed", flush=True)
                    else:
                        nfo_web(args, scratch / "rust-browser", evidence / "rust", rust,
                                path, reference=False, probe=probe)
                        print("Rust stock Web NFO refresh replay passed", flush=True)


if __name__ == "__main__":
    main()
