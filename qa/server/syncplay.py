# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Exercise an actual two-account stock Web watch party on each server."""

import argparse
from contextlib import ExitStack, closing
import json
from pathlib import Path
import tempfile
import time
from urllib.parse import urlsplit

from episodes import tree
from growing_ts import stage_web
from library_changed import open_socket, sign_in_client
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, Browser, chromium, cleanup_on_signal,
    create_accounts, expect_status, fixture, listen_port, rust_server, signal_item, until, upstream, web_login,
)
from user_data import prepare

GROUP = f"{fixture.USER}'s group"


class SyncTrace(Browser):
    def __init__(self, *args):
        super().__init__(*args)
        self.sync = []

    def observe(self, message):
        super().observe(message)
        event = message.get("method")
        params = message.get("params", {})
        if event == "Network.webSocketFrameReceived":
            payload = json.loads(params["response"]["payloadData"])
            if payload.get("MessageType") in {"SyncPlayCommand", "SyncPlayGroupUpdate"}:
                self.sync.append(payload)
        elif event == "Network.requestWillBeSent":
            request = params["request"]
            path = urlsplit(request["url"]).path
            if path.startswith("/SyncPlay/"):
                self.sync.append({"request": path, "data": json.loads(request.get("postData") or "null")})


def mouse(browser):
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=420, y=690)
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=500, y=790)


def menu(browser):
    mouse(browser)
    browser.select("""[...document.querySelectorAll('button')].find(b => b.checkVisibility()
        && ((b.title || '').startsWith('SyncPlay') || b.getAttribute('aria-label') === 'SyncPlay'
            || b.classList.contains('headerSyncButton')))""")


def control(browser, label, *, within=""):
    browser.select(
        f"[...document.querySelectorAll({json.dumps(within + ' :is(button,[role=menuitem])')})].find(b => b.checkVisibility() && "
        f"[b.innerText.trim(), b.textContent.trim(), b.title, b.getAttribute('aria-label')].includes({json.dumps(label)}))")


def inspect(browser):
    return browser.js("""[...document.querySelectorAll('button,input,a,[role=menuitem]')].filter(e=>e.checkVisibility())
        .map(e=>[e.tagName, e.title, e.getAttribute('aria-label'), e.id, e.className, e.innerText.trim().slice(0,90)])""")


def position(browser):
    return browser.js("""(() => {
        const v = [...document.querySelectorAll('video')].find(v => v.readyState >= 2 && v.checkVisibility());
        return v && {seconds: v.currentTime, paused: v.paused, width: v.videoWidth,
                     frames: v.getVideoPlaybackQuality().totalVideoFrames};
    })()""")


