# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay account library access with stock Jellyfin Web and real media."""

import argparse
import json
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
from urllib.error import HTTPError
from urllib.parse import urljoin, urlsplit
from urllib.request import Request, urlopen

from episodes import detail, items, report_stop, tree
from library_changed import LIMITED, LIMITED_PASSWORD, LibraryTrace, root_ids, sign_in_client
from library_scan import open_season, queue_scan, stop, task
from long_remux import frame
from remux import media_urls, negotiate, read, relay
from scan_outcomes import assert_status, outcome
from scan_stop import stage_copy
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, resume_position, rust_server, signal_item, until, upstream, web_login,
)

SAVED_TICKS = 1_250_000_000


class AccessTrace(LibraryTrace):
    def __init__(self, *args):
        super().__init__(*args)
        self.policy_posts = []

    def observe(self, message):
        super().observe(message)
        if message.get("method") != "Network.requestWillBeSent":
            return
        request = message["params"]["request"]
        path = urlsplit(request["url"]).path
        if request["method"] == "POST" and path.lower().endswith("/policy"):
            body = json.loads(request.get("postData") or "{}")
            self.policy_posts.append({"path": path, "policy":
                                      {key: body.get(key) for key in ("EnableAllFolders", "EnabledFolders")}})


def response(server, route, method="GET", body=None, *, auth=True, range_=False, cookie=None):
    headers = {"Authorization": server.auth} if auth else {}
    if range_:
        headers["Range"] = "bytes=0-63"
    if cookie:
        headers["Cookie"] = cookie
    if body is not None:
        headers["Content-Type"] = "application/json"
        body = json.dumps(body).encode()
    try:
        with urlopen(Request(urljoin(server.origin, route), body, method=method, headers=headers),
                     timeout=15) as result:
            return result.status
    except HTTPError as error:
        return error.code


def scan(admin):
    previous = task(admin).get("LastExecutionResult")
    queue_scan(admin)
    result = until("The synthetic library scan did not finish", lambda: outcome(admin, previous), 40)
    assert_status(result, "Completed")
    return result


def prepare(media):
    movies = media / "Movies"
    signal = next(movies.rglob("Signal*.mp4"))
    longer = signal.with_suffix(".stage.mp4")
    fixture.render("-stream_loop", "-1", "-i", str(signal), "-t", "360", "-c", "copy", str(longer))
    longer.replace(signal)
    stage_copy(movies, "Retired Feature.mp4")
    folder = movies / "Relay"
    folder.mkdir()
    fixture.render("-i", str(signal), "-t", "18", "-c", "copy", str(folder / "Relay.flv"))
    (folder / "movie.nfo").write_text("<movie><title>Relay</title><lockdata>true</lockdata></movie>")


def movies(server):
    return {row["Name"]: row["Id"] for row in items(server, "/Items?Recursive=true&IncludeItemTypes=Movie")}


def episode_ids(server):
    return {row["Id"] for row in items(server, "/Items?Recursive=true&IncludeItemTypes=Episode")}


def view_names(browser):
    return browser.js("""[...document.querySelectorAll('a')].filter(a=>a.checkVisibility())
        .map(a=>a.textContent.trim()).filter(name=>['Movies','Shows'].includes(name))
        .filter((name,index,all)=>all.indexOf(name)===index).sort()""")


def stock_home(browser, server, username, password, expected):
    web_login(browser, server, username, password)
    until("Stock Web did not render the visible library links", lambda: view_names(browser) == expected)
    until("Stock Web did not connect its server socket", lambda: browser.js("true") and browser.connected)


def open_access(browser, admin, user_id):
    web_login(browser, admin)
    until("Administrator dashboard login did not finish", lambda: browser.js("location.hash.startsWith('#/home')"))
    browser.invoke("Page.navigate", url=admin.origin + "/web/#/dashboard/users")
    browser.select(f"[...document.querySelectorAll('a')].find(a=>a.checkVisibility() && a.href.includes('/users/{user_id}/profile'))")
    browser.click("button", text="Access")
    needed = {"/library/mediafolders", "/channels", "/devices"}
    until("Jellyfin Web did not load Library Access", lambda:
          browser.js(f"Boolean({label('Enable access to all libraries')})")
          and needed <= {row["path"].lower() for row in browser.network if row.get("status") == 200})


