# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Measure movie artwork variants over HTTP and in unmodified Jellyfin Web."""

import argparse
import base64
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

from episodes import detail, report_stop
from index_cache import ScanProbe
from item_refresh_events import ItemTrace, click_refresh
from library_changed import LIMITED, LIMITED_PASSWORD, cards, restricted_viewer, root_ids, sign_in_client
from movie_backdrop import find_tags, shown, tags
from movie_nfo import INITIAL, SAVED_TICKS, add_limited, fields, listed, media_snapshot, prepare
from movie_poster import color, pictured, poster_tag
from smoke import OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts, listen_port, rust_server, until, upstream, web_login

CHROMIUM_ACCEPT = "image/jxl,image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8"
PNG_ACCEPT = "image/png,image/jpeg"
POSTER = (1537, 2303)
LARGE = (2519, 1417)
SMALL = (321, 179)


def picture(path, size, tint):
    stage = path.with_suffix(".stage.png")
    with Image.new("RGB", size, tint) as image:
        width, height = size
        ImageDraw.Draw(image).rectangle((3 * width // 5, 3 * height // 5, width - 1, height - 1),
                                       fill="white")
        image.save(stage)
    stage.replace(path)


def decoded(data):
    with Image.open(BytesIO(data)) as asset:
        image = asset.convert("RGB")
        width, height = image.size
        rgb = image.getpixel((width // 4, height // 4))
        accent = image.getpixel((width * 4 // 5, height * 4 // 5))
        return {"size": list(image.size), "format": asset.format, "rgb": rgb, "color": color(rgb),
                "accent": accent, "bytes": len(data), "sha256": sha256(data).hexdigest()}


def get(server, item, kind, tag, width, *, quality=80, accept=CHROMIUM_ACCEPT, etag=None, auth=True):
    options = {"tag": tag, "quality": quality, "maxWidth": width}
    query = urlencode({key: value for key, value in options.items() if value is not None})
    headers = {"Accept": accept}
    if auth:
        headers["Authorization"] = server.auth
    if etag is not None:
        headers["If-None-Match"] = etag
    request = Request(f"{server.origin}/Items/{item}/Images/{kind}?{query}", headers=headers)
    try:
        response = urlopen(request, timeout=15)
    except HTTPError as error:
        response = error
    with response:
        data = response.read()
        captured = {"status": response.status, "bytes": len(data),
                    **{key: response.headers.get(key) for key in ("ETag", "Content-Type", "Vary", "Cache-Control")}}
        if response.status == 200:
            captured.update(decoded(data))
        return captured


def verify_image(result, size, format, tint=None):
    mime = {"PNG": "image/png", "WEBP": "image/webp"}[format]
    assert (result["status"], result["size"], result["format"], result["Content-Type"]) == (
        200, list(size), format, mime), result
    if tint:
        assert result["color"] == tint and min(result["accent"]) > 210, result


class RenditionTrace(ItemTrace):
    def __init__(self, *args):
        super().__init__(*args)
        self.art = {}

    def observe(self, message):
        super().observe(message)
        event = message.get("method")
        data = message.get("params", {})
        key = data.get("requestId")
        if event == "Network.requestWillBeSent":
            request = data["request"]
            route = urlsplit(request["url"])
            parts = route.path.lower().split("/")
            if (request["url"].startswith(self.origin + "/") and parts[1:2] == ["items"]
                and parts[3:4] == ["images"] and parts[4:5] in (["primary"], ["backdrop"])):
                fields = {"tag", "quality", "maxwidth", "maxheight", "fillwidth", "fillheight",
                          "width", "height", "format"}
                options = {k.lower(): values[0] for k, values in parse_qs(route.query).items()
                           if k.lower() in fields}
                self.art[key] = {"path": route.path, "options": options}
        elif key in self.art and event == "Network.requestWillBeSentExtraInfo":
            self.art[key]["accept"] = next((value for name, value in data["headers"].items()
                                            if name.lower() == "accept"), None)
        elif key in self.art and event == "Network.responseReceived":
            response = data["response"]
            headers = {name.lower(): value for name, value in response["headers"].items()}
            self.art[key].update(status=response["status"], mime=headers.get("content-type"),
                                 etag=headers.get("etag"), vary=headers.get("vary"))
        elif key in self.art and event == "Network.loadingFinished":
            self.art[key]["finished"] = True

    def images(self, item, *, describe=decoded):
        result = []
        self.js("true")
        for key, row in list(self.art.items()):
            if f"/{item}/images/" not in row["path"].lower() or not row.get("finished") or row.get("status") != 200:
                continue
            body = self.invoke("Network.getResponseBody", requestId=key)
            assert body["base64Encoded"]
            result.append(row | describe(base64.b64decode(body["body"])))
        return result


def width_checks(viewer, denied, item, primary, first, second, reference):
    def read(kind, tag, width, **options):
        return get(viewer, item, kind, tag, width, **options)

    narrow = read("Primary", primary, 337)
    wide = read("Primary", primary, 641)
    verify_image(narrow, (337, 505), "WEBP", "red")
    verify_image(wide, (641, 960), "WEBP", "red")
    assert narrow["sha256"] != wide["sha256"]
    same = read("Primary", primary, 337, etag=narrow["ETag"])
    assert same["status"] == 304 and same["bytes"] == 0
    switched = read("Primary", primary, 641, etag=narrow["ETag"])
    fallback = read("Primary", primary, 337, accept=PNG_ACCEPT)
    verify_image(fallback, (337, 505), "PNG", "red")
    format_switch = read("Primary", primary, 337, accept=PNG_ACCEPT, etag=narrow["ETag"])
    if reference:
        assert switched["status"] == format_switch["status"] == 304
    else:
        assert narrow["ETag"] != wide["ETag"] and narrow["ETag"] != fallback["ETag"]
        assert switched == wide and format_switch == fallback
        assert narrow["Vary"] == fallback["Vary"] == "Accept"

    raw = read("Primary", primary, None, quality=100)
    extreme = read("Primary", primary, 2147483647, quality=100)
    verify_image(raw, POSTER, "PNG", "red")
    assert raw == extreme
    small = read("Backdrop/1", second, 1280)
    small_wide = read("Backdrop/1", second, 4096)
    verify_image(small, SMALL, "WEBP", "lime")
    assert small["size"] == small_wide["size"] and small["sha256"] == small_wide["sha256"]
    if not reference:
        assert small["ETag"] == small_wide["ETag"]
    small_original = read("Backdrop/1", second, 1280, quality=90)
    verify_image(small_original, SMALL, "PNG", "lime")
    assert small_original["sha256"] == read("Backdrop/1", second, None, quality=90)["sha256"]
    backdrop = read("Backdrop/0", first, 1280)
    verify_image(backdrop, (1280, 720), "WEBP", "blue")
    tiny = read("Primary", primary, 2)
    verify_image(tiny, (2, 3), "WEBP")
    invalid = [read("Primary", primary, width) for width in ("garbage", 2147483648)]
    assert all(response["status"] == 400 for response in invalid)
    nonpositive = [read("Primary", primary, width, quality=100) for width in (-1, 0, "")]
    assert all(response["size"] == list(POSTER) and response["color"] == "red"
               for response in nonpositive), nonpositive
    if not reference:
        assert all(response["sha256"] == raw["sha256"] for response in nonpositive)
    restricted = get(denied, item, "Backdrop/0", first, 1280, etag=backdrop["ETag"])
    assert restricted["status"] == 404
    if not reference:
        anonymous = get(viewer, item, "Backdrop/0", first, 1280, etag=backdrop["ETag"], auth=False)
        assert anonymous["status"] == 404
    return {"narrow": narrow, "wide": wide, "matching_width": same, "changed_width_conditional": switched,
            "png_fallback": fallback, "changed_format_conditional": format_switch, "raw": raw, "extreme": extreme,
            "small": small, "small_wider_cap": small_wide, "small_quality_90": small_original,
            "backdrop": backdrop, "tiny": tiny, "invalid": invalid, "nonpositive": nonpositive, "restricted": restricted}


def browser_view(tab, server, item, primary, backdrop, path, tint, backdrop_tint):
    web_login(tab, server)
    tab.click("a", text="Movies")
    until("The Movies list did not load", lambda: INITIAL[0] in cards(tab))
    table = pictured(tab, item, primary, path / "movies.png", tint, listing=True)
    tab.click(f"#moviesPage .itemsContainer a[href*='{item}']", text=INITIAL[0])
    card = pictured(tab, item, primary, path / "poster.png", tint)
    background = shown(tab, item, path / "backdrop.png", backdrop, backdrop_tint)
    return {"movies": table, "poster": card, "backdrop": background}


def run(executable, work, evidence, admin, movie, *, reference, probe=None):
    evidence.mkdir()
    if reference:
        denied = restricted_viewer(admin, True)
        admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
    else:
        denied, uid = sign_in_client(admin, LIMITED, LIMITED_PASSWORD)
        admin.call(f"/Users/{uid}/Policy", {"EnableAllFolders": False,
                    "EnabledFolders": [root_ids(admin)["Shows"]]})
    viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
    item = listed(viewer)[INITIAL[0]]
    report_stop(viewer, item, SAVED_TICKS)
    old_watch = detail(viewer, item)["UserData"]
    saved_media = media_snapshot(viewer, item)
    primary = poster_tag(viewer, item)
    first, second = tags(viewer, item)
    old_probe_count = len(probe.scans()) if probe else None
    result = {"item": item, "source_sizes": {"poster": POSTER, "large_backdrop": LARGE, "small_backdrop": SMALL}}
    result["api"] = width_checks(viewer, denied, item, primary, first, second, reference)

    original = evidence / "initial"
    original.mkdir()
    with chromium(executable, work / "initial", original, admin.origin, browser_type=RenditionTrace) as browser:
        result["initial_web"] = browser_view(browser, admin, item, primary, first, original, "red", "blue")
        result["initial_web"]["second_backdrop"] = shown(browser, item, original / "small-backdrop.png",
                                                        second, "lime")
        result["initial_web"]["requests"] = browser.images(item)
        image_rows = result["initial_web"]["requests"]
        for index, expected in enumerate(((1280, 720), SMALL)):
            row = next(row for row in image_rows if row["path"].endswith(f"/Backdrop/{index}"))
            assert row["size"] == list(expected) and row["mime"] == "image/webp"
            assert row["options"]["maxwidth"] == "1280" and row["options"]["quality"] == "80"
        primary_rows = [row for row in image_rows if row["path"].endswith("/Primary")]
        assert primary_rows and any("fillwidth" in row["options"] for row in primary_rows)

        picture(movie.parent / "poster.png", POSTER, "blue")
        (movie.parent / "backdrop.png").unlink()
        click_refresh(browser, item, evidence / "refresh-dialog.png")
        updated = until("Primary tag did not change", lambda:
                        value if (value := poster_tag(viewer, item)) and value != primary else None)
        find_tags(viewer, item, lambda rows: rows == [second])
        result["refresh_requests"] = browser.refresh_requests

    new_poster = get(viewer, item, "Primary", updated, 337)
    moved = get(viewer, item, "Backdrop/0", second, 1280)
    verify_image(new_poster, (337, 505), "WEBP", "blue")
    verify_image(moved, SMALL, "WEBP", "lime")
    assert moved["sha256"] == result["api"]["small"]["sha256"]
    stale_poster = get(viewer, item, "Primary", primary, 337, etag=result["api"]["narrow"]["ETag"])
    stale_backdrop = get(viewer, item, "Backdrop/0", first, 1280, etag=result["api"]["backdrop"]["ETag"])
    if reference:
        assert stale_poster["status"] == stale_backdrop["status"] == 304
    else:
        assert stale_poster == new_poster and stale_backdrop == moved
    assert get(viewer, item, "Backdrop/1", second, 1280, etag=result["api"]["small"]["ETag"])["status"] == 404
    result["refreshed"] = {"new_poster": new_poster, "moved": moved,
                           "stale_poster": stale_poster, "stale_backdrop": stale_backdrop}
    fresh = evidence / "fresh"
    fresh.mkdir()
    with chromium(executable, work / "fresh", fresh, admin.origin, browser_type=RenditionTrace) as browser:
        result["fresh_web"] = browser_view(browser, admin, item, updated, second, fresh, "blue", "lime")
        result["fresh_web"]["requests"] = browser.images(item)
        row = next(row for row in result["fresh_web"]["requests"] if row["path"].endswith("/Backdrop/0"))
        assert row["size"] == list(SMALL) and row["mime"] == "image/webp"

    assert detail(viewer, item)["UserData"] == old_watch
    assert fields(viewer, item) == INITIAL and media_snapshot(viewer, item) == saved_media
    if probe:
        assert any(row["file"] == movie.name for row in probe.scans())
        result["extra_media_probes"] = len(probe.scans()) - old_probe_count
        assert result["extra_media_probes"] == 0
        picture(movie.parent / "backdrop2.png", (8193, 32), "lime")
        result["over_budget"] = get(viewer, item, "Backdrop/0", second, 2)
        assert result["over_budget"]["status"] == 413
        picture(movie.parent / "backdrop2.png", SMALL, "lime")
        verify_image(get(viewer, item, "Backdrop/0", second, 1280), SMALL, "WEBP", "lime")
    (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", required=True)
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--upstream-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="artwork-size-results-", dir=WORK))
    print(evidence, flush=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="artwork-size-", dir=WORK) as temp:
        work = Path(temp)
        media = work / "media"
        movie = prepare(media, browser=True)
        for name, size, tint in (("poster.png", POSTER, "red"), ("backdrop.png", LARGE, "blue"),
                                 ("backdrop2.png", SMALL, "lime")):
            picture(movie.parent / name, size, tint)
        if not args.upstream_only:
            rust_media = work / "rust-media"
            shutil.copytree(media, rust_media)
        with upstream(work, media) as (official, web):
            if not args.rust_only:
                run(args.browser, work / "reference", evidence / "upstream", official, movie, reference=True)
                print("Pinned 12.4 artwork size and stock Web replay passed", flush=True)
            if not args.upstream_only:
                binary, data = ROOT / "target/debug/jellyfin-server", work / "data"
                create_accounts(binary, data, admin=True)
                add_limited(binary, data)
                probe = ScanProbe(work, probe_flag="-show_streams")
                with rust_server(binary, listen_port(), data, rust_media / "Movies", web, evidence,
                                 shows=rust_media / "Shows", env=probe.env) as rust:
                    rust.sign_in()
                    run(args.browser, work / "candidate", evidence / "rust", rust,
                        rust_media / movie.relative_to(media), reference=False, probe=probe)
                    print("Rust artwork size, validators, access and stock Web replay passed", flush=True)


if __name__ == "__main__":
    main()
