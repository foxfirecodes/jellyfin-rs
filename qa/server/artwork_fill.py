# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Replay measured Primary fill sizing with unmodified Jellyfin Web and HTTP."""

import argparse
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import shutil
import tempfile
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlencode, urlsplit
from urllib.request import Request, urlopen

from PIL import Image, ImageDraw

from artwork_size import CHROMIUM_ACCEPT, PNG_ACCEPT, RenditionTrace
from episodes import detail, report_stop
from index_cache import ScanProbe
from item_refresh_events import click_refresh
from library_changed import LIMITED, LIMITED_PASSWORD, cards, restricted_viewer, root_ids, sign_in_client
from movie_nfo import INITIAL, SAVED_TICKS, add_limited, fields, listed, media_snapshot, prepare, write_nfo
from movie_poster import poster_tag
from smoke import OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts, listen_port, rust_server, until, upstream, web_login

LARGE = (1537, 2303)
SMALL = (120, 180)
SMALL_TITLE = "Marker Tiny"
POINTS = {"top": (.5, .05), "bottom": (.5, .95), "left": (.045, .5), "right": (.95, .5),
          "marker": (.29, .35), "second": (.70, .67), "middle": (.50, .50)}
COLORS = {"top": (255, 220, 38), "bottom": (15, 60, 214), "left": (180, 0, 150), "right": (30, 190, 210),
          "marker": (52, 240, 20), "second": (255, 255, 255), "middle": (222, 25, 35)}
UPDATED_CENTER = (31, 52, 215)


def draw_poster(path, size, *, updated=False):
    staged = path.with_suffix(".stage.png")
    width, height = size
    with Image.new("RGB", size, UPDATED_CENTER if updated else COLORS["middle"]) as img:
        draw = ImageDraw.Draw(img)
        regions = {"top": (0, 0, 1, .115), "bottom": (0, .88, 1, 1), "left": (0, .115, .12, .88),
                   "right": (.88, .115, 1, .88), "marker": (.22, .29, .38, .42), "second": (.66, .63, .76, .72)}
        for name, box in regions.items():
            draw.rectangle(tuple(int(value * count) for value, count in zip(box, (width, height, width, height))),
                           fill=COLORS[name])
        img.save(staged)
    staged.replace(path)


def describe(data):
    with Image.open(BytesIO(data)) as img:
        rgb = img.convert("RGB")
        w, h = rgb.size
        samples = {name: rgb.getpixel((int(x * w), int(y * h))) for name, (x, y) in POINTS.items()}
        return {"size": [w, h], "format": img.format, "samples": samples,
                "bytes": len(data), "sha256": sha256(data).hexdigest()}


def primary(server, item, tag, dimensions, *, accept=CHROMIUM_ACCEPT, etag=None):
    query = urlencode({"quality": 96, "tag": tag, **dimensions})
    headers = {"Authorization": server.auth, "Accept": accept}
    if etag:
        headers["If-None-Match"] = etag
    req = Request(f"{server.origin}/Items/{item}/Images/Primary?{query}", headers=headers)
    try:
        response = urlopen(req, timeout=15)
    except HTTPError as error:
        response = error
    with response:
        data = response.read()
        row = {"status": response.status, "bytes": len(data),
               "mime": response.headers.get("Content-Type"),
               "etag": response.headers.get("ETag"), "vary": response.headers.get("Vary"),
               "cache": response.headers.get("Cache-Control")}
        return row | describe(data) if response.status == 200 else row


def near(observed, expected):
    return all(abs(a - b) <= 24 for a, b in zip(observed, expected))


def check(row, size, fmt="WEBP", *, updated=False, samples=True):
    assert row["status"] == 200 and row["size"] == list(size) and row["format"] == fmt, row
    assert row["mime"] == {"WEBP": "image/webp", "PNG": "image/png"}[fmt], row
    if samples:
        expected = COLORS | ({"middle": UPDATED_CENTER} if updated else {})
        for name, pixel in expected.items():
            assert near(row["samples"][name], pixel), (name, row)


def box(width=None, height=None):
    return {key: value for key, value in (("fillWidth", width), ("fillHeight", height)) if value is not None}


