# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Check episode browsing, Continue Watching, and Next Up against the pinned Jellyfin fixture."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
from urllib.parse import urlsplit

from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, android_flow, chromium, cleanup_on_signal,
    create_accounts, expect_status, fixture, listen_port, resume_position, rust_server, until,
    upstream, web_login,
)

SERIES = "Night Shift"
EPISODES = ("Arrival", "Departure", "Return")
LONG_TICKS = 3_600_000_000


def make_assets(media, *, video_filter=None):
    fixture.make_assets(media)
    departure = media / "Shows/Night Shift/Season 01/Night Shift S01E02.mp4"
    fixture.render("-f", "lavfi", "-i", "testsrc2=s=320x180:r=15",
                   "-f", "lavfi", "-i", "sine=frequency=220:sample_rate=48000",
                   *(("-vf", video_filter) if video_filter else ()),
                   "-t", "360", "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2",
                   "-pix_fmt", "yuv420p", "-c:a", "aac", "-movflags", "+faststart", str(departure))


def items(server, path):
    return server.call(path)["Items"]


def detail(server, item):
    return server.call("/Items/" + item)


def tree(server):
    view, = [view for view in items(server, "/UserViews") if view["CollectionType"] == "tvshows"]
    show, = [show for show in items(server, f"/Items?ParentId={view['Id']}&IncludeItemTypes=Series")
             if show["Name"] == SERIES]
    seasons = items(server, f"/Shows/{show['Id']}/Seasons")
    season, = [season for season in seasons if season["IndexNumber"] == 1]
    assert season["SeriesId"] == show["Id"] and season["Name"] == "Season 1"
    route = f"/Shows/{show['Id']}/Episodes?SeasonId={season['Id']}"
    episodes = items(server, route)
    assert tuple(episode["Name"] for episode in episodes) == EPISODES
    assert [episode["IndexNumber"] for episode in episodes] == [1, 2, 3]
    for episode in episodes:
        assert episode["SeriesId"] == show["Id"] and episode["SeasonId"] == season["Id"]
        assert episode["ParentIndexNumber"] == 1 and episode["SeriesName"] == SERIES
    paged = server.call(route + "&StartIndex=1&Limit=1")
    assert paged["TotalRecordCount"] == 3 and paged["Items"][0]["Name"] == "Departure"
    remaining = items(server, route + "&StartItemId=" + episodes[1]["Id"])
    assert [item["Name"] for item in remaining] == list(EPISODES[1:])
    return {"library": view["Id"], "series": show["Id"], "season": season["Id"],
            **{episode["Name"]: episode["Id"] for episode in episodes}}


def report_stop(server, item, ticks):
    info = server.call(f"/Items/{item}/PlaybackInfo", {"IsPlayback": True})
    source, = info["MediaSources"]
    assert source["Id"] == item and source["SupportsDirectPlay"]
    body = {"ItemId": item, "MediaSourceId": item, "PlaySessionId": info["PlaySessionId"],
            "PlayMethod": "DirectPlay", "CanSeek": True}
    server.call("/Sessions/Playing", {**body, "PositionTicks": 0})
    server.call("/Sessions/Playing/Stopped", {**body, "PositionTicks": ticks})


def status(server, ids):
    departure = ids["Departure"]
    return {
        "resume_ticks": resume_position(server, departure),
        "home_next_up": [item["Name"] for item in items(server, "/Shows/NextUp?EnableResumable=false")],
        "series_next_up": [item["Name"] for item in items(server, f"/Shows/NextUp?SeriesId={ids['series']}")],
        "played": detail(server, departure)["UserData"]["Played"],
    }


def stage(server, ids, ticks, *, completed=False):
    result = status(server, ids)
    expected_home = ["Return"] if completed else [] if ticks else ["Departure"]
    expected_series = ["Return"] if completed else ["Departure"]
    assert result == {"resume_ticks": ticks, "home_next_up": expected_home,
                      "series_next_up": expected_series, "played": completed}, result
    return result