def label(text):
    return f"[...document.querySelectorAll('label')].find(e=>e.checkVisibility() && e.textContent.trim()==={json.dumps(text)})"


def set_check(browser, text, value):
    control = f"({label(text)})?.querySelector('input[type=checkbox]')"
    until(f"{text} checkbox did not appear", lambda: browser.js(f"Boolean({control})"))
    if browser.js(f"({control}).checked") != value:
        browser.select(label(text), fraction=.1)
    assert browser.js(f"({control}).checked") == value


def save_access(browser, user_id, expected):
    before = len(browser.policy_posts)
    completed = len(browser.network)
    browser.click("button", text="Save")
    route = f"/Users/{user_id}/Policy".lower()
    until("Stock Web did not save the policy", lambda: browser.js("true") and any(
        row["path"].lower() == route and row.get("status") == 204 for row in browser.network[completed:]))
    post, = browser.policy_posts[before:]
    assert post["path"].lower() == route
    assert post["policy"]["EnableAllFolders"] == (expected is None)
    if expected is not None:
        assert post["policy"]["EnabledFolders"] == [expected]
    return post


def direct(server, item, **kwargs):
    return response(server, f"/Videos/{item}/stream.mp4?Static=true&MediaSourceId={item}", **kwargs)


def media_offer(server, item, *, reference):
    value = negotiate(server, item, EnableDirectPlay=False)
    source, = value["MediaSources"]
    master = urljoin(server.origin, source["TranscodingUrl"])
    assert response(server, master) == 200
    if reference:
        return [master]
    playlist = urljoin(master, read(master).decode().splitlines()[-1])
    init, parts = media_urls(playlist, read(playlist).decode())
    assert read(init) and read(parts[0])
    return [master, playlist, init, parts[0]]


def access_checks(viewer, ids, movie, image, *, reference):
    movie_id = movie["Id"]
    parent = ids["Movies"]
    user = viewer.call("/Users/Me")["Id"]
    checks = {
        "detail": response(viewer, f"/Items/{movie_id}"),
        "legacy_detail": response(viewer, f"/Users/{user}/Items/{movie_id}"),
        "info_get": response(viewer, f"/Items/{movie_id}/PlaybackInfo"),
        "info_post": response(viewer, f"/Items/{movie_id}/PlaybackInfo", "POST", {"IsPlayback": True}),
        "range": direct(viewer, movie_id, range_=True),
        "head": direct(viewer, movie_id, method="HEAD"),
        "parent": response(viewer, f"/Items?ParentId={parent}&Recursive=true"),
        "image_authenticated": response(viewer, image),
        "image_without_token": response(viewer, image, auth=False),
        "ancestors": response(viewer, f"/Items/{movie_id}/Ancestors"),
        "poster_index": response(viewer, image.replace("/Primary?", "/Primary/0?")),
    }
    checks["found_by_ids"] = any(row["Id"] == movie_id
                                 for row in items(viewer, f"/Items?Recursive=true&Ids={movie_id}"))
    checks["found_in_latest"] = movie_id in {row["Id"] for row in viewer.call("/Items/Latest")}
    checks["visible_resume_ticks"] = resume_position(viewer, movie_id)
    assert [checks[k] for k in ("detail", "legacy_detail", "info_get", "info_post")] == [404] * 4, checks
    assert checks["image_authenticated"] == 404, checks
    assert checks["parent"] == 401, checks
    if not reference:
        assert all(checks[key] == 404 for key in ("range", "head", "image_without_token", "ancestors", "poster_index")), checks
        hidden_paths = [f"/Items/{movie_id}/{path}" for path in ("Similar", "SpecialFeatures", "Intros", "ThemeMedia")]
        assert all(response(viewer, path) == 404 for path in hidden_paths)
        report = {"ItemId": movie_id, "MediaSourceId": movie_id, "PositionTicks": 1900000000}
        assert response(viewer, "/Sessions/Playing/Progress", "POST", report) == 404
        assert not (checks["found_by_ids"] or checks["found_in_latest"] or checks["visible_resume_ticks"]), checks
    assert not movies(viewer)
    assert root_ids(viewer) == {"Shows": ids["Shows"]}
    return checks


