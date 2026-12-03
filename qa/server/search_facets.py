# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Exercise video search and facets against a synthetic Rust or pinned stock server."""

import argparse
import base64
from contextlib import ExitStack
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory
from urllib.parse import urlencode, urlsplit

from smoke import (OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, cleanup_on_signal, create_accounts,
                   expect_status, fixture, listen_port, rust_server, until, upstream)
from flow_desktop import Candidate, DISPLAY_SIZE
from movie_srt import android_wire
from writable_desktop import cards, page, tap

CUE = "1\n00:00:01,000 --> 00:00:08,000\nSynthetic subtitle.\n"


def tag_audio(path, language):
    temporary = path.with_name("tagged.mp4")
    fixture.render("-i", str(path), "-f", "lavfi", "-i", "sine=frequency=440",
                   "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "aac",
                   "-metadata:s:a:0", f"language={language}", "-shortest", str(temporary))
    temporary.replace(path)


def prepare(media):
    fixture.make_assets(media)
    signal = next((media / "Movies").rglob("Signal*.mp4"))
    one = next((media / "Shows").rglob("*S01E01.mp4"))
    two = next((media / "Shows").rglob("*S01E02.mp4"))
    for path, language in [(signal, "eng"), (one, "eng"), (two, "spa")]:
        tag_audio(path, language)
    signal.with_suffix(".eng.srt").write_text(CUE)
    two.with_suffix(".fra.srt").write_text(CUE)
    for number in range(52):
        title = f"Signal Relay {number:02d}"
        film = signal.parents[1] / f"{title} (2025)" / f"{title} (2025).mp4"
        film.parent.mkdir()
        shutil.copyfile(signal, film)
        film.with_suffix(".nfo").write_text(f"<movie><title>{title}</title><year>2025</year>"
                                           "<genre>Adventure</genre><lockdata>true</lockdata></movie>")
    nfo = signal.parent / "movie.nfo"
    nfo.write_text(nfo.read_text().replace("</movie>", "<genre>Mystery</genre></movie>"))


def request(server, route, **query):
    return server.call(route + "?" + urlencode(query))


def names(page):
    return [row["Name"] for row in page["Items"]]


def facets(server, user, pinned):
    views = {view["Name"]: view["Id"] for view in server.call("/UserViews")["Items"]}
    movies = {"ParentId": views["Movies"], "IncludeItemTypes": "Movie", "Recursive": "true"}
    shows = {"ParentId": views["Shows"], "IncludeItemTypes": "Series", "Recursive": "true"}
    episodes = shows | {"IncludeItemTypes": "Episode"}
    items = lambda scope, **options: request(server, "/Items", **scope, **options)
    filters = lambda scope: request(server, "/Items/Filters2", UserId=user, **scope)

    if pinned:
        until("Pinned Movie scan did not finish", lambda: len(items(movies)["Items"]) == 53, timeout=90)
    if pinned:
        # Seed genre membership through the stock editor, with media mounted read-only.
        for film in items(movies)["Items"]:
            route = f'/Items/{film["Id"]}'
            detail = request(server, route, UserId=user)
            detail["Genres"] = ["Mystery" if film["Name"] == "Signal" else "Adventure"]
            server.call(route, detail)
    movie_options = filters(movies)
    series_options = filters(shows)
    episode_options = filters(episodes)
    assert {entry["Value"] for entry in movie_options["AudioLanguages"]} == {"eng"}
    assert {entry["Value"] for entry in movie_options["SubtitleLanguages"]} == {"eng"}
    for choices in [series_options, episode_options]:
        assert {"eng", "spa"} <= {entry["Value"] for entry in choices["AudioLanguages"]}
    french, = series_options["SubtitleLanguages"]
    assert french == episode_options["SubtitleLanguages"][0] and french["Name"].startswith("French")
    if pinned:
        assert french["Value"] == "fra"
    subtitle = {"SubtitleLanguages": french["Value"]}
    assert names(items(movies, **subtitle)) == []
    assert names(items(shows, AudioLanguages="eng", **subtitle)) == ["Night Shift"]
    assert names(items(episodes, AudioLanguages="eng", **subtitle)) == []
    assert names(items(episodes, AudioLanguages="spa", **subtitle)) == ["Departure"]

    mystery, = [row["Id"] for row in movie_options["Genres"] if row["Name"] == "Mystery"]
    adventure, = [row["Id"] for row in movie_options["Genres"] if row["Name"] == "Adventure"]
    years = request(server, "/Items/Filters", UserId=user, **movies)["Years"]
    assert set(years) == {2024, 2025}
    assert names(items(movies, GenreIds=mystery, Years=2024, AudioLanguages="eng",
                       SubtitleLanguages="eng", NameStartsWith="S")) == ["Signal"]
    combined = {"GenreIds": f"{mystery},{adventure}", "Years": "2024,2025",
                "AudioLanguages": "spa,eng", "NameStartsWith": "S", "SortBy": "SortName",
                "SortOrder": "Descending"}
    full = names(items(movies, **combined))
    first = items(movies, **combined, StartIndex=0, Limit=48)
    second = items(movies, **combined, StartIndex=48, Limit=48)
    assert len(full) == first["TotalRecordCount"] == second["TotalRecordCount"] == 53
    assert names(first) + names(second) == full and full[-1] == "Signal"
    hints = request(server, "/Search/Hints", UserId=user, SearchTerm="Signal",
                    IncludeItemTypes="Movie", Limit=6)["SearchHints"]
    assert hints[0]["Name"] == "Signal" and hints[0]["Type"] == "Movie"
    for flag, expected in [({"IsSeries": "true"}, []), ({"IsMovie": "true"}, ["Night Shift"]),
                           ({"MediaTypes": "Video"}, [])]:
        scoped = request(server, "/Search/Hints", SearchTerm="Night", UserId=user,
                         IncludeItemTypes="Movie,Series,Episode", **flag)["SearchHints"]
        assert [row["Name"] for row in scoped] == expected
    print("Movie/Series/Episode language scope, sorted combined filters and both item pages passed.", flush=True)
    return views, movies


