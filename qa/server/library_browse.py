# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay the stock Web alphabet picker and sort menu on a small movie library."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import shutil
import tempfile
from urllib.parse import parse_qs, urlencode, urlsplit

from growing_ts import stage_web
from smoke import (
    ROOT, WORK, Browser, chromium, cleanup_on_signal, create_accounts,
    fixture, listen_port, rust_server, until, upstream, web_login,
)


class BrowseTrace(Browser):
    def __init__(self, *args):
        super().__init__(*args)
        self.queries = []

    def observe(self, message):
        super().observe(message)
        if message.get("method") != "Network.requestWillBeSent":
            return
        url = urlsplit(message["params"]["request"]["url"])
        keys = {key.lower(): values for key, values in parse_qs(url.query).items()}
        if url.path.endswith("/Items") and "parentid" in keys:
            self.queries.append({key: keys[key] for key in (
                "sortby", "sortorder", "namestartswith", "namestartswithorgreater", "namelessthan",
                "startindex", "limit") if key in keys})


def movie_fixture(media):
    fixture.make_assets(media)
    signal = next((media / "Movies").rglob("Signal*.mp4"))
    for title, slug, rating, date in [
        ("The Beacon", "Beacon", "8.2", "2019-12-05"), ("Boreal", "Boreal", "4.7", "2017-08-31"),
        ("Arctic II", "Arctic II", "7.3", "2021-03-15"), ("10 Lanterns", "10 Lanterns", "7.3", "2021-02-07"),
        ("2 Lanterns", "2 Lanterns", "", "2016-11-01"), ("Étoile", "Etoile", "6.1", "2018-05-09"),
    ]:
        year = date[:4]
        directory = signal.parents[1] / f"{slug} ({year})"
        directory.mkdir()
        shutil.copyfile(signal, directory / f"{slug} ({year}).mp4")
        shutil.copyfile(signal.parent / "poster.png", directory / "poster.png")
        (directory / "movie.nfo").write_text(f"<movie><title>{title}</title><year>{year}</year><premiered>{date}</premiered>"
                                            f"{f'<rating>{rating}</rating>' if rating else ''}"
                                            "<lockdata>true</lockdata></movie>")


def cards(browser):
    return browser.js("""[...document.querySelectorAll('#moviesPage .itemsContainer a')]
        .filter(e => e.checkVisibility() && e.href.includes('details') && e.textContent.trim())
        .map(e => e.textContent.trim())""")


EXPECTED = ["2 Lanterns", "10 Lanterns", "Arctic II", "The Beacon", "Boreal", "Étoile", "Signal"]


def browse(server, *, pinned):
    library, = [row["Id"] for row in server.call("/UserViews")["Items"] if row["Name"] == "Movies"]

    def request(**query):
        params = urlencode({"ParentId": library, "IncludeItemTypes": "Movie", **query})
        return server.call("/Items?" + params)

    def names(**query):
        return [row["Name"] for row in request(**query)["Items"]]

    assert names(SortBy="SortName") == EXPECTED
    assert names(NameStartsWith="bE", SortBy="SortName") == ["The Beacon"]
    assert names(NameStartsWith="Z") == []
    assert names(SortBy="PremiereDate") == [
        "2 Lanterns", "Boreal", "Étoile", "The Beacon", "10 Lanterns", "Arctic II", "Signal",
    ]
    rated = {row["Name"]: row.get("CommunityRating") for row in request()["Items"]}
    assert rated["The Beacon"] == 8.2 and rated["Boreal"] == 4.7, rated
    if not pinned:
        for field in ("CommunityRating", "Random"):
            options = {"SortBy": field, "SortOrder": "Descending"}
            full = names(**options)
            paged = []
            for start in range(0, len(full), 2):
                page = request(**options, StartIndex=start, Limit=2)
                assert page["TotalRecordCount"] == len(full) and page["StartIndex"] == start
                paged.extend(row["Name"] for row in page["Items"])
            assert paged == full
    return {"exact": names(NameStartsWith="bE"), "rating": rated,
            "release": names(SortBy="PremiereDate")}


def web_flow(executable, work, evidence, server):
    results = {}
    with chromium(executable, work, evidence, server.origin, browser_type=BrowseTrace) as browser:
        try:
            web_login(browser, server)
            browser.click("a", text="Movies")
            results["initial"] = until("Movies fixture did not load", lambda: cards(browser) or None)
            assert results["initial"] == EXPECTED, results["initial"]

            def alphabet(letter):
                browser.click('#moviesPage [role="group"] button.MuiToggleButton-root', text=letter)

            alphabet("B")
            until("No exact-prefix B browse request", lambda: browser.js("true") and any(
                query.get("namestartswith") == ["B"] for query in browser.queries))
            until("B selection did not filter the list", lambda: cards(browser) == ["The Beacon", "Boreal"])
            results["b"] = cards(browser)
            browser.snap(evidence / "letter-b.png")
            alphabet("B")
            until("Clearing B did not restore the list", lambda: cards(browser) == results["initial"])
            alphabet("#")
            until("# selection did not show numbers", lambda: cards(browser) == ["2 Lanterns", "10 Lanterns"])
            results["numeric"] = cards(browser)
            alphabet("#")
            until("Clearing # did not restore the list", lambda: cards(browser) == results["initial"])
            browser.select("""[...document.querySelectorAll('button')].find(e =>
                e.checkVisibility() && (e.title === 'Sort' || e.getAttribute('aria-label') === 'Sort'
                || e.querySelector('svg[data-testid="SortByAlphaIcon"]')))""")
            results["sort_controls"] = browser.js("""[...document.querySelectorAll('li[role=menuitem]')]
                .filter(e => e.checkVisibility()).map(e => e.textContent.trim())""")
            browser.click('li[role="menuitem"]', text="Community Rating")
            rating_query = until("No community rating request", lambda: browser.js("true") and next((
                query for query in reversed(browser.queries) if query.get("sortby", [None])[0] == "CommunityRating"), None))
            descending = rating_query.get("sortorder") == ["Descending"]
            first = "The Beacon" if descending else "Boreal"
            last = "Boreal" if descending else "The Beacon"
            rated = {"The Beacon", "Boreal", "Étoile", "10 Lanterns", "Arctic II"}
            def sorted_ratings():
                titles = cards(browser)
                if len(titles) != len(EXPECTED):
                    return None
                rank = [title for title in titles if title in rated]
                return titles if rank[0] == first and rank[-1] == last else None
            results["rating_order"] = until("The displayed cards did not sort by rating", sorted_ratings)
            browser.snap(evidence / "rating.png")
        finally:
            results["queries"] = browser.queries
            (evidence / "web.json").write_text(json.dumps(results, indent=2) + "\n")
    return results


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
    with cleanup_on_signal(), ExitStack() as stack:
        work = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=WORK, prefix="browse-")))
        media = work / "media"
        movie_fixture(media)
        if args.pinned:
            server, _ = stack.enter_context(upstream(work, media))
        else:
            web = stage_web(work)
            data = work / "db"
            create_accounts(args.binary, data, admin=True)
            server = stack.enter_context(rust_server(args.binary, listen_port(), data, media / "Movies",
                                                     web, evidence, shows=media / "Shows"))
        server.sign_in()
        web_flow(args.chromium, work, evidence, server)
        (evidence / "http.json").write_text(json.dumps(browse(server, pinned=args.pinned), indent=2) + "\n")


if __name__ == "__main__":
    main()