def changed_batch(browser, show_item):
    browser.js("true")
    return next((row["frame"]["Data"] for row in browser.library_events
                 if show_item in row["frame"]["Data"]["ItemsAdded"]), None)


def replay(args, work, evidence, media, admin, *, reference):
    evidence.mkdir()
    open_viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
    limited, limited_id = sign_in_client(admin, LIMITED, LIMITED_PASSWORD)
    ids = root_ids(open_viewer)
    assert root_ids(limited) == ids and set(ids) == {"Movies", "Shows"}
    show = tree(limited)
    movie = signal_item(limited)
    movie_id = movie["Id"]
    image = f"/Items/{movie_id}/Images/Primary?tag={movie['ImageTags']['Primary']}"
    assert direct(limited, movie_id, range_=True) == 206
    assert response(limited, image) == 200
    report_stop(limited, movie_id, SAVED_TICKS)
    assert resume_position(limited, movie_id) == SAVED_TICKS
    relay_id = relay(limited)["Id"]
    old_offer = media_offer(limited, relay_id, reference=reference)
    other_offer = [] if reference else media_offer(open_viewer, relay_id, reference=False)
    retired = (media / "Movies" / "Retired Feature.mp4")
    retired_id = movies(open_viewer)["Retired Feature"]
    original_episodes = episode_ids(open_viewer)
    policy = limited.call("/Users/Me")["Policy"]
    route = f"/Users/{limited_id}/Policy"
    expect_status(403, limited.call, route, policy)
    anon = fixture.Server(urlsplit(admin.origin).port)
    rejected = response(anon, route, "POST", policy, auth=False)
    assert rejected in (401, 403), rejected
    for identity in ("admin", "all", "before", "reconnect"):
        (evidence / identity).mkdir()

    with chromium(args.browser, work / "admin", evidence / "admin", admin.origin, browser_type=AccessTrace) as op, chromium(
            args.browser, work / "all", evidence / "all", admin.origin, browser_type=AccessTrace) as all_web, chromium(
            args.browser, work / "before", evidence / "before", admin.origin, browser_type=AccessTrace) as old_web:
        open_access(op, admin, limited_id)
        set_check(op, "Enable access to all libraries", False)
        set_check(op, "Movies", False)
        set_check(op, "Shows", True)
        op.snap(evidence / "admin-access.png")
        stock_home(all_web, open_viewer, OBSERVER, OBSERVER_PASSWORD, ["Movies", "Shows"])
        all_web.open_movie(movie_id, SIGNAL)
        all_web.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        allowed_picture = frame(all_web, 0)
        all_web.snap(evidence / "unrestricted-movie-playing.png")
        assert stop(all_web)["method"] == "DirectPlay"
        all_web.click("a", text="Movies")
        stock_home(old_web, limited, LIMITED, LIMITED_PASSWORD, ["Movies", "Shows"])
        old_web.click("a", text="Movies")
        until("Previously allowed viewer did not see Signal",
              lambda: old_web.js(f"!!document.querySelector('#moviesPage .itemsContainer a[href*={json.dumps(movie_id)}]')"))
        cookies = old_web.invoke("Network.getCookies", urls=[admin.origin])["cookies"]
        digest = next((c["value"] for c in cookies if c["name"] == "jf_art"), None)
        if not reference:
            assert digest and response(limited, image, auth=False, cookie="jf_art=" + digest) == 200
            assert response(limited, "/UserViews?api_key=" + digest, auth=False) == 401

        stage_copy(media / "Movies", "Access Foxtrot.mp4")
        retired.unlink()
        season = media / "Shows" / "Night Shift" / "Season 01"
        (season / "Night Shift S01E04 - Access Coda.nfo").write_text(
            "<episodedetails><title>Access Coda</title><season>1</season><episode>4</episode><lockdata>true</lockdata></episodedetails>")
        shutil.copyfile(next(season.glob("Night Shift S01E03*.mp4")), season / "Night Shift S01E04 - Access Coda.mp4")
        scan(admin)
        added_movie = movies(open_viewer)["Access Foxtrot"]
        show_item, = episode_ids(open_viewer) - original_episodes
        assert not changed_batch(old_web, show_item), "Policy must change before the pending batch sends"
        post = save_access(op, limited_id, ids["Shows"])
        assert limited.call("/Users/Me")["Policy"]["EnableAllFolders"] is False
        denied = access_checks(limited, ids, movie, image, reference=reference)
        offers = [response(limited, url) for url in old_offer]
        if not reference:
            assert offers == [404] * len(old_offer)
            assert response(limited, image, auth=False, cookie="jf_art=" + digest) == 404
            assert response(open_viewer, image, auth=False, cookie="jf_art=" + digest) == 404
            assert response(open_viewer, other_offer[0]) == 200
        assert direct(limited, show["Arrival"], range_=True) == 206
        assert open_viewer.call(f"/Items/{movie_id}")["Name"] == SIGNAL

        with chromium(args.browser, work / "reconnect", evidence / "reconnect", admin.origin,
                      browser_type=AccessTrace) as fresh:
            stock_home(fresh, limited, LIMITED, LIMITED_PASSWORD, ["Shows"])
            fresh.snap(evidence / "shows-only-home.png")
            current = show
            ordered = items(limited, f"/Shows/{current['series']}/Episodes?SeasonId={current['season']}")
            open_season(fresh, current, [item["Id"] for item in ordered])
            until("Stock Web did not load authorized artwork", lambda: fresh.js("true") and any(
                "/images/" in row["path"].lower() and row.get("status") == 200 for row in fresh.network))
            fresh.snap(evidence / "shows-only-season.png")
            fresh.click(f".listItem[data-id='{show['Arrival']}'] .listItemImageButton")
            picture = frame(fresh, 0)
            fresh.snap(evidence / "shows-only-playing.png")
            assert stop(fresh)["method"] == "DirectPlay"

        def updates():
            all_data = changed_batch(all_web, show_item)
            old_data = changed_batch(old_web, show_item)
            return (all_data, old_data) if all_data and old_data else None

        all_data, old_data = until("The retained Web sockets did not receive the mixed-scan batch", updates, 45)
        assert added_movie in all_data["ItemsAdded"] and retired_id in all_data["ItemsRemoved"]
        assert added_movie not in old_data["ItemsAdded"]
        assert ids["Movies"] not in old_data["CollectionFolders"]
        if not reference:
            observed = set().union(*(old_data[key] for key in ("ItemsAdded", "ItemsRemoved", "ItemsUpdated",
                                                               "FoldersAddedTo", "FoldersRemovedFrom", "CollectionFolders")))
            assert observed.isdisjoint({added_movie, retired_id, ids["Movies"], movie_id})
        record = {"unrestricted_views": ids, "shows_only_views": root_ids(limited), "policy_post": post,
                  "hidden_requests": denied, "old_offer_after_revoke": offers, "unauthenticated_policy": rejected,
                  "unrestricted_event": all_data, "old_socket_event_after_revoke": old_data,
                  "removed_movie": retired_id, "show_item": show_item,
                  "movie_frame": allowed_picture, "episode_frame": picture}
        (evidence / "result.json").write_text(json.dumps(record, indent=2) + "\n")
        set_check(op, "Enable access to all libraries", True)
        record["regrant"] = save_access(op, limited_id, None)
        assert root_ids(limited) == ids
        record["restored_resume_ticks"] = resume_position(limited, movie_id)
        assert record["restored_resume_ticks"] == SAVED_TICKS
        if not reference:
            assert [response(limited, url) for url in old_offer] == [404] * len(old_offer)
            assert media_offer(limited, relay_id, reference=False)
    (evidence / "result.json").write_text(json.dumps(record, indent=2) + "\n")
    return record


