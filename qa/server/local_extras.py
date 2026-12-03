# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay authorized local trailers and special features on stock Web and Linux Desktop."""

import argparse
from contextlib import ExitStack
from pathlib import Path
import shutil
import tempfile
from urllib.parse import urlencode

from episodes import detail, items
from flow_desktop import Candidate, wait_for
from growing_ts import stage_web
from index_cache import ScanProbe
from item_details import prepare as prepare_details, viewer_fixture
from remux import negotiate, read
from scan_stop import release_local
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal,
    create_accounts, expect_status, fixture, listen_port, rust_server, signal_item, until, upstream, web_login,
)

TRAILER = "Radio Teaser"
FEATURE = "Set Tour"
SHOW_FEATURE = "Studio Walkthrough"


def prepare(media):
    prepare_details(media, related_show=False)
    primary = next((media / "Movies" / "Signal (2024)").glob("*.mp4"))
    show = media / "Shows" / "Night Shift"
    trailer = primary.parent / "trailers" / f"{TRAILER}.mp4"
    feature = primary.parent / "featurettes" / f"{FEATURE}.mp4"
    loose = media / "Movies" / "Loose Features"
    for path in (trailer, feature, show / "behind the scenes" / f"{SHOW_FEATURE}.mp4",
                 show / "Night Shift-trailer.mp4", loose / "extras" / "Ambiguous Cut.mp4",
                 loose / "Flat One.mp4", loose / "Flat Two.mp4"):
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(primary, path)
    return trailer


def side_items(admin, viewer, *, pinned):
    movie = signal_item(viewer)["Id"]
    assert detail(viewer, movie)["LocalTrailerCount"] == 1
    assert detail(viewer, movie)["SpecialFeatureCount"] == 1
    trailer, = viewer.call(f"/Items/{movie}/LocalTrailers")
    feature, = viewer.call(f"/Items/{movie}/SpecialFeatures")
    assert trailer["Name"] == TRAILER and trailer["Type"] in ("Video", "Trailer"), trailer
    assert feature["Name"] == FEATURE and feature["Type"] == "Video", feature
    if not pinned:
        assert (trailer["ExtraType"], trailer["OwnerId"]) == ("Trailer", movie)
        assert (feature["ExtraType"], feature["OwnerId"]) == ("Featurette", movie)
        assert detail(viewer, movie)["CanDownload"]
        for extra in (trailer, feature):
            assert not extra["CanDownload"]
            assert not detail(viewer, extra["Id"])["CanDownload"]
            expect_status(404, viewer.call, f"/Items/{extra['Id']}/Download", method="HEAD")
    owner = viewer.call("/Users/Me")["Id"]
    assert viewer.call(f"/Users/{owner}/Items/{movie}/LocalTrailers")[0]["Id"] == trailer["Id"]
    assert viewer.call(f"/Users/{owner}/Items/{movie}/SpecialFeatures")[0]["Id"] == feature["Id"]

    show = next(row["Id"] for row in items(admin, "/Items?Recursive=true&IncludeItemTypes=Series")
                if row["Name"] == "Night Shift")
    protected, = admin.call(f"/Items/{show}/SpecialFeatures")
    assert protected["Name"] == SHOW_FEATURE, protected
    assert len(admin.call(f"/Items/{show}/LocalTrailers")) == 1
    assert len(items(admin, "/Items?IncludeItemTypes=Episode&Recursive=true")) == 3
    if not pinned:
        expect_status(404, viewer.call, f"/Items/{show}/SpecialFeatures")
        expect_status(404, viewer.call, f"/Items/{show}/LocalTrailers")
        expect_status(404, viewer.call, f"/Items/{protected['Id']}/PlaybackInfo")
        expect_status(404, viewer.call, f"/Videos/{protected['Id']}/stream.mp4?Static=true")
        expect_status(403, viewer.call, f"/Users/{admin.call('/Users/Me')['Id']}/Items/{movie}/LocalTrailers")
        extras = {trailer["Id"], feature["Id"], protected["Id"]}
        assert not extras & {row["Id"] for row in items(admin, "/Items?Recursive=true")}
        assert not extras & {row["Id"] for row in admin.call("/Items/Latest?Limit=50")}
        assert not extras & {row["Id"] for row in items(admin, "/Shows/NextUp")}
        for title in (TRAILER, FEATURE, "Ambiguous Cut", SHOW_FEATURE):
            assert not items(admin, "/Items?" + urlencode({"SearchTerm": title, "Recursive": "true"}))
        assert not items(viewer, f"/Items?ParentId={movie}&Recursive=true")
        assert [x["Id"] for x in items(viewer, f"/Items?Ids={trailer['Id']}")] == [trailer["Id"]]
        assert not items(viewer, f"/Items?Ids={protected['Id']}")
    return movie, trailer["Id"], feature["Id"], protected["Id"]


