# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay a local movie poster refresh with unmodified stock Jellyfin Web."""

import argparse
from contextlib import ExitStack, closing
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlsplit
from urllib.request import Request, urlopen

from episodes import detail, items, report_stop
from index_cache import ScanProbe
from item_refresh_events import ItemTrace, assert_update, click_refresh, update_frames
from library_changed import LIMITED, LIMITED_PASSWORD, WINDOW, cards, open_socket, restricted_viewer, root_ids, sign_in_client
from movie_nfo import INITIAL, SAVED_TICKS, add_limited, fields, listed, media_snapshot, open_detail, prepare, wait_on_browsers
from smoke import OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts, fixture, listen_port, queue_media_refresh, rust_server, until, upstream, web_login


class ArtworkTrace(ItemTrace):
    image_type = "primary"

    def __init__(self, *args):
        super().__init__(*args)
        self.images = {}

    def observe(self, message):
        super().observe(message)
        event = message.get("method")
        params = message.get("params", {})
        key = params.get("requestId")
        if event == "Network.requestWillBeSent":
            url = urlsplit(params["request"]["url"])
            parts = url.path.lower().split("/")
            if (params["request"]["url"].startswith(self.origin + "/")
                and parts[1:2] == ["items"] and parts[3:5] == ["images", self.image_type]):
                options = {name: values[0] for name, values in parse_qs(url.query).items()
                           if name.lower() in ("tag", "width", "height", "maxwidth", "maxheight", "quality")}
                self.images[key] = {"path": url.path, "options": options, "time": time.monotonic()}
        elif key in self.images and event == "Network.requestServedFromCache":
            self.images[key]["served_from_cache"] = True
        elif key in self.images and event in ("Network.responseReceived", "Network.responseReceivedExtraInfo"):
            response = params.get("response", params)
            headers = {name.lower(): val for name, val in response["headers"].items()}
            row = self.images[key]
            if event == "Network.responseReceived":
                row.update(status=response["status"], from_disk_cache=response["fromDiskCache"])
            else:
                row["wire_status"] = params["statusCode"]
            row.update({name: headers[name] for name in ("cache-control", "etag", "last-modified", "content-type")
                        if name in headers})


def paint(path, color, *, size="320x480"):
    staged = path.with_suffix(".staged.png")
    fixture.render("-f", "lavfi", "-i", f"color=c={color}:s={size}",
                   "-frames:v", "1", "-threads", "1", str(staged))
    staged.replace(path)


def pixels(data, crop):
    return subprocess.run(
        ["ffmpeg", "-v", "error", "-i", "pipe:0", "-vf", f"format=rgb24,{crop}",
         "-frames:v", "1", "-threads", "1", "-f", "rawvideo", "pipe:1"],
        input=data, stdout=subprocess.PIPE, check=True).stdout


def color(pixel):
    r, g, b = pixel
    if r > 200 and g < 60 and b < 60:
        return "red"
    if b > 200 and r < 60 and g < 60:
        return "blue"
    if g > 200 and r < 60 and b < 60:
        return "lime"
    return None


def image(server, item, tag, *, kind="Primary", headers=None, auth=True, width=220):
    options = {"tag": tag, "maxWidth": width}
    query = "&".join(f"{key}={value}" for key, value in options.items() if value)
    request = Request(f"{server.origin}/Items/{item}/Images/{kind}?{query}",
                      headers=({"Authorization": server.auth} if auth else {}) | (headers or {}))
    try:
        response = urlopen(request, timeout=10)
    except HTTPError as error:
        response = error
    with response:
        body = response.read()
        result = {"status": response.status, "bytes": len(body),
                  **{key: response.headers.get(key) for key in ("Cache-Control", "ETag", "Last-Modified", "Content-Type")}}
        if response.status == 200:
            pixel = pixels(body, "crop=1:1:iw/4:ih/4")
            result.update(rgb=list(pixel), color=color(pixel), sha256=sha256(body).hexdigest())
        return result


def poster_tag(server, item):
    return detail(server, item).get("ImageTags", {}).get("Primary")