def rust_checks(server, admin, views, movies):
    hints = lambda **query: request(server, "/Search/Hints", **query)
    expected = {"SearchHints": [], "TotalRecordCount": 0}
    expect_status(400, server.call, "/Search/Hints")
    expect_status(400, hints, SearchTerm=" ")
    assert hints(SearchTerm="No matching title") == expected
    assert hints(SearchTerm=".") == expected
    assert request(server, "/Items", SearchTerm=".")["TotalRecordCount"] == 0
    assert hints(SearchTerm="Arrival", IncludeItemTypes="Movie") == expected
    assert hints(SearchTerm="Arrival", ExcludeItemTypes="Episode") == expected
    assert hints(SearchTerm="Arrival", IncludeMedia="false") == expected
    episode, = hints(SearchTerm="Arrival", IncludeItemTypes="Episode")["SearchHints"]
    assert episode["Series"] == "Night Shift" and episode["IndexNumber"] == 1
    first = hints(SearchTerm="Signal", Limit=48)
    second = hints(SearchTerm="Signal", StartIndex=48, Limit=48)
    assert first["TotalRecordCount"] == second["TotalRecordCount"] == 53
    assert len({row["ItemId"] for row in first["SearchHints"] + second["SearchHints"]}) == 53

    viewer = fixture.Server(urlsplit(server.origin).port)
    viewer_id = viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
    server.call(f"/Users/{viewer_id}/Policy", {"EnableAllFolders": False, "EnabledFolders": [views["Movies"]]})
    assert request(viewer, "/Search/Hints", SearchTerm="Night", IncludeItemTypes="Series") == expected
    expect_status(401, request, viewer, "/Search/Hints", SearchTerm="Night", ParentId=views["Shows"])
    expect_status(401, request, viewer, "/Items/Filters2", ParentId=views["Shows"])
    expect_status(403, request, viewer, "/Search/Hints", UserId=admin, SearchTerm="Signal")
    expect_status(403, request, viewer, "/Items/Filters", UserId=admin)
    expect_status(401, fixture.Server(urlsplit(server.origin).port).call, "/Search/Hints?SearchTerm=Signal")

    movie = first["SearchHints"][0]["Id"]
    streams = lambda: server.call(f"/Items/{movie}")["MediaStreams"]
    source = [(track["Index"], track["Type"], track["Language"]) for track in streams()]
    route = f"/Videos/{movie}/Subtitles"
    server.call(route, {"Language": "deu", "Format": "srt", "Data": base64.b64encode(CUE.encode()).decode()})
    uploaded, = [row for row in streams() if row.get("JellyfinRustCanRemoveSubtitle")]
    code = uploaded["Language"]
    assert source == [(track["Index"], track["Type"], track["Language"])
                      for track in streams() if track["Index"] != uploaded["Index"]]
    languages = request(viewer, "/Items/Filters2", **movies)["SubtitleLanguages"]
    assert {row["Value"] for row in languages} == {"eng", code}
    assert names(request(viewer, "/Items", **movies, SubtitleLanguages=code)) == ["Signal"]
    server.call(route + f'/{uploaded["Index"]}', method="DELETE")
    assert request(viewer, "/Items/Filters2", **movies)["SubtitleLanguages"] == [
        row for row in languages if row["Value"] == "eng"]
    assert request(viewer, "/Items", **movies, SubtitleLanguages=code)["TotalRecordCount"] == 0
    assert source == [(track["Index"], track["Type"], track["Language"]) for track in streams()]
    print("Hint ranking, paging, empty/changed queries, ACLs and managed subtitle facet passed.", flush=True)