def api_cases(viewer, denied, item, tag, reference):
    geometry = {
        "wide": (box(320, 160), (320, 480)),
        "tall": (box(160, 320), (214, 320)),
        "square": (box(240, 240), (240, 360)),
        "width_only": (box(320), (320, 480)),
        "height_only": (box(height=320), (214, 320)),
        "zero_width": (box(0, 320), (214, 320)),
        "one_pixel": (box(1, 1), (1, 2)),
        "mixed_cap": (box(320, 480) | {"maxWidth": 200}, (200, 300)),
        "mixed_cap_rounding": (box(320, 480) | {"maxWidth": 320}, (320, 479)),
    }
    result = {}
    for label, (request, expected) in geometry.items():
        row = primary(viewer, item, tag, request)
        check(row, expected, samples=label != "one_pixel")
        result[label] = row | {"request": request}
    start = result["wide"]
    same = primary(viewer, item, tag, box(320, 160), etag=start["etag"])
    switched = primary(viewer, item, tag, box(160, 320), etag=start["etag"])
    fallback = primary(viewer, item, tag, box(320, 160), accept=PNG_ACCEPT)
    changed_format = primary(viewer, item, tag, box(320, 160), accept=PNG_ACCEPT, etag=start["etag"])
    assert same["status"] == 304 and same["bytes"] == 0
    check(fallback, (320, 480), "PNG")
    if reference:
        assert switched["status"] == changed_format["status"] == 304
    else:
        check(switched, (214, 320))
        check(changed_format, (320, 480), "PNG")
        assert switched["etag"] != start["etag"] and changed_format["etag"] != start["etag"]
        assert result["width_only"]["etag"] == start["etag"]
        assert start["vary"] == changed_format["vary"] == "Accept"

    small_id = listed(viewer)[SMALL_TITLE]
    small_tag = poster_tag(viewer, small_id)
    down = primary(viewer, small_id, small_tag, box(60, 90))
    check(down, (60, 90))
    check(primary(viewer, small_id, small_tag, box(45, 45)), (45, 68))
    unchanged = primary(viewer, small_id, small_tag, {})
    for request in (box(256, 256), box(256), box(120, 180), box(2147483647, 2147483647)):
        assert primary(viewer, small_id, small_tag, request) == unchanged
    check(unchanged, SMALL, "PNG")
    mixed = primary(viewer, small_id, small_tag, box(170, 80))
    check(mixed, SMALL)
    invalid = [primary(viewer, item, tag, box(value, 320))["status"] for value in ("bad", 2147483648)]
    assert invalid == [400, 400]
    negative = primary(viewer, item, tag, box(-1, 320))
    if reference:
        check(negative, LARGE)
    else:
        assert negative["status"] == 400
    policy = primary(denied, item, tag, box(320, 160), etag=start["etag"])
    assert policy["status"] == 404
    result.update(matching=same, changed_geometry=switched, fallback=fallback, changed_format=changed_format,
                  denied=policy, smaller_matching_aspect=down, small_original=unchanged,
                  small_mixed_axes=mixed, invalid=invalid, negative=negative)
    return result


def visible_poster(tab, item, tag, screenshot, tint, *, grid=False):
    scope = "#moviesPage .itemsContainer" if grid else "body"
    selectors = f"{scope} img, {scope} [style*=background]"
    point = """(() => {
      for (const e of document.querySelectorAll(SELECTORS)) {
        if (!e.checkVisibility()) continue;
        const style = getComputedStyle(e).backgroundImage;
        const url = e.currentSrc || style.slice(5, -2);
        if (!url.toLowerCase().includes(PATH) || !url.includes(TAG)) continue;
        const r = e.getBoundingClientRect();
        const centers = [[.55, .25], [.29, .35]].map(
            ([x,y]) => [Math.round(r.x + r.width * x), Math.round(r.y + r.height * y)]);
        if (r.width > 80 && r.height > 80 && centers.every(
            ([x,y]) => x >= 0 && x < innerWidth && y >= 0 && y < innerHeight))
            return {url: url, points: centers};
      }
      return null;
    })()""".replace("SELECTORS", json.dumps(selectors)).replace(
        "PATH", json.dumps(f"/items/{item}/images/primary")).replace("TAG", json.dumps(tag))

    def shown():
        data = tab.js(point)
        if not data:
            return None
        tab.snap(screenshot)
        with Image.open(screenshot) as screen:
            rgb = screen.convert("RGB")
            pixels = [rgb.getpixel(tuple(pos)) for pos in data["points"]]
        if not near(pixels[0], tint) or not near(pixels[1], COLORS["marker"]):
            return None
        url = urlsplit(data["url"])
        return {"path": url.path, "options": {key.lower(): value[0] for key, value in parse_qs(url.query).items()
                                             if key.lower() in ("tag", "fillwidth", "fillheight", "quality")},
                "pixels": pixels}
    return until(f"Stock Web failed to paint the expected {'grid' if grid else 'details'} poster", shown)


def open_views(tab, server, item, tag, evidence, *, updated=False, viewer=False):
    if viewer:
        web_login(tab, server, OBSERVER, OBSERVER_PASSWORD)
    else:
        web_login(tab, server)
    tab.click("a", text="Movies")
    until("Movies did not open", lambda: INITIAL[0] in cards(tab))
    tint = UPDATED_CENTER if updated else COLORS["middle"]
    grid = visible_poster(tab, item, tag, evidence / "movies.png", tint, grid=True)
    tab.click(f"#moviesPage .itemsContainer a[href*='{item}']", text=INITIAL[0])
    detail_poster = visible_poster(tab, item, tag, evidence / "details.png", tint)
    requests = tab.images(item, describe=describe)
    result = {}
    for name, visible, expected_box, expected_size in (
        ("grid", grid, (213, 320), (214, 320)),
        ("details", detail_poster, (320, 480), (321, 480)),
    ):
        options = visible["options"]
        assert (int(options["fillwidth"]), int(options["fillheight"])) == expected_box, visible
        assert options["quality"] == "96"
        response = next(row for row in requests if row["path"] == visible["path"] and row["options"] == options)
        check(response, expected_size, updated=updated)
        result[name] = {"visible": visible, "response": response}
    return result