def pictured(browser, item, tag, screenshot, expected, *, listing=False):
    # Stock Web can render the image as a CSS background or an img element.
    scope = "#moviesPage .itemsContainer" if listing else "body"
    expression = """(() => {
        for (const e of document.querySelectorAll(QS)) {
            if (!e.checkVisibility()) continue;
            const source = (e.currentSrc || '') + ' ' + getComputedStyle(e).backgroundImage;
            if (!source.toLowerCase().includes(ART) || !source.includes(TAG)) continue;
            const box = e.getBoundingClientRect();
            const point = [Math.round(box.left + box.width * .25), Math.round(box.top + box.height * .33)];
            if (box.width > 20 && box.height > 20 && point[0] >= 0 && point[1] >= 0
                && point[0] < innerWidth && point[1] < innerHeight) return point;
        }
        return null;
    })()""".replace("QS", json.dumps(f"{scope} img, {scope} [style*=background]")).replace(
        "ART", json.dumps(f"/items/{item}/images/primary".lower())).replace("TAG", json.dumps(tag))

    def sample():
        if not (point := browser.js(expression)):
            return None
        browser.snap(screenshot)
        pixel = pixels(screenshot.read_bytes(), f"crop=1:1:{point[0]}:{point[1]}")
        return {"color": expected, "rgb": list(pixel), "point": point, "tag": tag} if color(pixel) == expected else None
    return until(f"Stock Web did not render the {expected} poster for tag {tag} on {'Movies' if listing else 'details'}", sample)


def trace(browser, item, since):
    def elapsed(rows):
        return [row | {"time": round(row["time"] - since, 3)} for row in rows]
    return {
        "events": elapsed([row for row in browser.library_events if row["time"] >= since]),
        "requests": elapsed([row for row in browser.requests if row["time"] >= since]),
        "images": elapsed([row for row in browser.images.values() if f"/{item}/images/{browser.image_type}" in row["path"].lower()
                           and row.get("status") is not None and row["time"] >= since]),
    }