def replay(executable, work, evidence, admin, *, pinned):
    evidence.mkdir(parents=True, exist_ok=True)
    admin.sign_in()
    if pinned:
        guest = admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
        guest["Policy"]["SyncPlayAccess"] = "CreateAndJoinGroups"
        admin.call(f"/Users/{guest['Id']}/Policy", guest["Policy"])
    viewer, viewer_id = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
    movie = signal_item(admin)["Id"]
    shows = tree(admin)
    next_item = shows["Departure"]

    def group():
        return next((g for g in admin.call("/SyncPlay/List") if g["GroupName"] == GROUP), None)

    results = []
    with ExitStack() as stack:
        players = []
        for index, account in enumerate((admin, viewer)):
            path = evidence / f"web-{index + 1}"
            path.mkdir(exist_ok=True)
            browser = stack.enter_context(chromium(executable, work, path, account.origin, browser_type=SyncTrace))
            players.append(browser)
            web_login(browser, account, *((fixture.USER, fixture.PASSWORD) if index == 0 else
                                          (OBSERVER, OBSERVER_PASSWORD)))
            browser.open_movie(movie, SIGNAL)
        first, second = players

        def checkpoint(label, paused, low, high):
            def read():
                values = [position(client) for client in players]
                if all(v and v["paused"] == paused and low <= v["seconds"] <= high
                       and v["width"] > 0 and v["frames"] > 0 for v in values):
                    if abs(values[0]["seconds"] - values[1]["seconds"]) < .8:
                        return values
            values = until(label, read, timeout=23)
            results.append({"checkpoint": label, "players": values})
            print(label, [round(v["seconds"], 3) for v in values], flush=True)
            return values

        try:
            menu(first)
            control(first, "Create a new group", within="#app-sync-play-menu")
            until("First browser did not create the group", group)
            menu(second)
            second.select(f"""[...document.querySelectorAll('#app-sync-play-menu li')].find(
                e => e.innerText.includes({json.dumps(GROUP)}))?.querySelector('button') ?? [...document.querySelectorAll('#app-sync-play-menu [role=menuitem]')].find(e=>e.innerText.includes({json.dumps(GROUP)}))""")
            until("Second browser did not join", lambda: len((group() or {}).get("Participants", [])) == 2)

            first.click(".btnPlayOrResume, .btnPlay")
            checkpoint("First browser started both players", False, 1, 12)
            mouse(second)
            second.click(".btnPause")
            paused = checkpoint("Second browser paused both players", True, 1, 20)
            time.sleep(.5)
            assert all(abs(position(client)["seconds"] - row["seconds"]) < .15
                       for client, row in zip(players, paused))
            mouse(first)
            first.click(".osdPositionSlider", fraction=.34)
            checkpoint("First browser sought while paused", True, 110, 135)
            mouse(second)
            second.click(".btnPause")
            checkpoint("Second browser resumed both players", False, 110, 145)
            mouse(second)
            second.click(".osdPositionSlider", fraction=.65)
            checkpoint("Second browser sought while playing", False, 215, 260)

            # Leave from the visible menu and start a second item from the remaining side.
            menu(first)
            control(first, "Leave group")
            until("First browser did not leave", lambda: len((group() or {}).get("Participants", [])) == 1)
            menu(first)
            first.select(f"""[...document.querySelectorAll('#app-sync-play-menu li')].find(
                e => e.innerText.includes({json.dumps(GROUP)}))?.querySelector('button') ?? [...document.querySelectorAll('#app-sync-play-menu [role=menuitem]')].find(e=>e.innerText.includes({json.dumps(GROUP)}))""")
            checkpoint("First browser caught up on rejoin", False, 215, 280)
            menu(second)
            control(second, "Stop local playback")
            until("Stop local playback did not clear the second player", lambda: position(second) is None)
            second.invoke("Page.navigate", url=admin.origin + f"/web/#/details?id={next_item}")
            second.click(".btnPlayOrResume, .btnPlay")
            checkpoint("Second browser started a new item on both players", False, 1, 15)
            for client in players:
                menu(client)
                control(client, "Leave group")
            until("Last leave did not remove the group", lambda: group() is None)
        finally:
            for index, client in enumerate(players):
                (evidence / f"wire-{index + 1}.json").write_text(json.dumps(client.sync, indent=2) + "\n")
                (evidence / f"controls-{index + 1}.json").write_text(json.dumps(inspect(client), indent=2) + "\n")
            (evidence / "positions.json").write_text(json.dumps(results, indent=2) + "\n")
    if not pinned:
        result = access_and_reconnect(admin, viewer, viewer_id, movie, next_item, shows["library"])
        (evidence / "focused.json").write_text(json.dumps(result, indent=2) + "\n")


