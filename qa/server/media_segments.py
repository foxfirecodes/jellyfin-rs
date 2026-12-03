# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Replay segment discovery, prompted skips, automatic skips and paired seeks."""

import argparse
from contextlib import ExitStack, contextmanager
import json
from pathlib import Path
import tempfile
import time

from syncplay import SyncTrace, control, menu, position
from syncplay_native import GROUP, native_click, show_transport
from growing_ts import stage_web
from movie_srt import android_session
from native_offline_download import verify_adb_pid
from native_playback_preferences import Desktop, crop_text
from native_saved_accounts import active
from flow_desktop import Candidate
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, queue_media_refresh, rust_server, signal_item, until,
    web_login,
)
from trickplay import LENGTH, movie

TICKS = 10_000_000
INTRO_END = 16
OUTRO_START = 38
OUTRO_END = 51
INTRO = {"Type": "Intro", "StartTicks": 0, "EndTicks": INTRO_END * TICKS}
OUTRO = {"Type": "Outro", "StartTicks": OUTRO_START * TICKS, "EndTicks": OUTRO_END * TICKS}


def sidecar(source):
    return source.with_name(source.name + ".segments.json")


def reset(server, item):
    assert server.call(f"/UserPlayedItems/{item}", method="DELETE")["PlaybackPositionTicks"] == 0


@contextmanager
def web_client(args, path, server):
    with tempfile.TemporaryDirectory(prefix="jfsegments-") as temporary:
        alias = Path(temporary) / "run"
        alias.symlink_to(path, target_is_directory=True)
        with chromium(args.chromium, alias, path, server.origin, browser_type=SyncTrace,
                      temporary=alias) as browser:
            yield browser


def check_http(server, source, movie_id, episode, episode_id):
    route = f"/MediaSegments/{movie_id}"
    result = server.call(route)
    assert result["TotalRecordCount"] == 2 and result["StartIndex"] == 0, result
    for row, expected in zip(result["Items"], (INTRO, OUTRO), strict=True):
        assert row["Id"] and row["ItemId"] == movie_id, row
        assert {key: row[key] for key in expected} == expected, row
    assert result["Items"][0]["Id"] != result["Items"][1]["Id"]
    assert server.call(route + "?includeSegmentTypes=Intro")["Items"] == result["Items"][:1]
    assert server.call(route + "?includeSegmentTypes=5")["Items"] == result["Items"][:1]
    assert server.call(route + "?includeSegmentTypes=Preview")["TotalRecordCount"] == 0
    assert server.call(route + "?includeSegmentTypes=Outro&includeSegmentTypes=Intro") == result
    expect_status(400, server.call, route + "?includeSegmentTypes=fixture-unknown")
    assert server.call(f"/Items/{movie_id}/PlaybackInfo")["MediaSources"][0]["HasSegments"]

    viewer = fixture.Server(int(server.origin.rsplit(":", 1)[-1]))
    owner = viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
    policy = server.call(f"/Users/{owner}")["Policy"]
    shows = next(row["Id"] for row in server.call("/UserViews")["Items"] if row["Name"] == "Shows")
    server.call(f"/Users/{owner}/Policy", {**policy, "EnableAllFolders": False, "EnabledFolders": [shows]})
    expect_status(404, viewer.call, route)
    expect_status(401, fixture.Server(int(server.origin.rsplit(":", 1)[-1])).call, route)
    episode_route = f"/MediaSegments/{episode_id}"
    assert viewer.call(episode_route)["TotalRecordCount"] == 0
    assert not viewer.call(f"/Items/{episode_id}/PlaybackInfo")["MediaSources"][0]["HasSegments"]

    def refresh(ranges, count):
        if ranges is None:
            sidecar(episode).unlink()
        else:
            sidecar(episode).write_text(json.dumps(ranges))
        queue_media_refresh(server, episode_id)
        until(f"Episode should have {count} segments",
              lambda: viewer.call(episode_route)["TotalRecordCount"] == count)

    refresh([INTRO], 1)
    refresh([INTRO, {**OUTRO, "EndTicks": 90 * TICKS}], 0)
    refresh([OUTRO], 1)
    refresh(None, 0)

    # A source changed in place by the operator must lose its old indexed ranges immediately.
    source.touch()
    assert server.call(route)["TotalRecordCount"] == 0
    queue_media_refresh(server, movie_id)
    until("Movie sidecar did not reindex", lambda: server.call(route) == result)
    server.call(f"/Users/{owner}/Policy", policy)
    print("Authorized DTO, filters, episode refresh and stale-source fallback passed", flush=True)
    return result