def replay(browser, scratch, evidence, admin, movie, *, reference, probe=None):
    evidence.mkdir()
    if reference:
        restricted = restricted_viewer(admin, True)
        admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
    else:
        restricted, user = sign_in_client(admin, LIMITED, LIMITED_PASSWORD)
        admin.call(f"/Users/{user}/Policy", {"EnableAllFolders": False, "EnabledFolders": [root_ids(admin)["Shows"]]})
    viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
    item = listed(viewer)[INITIAL[0]]
    start_tag = poster_tag(viewer, item)
    assert start_tag and fields(viewer, item) == INITIAL
    report_stop(viewer, item, SAVED_TICKS)
    watch = detail(viewer, item)["UserData"]
    assert watch["PlaybackPositionTicks"] == SAVED_TICKS
    media = media_snapshot(viewer, item)
    video_stat = movie.stat()
    initial_count = len(probe.scans()) if probe else None
    if probe:
        assert any(row["file"] == movie.name for row in probe.scans())
    poster, fallback = (movie.parent / name for name in ("poster.png", "folder.png"))
    result = {"item": item, "original_tag": start_tag,
              "http_initial": image(viewer, item, start_tag)}
    assert result["http_initial"]["color"] == "red"
    initial_etag = result["http_initial"]["ETag"]
    assert initial_etag
    result["http_initial_conditional"] = image(viewer, item, start_tag, headers={"If-None-Match": initial_etag})
    assert result["http_initial_conditional"]["status"] == 304

    with ExitStack() as stack:
        denied = stack.enter_context(closing(open_socket(restricted)))

        def open_browser(role):
            directory = evidence / role
            directory.mkdir()
            return stack.enter_context(chromium(browser, scratch / role, directory, admin.origin, browser_type=ArtworkTrace))

        initial_browse = time.monotonic()
        op, web, grid = (open_browser(role) for role in ("admin", "viewer", "movies"))
        browsers = {"admin": op, "viewer": web, "movies": grid}
        open_detail(op, admin, item, INITIAL[0])
        open_detail(web, viewer, item, INITIAL[0], viewer=True)
        web_login(grid, viewer, OBSERVER, OBSERVER_PASSWORD)
        grid.click("a", text="Movies")
        until("Cedar did not appear in the open Movies grid", lambda: grid.connected and INITIAL[0] in cards(grid))
        result["before_details"] = pictured(web, item, start_tag, evidence / "before-details.png", "red")
        result["before_movies"] = pictured(grid, item, start_tag, evidence / "before-movies.png", "red", listing=True)
        result["before"] = {role: trace(tab, item, initial_browse) for role, tab in browsers.items()}
        if reference:
            # Drain startup additions so that the replacement has a distinct batch.
            wait_on_browsers(browsers.values(), denied, WINDOW + 2)
        original_inode = poster.stat().st_ino
        painted = time.monotonic()
        paint(poster, "blue")
        assert poster.stat().st_ino != original_inode
        assert poster_tag(viewer, item) == start_tag
        started = click_refresh(op, item, evidence / "refresh-dialog.png")
        result["replacement_age_at_refresh"] = round(started - painted, 3)
        new_tag = until("The revised poster tag did not publish", lambda:
                        next((tag for tag in [poster_tag(viewer, item)] if tag and tag != start_tag), None))
        result["published_after"] = round(time.monotonic() - started, 3)
        result["new_tag"] = new_tag
        movie_row = next(row for row in items(viewer, "/Items?Recursive=true&IncludeItemTypes=Movie") if row["Id"] == item)
        assert movie_row["ImageTags"]["Primary"] == new_tag
        result["http_replacement"] = image(viewer, item, new_tag)
        assert result["http_replacement"]["color"] == "blue"
        result["http_old_url"] = image(viewer, item, start_tag)
        result["http_stale_conditional"] = image(viewer, item, start_tag, headers={"If-None-Match": initial_etag})
        result["http_new_conditional"] = image(viewer, item, new_tag,
                                                headers={"If-None-Match": result["http_replacement"]["ETag"]})
        assert result["http_new_conditional"]["status"] == 304
        result["http_restricted_conditional"] = image(restricted, item, new_tag,
                                                       headers={"If-None-Match": result["http_replacement"]["ETag"]})
        result["http_anonymous"] = image(viewer, item, new_tag, auth=False)

        result["changed_restricted"] = wait_on_browsers(browsers.values(), denied, WINDOW + 14)
        result["changed"] = {role: trace(tab, item, started) for role, tab in browsers.items()}
        for role, tab in browsers.items():
            assert not update_frames(tab, item, started), result["changed"][role]
            assert not result["changed"][role]["images"]
            assert not any(row["method"] == "GET" and
                           (row["path"].lower().endswith(f"/items/{item}") or row["path"].lower() == "/items")
                           for row in result["changed"][role]["requests"])
        # Sample the already-open pages separately from freshly opened routes.
        result["live_details"] = pictured(web, item, start_tag, evidence / "live-details.png", "red")
        result["live_movies"] = pictured(grid, item, start_tag, evidence / "live-movies.png", "red", listing=True)

        since_fresh = time.monotonic()
        fresh = open_browser("fresh")
        web_login(fresh, viewer, OBSERVER, OBSERVER_PASSWORD)
        fresh.click("a", text="Movies")
        result["fresh_movies"] = pictured(fresh, item, new_tag, evidence / "fresh-movies.png", "blue", listing=True)
        fresh.click(f"#moviesPage .itemsContainer a[href*='{item}']", text=INITIAL[0])
        result["fresh_details"] = pictured(fresh, item, new_tag, evidence / "fresh-details.png", "blue")
        result["fresh"] = trace(fresh, item, since_fresh)
        before_reload = fresh.js("performance.timeOrigin")
        reloaded = time.monotonic()
        fresh.invoke("Page.reload")
        until("Chromium did not commit the normal reload", lambda: fresh.js("performance.timeOrigin") != before_reload)
        result["warm_details"] = pictured(fresh, item, new_tag, evidence / "warm-details.png", "blue")
        result["warm"] = trace(fresh, item, reloaded)

        repeated = click_refresh(op, item)
        result["unchanged_restricted"] = wait_on_browsers(browsers.values(), denied, WINDOW + 3)
        result["unchanged"] = {role: trace(tab, item, repeated) for role, tab in browsers.items()}
        assert poster_tag(viewer, item) == new_tag
        assert all(not update_frames(tab, item, repeated) for tab in browsers.values())
        if not reference:
            assert not result["changed_restricted"] and not result["unchanged_restricted"]
            assert result["http_restricted_conditional"]["status"] == result["http_anonymous"]["status"] == 404
            assert result["http_stale_conditional"]["status"] == 200
            assert result["http_stale_conditional"]["color"] == "blue"
        result["refresh_requests"] = op.refresh_requests

        removed_at = time.monotonic()
        poster.unlink()
        queue_media_refresh(admin, item)
        fallback_tag = until("The fallback image did not publish", lambda:
                             next((tag for tag in [poster_tag(viewer, item)] if tag and tag != new_tag), None))
        result["fallback"] = image(viewer, item, fallback_tag) | {"tag": fallback_tag}
        assert result["fallback"]["color"] == "red"
        fallback.unlink()
        queue_media_refresh(admin, item)
        until("The removed poster tag was not cleared", lambda: poster_tag(viewer, item) is None)
        result["removed"] = image(viewer, item, fallback_tag)
        assert result["removed"]["status"] == 404
        result["removal_restricted"] = wait_on_browsers(browsers.values(), denied, WINDOW + 3)
        result["removal"] = {role: trace(tab, item, removed_at) for role, tab in browsers.items()}
        for tab in browsers.values():
            row, = update_frames(tab, item, removed_at)
            assert_update(row["frame"], item)
        assert not result["removal_restricted"]

    assert listed(viewer)[INITIAL[0]] == item and fields(viewer, item) == INITIAL
    assert detail(viewer, item)["UserData"] == watch and media_snapshot(viewer, item) == media
    assert (movie.stat().st_ino, movie.stat().st_mtime_ns) == (video_stat.st_ino, video_stat.st_mtime_ns)
    if probe:
        paint(poster, "red")
        queue_media_refresh(admin, item)
        previous_tag = until("The restored poster did not publish", lambda: poster_tag(viewer, item))
        initial = image(viewer, item, previous_tag)
        assert initial["color"] == "red"
        stamp = poster.stat()
        paint(poster, "blue")
        os.utime(poster, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
        fixed = poster.stat()
        assert fixed.st_ino != stamp.st_ino
        assert (fixed.st_size, fixed.st_mtime_ns) == (stamp.st_size, stamp.st_mtime_ns)
        queue_media_refresh(admin, item)
        version = until("The same-mtime replacement kept a stale tag", lambda:
                        next((tag for tag in [poster_tag(viewer, item)] if tag and tag != previous_tag), None))
        current = image(viewer, item, previous_tag, headers={"If-None-Match": initial["ETag"]})
        assert current["status"] == 200 and current["color"] == "blue"
        result["same_size_and_mtime"] = {"size": fixed.st_size, "mtime_ns": fixed.st_mtime_ns,
                                          "initial_tag": previous_tag, "new_tag": version,
                                          "http_initial": initial, "http_stale_conditional": current}
        result["total_metadata_probes_during_replay"] = len(probe.scans()) - initial_count
        assert result["total_metadata_probes_during_replay"] == 0
    result.update(watch_position=SAVED_TICKS, nfo=INITIAL, video=media)
    (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", required=True)
    side = parser.add_mutually_exclusive_group()
    side.add_argument("--upstream-only", action="store_true")
    side.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="movie-poster-results-", dir=WORK))
    print(evidence, flush=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="movie-poster-", dir=WORK) as parent:
        scratch = Path(parent)
        media = scratch / "media"
        movie = prepare(media, browser=True)
        paint(movie.parent / "poster.png", "red")
        paint(movie.parent / "folder.png", "red")
        if not args.upstream_only:
            rust_media = scratch / "rust-media"
            shutil.copytree(media, rust_media)
        with upstream(scratch, media) as (official, web):
            if not args.rust_only:
                replay(args.browser, scratch / "upstream-browser", evidence / "upstream", official, movie, reference=True)
                print("Pinned stock Web movie poster replay passed", flush=True)
            if not args.upstream_only:
                binary, data = ROOT / "target/debug/jellyfin-server", scratch / "db"
                create_accounts(binary, data, admin=True)
                add_limited(binary, data)
                probe = ScanProbe(scratch, probe_flag="-show_streams")
                with rust_server(binary, listen_port(), data, rust_media / "Movies", web, evidence,
                                 shows=rust_media / "Shows", env=probe.env) as rust:
                    rust.sign_in()
                    replay(args.browser, scratch / "rust-browser", evidence / "rust", rust,
                           rust_media / movie.relative_to(media), reference=False, probe=probe)
                    print("Rust stock Web movie poster replay passed", flush=True)


if __name__ == "__main__":
    main()