def http_replay(binary, scratch, media, evidence):
    shows = media / "Shows"
    # Cover ordering by numbers across directories, an NFO-supplied number, and a flat second show.
    http_shows = scratch / "http-shows"
    shutil.copytree(shows, http_shows)
    source = http_shows / "Night Shift/Season 01/Night Shift S01E03.mp4"
    later = http_shows / "Night Shift/Season 02"
    later.mkdir()
    for filename in ["Night Shift S02E10.mp4", "Premiere.mp4"]:
        shutil.copyfile(source, later / filename)
    (later / "Premiere.nfo").write_text("<episodedetails><title>Premiere</title><episode>2</episode></episodedetails>")
    other_show = http_shows / "Quiet Hours (2023)"
    other_show.mkdir()
    for filename in ["Quiet.Hours.1x10.mp4", "Quiet.Hours.1x02.mp4", "trailer.mp4"]:
        shutil.copyfile(source, other_show / filename)

    data = scratch / "episode-http-db"
    create_accounts(binary, data)
    port = listen_port()
    start = lambda: rust_server(binary, port, data, None, None, evidence, shows=http_shows)
    with start() as server:
        user = server.sign_in()
        other = fixture.Server(port)
        other_user = other.sign_in(OBSERVER, OBSERVER_PASSWORD)
        ids = tree(server)
        series = ids["series"]
        assert detail(server, series)["ParentId"] == ids["library"]
        assert detail(server, ids["season"])["ParentId"] == series
        assert detail(server, ids["Departure"])["ParentId"] == ids["season"]
        ancestors = server.call(f"/Items/{ids['Departure']}/Ancestors")
        assert [row["Type"] for row in ancestors] == [
            "Season", "Series", "CollectionFolder"]
        assert [season["IndexNumber"] for season in items(server, f"/Shows/{series}/Seasons")] == [1, 2]
        assert [episode["IndexNumber"] for episode in items(server, f"/Shows/{series}/Episodes?Season=2")] == [2, 10]
        quiet, = items(server, "/Items?Recursive=true&IncludeItemTypes=Series&SearchTerm=Quiet+Hours")
        assert quiet["ProductionYear"] == 2023
        assert [item["IndexNumber"] for item in items(server, f"/Shows/{quiet['Id']}/Episodes")] == [2, 10]

        assert status(other, ids)["series_next_up"] == ["Arrival"]
        assert len(status(other, ids)["home_next_up"]) == 1
        report_stop(server, ids["Arrival"], 170_000_000)
        assert status(server, ids)["home_next_up"] == ["Departure"]
        report_stop(server, ids["Departure"], 1_250_000_000)
        partial = stage(server, ids, 1_250_000_000)
        assert status(other, ids)["resume_ticks"] == 0 and status(other, ids)["series_next_up"] == ["Arrival"]
        expect_status(403, other.call, f"/Shows/{series}/Episodes?UserId={user}")
        expect_status(403, server.call, f"/Shows/NextUp?UserId={other_user}")
        auth = server.auth
    with start() as server:
        server.auth = auth
        assert tree(server) == ids and status(server, ids) == partial
        report_stop(server, ids["Departure"], LONG_TICKS * 95 // 100)
        complete = stage(server, ids, 0, completed=True)
        assert detail(server, ids["season"])["UserData"]["UnplayedItemCount"] == 1
        assert detail(other, ids["season"])["UserData"]["UnplayedItemCount"] == 3
        report_stop(server, ids["Return"], 170_000_000)
        following, = items(server, f"/Shows/NextUp?SeriesId={series}")
        assert following["Name"] == "Premiere" and following["ParentIndexNumber"] == 2
    return {"ids": ids, "partial": partial, "complete": complete, "following_season": following["Name"]}


def web_season_stop(executable, scratch, evidence, server, ids):
    with chromium(executable, scratch, evidence, server.origin) as browser:
        web_login(browser, server)
        browser.click("a", text="Shows")
        browser.click(f"a[href*='{ids['series']}']", text=SERIES)
        browser.click(f"a[href*='{ids['season']}']", text="Season 1")
        expected = [ids[episode] for episode in EPISODES]
        until("Season episode list did not render in order", lambda: browser.js(
            "[...document.querySelectorAll('.listItem[data-type=Episode]')]"
            ".filter(row => row.checkVisibility()).map(row => row.dataset.id)") == expected)
        browser.snap(evidence / "web-season.png")
        browser.click(f".listItem[data-id='{ids['Departure']}'] .listItemImageButton")
        until("Stock Web did not play Departure", lambda: (browser.time() or 0) > 1)
        browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=500, y=790)
        browser.click(".osdPositionSlider", fraction=.42)
        until("Stock Web did not seek within Departure", lambda: (browser.time() or 0) > 130)
        browser.snap(evidence / "web-departure-seek.png")
        browser.click_point(38, 24)
        until("Stock Web did not stop Departure", lambda: browser.js("true") and any(
            event["path"] == "/Sessions/Playing/Stopped" and event.get("status") == 204
            for event in browser.network))
        ticks = next(event["position_ticks"] for event in browser.network
                     if event["path"] == "/Sessions/Playing/Stopped" and "position_ticks" in event)
        assert 1_300_000_000 < ticks < 1_700_000_000
        assert any(event.get("method") == "DirectPlay" and event["path"] == "/Sessions/Playing"
                   for event in browser.network)
        assert any(event["path"].startswith(f"/Videos/{ids['Departure']}/") and event.get("status") == 206
                   for event in browser.network)
    return stage(server, ids, ticks)