def web_flow(args, path, server, item):
    with web_client(args, path, server) as browser:
        web_login(browser, server)
        browser.open_movie(item, SIGNAL)
        browser.click(".btnPlayOrResume, .btnPlay")
        until("Web did not start inside the intro", lambda: 0 < (browser.time() or 0) < 8)
        browser.click(".skip-button:not(.hide):not(.skip-button-hidden)")
        until("Web skip did not seek to end of intro",
              lambda: INTRO_END <= (browser.time() or 0) < INTRO_END + 3)
        assert any(row["path"].lower() == f"/mediasegments/{item}".lower()
                   and row.get("status") == 200 for row in browser.network), browser.network
        print("Pinned Web asked and skipped the intro during direct playback", flush=True)


def desktop_flow(path, server, item):
    reset(server, item)
    with ExitStack() as stack:
        desktop = Desktop(stack, path, server.origin)

        def start():
            desktop.click("Movies", "header")
            desktop.click(SIGNAL)
            desktop.click("Play")

        start()
        until("Desktop did not start inside the intro", lambda: 0 < desktop.sample()[0] < 7_000)
        desktop.pause()
        desktop.click("Skip intro", "Playback")
        until("Desktop intro skip did not preserve pause at the end",
              lambda: desktop.sample()[1] and abs(desktop.sample()[0] - INTRO_END * 1000) < 350)
        desktop.seek(41_000, LENGTH * 1000)
        desktop.click("Skip outro", "Playback")
        until("Desktop outro skip did not preserve pause at the end",
              lambda: desktop.sample()[1] and abs(desktop.sample()[0] - OUTRO_END * 1000) < 350)
        desktop.show_controls()
        desktop.click("Back", "header")
        desktop.settings()
        desktop.choose("Intro", "Skip")
        desktop.save()
        desktop.restart()
        reset(server, item)
        start()
        until("Desktop automatic skip did not persist across restart",
              lambda: INTRO_END * 1000 <= desktop.sample()[0] < 20_000 and desktop.sample()[1] is False)
        desktop.seek(3_500, LENGTH * 1000)
        until("Desktop could not rewind to the intro",
              lambda: 2_500 < desktop.sample()[0] < 4_500 and desktop.sample()[1])
        desktop.show_controls()
        desktop.click("Play")
        until("Rewind did not play through the segment",
              lambda: 5_000 < desktop.sample()[0] < 8_000 and desktop.sample()[1] is False,
              timeout=6)
        assert not desktop.match("Skip intro", "Playback")
        print("Desktop prompted for intro/outro while paused, saved Skip and honored rewind", flush=True)
        desktop.show_controls()
        desktop.click("Back", "header")
        desktop.open("Arrival")
        until("Episode without segments did not play from the start",
              lambda: 0 < desktop.sample()[0] < 5_000 and desktop.sample()[1] is False)
        assert not desktop.match("Skip intro", "Playback")
        desktop.show_controls()
        desktop.click("Back", "header")
        desktop_account_segments(desktop, path / "profile", server, item, start)


def desktop_account_segments(desktop, profile, server, item, start):
    def saved_accounts():
        desktop.click("Account", "header")
        desktop.click("Saved servers")

    def attached(username):
        def ready():
            file = next(profile.rglob("settings.json"), None)
            snapshot = desktop.player.snapshot() or {}
            return file and active(json.loads(file.read_text()), username, server.origin) and (
                snapshot.get("screen") == "home" and snapshot.get("ready"))

        until(f"The new account did not attach: {username}", ready, timeout=35)

    saved_accounts()
    desktop.click("Add account")
    for field, value in (("Server address", server.origin), ("Username", OBSERVER),
                         ("Password", OBSERVER_PASSWORD)):
        desktop.click(field)
        desktop.player.window.xdo("key", "ctrl+a", "type", "--clearmodifiers", "--", value)
    desktop.click("Connect")
    attached(OBSERVER)
    start()
    until("The second account did not start playing inside the intro",
          lambda: (sample := desktop.sample())[1] is False and 0 < sample[0] < 7_000)
    desktop.pause()
    desktop.click("Skip intro", "Playback")
    until("The new account did not keep its default Ask behavior",
          lambda: desktop.sample()[1] and abs(desktop.sample()[0] - INTRO_END * 1000) < 350)
    desktop.show_controls()
    desktop.click("Back", "header")

    reset(server, item)
    saved_accounts()
    desktop.click(fixture.USER)
    attached(fixture.USER)
    start()
    until("The original account did not recover its saved Skip behavior",
          lambda: INTRO_END * 1000 <= desktop.sample()[0] < 20_000 and desktop.sample()[1] is False)
    print("Switching accounts kept Ask and Skip preferences independent", flush=True)