def replay(executable, work, evidence, admin, movie, *, reference, probe=None):
    evidence.mkdir()
    base = evidence / "initial"
    fresh = evidence / "fresh"
    base.mkdir()
    fresh.mkdir()
    if reference:
        denied = restricted_viewer(admin, True)
        admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
    else:
        denied, user = sign_in_client(admin, LIMITED, LIMITED_PASSWORD)
        admin.call(f"/Users/{user}/Policy", {"EnableAllFolders": False,
                    "EnabledFolders": [root_ids(admin)["Shows"]]})
    viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
    item = listed(viewer)[INITIAL[0]]
    report_stop(viewer, item, SAVED_TICKS)
    watch = detail(viewer, item)["UserData"]
    media = media_snapshot(viewer, item)
    probe_count = len(probe.scans()) if probe else None
    tag = poster_tag(viewer, item)
    result = {"item": item, "source": LARGE, "api": api_cases(viewer, denied, item, tag, reference)}

    with chromium(executable, work / "initial", base, admin.origin, browser_type=RenditionTrace) as tab:
        result["initial_web"] = open_views(tab, admin, item, tag, base)
        draw_poster(movie.parent / "poster.png", LARGE, updated=True)
        click_refresh(tab, item, evidence / "refresh.png")
        new_tag = until("The updated poster tag did not publish", lambda:
                        value if (value := poster_tag(viewer, item)) and value != tag else None)
        result["refresh"] = tab.refresh_requests

    old_etag = result["api"]["wide"]["etag"]
    conditional = primary(viewer, item, tag, box(320, 160), etag=old_etag)
    changed = primary(viewer, item, new_tag, box(320, 160))
    check(changed, (320, 480), updated=True)
    if reference:
        assert conditional["status"] == 304
    else:
        assert conditional == changed and changed["etag"] != old_etag
    result.update(stale_source=conditional, refreshed=changed)
    with chromium(executable, work / "fresh", fresh, viewer.origin, browser_type=RenditionTrace) as tab:
        result["fresh_web"] = open_views(tab, viewer, item, new_tag, fresh, updated=True, viewer=True)

    assert detail(viewer, item)["UserData"] == watch
    assert fields(viewer, item) == INITIAL and media_snapshot(viewer, item) == media
    if probe:
        assert any(row["file"] == movie.name for row in probe.scans())
        result["metadata_probes"] = len(probe.scans()) - probe_count
        assert result["metadata_probes"] == 0
        draw_poster(movie.parent / "poster.png", (8193, 80), updated=True)
        rejected = primary(viewer, item, new_tag, box(198, 297))
        assert rejected["status"] == 413
        draw_poster(movie.parent / "poster.png", LARGE, updated=True)
        check(primary(viewer, item, new_tag, box(198, 297)), (199, 297), updated=True)
        result["oversized_input"] = rejected
    (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", required=True)
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--upstream-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="artwork-fill-results-", dir=WORK))
    print(evidence, flush=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="artwork-fill-", dir=WORK) as temp:
        work = Path(temp)
        media = work / "media"
        movie = prepare(media, browser=True)
        draw_poster(movie.parent / "poster.png", LARGE)
        small = media / "Movies" / "Marker Tiny (2022)"
        small.mkdir()
        shutil.copyfile(movie, small / "Marker Tiny (2022).mp4")
        write_nfo(small / "movie.nfo", SMALL_TITLE, "Local synthetic artwork.")
        draw_poster(small / "poster.png", SMALL)
        if not args.upstream_only:
            candidate = work / "rust-media"
            shutil.copytree(media, candidate)
        with upstream(work, media) as (official, web):
            if not args.rust_only:
                replay(args.browser, work / "reference", evidence / "upstream", official, movie, reference=True)
                print("Pinned 12.4 Primary fill and stock Web replay passed", flush=True)
            if not args.upstream_only:
                binary, data = ROOT / "target/debug/jellyfin-server", work / "data"
                create_accounts(binary, data, admin=True)
                add_limited(binary, data)
                probe = ScanProbe(work, probe_flag="-show_streams")
                with rust_server(binary, listen_port(), data, candidate / "Movies", web, evidence,
                                 shows=candidate / "Shows", env=probe.env) as rust:
                    rust.sign_in()
                    replay(args.browser, work / "candidate", evidence / "rust", rust,
                           candidate / movie.relative_to(media), reference=False, probe=probe)
                    print("Rust Primary fill, cache validators and stock Web replay passed", flush=True)


if __name__ == "__main__":
    main()