def desktop(binary, origin, work, *, hint_trace=None):
    profile = work / "profile"
    work.mkdir()
    with ExitStack() as stack:
        client = Candidate(stack, binary, work, DISPLAY_SIZE, origin, profile=profile)
        page(client, "home")

        def type_search(term, *, open=True):
            if open:
                tap(client, "Search", group="header")
            client.window.xdo("key", "ctrl+a")
            client.window.xdo("type", "--clearmodifiers", "--", term)

        type_search("Signal")
        if hint_trace is None:
            tap(client, "Signal", group="Search hints")
            page(client, "details", "Signal")
        else:
            until("The native client did not attempt unsupported search hints",
                  lambda: any(row["status"] == 404 and row["path"].lower() == "/search/hints"
                              for row in hint_trace))
            client.window.xdo("key", "Return")
            page(client, "browse", "Search results")
            print("Native Desktop term search worked with /Search/Hints returning 404.", flush=True)
            return

        type_search("No matching title")
        type_search("Arrival", open=False)
        tap(client, "Arrival", group="Search hints")
        page(client, "details", "Arrival")
        type_search("Night Shift")
        client.window.xdo("key", "Return")
        page(client, "browse", "Search results")
        tap(client, "Movies", group="Search type")
        cards(client, [])
        tap(client, "Shows", group="Search type")
        cards(client, ["Night Shift"])

        tap(client, "Movies", role="navigation")
        tap(client, "Filter")
        for group, choice in [("Genre", "Mystery"), ("Year", "2024"), ("Audio language", "English (eng)"),
                              ("Subtitle language", "English (eng)")]:
            tap(client, group, group="Library facets")
            tap(client, choice, group=group)
            tap(client, group, group="Library facets")
        client.window.xdo("key", "Escape")
        cards(client, ["Signal"])
    restart = work / "restart"
    restart.mkdir()
    with ExitStack() as stack:
        client = Candidate(stack, binary, restart, DISPLAY_SIZE, origin, profile=profile)
        page(client, "home")
        tap(client, "Movies", role="navigation")
        cards(client, ["Signal"])
        tap(client, "Filter")
        tap(client, "Clear facets", group="Filter")
    print("Native Desktop hint selection, result types, all four filter controls and persisted view passed.",
          flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--desktop", type=Path)
    parser.add_argument("--pinned", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), ExitStack() as stack:
        work = Path(stack.enter_context(TemporaryDirectory(dir=WORK, prefix="search-")))
        media = work / "media"
        prepare(media)
        if args.pinned:
            server, _ = stack.enter_context(upstream(work, media, prepared=True))
        else:
            data = work / "db"
            create_accounts(args.binary, data, admin=True)
            server = stack.enter_context(rust_server(args.binary, listen_port(), data, media / "Movies",
                                                     None, work, shows=media / "Shows"))
        user = server.sign_in()
        views, movies = facets(server, user, args.pinned)
        if not args.pinned:
            rust_checks(server, user, views, movies)
        if args.desktop:
            desktop(args.desktop, server.origin, work / "client")
            if not args.pinned:
                trace = []
                with android_wire(server.origin, trace, reject=lambda row:
                                  404 if row["path"].lower() == "/search/hints" else None) as relay:
                    desktop(args.desktop, f"http://127.0.0.1:{relay}", work / "legacy", hint_trace=trace)


if __name__ == "__main__":
    main()