def group_flow(args, path, server, item):
    reset(server, item)
    with ExitStack() as stack:
        browser = stack.enter_context(web_client(args, path, server))
        player = Candidate(stack, ROOT / "target/debug/jellyfin-rs", path, (1280, 900), server.origin,
                           username=OBSERVER, password=OBSERVER_PASSWORD, profile=path / "profile")
        web_login(browser, server)
        browser.open_movie(item, SIGNAL)
        menu(browser)
        control(browser, "Create a new group", within="#app-sync-play-menu")
        native_click(player, "SyncPlay")
        native_click(player, f"Join {GROUP}")
        until("Desktop did not join", lambda: any(OBSERVER in row["Participants"]
              for row in server.call("/SyncPlay/List")))
        browser.click(".btnPlayOrResume, .btnPlay")
        until("Web did not begin the group intro",
              lambda: (p := position(browser)) and not p["paused"] and 0.5 < p["seconds"] < 9)
        show_transport(player)
        native_click(player, "Pause")
        until("Desktop did not pause Web during the intro",
              lambda: (p := position(browser)) and p["paused"] and p["seconds"] < INTRO_END - 2)
        native_click(player, "Skip intro", group="Playback")

        def paired():
            web = position(browser)
            native = (player.snapshot() or {}).get("playback")
            return web and native and web["paused"] and native["paused"] and (
                abs(web["seconds"] - INTRO_END) < .6
                and abs(native["position_ms"] / 1000 - INTRO_END) < .6)

        until("Desktop Skip intro did not seek both paused peers", paired, timeout=20)
        # A held playhead also rules out observing the peers in a transient buffer pause.
        time.sleep(.5)
        assert paired()
        print("Desktop Skip intro sought the paired stock Web and Desktop playheads while paused", flush=True)


def android_flow(args, path, server, item):
    import android
    from radeon_sustain import adb_server

    path.mkdir()
    android.PORT = args.emulator_port
    android.SERIAL = f"emulator-{android.PORT}"
    with adb_server(path), ExitStack() as stack:
        verify_adb_pid(android, path)
        device = stack.enter_context(android.emulator(path, verify_pid=True))
        trace = stack.enter_context(android_session(android, args.apk.resolve(), device, server, path))
        reset(server, item)
        device.open(SIGNAL, wait_for_playback=False)
        until("Android movie details did not offer Play",
              lambda: crop_text(device.image(), (45, 1271, 165, 1347)) == "play")
        device.tap(106, 1309)
        until("Android did not begin the direct movie", lambda: device.playing(SIGNAL), timeout=25)
        device.dispatch("pause")
        device.click(device.control("Skip intro"))
        until("Android intro skip did not preserve pause at the end",
              lambda: (p := device.media())[0] == "PAUSED" and abs(p[1] - INTRO_END * 1000) < 750)
        assert any(row["path"].casefold().startswith(f"/mediasegments/{item}".casefold())
                   and row["status"] == 200 for row in trace), trace
        assert any(row.get("method") == "DirectPlay" for row in trace)
        assert device.find("Skip intro") is None
        print("Android Media3 displayed Skip intro, sought and stayed paused", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--emulator-port", type=int, default=5578)
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="segments-", dir=WORK) as temporary:
        work = Path(temporary)
        media = work / "media"
        fixture.make_assets(media)
        source = next((media / "Movies").rglob("Signal*.mp4"))
        episode = next((media / "Shows").rglob("*S01E01.mp4"))
        for file in (source, episode):
            movie(file, work)
        sidecar(source).write_text(json.dumps([OUTRO, INTRO]))
        data = work / "db"
        create_accounts(args.server, data, admin=True)
        web = stage_web(work)
        with rust_server(args.server, listen_port(), data, media / "Movies", web, work,
                         shows=media / "Shows") as server:
            server.sign_in()
            item = signal_item(server)["Id"]
            episode_id = next(row["Id"] for row in server.call(
                "/Items?Recursive=true&IncludeItemTypes=Episode")["Items"] if row["IndexNumber"] == 1)
            expected = check_http(server, source, item, episode, episode_id)
            for run in ("browser", "desktop", "group"):
                (work / run).mkdir()
            web_flow(args, work / "browser", server, item)
            desktop_flow(work / "desktop", server, item)
            group_flow(args, work / "group", server, item)
            if args.apk:
                android_flow(args, work / "android", server, item)
        with rust_server(args.server, listen_port(), data, media / "Movies", None, work,
                         shows=media / "Shows") as server:
            server.sign_in()
            assert server.call(f"/MediaSegments/{item}") == expected
        print("Indexed segment identifiers and timing survived server restart", flush=True)


if __name__ == "__main__":
    main()
