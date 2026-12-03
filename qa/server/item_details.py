# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Verify details navigation and scoped recommendations with synthetic movie and show metadata."""

import argparse
from contextlib import ExitStack, contextmanager
from pathlib import Path
import shutil
import tempfile
from urllib.parse import urlencode

from credits_genres import prepare as prepare_credits
from episodes import detail, items
from flow_desktop import Candidate, wait_for
from growing_ts import stage_web
from library_changed import sign_in_client
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal,
    create_accounts, expect_status, fixture, listen_port, rust_server, signal_item,
    until, upstream, web_login,
)

ACTOR = "Casey Quill"
DIRECTOR = "Robin Vale"
RELATED = "Compass"
HIDDEN = "Harbor"
PARTIAL = "Quiet Shore"
RELATED_SHOW = "Switch Yard"


def prepare(media, *, related_show=True):
    prepare_credits(media)
    movie = next((media / "Movies").rglob("movie.nfo"))
    movie.write_text(movie.read_text().replace("</movie>",
        '<uniqueid type="imdb">tt0123456</uniqueid><tmdbid>31001</tmdbid></movie>'))
    show = next((media / "Shows").rglob("tvshow.nfo"))
    show.write_text(show.read_text().replace("</tvshow>",
        '<uniqueid type="tmdb">31002</uniqueid><tvdbid>32002</tvdbid></tvshow>'))
    episode = next(show.parent.rglob("*S01E01.nfo"))
    episode.write_text(episode.read_text().replace("</episodedetails>",
        f"<actor><name>{ACTOR}</name><role>Dispatcher</role></actor></episodedetails>"))
    clip = next(movie.parent.glob("*.mp4"))
    if related_show:
        folder = media / "Shows" / RELATED_SHOW
        folder.mkdir(parents=True)
        shutil.copyfile(clip, folder / f"{RELATED_SHOW} S01E01.mp4")
        (folder / "tvshow.nfo").write_text(
            f"<tvshow><title>{RELATED_SHOW}</title><genre>Drama</genre></tvshow>")
    for root, name, metadata in (
        ("Movies", RELATED, f"<genre>Adventure</genre><director>{DIRECTOR}</director>"),
        ("Restricted", HIDDEN, f"<genre>Adventure</genre><director>{DIRECTOR}</director>"
                              f"<actor><name>{ACTOR}</name></actor>"),
        ("Movies", PARTIAL, "<imdbid>ttbroken</imdbid><tmdbid>0</tmdbid>"),
    ):
        folder = media / root / name
        folder.mkdir(parents=True)
        shutil.copyfile(clip, folder / f"{name}.mp4")
        (folder / "movie.nfo").write_text(f"<movie><title>{name}</title>{metadata}</movie>")


def viewer_fixture(admin, media, *, pinned):
    if pinned:
        admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
    visible = next(row["Id"] for row in items(admin, "/UserViews") if row["Name"] == "Movies")
    viewer, user = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
    policy = admin.call(f"/Users/{user}")["Policy"]
    policy.update(EnableAllFolders=False, EnabledFolders=[visible])
    admin.call(f"/Users/{user}/Policy", policy)
    if not pinned:
        query = urlencode({"name": "Restricted", "collectionType": "movies",
                           "paths": media / "Restricted", "refreshLibrary": "true"})
        admin.call("/Library/VirtualFolders?" + query, {})
        until("Restricted movie did not index", lambda: any(row["Name"] == HIDDEN for row in
              items(admin, "/Items?Recursive=true&IncludeItemTypes=Movie")), timeout=40)
    return viewer


