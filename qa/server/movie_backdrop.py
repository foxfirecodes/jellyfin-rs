# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay local movie backdrop replacement and reindexing with stock Web."""

import argparse
from contextlib import ExitStack, closing
import json
from pathlib import Path
import shutil
import tempfile
import time
from urllib.parse import parse_qs, urlsplit

from episodes import detail, items, report_stop
from index_cache import ScanProbe
from item_refresh_events import assert_update, click_refresh, collect_socket, update_frames
from library_changed import LIMITED, LIMITED_PASSWORD, WINDOW, cards, open_socket, restricted_viewer, root_ids, sign_in_client
from movie_nfo import INITIAL, SAVED_TICKS, add_limited, fields, listed, media_snapshot, prepare, wait_on_browsers
from movie_poster import ArtworkTrace, image, paint, pixels, poster_tag, trace
from smoke import OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts, listen_port, queue_media_refresh, rust_server, until, upstream, web_login


class BackdropTrace(ArtworkTrace):
    image_type = "backdrop"


def tags(server, item):
    return detail(server, item).get("BackdropImageTags") or []


def indexed(server, item, index, tag=None, *, match=None, auth=True):
    kind = "Backdrop" if index is None else f"Backdrop/{index}"
    headers = {"If-None-Match": match} if match else None
    return image(server, item, tag, kind=kind, headers=headers, auth=auth, width=None)


def banner(browser, item, screenshot):
    url = browser.js("""document.querySelector('.displayingBackdropImage')?.getAttribute('data-url')""")
    view = urlsplit(url or "")
    if not view.path.lower().startswith(f"/items/{item}/images/backdrop"):
        return None
    browser.snap(screenshot)
    rgb = list(pixels(screenshot.read_bytes(), "crop=1:1:700:130"))
    darkest = min(rgb)
    channel = rgb.index(max(rgb))
    tint = ["red", "lime", "blue"][channel] if max(rgb) - darkest >= 20 else None
    return {"path": view.path, "tag": parse_qs(view.query).get("tag", [None])[0],
            "rgb": rgb, "color": tint}


def shown(browser, item, screenshot, wanted_tag, color):
    def sample():
        current = banner(browser, item, screenshot)
        return current if current and current["tag"] == wanted_tag and current["color"] == color else None
    return until(f"Stock Web did not paint {color} detail backdrop with tag {wanted_tag}", sample)


def find_tags(server, item, accept):
    def current():
        candidate = tags(server, item)
        return (candidate,) if accept(candidate) else None
    return until("The expected backdrop tags did not publish", current)[0]


def paint_backdrop(file, color):
    paint(file, color, size="640x360")