def rust_accounts(binary, data):
    create_accounts(binary, data, admin=True)
    subprocess.run([binary, "add-user", "--data", data, LIMITED], input=LIMITED_PASSWORD + "\n",
                   text=True, check=True, stdout=subprocess.DEVNULL)
    # Exercise migration of accounts created before library access existed.
    with sqlite3.connect(data / "server.db") as legacy:
        legacy.execute("ALTER TABLE users DROP COLUMN playback_preferences")
        legacy.execute("ALTER TABLE users DROP COLUMN library_folders")
        legacy.execute("PRAGMA user_version = 1")


def restart_policy(admin, record):
    viewer, user_id = sign_in_client(admin, LIMITED, LIMITED_PASSWORD)
    policy = f"/Users/{user_id}/Policy"
    movie = signal_item(viewer)["Id"]
    show = record["unrestricted_views"]["Shows"]
    movie_library = record["unrestricted_views"]["Movies"]
    series, = items(viewer, "/Items?Recursive=true&IncludeItemTypes=Series")
    series = series["Id"]
    assert resume_position(viewer, movie) == SAVED_TICKS
    admin.call(policy, {"EnableAllFolders": False, "EnabledFolders": [], "IsAdministrator": True})
    assert root_ids(viewer) == {}
    assert not viewer.call("/Users/Me")["Policy"]["IsAdministrator"]
    bad = {"EnableAllFolders": False, "EnabledFolders": ["0" * 32]}
    expect_status(400, admin.call, policy, bad)
    assert root_ids(viewer) == {}
    admin.call(policy, {"EnableAllFolders": False, "EnabledFolders": [movie_library]})
    assert root_ids(viewer) == {"Movies": movie_library}
    assert not items(viewer, "/Shows/NextUp")
    assert response(viewer, f"/Shows/{series}/Seasons") == 404
    assert response(viewer, f"/Shows/{series}/Episodes") == 404
    assert response(viewer, f"/Shows/NextUp?SeriesId={series}") == 404
    admin.call(policy, {"EnableAllFolders": False, "EnabledFolders": [show]})
    return movie, show