def web(args, work, viewer, ids):
    movie, trailer, feature, _ = ids
    with tempfile.TemporaryDirectory(prefix="jfextras-") as temporary:
        alias = Path(temporary) / "run"
        alias.symlink_to(work, target_is_directory=True)
        with chromium(args.chromium, alias, work, viewer.origin, temporary=alias) as browser:
            web_login(browser, viewer, OBSERVER, OBSERVER_PASSWORD)
            browser.open_movie(movie, SIGNAL)
            browser.click(".btnPlayTrailer")
            until("Trailer frames did not play in stock Web", lambda: (browser.time() or 0) > .25)
            assert any(row["path"].lower() == f"/items/{trailer}/playbackinfo".lower()
                       for row in browser.network)
            browser.invoke("Page.navigate", url=viewer.origin + f"/web/#/details?id={movie}")
            browser.click(f'#specialsContent [data-id="{feature}"]')
            until("Special feature frames did not play in stock Web", lambda: (browser.time() or 0) > .25)
            assert any(row["path"].lower() == f"/items/{feature}/playbackinfo".lower()
                       for row in browser.network)


def desktop(args, work, viewer):
    with ExitStack() as stack:
        player = Candidate(stack, args.desktop, work, (1280, 900), viewer.origin,
                           username=OBSERVER, password=OBSERVER_PASSWORD)

        def click(name, group=None):
            def ready():
                return next((row for row in (player.snapshot() or {}).get("controls", [])
                    if row["name"] == name and row["point"] and row["enabled"]
                    and (group is None or row["group"] == group)), None)
            player.act("click", wait_for(ready, bool, name, timeout=18))

        click("Movies", "header")
        click(SIGNAL)
        for name, group in ((TRAILER, "Trailers"), (FEATURE, "Special features")):
            click(name, group)
            def playing():
                page = player.snapshot() or {}
                position = (page.get("playback") or {}).get("position_ms", 0)
                return page.get("title") == name and page.get("ready") and position > 250
            try:
                until(f"Native did not play {name}", playing, timeout=30)
            except AssertionError as error:
                page = player.snapshot() or {}
                raise AssertionError((str(error), page.get("screen"), page.get("title"),
                                      page.get("playback"))) from error
            player.window.xdo("mousemove", "--window", player.window.window, 640, 835)
            click("Back", "header")
            wait_for(player.snapshot, lambda page: page["screen"] == "details" and page["ready"],
                     "Return from extras playback")


def rust_recovery(args, work, media, path):
    web_assets = stage_web(work)
    data = work / "db"
    create_accounts(args.server, data, admin=True)
    port = listen_port()

    def start(**options):
        return rust_server(args.server, port, data, media / "Movies", web_assets, work,
                           shows=media / "Shows", **options)

    with start() as admin:
        admin.sign_in()
        viewer = viewer_fixture(admin, media, pinned=False)
        ids = side_items(admin, viewer, pinned=False)
        web(args, work, viewer, ids)
        if args.desktop:
            desktop(args, work, viewer)
        trailer = ids[1]
        source, = negotiate(viewer, trailer)["MediaSources"]
        assert source["SupportsDirectPlay"]
        url = viewer.origin + f"/Videos/{trailer}/stream.mp4?Static=true"
        assert read(url, Authorization=viewer.auth, Range="bytes=0-63") == path.read_bytes()[:64]
    probe = ScanProbe(work, probe_flag="-show_format")
    gate = media / "Movies" / "A Warm Up.mp4"
    shutil.copyfile(path, gate)
    probe.hold.write_text(gate.name)
    with start(wait_for_catalog=False, env=probe.env) as admin:
        admin.sign_in()
        viewer = fixture.Server(port)
        viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
        held = until("Warm startup didn't reach the new video probe", probe.stopped_worker)
        try:
            assert admin.call("/health/ready")["Indexing"]
            assert side_items(admin, viewer, pinned=False) == ids
        finally:
            release_local(probe, held)
        until("Warm startup did not finish", lambda: not admin.call("/health/ready")["Indexing"])
        path.unlink()
        admin.call("/Library/Refresh", {})
        until("The removed trailer stayed listed", lambda: detail(viewer, ids[0])["LocalTrailerCount"] == 0)
        expect_status(404, viewer.call, f"/Items/{ids[1]}/PlaybackInfo")
        assert detail(viewer, ids[2])["Name"] == FEATURE


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--desktop", type=Path)
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--pinned", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="local-extras-", dir=WORK) as scratch:
        work = Path(scratch)
        media = work / "media"
        trailer = prepare(media)
        if args.pinned:
            with upstream(work, media, prepared=True) as (admin, _):
                viewer = viewer_fixture(admin, media, pinned=True)
                ids = side_items(admin, viewer, pinned=True)
                web(args, work, viewer, ids)
                if args.desktop:
                    desktop(args, work, viewer)
        else:
            rust_recovery(args, work, media, trailer)
    print("Movie extras played and series extras resolved. Rust replay also checks ACL and restart/removal.")


if __name__ == "__main__":
    main()