def replay(executable, work, evidence, operator, movie, *, reference, probe=None):
    evidence.mkdir()
    if reference:
        denied = restricted_viewer(operator, True)
        operator.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
    else:
        denied, user = sign_in_client(operator, LIMITED, LIMITED_PASSWORD)
        operator.call(f"/Users/{user}/Policy", {"EnableAllFolders": False,
                      "EnabledFolders": [root_ids(operator)["Shows"]]})
    viewer, _ = sign_in_client(operator, OBSERVER, OBSERVER_PASSWORD)
    item = listed(viewer)[INITIAL[0]]
    report_stop(viewer, item, SAVED_TICKS)
    initial_detail = detail(viewer, item)
    assert initial_detail["UserData"]["PlaybackPositionTicks"] == SAVED_TICKS
    saved = media_snapshot(viewer, item)
    poster = poster_tag(viewer, item)
    assert poster and fields(viewer, item) == INITIAL
    first, second = tags(viewer, item)
    assert first != second
    scans = len(probe.scans()) if probe else None
    video_before = movie.stat()
    initial = {
        "default": indexed(viewer, item, None),
        "0": indexed(viewer, item, 0, first), "1": indexed(viewer, item, 1, second),
        "2": indexed(viewer, item, 2), "-1": indexed(viewer, item, -1),
    }
    assert initial["default"]["color"] == initial["0"]["color"] == "red"
    assert initial["1"]["color"] == "blue"
    assert initial["2"]["status"] == initial["-1"]["status"] == 404
    tag_0, tag_1 = initial["0"]["ETag"], initial["1"]["ETag"]
    assert tag_0 == f'"{first}"' and tag_1 == f'"{second}"'
    repeat = indexed(viewer, item, 1, second, match=tag_1)
    assert repeat["status"] == 304
    denied_response = indexed(denied, item, 1, second, match=tag_1)
    assert denied_response["status"] == 404
    anonymous = indexed(viewer, item, 1, second, auth=False)
    if not reference:
        assert anonymous["status"] == 404
    result = {"item": item, "initial_tags": [first, second], "initial": initial,
              "matching": repeat, "denied_conditional": denied_response, "anonymous": anonymous}
    base = movie.parent / "backdrop.png"
    next_image = movie.parent / "backdrop2.png"

    with ExitStack() as stack:
        socket = stack.enter_context(closing(open_socket(denied)))

        def open_browser(role):
            location = evidence / role
            location.mkdir()
            return stack.enter_context(chromium(executable, work / role, location, viewer.origin,
                                                 browser_type=BackdropTrace))

        op, old = (open_browser(role) for role in ("administrator", "viewer"))
        web_login(op, operator)
        op.open_movie(item, INITIAL[0])
        until("Admin Web detail and socket did not open", lambda: op.connected and item in op.js("location.hash"))
        web_login(old, viewer, OBSERVER, OBSERVER_PASSWORD)
        started = time.monotonic()
        old.click("a", text="Movies")
        until("Movies page did not open", lambda: INITIAL[0] in cards(old) and old.connected)
        old.snap(evidence / "movies.png")
        result["movies"] = trace(old, item, started)
        started = time.monotonic()
        old.click(f"#moviesPage .itemsContainer a[href*='{item}']", text=INITIAL[0])
        result["before"] = shown(old, item, evidence / "initial-banner.png", first, "red")
        browsers = {"operator": op, "viewer": old}
        if reference:
            wait_on_browsers(browsers.values(), socket, WINDOW + 2)
        result["initial_detail_web"] = trace(old, item, started)

        paint_backdrop(base, "lime")
        assert tags(viewer, item) == [first, second]
        start = click_refresh(op, item, evidence / "refresh-dialog.png")
        replacement = find_tags(viewer, item, lambda current: len(current) == 2 and current[0] != first)
        assert replacement[1] == second
        result["replacement_tags"] = replacement
        result["replacement_publication_seconds"] = round(time.monotonic() - start, 3)
        movies = "/Items?Recursive=true&IncludeItemTypes=Movie"
        result["replacement_list_tags"] = {
            label: next(row for row in items(viewer, movies + query)
                        if row["Id"] == item).get("BackdropImageTags")
            for label, query in (("default", ""), ("limit_two", "&EnableImages=true&ImageTypeLimit=2"))
        }
        if not reference:
            assert result["replacement_list_tags"]["limit_two"] == replacement
        result["replacement"] = [indexed(viewer, item, n, tag) for n, tag in enumerate(replacement)]
        assert [row["color"] for row in result["replacement"]] == ["lime", "blue"]
        result["replacement_old_url"] = indexed(viewer, item, 0, first, match=tag_0)

        def wait_phase(label, since, duration):
            scoped = wait_on_browsers(browsers.values(), socket, duration)
            result[label] = {role: trace(tab, item, since) for role, tab in browsers.items()}
            result[label]["restricted"] = scoped
            for tab in browsers.values():
                assert not update_frames(tab, item, since), result[label]
            assert not any(item in record.get("Data", {}).get("ItemsUpdated", []) for record in scoped)

        wait_phase("replacement_web", start, WINDOW + 14)
        result["open_after_replacement"] = banner(old, item, evidence / "open-after-replacement.png")
        assert result["open_after_replacement"]["tag"] in (first, second)
        fresh_start = time.monotonic()
        fresh = open_browser("fresh")
        web_login(fresh, viewer, OBSERVER, OBSERVER_PASSWORD)
        fresh.open_movie(item, INITIAL[0])
        result["fresh_after_replacement"] = shown(fresh, item, evidence / "fresh-after-replacement.png",
                                                   replacement[0], "lime")
        result["fresh_replacement_web"] = trace(fresh, item, fresh_start)
        browsers["fresh"] = fresh

        base.unlink()
        start = click_refresh(op, item)
        moved = find_tags(viewer, item, lambda current: current == [second])
        result["moved_tags"] = moved
        result["moved"] = indexed(viewer, item, 0, second)
        assert result["moved"]["color"] == "blue" and result["moved"]["ETag"] == tag_1
        assert result["moved"]["sha256"] == initial["1"]["sha256"]
        assert indexed(viewer, item, None)["color"] == "blue"
        stale = result["replacement"][0]["ETag"]
        result["old_index_zero"] = indexed(viewer, item, 0, replacement[0])
        result["stale_index_zero"] = indexed(viewer, item, 0, replacement[0], match=stale)
        result["missing_index_one"] = indexed(viewer, item, 1, second, match=tag_1)
        assert result["old_index_zero"]["color"] == "blue"
        assert result["missing_index_one"]["status"] == 404
        if reference:
            assert result["stale_index_zero"]["status"] == 304
        else:
            assert result["stale_index_zero"]["status"] == 200
            assert result["stale_index_zero"]["color"] == "blue"
            assert result["stale_index_zero"]["ETag"] == tag_1
        assert indexed(viewer, item, 0, second, match=tag_1)["status"] == 304
        wait_phase("moved_web", start, WINDOW + 3)
        result["open_after_move"] = banner(old, item, evidence / "open-after-move.png")

        def reload_details():
            previous = fresh.js("performance.timeOrigin")
            since = time.monotonic()
            fresh.invoke("Page.reload")
            until("Normal reload did not commit", lambda: fresh.js("performance.timeOrigin") != previous)
            until("Item details did not finish loading", lambda: fresh.js(
                f"document.body.innerText.includes({json.dumps(INITIAL[1])}) && location.hash.includes({json.dumps(item)})"))
            return since

        reloaded = reload_details()
        result["fresh_after_move"] = shown(fresh, item, evidence / "fresh-after-move.png", second, "blue")
        result["fresh_move_web"] = trace(fresh, item, reloaded)

        next_image.unlink()
        start = click_refresh(op, item)
        find_tags(viewer, item, lambda current: not current)
        result["removed"] = [indexed(viewer, item, n, second, match=tag_1) for n in (None, 0, 1)]
        assert all(row["status"] == 404 for row in result["removed"])
        wait_phase("removed_web", start, WINDOW + 3)
        result["open_after_removal"] = banner(old, item, evidence / "open-after-removal.png")
        reloaded = reload_details()
        assert banner(fresh, item, evidence / "fresh-after-removal.png") is None
        fresh.snap(evidence / "fresh-after-removal.png")
        result["fresh_removal_web"] = trace(fresh, item, reloaded)
        result["refresh_requests"] = op.refresh_requests

    assert poster_tag(viewer, item) == poster
    assert fields(viewer, item) == INITIAL and listed(viewer)[INITIAL[0]] == item
    assert media_snapshot(viewer, item) == saved
    assert detail(viewer, item)["UserData"] == initial_detail["UserData"]
    assert (movie.stat().st_ino, movie.stat().st_mtime_ns) == (video_before.st_ino, video_before.st_mtime_ns)
    if probe:
        assert any(row["file"] == movie.name for row in probe.scans())
        result["extra_metadata_probes"] = len(probe.scans()) - scans
        assert result["extra_metadata_probes"] == 0
    result.update(poster=poster, nfo=INITIAL, position=SAVED_TICKS, media=saved)
    (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")


def order_check(operator, movie, evidence, *, reference):
    item = listed(operator)[INITIAL[0]]
    first, second = tags(operator, item)
    with closing(open_socket(operator)) as socket:
        if reference:
            collect_socket(socket, WINDOW + 2)
        paint_backdrop(movie.parent / "backdrop1.png", "lime")
        queue_media_refresh(operator, item)
        extended = find_tags(operator, item, lambda current: len(current) == 3)
        assert extended[:2] == [first, second]
        images = [indexed(operator, item, index, tag) for index, tag in enumerate(extended)]
        assert [row["color"] for row in images] == ["red", "blue", "lime"]
        frames = collect_socket(socket, WINDOW + 3)
        update, = [frame for frame in frames if item in frame["Data"]["ItemsUpdated"]]
        assert_update(update, item)
    (evidence / "order.json").write_text(json.dumps(
        {"initial_tags": [first, second], "after_append": extended, "images": images, "frame": update},
        indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser")
    parser.add_argument("--order-only", action="store_true")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--upstream-only", action="store_true")
    modes.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    if not args.order_only and not args.browser:
        parser.error("--browser is required for the stock Web replay")
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="movie-backdrop-results-", dir=WORK))
    print(evidence, flush=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="movie-backdrop-", dir=WORK) as run:
        work = Path(run)
        media = work / "media"
        movie = prepare(media, browser=True)
        for name, color in (("backdrop2.png", "blue"), ("backdrop-1.png", "lime"),
                            ("backdrop.png", "red")):
            paint_backdrop(movie.parent / name, color)
        paint(movie.parent / "poster.png", "red")
        if not args.upstream_only:
            rust_media = work / "rust-media"
            shutil.copytree(media, rust_media)
        with upstream(work, media) as (official, web):
            if not args.rust_only:
                if args.order_only:
                    destination = evidence / "upstream"
                    destination.mkdir()
                    order_check(official, movie, destination, reference=True)
                    print("Pinned backdrop append order and notification passed", flush=True)
                else:
                    replay(args.browser, work / "reference", evidence / "upstream", official, movie, reference=True)
                    print("Pinned stock Web backdrop replay passed", flush=True)
            if not args.upstream_only:
                binary, data = ROOT / "target/debug/jellyfin-server", work / "data"
                create_accounts(binary, data, admin=True)
                add_limited(binary, data)
                probe = ScanProbe(work, probe_flag="-show_streams")
                with rust_server(binary, listen_port(), data, rust_media / "Movies", web, evidence,
                                 shows=rust_media / "Shows", env=probe.env) as rust:
                    rust.sign_in()
                    path = rust_media / movie.relative_to(media)
                    if args.order_only:
                        destination = evidence / "rust"
                        destination.mkdir()
                        order_check(rust, path, destination, reference=False)
                        print("Rust backdrop append order and notification passed", flush=True)
                    else:
                        replay(args.browser, work / "rust", evidence / "rust", rust,
                               path, reference=False, probe=probe)
                        print("Rust stock Web backdrop replay passed", flush=True)


if __name__ == "__main__":
    main()