def http(admin, viewer, *, pinned):
    movie = signal_item(viewer)["Id"]
    show = next(row["Id"] for row in items(admin, "/Items?Recursive=true&IncludeItemTypes=Series")
                if row["Name"] == "Night Shift")
    data = viewer.call(f"/Items/{movie}?Fields=People,ExternalUrls")
    xrefs = {row["Name"]: row["Url"] for row in data["ExternalUrls"]}
    assert xrefs["IMDb"] == "https://www.imdb.com/title/tt0123456"
    assert xrefs["TMDB"].endswith("/movie/31001")
    actor = next(row["Id"] for row in data["People"] if row["Name"] == ACTOR)
    assert any(row["Name"] == DIRECTOR and row["Type"] == "Director" for row in data["People"])
    case = f"/Items?Recursive=true&PersonIds={actor}&IncludeItemTypes=Movie,Series,Episode"
    assert [row["Name"] for row in items(viewer, case)] == [SIGNAL]
    assert {row["Type"] for row in items(admin, case)} >= {"Movie", "Series", "Episode"}
    assert RELATED in {row["Name"] for row in items(viewer, f"/Items/{movie}/Similar?Limit=12")}
    assert RELATED_SHOW in {row["Name"] for row in items(admin, f"/Shows/{show}/Similar?Limit=12")}
    if not pinned:
        assert {row["Name"] for row in items(admin, f"/Movies/{movie}/Similar")} == {RELATED, HIDDEN}
        assert [row["Name"] for row in items(viewer, f"/Items/{movie}/Similar?Limit=1")] == [RELATED]
        assert viewer.call(f"/Items/{movie}/Similar?Limit=0")["TotalRecordCount"] == 0
        expect_status(404, viewer.call, f"/Shows/{show}/Similar")
        admin_links = {row["Name"]: row["Url"] for row in detail(admin, show)["ExternalUrls"]}
        assert admin_links["TMDB"].endswith("/tv/31002")
        assert admin_links["TheTVDB"].endswith("/series/32002")
        partial = next(row["Id"] for row in items(viewer, "/Items?SearchTerm=Quiet%20Shore&Recursive=true")
                       if row["Name"] == PARTIAL)
        assert not detail(viewer, partial).get("ExternalUrls")
        assert not items(viewer, f"/Items/{partial}/Similar")
    return movie


def web(args, work, viewer, movie):
    with tempfile.TemporaryDirectory(prefix="jfdetails-") as temporary:
        alias = Path(temporary) / "run"
        alias.symlink_to(work, target_is_directory=True)
        with chromium(args.chromium, alias, work, viewer.origin, temporary=alias) as browser:
            web_login(browser, viewer, OBSERVER, OBSERVER_PASSWORD)
            browser.open_movie(movie, SIGNAL)
            until("Pinned Web did not render the related movie", lambda: browser.js(
                f"[...document.querySelectorAll('#similarCollapsible a')].some(a=>"
                f"a.checkVisibility()&&a.textContent.includes('{RELATED}'))"))
            assert browser.js("[...document.querySelectorAll('a')].some(a=>a.href.includes('imdb.com/title/tt0123456'))")
            browser.select(f"[...document.querySelectorAll('a')].find(a=>a.checkVisibility()&&"
                           f"(a.textContent.trim()==='{ACTOR}'||a.title==='{ACTOR}'))")
            until("Pinned filmography did not show the accessible movie", lambda: browser.js(
                f"[...document.querySelectorAll('a')].some(a=>a.checkVisibility()&&"
                f"a.href.includes('{movie}')&&a.textContent.includes('{SIGNAL}'))"))
            assert "Night Shift" not in browser.js("document.body.innerText")


def desktop(args, work, viewer):
    with ExitStack() as stack:
        candidate = Candidate(stack, args.desktop, work, (1280, 900), viewer.origin,
                              username=OBSERVER, password=OBSERVER_PASSWORD)

        def control(name, group=None):
            return wait_for(lambda: next((row for row in (candidate.snapshot() or {}).get("controls", [])
                if row["name"] == name and row["point"] and row["enabled"]
                and (group is None or row["group"] == group)), None), bool, name, timeout=15)

        def click(name, group=None):
            candidate.act("click", control(name, group))

        click("Movies", "header")
        click(SIGNAL)
        control(DIRECTOR, "Cast & crew")
        control("IMDb", "External links")
        control(RELATED, "Items")
        click(ACTOR, "Cast & crew")
        control(SIGNAL, "Items")
        assert not {"Night Shift", HIDDEN} & {row["name"] for row in candidate.snapshot()["controls"]
                                             if row["group"] == "Items"}
        click(SIGNAL, "Items")
        click(RELATED, "Items")
        until("Native did not open the similar movie", lambda: any(row["name"] == DIRECTOR
              for row in (candidate.snapshot() or {}).get("controls", [])))


@contextmanager
def server(args, work, media):
    if args.pinned:
        with upstream(work, media, prepared=True) as (admin, _):
            yield admin
    else:
        assets = stage_web(work)
        data = work / "db"
        create_accounts(args.server, data, admin=True)
        with rust_server(args.server, listen_port(), data, media / "Movies", assets, work, shows=media / "Shows") as admin:
            admin.sign_in()
            yield admin


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--desktop", type=Path)
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--pinned", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="item-details-", dir=WORK) as scratch:
        work = Path(scratch)
        media = work / "media"
        prepare(media)
        with server(args, work, media) as admin:
            viewer = viewer_fixture(admin, media, pinned=args.pinned)
            movie = http(admin, viewer, pinned=args.pinned)
            web(args, work, viewer, movie)
            if args.desktop:
                desktop(args, work, viewer)
    print("Details links, scoped filmography and similar titles passed")


if __name__ == "__main__":
    main()