def complete_episode(android, apk, device, server, ids, evidence):
    def seek_to_end(device):
        # Keep the controls visible while the accessibility dump finds the seek bar.
        device.dispatch("pause")
        seek = device.show_player_control("Seek")
        x0, y0, x1, y1 = device.bounds(seek)
        device.tap(round(x0 + (x1 - x0) * .94), (y0 + y1) // 2)
        until("Android did not seek near the end", lambda: device.media()[1] >= 324_000)

    result = android_flow(android, apk, device, server, urlsplit(server.origin).port,
                          ids["Departure"], evidence, title="Departure", before_back=seek_to_end)
    until("The Android stop report did not complete Departure",
          lambda: detail(server, ids["Departure"])["UserData"]["Played"])
    return result


def web_next_up(executable, scratch, evidence, server, ids):
    with chromium(executable, scratch, evidence, server.origin) as browser:
        web_login(browser, server)
        match = f"""[...document.querySelectorAll('[data-id="{ids["Return"]}"]')].find(card =>
            card.checkVisibility() && card.closest('.verticalSection, .section0, .section1, .section2, .section3')
            ?.querySelector('h2')?.textContent.trim() === 'Next Up')"""
        card = until("Stock Web did not render Return in Next Up", lambda: browser.js(
            f"(() => {{ const card = {match}; if (!card) return false; "
            "card.scrollIntoView({block:'center'}); return true; })()"))
        assert card
        browser.snap(evidence / "web-return-next-up.png")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", help="Chromium executable for the pinned stock Web replay")
    parser.add_argument("--apk", type=Path, help="Rust x86_64 Android APK to resume and complete the episode")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    args = parser.parse_args()
    if args.apk and not args.browser:
        parser.error("--apk needs --browser to generate the saved position")
    binary = args.server.resolve()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="episode-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    results = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="episode-scratch-", dir=WORK) as temp:
            scratch = Path(temp)
            media = scratch / "media"
            make_assets(media)
            results["http"] = http_replay(binary, scratch, media, evidence)
            print("HTTP episodes, restart, successor, and account boundaries passed", flush=True)
            if not args.browser:
                return
            with upstream(scratch, media) as (reference, web):
                data = scratch / "episode-web-db"
                create_accounts(binary, data)
                port = listen_port()
                profile = lambda side: scratch / (side + "-profile")
                output = lambda side: evidence / side
                for side in ("upstream", "rust", "upstream-next-up", "rust-next-up"):
                    output(side).mkdir()
                reference_ids = tree(reference)
                initial = stage(reference, reference_ids, 0)
                partial = web_season_stop(args.browser, profile("upstream"), output("upstream"), reference, reference_ids)
                results["upstream"] = {"ids": reference_ids, "initial": initial, "partial": partial}
                print("Stock Web → upstream season, seek, and stop passed", flush=True)
                start = lambda: rust_server(binary, port, data, media / "Movies", web, output("rust"),
                                            shows=media / "Shows")
                with start() as candidate:
                    candidate.sign_in()
                    ids = tree(candidate)
                    report_stop(candidate, ids["Arrival"], 170_000_000)
                    initial = stage(candidate, ids, 0)
                    partial = web_season_stop(args.browser, profile("rust"), output("rust"), candidate, ids)
                    results["rust"] = {"ids": ids, "initial": initial, "partial": partial}
                    auth = candidate.auth
                with start() as candidate:
                    candidate.auth = auth
                    assert tree(candidate) == ids
                    assert status(candidate, ids) == partial
                    results["rust"]["restarted"] = status(candidate, ids)
                    print("Stock Web → Rust season, seek, stop, and restart passed", flush=True)
                    with ExitStack() as stack:
                        device = None
                        if args.apk:
                            import android
                            android.WORK = scratch / "android"
                            apk = args.apk.resolve()
                            results["apk"] = android.apk_build(apk)
                            device = stack.enter_context(android.emulator(evidence))
                        failures = []
                        for side, host, indexed in (("upstream", reference, reference_ids), ("rust", candidate, ids)):
                            if device:
                                try:
                                    results[side]["android"] = complete_episode(
                                        android, apk, device, host, indexed, output(side))
                                except (AssertionError, OSError, subprocess.SubprocessError) as error:
                                    results[side]["android_error"] = str(error)
                                    failures.append(f"{side}: {error}")
                                    report_stop(host, indexed["Departure"], LONG_TICKS * 95 // 100)
                            else:
                                report_stop(host, indexed["Departure"], LONG_TICKS * 95 // 100)
                            results[side]["completed"] = stage(host, indexed, 0, completed=True)
                            web_next_up(args.browser, profile(side + "-next-up"), output(side + "-next-up"), host, indexed)
                            print(f"{side} episode completion and stock Web Next Up passed", flush=True)
                        assert not failures, "\n".join(failures)
    finally:
        (evidence / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
