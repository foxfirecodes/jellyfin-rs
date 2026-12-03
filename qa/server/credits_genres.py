# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Verify stock Web actor and genre navigation from local NFO metadata."""

import argparse
import json
from pathlib import Path
import tempfile
from urllib.parse import parse_qs, urlsplit

from episodes import detail, items
from growing_ts import stage_web
from library_changed import sign_in_client
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, Browser, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, rust_server, signal_item, until, upstream, web_login,
)

class BrowseTrace(Browser):
    def __init__(self, *args):
        super().__init__(*args)
        self.browse = []

    def observe(self, message):
        super().observe(message)
        if message["method"] == "Network.responseReceived":
            response = message["params"]["response"]
            url = urlsplit(response["url"])
            if response["url"].startswith(self.origin + "/") and url.path.lower().endswith("/items"):
                query = {key: values for key, values in parse_qs(url.query).items()
                         if key.lower() not in {"api_key", "token"}}
                self.browse.append({"path": url.path, "query": query, "status": response["status"]})


def prepare(media):
    fixture.make_assets(media)
    movie = next((media / "Movies").rglob("movie.nfo"))
    show = next((media / "Shows").rglob("tvshow.nfo"))
    for source, ending, tags in (
        (movie, "</movie>", "<genre>Adventure</genre><genre>Mystery</genre>"
         "<actor><name>Casey Quill</name><role>Signal Operator</role></actor>"
         "<director>Robin Vale</director>"),
        (show, "</tvshow>", "<genre>Drama</genre>"
         "<actor><name>Casey Quill</name><role>Station Master</role></actor>"
         "<actor><name>Jamie Finch</name><role>Inspector</role></actor>"),
    ):
        source.write_text(source.read_text().replace(ending, tags + ending))


def run(args, work, evidence, admin, *, pinned):
    admin.sign_in()
    if pinned:
        admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
    viewer, user = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
    views = items(admin, "/UserViews")
    movies = next(view for view in views if view["CollectionType"] == "movies")
    policy = admin.call(f"/Users/{user}")["Policy"]
    policy.update(EnableAllFolders=False, EnabledFolders=[movies["Id"]])
    admin.call(f"/Users/{user}/Policy", policy)
    signal = signal_item(viewer)["Id"]
    data = detail(viewer, signal)
    actor = next(person for person in data["People"] if person["Name"] == "Casey Quill")
    assert actor["Role"] == "Signal Operator"
    (evidence / "actor.json").write_text(json.dumps(detail(viewer, actor["Id"]), indent=2))
    genre = next(genre for genre in data["GenreItems"] if genre["Name"] == "Adventure")
    assert [item["Name"] for item in items(viewer, f"/Items?Recursive=true&PersonIds={actor['Id']}")] == [SIGNAL]
    assert [item["Name"] for item in items(viewer, f"/Items?Recursive=true&GenreIds={genre['Id']}")] == [SIGNAL]
    assert {"Adventure", "Mystery"} <= {item["Name"] for item in items(viewer, "/Genres?IncludeItemTypes=Movie")}
    if not pinned:
        hidden = next(row for row in items(admin, "/Persons?SearchTerm=Jamie") if row["Name"] == "Jamie Finch")
        expect_status(404, detail, viewer, hidden["Id"])
        assert not items(viewer, "/Persons?SearchTerm=Jamie")
        assert "Drama" not in {item["Name"] for item in items(viewer, "/Genres")}
    with chromium(args.chromium, work, evidence, viewer.origin, browser_type=BrowseTrace) as browser:
        web_login(browser, viewer, OBSERVER, OBSERVER_PASSWORD)
        browser.open_movie(signal, SIGNAL)
        until("Details did not render cast and genres", lambda: browser.js(
            "[...document.querySelectorAll('a')].some(a => a.checkVisibility() && a.textContent.includes('Casey Quill'))"
            " && document.body.innerText.includes('Adventure')"))
        browser.snap(evidence / "credits.png")
        browser.select("[...document.querySelectorAll('a')].find(a => a.checkVisibility() && "
                       "(a.textContent.trim() === 'Casey Quill' || a.getAttribute('title') === 'Casey Quill'))")
        try:
            until("Actor filmography did not show Signal", lambda: browser.js(
                f"location.hash.includes('{actor['Id']}') && [...document.querySelectorAll('a')].some(a => "
                f"a.checkVisibility() && a.href.includes('{signal}') && a.textContent.includes('Signal'))"))
        finally:
            (evidence / "filmography-requests.json").write_text(json.dumps(browser.browse, indent=2))
        assert "Night Shift" not in browser.js("document.body.innerText")
        browser.snap(evidence / "filmography.png")
        browser.select(f"[...document.querySelectorAll('a')].find(a => a.checkVisibility() "
                       f"&& a.href.includes('{signal}') && a.textContent.includes('Signal'))")
        browser.click("a,button", text="Adventure")
        until("Genre navigation did not display Signal", lambda: browser.js(
            f"location.hash.includes('{genre['Id']}') && [...document.querySelectorAll('a')].some(a => "
            f"a.checkVisibility() && a.href.includes('{signal}') && a.textContent.includes('Signal'))"))
        browser.snap(evidence / "genre.png")
        paths = sorted({row["path"] for row in browser.network})
    return {"actor": actor["Name"], "role": actor["Role"], "genre": genre["Name"], "visible": SIGNAL, "paths": paths}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--pinned", action="store_true")
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="credits-genres-") as scratch:
        work = Path(scratch)
        media, data = work / "media", work / "db"
        prepare(media)
        if args.pinned:
            with upstream(work, media, prepared=True) as (admin, _):
                result = run(args, work, evidence, admin, pinned=True)
        else:
            web = stage_web(work)
            create_accounts(args.binary, data, admin=True)
            with rust_server(args.binary, listen_port(), data, media / "Movies", web, evidence,
                             shows=media / "Shows") as admin:
                result = run(args, work, evidence, admin, pinned=False)
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