def access_and_reconnect(admin, viewer, viewer_id, movie, next_item, shows):
    policy = f"/Users/{viewer_id}/Policy"
    admin.call(policy, {"SyncPlayAccess": "None"})
    assert viewer.call("/Users/Me")["Policy"]["SyncPlayAccess"] == "None"
    expect_status(403, viewer.call, "/SyncPlay/List")
    expect_status(403, viewer.call, "/SyncPlay/New", {"GroupName": "Forbidden"})
    admin.call(policy, {"SyncPlayAccess": "JoinGroups", "EnableAllFolders": False, "EnabledFolders": [shows]})
    with closing(open_socket(admin)) as host, closing(open_socket(viewer)) as guest:
        expect_status(403, viewer.call, "/SyncPlay/New", {"GroupName": "Join only"})
        group = admin.call("/SyncPlay/New", {"GroupName": "ACL check"})["GroupId"]
        wait_frame(host, "GroupJoined")
        viewer.call("/SyncPlay/Join", {"GroupId": group})
        wait_frame(guest, "GroupJoined")
        before = admin.call(f"/Items/{movie}")["UserData"]
        admin.call("/SyncPlay/SetNewQueue", {"PlayingQueue": [movie], "PlayingItemPosition": 0, "StartPositionTicks": 0})
        wait_frame(host, "LibraryAccessDenied")
        assert admin.call(f"/SyncPlay/{group}")["State"] == "Idle"
        admin.call("/SyncPlay/SetNewQueue", {"PlayingQueue": [next_item], "PlayingItemPosition": 0})
        wait_frame(host, "PlayQueue")
        before_queue = wait_frame(guest, "PlayQueue")["Data"]["Playlist"]
        forbidden = {"ItemIds": [movie], "Mode": "Queue"}
        expect_status(404, viewer.call, "/SyncPlay/Queue", forbidden)
        admin.call("/SyncPlay/Queue", forbidden)
        wait_frame(host, "LibraryAccessDenied")
        viewer.call("/SyncPlay/Queue", {"ItemIds": [next_item], "Mode": "QueueNext"})
        permitted = wait_frame(guest, "PlayQueue")["Data"]
        assert permitted["Reason"] == "QueueNext" and permitted["Playlist"][:1] == before_queue
        assert [entry["ItemId"] for entry in permitted["Playlist"]] == [next_item, next_item]
        assert wait_frame(host, "PlayQueue")["Data"] == permitted
        viewer.call("/SyncPlay/Leave", method="POST")
        wait_frame(guest, "GroupLeft")
        expect_status(403, viewer.call, "/SyncPlay/RemoveFromPlaylist",
                      {"PlaylistItemIds": [before_queue[0]["PlaylistItemId"]]})
        admin.call("/SyncPlay/SetNewQueue", {"PlayingQueue": [movie], "PlayingItemPosition": 0, "StartPositionTicks": 0})
        entry = wait_frame(host, "PlayQueue")["Data"]["Playlist"][0]
        assert entry["ItemId"] == movie
        viewer.call("/SyncPlay/Join", {"GroupId": group})
        wait_frame(guest, "LibraryAccessDenied")
        assert viewer.call("/SyncPlay/List") == []
        expect_status(403, viewer.call, "/SyncPlay/Pause", method="POST")
        ready = {"PlaylistItemId": entry["PlaylistItemId"], "PositionTicks": 0, "IsPlaying": False,
                 "When": admin.call("/GetUtcTime")["ResponseTransmissionTime"]}
        admin.call("/SyncPlay/Ready", ready)
        wait_frame(host, "Unpause", command=True)
        admin.call("/SyncPlay/Buffering", ready)
        assert admin.call(f"/SyncPlay/{group}")["State"] == "Waiting"
        admin.call("/SyncPlay/Ready", ready)
        wait_frame(host, "Unpause", command=True)
        admin.call("/SyncPlay/Stop", method="POST")
        wait_frame(host, "Stop", command=True)
        assert admin.call(f"/Items/{movie}")["UserData"] == before
        admin.call("/SyncPlay/SetNewQueue", {"PlayingQueue": [next_item, movie], "PlayingItemPosition": 0})
        latest = wait_frame(host, "PlayQueue")["Data"]
        assert latest["Playlist"][0]["ItemId"] == next_item
        for route in ("Ready", "Buffering", "NextItem"):
            admin.call(f"/SyncPlay/{route}", ready)
        assert admin.call(f"/SyncPlay/{group}")["State"] == "Waiting"
        admin.call("/SyncPlay/Ready", {**ready, "PlaylistItemId": latest["Playlist"][0]["PlaylistItemId"]})
        wait_frame(host, "Unpause", command=True)
        admin.call("/SyncPlay/Buffering", ready)
        assert admin.call(f"/SyncPlay/{group}")["State"] == "Playing"
        admin.call("/SyncPlay/Stop", method="POST")
        wait_frame(host, "Stop", command=True)
    # Re-open with the same session token before its membership expires.
    with closing(open_socket(admin)) as host:
        data = wait_frame(host, "GroupJoined")
        assert data["GroupId"] == group and data["Data"]["State"] == "Idle"
    until("Disconnected sole group member did not expire", lambda: admin.call("/SyncPlay/List") == [], timeout=15)
    admin.call(policy, {"SyncPlayAccess": "CreateAndJoinGroups", "EnableAllFolders": True})
    return {"policy": "None and JoinGroups enforced", "queue": "replace and append follow all participants' library restrictions",
            "buffering": "Waiting, then Ready and Unpause", "stop": "SyncPlayCommand Stop",
            "obsolete_item": "old Ready, Buffering and NextItem leave the current queue intact", "reconnect": "same-token rejoin before grace expiry",
            "cleanup": "disconnected sole member expired"}

def wait_frame(socket, expected, *, command=False):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        frame = json.loads(socket.recv())
        data = frame.get("Data") or {}
        if frame.get("MessageType") == ("SyncPlayCommand" if command else "SyncPlayGroupUpdate"):
            if data.get("Command" if command else "Type") == expected:
                return data
    raise AssertionError(f"WebSocket did not receive {expected}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--evidence", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--reference-only", action="store_true")
    mode.add_argument("--rust-only", action="store_true")
    mode.add_argument("--permissions-only", action="store_true", help="Run only Rust's HTTP and WebSocket permission controls")
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="syncplay-") as scratch:
        work = Path(scratch)
        media = work / "media"
        prepare(media)
        if not (args.rust_only or args.permissions_only):
            with upstream(work, media) as (admin, web):
                replay(args.chromium, work, evidence / "pinned", admin, pinned=True)
        if not args.reference_only:
            if args.rust_only:
                web = stage_web(work)
            elif args.permissions_only:
                web = None
            data = work / "db"
            create_accounts(args.binary, data, admin=True)
            output = evidence / "rust"
            output.mkdir(parents=True, exist_ok=True)
            with rust_server(args.binary, listen_port(), data, media / "Movies", web, output,
                             shows=media / "Shows") as admin:
                if args.permissions_only:
                    admin.sign_in()
                    viewer, viewer_id = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
                    shows = tree(admin)
                    result = access_and_reconnect(admin, viewer, viewer_id, signal_item(admin)["Id"],
                                                  shows["Departure"], shows["library"])
                    (output / "focused.json").write_text(json.dumps(result, indent=2) + "\n")
                else:
                    replay(args.chromium, work, output, admin, pinned=False)


if __name__ == "__main__":
    main()