def verify_restart(binary, port, data, media, web, logs, movie, show):
    with rust_server(binary, port, data, media / "Movies", web, logs, shows=media / "Shows") as admin:
        admin.sign_in()
        viewer, user = sign_in_client(admin, LIMITED, LIMITED_PASSWORD)
        assert root_ids(viewer) == {"Shows": show}
        assert direct(viewer, movie, range_=True) == 404
        assert resume_position(viewer, movie) == 0
        admin.call(f"/Users/{user}/Policy", {"EnableAllFolders": True})
        assert resume_position(viewer, movie) == SAVED_TICKS
        return {"after_restart": {"Shows": show}, "restored_resume_ticks": SAVED_TICKS, "policy_migrated_from": 1}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", required=True)
    side = parser.add_mutually_exclusive_group()
    side.add_argument("--upstream-only", action="store_true")
    side.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="library-access-results-", dir=WORK))
    print(evidence, flush=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="library-access-", dir=WORK) as scratch:
        work = Path(scratch)
        media = work / "media"
        with upstream(work, media) as (admin, web):
            prepare(media)
            scan(admin)
            if not args.upstream_only:
                rust_media = work / "rust-media"
                shutil.copytree(media, rust_media)
            if not args.rust_only:
                for name, password in ((OBSERVER, OBSERVER_PASSWORD), (LIMITED, LIMITED_PASSWORD)):
                    admin.call("/Users/New", {"Name": name, "Password": password})
                replay(args, work / "upstream-client", evidence / "upstream", media, admin, reference=True)
                print("Pinned Jellyfin with stock Web and access policy API replay passed", flush=True)
            if not args.upstream_only:
                binary, data = ROOT / "target/debug/jellyfin-server", work / "db"
                rust_accounts(binary, data)
                logs = evidence / "server"
                logs.mkdir()
                port = listen_port()
                with rust_server(binary, port, data, rust_media / "Movies", web, logs,
                                 shows=rust_media / "Shows") as rust:
                    rust.sign_in()
                    record = replay(args, work / "rust-client", evidence / "rust", rust_media, rust, reference=False)
                    movie, show = restart_policy(rust, record)
                record["restart"] = verify_restart(binary, port, data, rust_media, web, logs, movie, show)
                (evidence / "rust/result.json").write_text(json.dumps(record, indent=2) + "\n")
                print("Rust with stock Web, scoped access API, migration, and restart passed", flush=True)


if __name__ == "__main__":
    main()
