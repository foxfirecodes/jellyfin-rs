# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay LibraryChanged delivery and an open stock Web Movies page."""

import argparse
from contextlib import closing, nullcontext
import json
from pathlib import Path
import shutil
import tempfile
import time
from urllib.parse import parse_qs, urlencode, urlsplit

import websocket

from episodes import detail, items
from index_cache import ScanProbe
from library_scan import queue_scan, task
from scan_outcomes import assert_status, click_run, dashboard, outcome
from scan_stop import PinnedProbe, StopTrace, check_reaped, click_stop, release_local, stage_copy, visible_status
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal, create_accounts,
    fixture, listen_port, rust_server, signal_item, until, upstream, web_login,
)

LIMITED = "shows-only"
LIMITED_PASSWORD = "shows-only-synthetic"
WINDOW = 30


class LibraryTrace(StopTrace):
    def __init__(self, *args):
        super().__init__(*args)
        self.requests = []
        self.library_events = []
        self.connected = False

    def observe(self, message):
        super().observe(message)
        kind = message.get("method")
        params = message.get("params", {})
        if kind == "Network.webSocketHandshakeResponseReceived":
            self.connected = self.connected or params["response"]["status"] == 101
        elif kind == "Network.webSocketFrameReceived":
            frame = json.loads(params["response"]["payloadData"])
            if frame.get("MessageType") == "LibraryChanged":
                self.library_events.append({"time": time.monotonic(), "frame": frame})
        elif kind == "Network.requestWillBeSent":
            request = params["request"]
            url = urlsplit(request["url"])
            if request["url"].startswith(self.origin + "/") and not url.path.startswith("/web/"):
                fields = {"parentid", "recursive", "includeitemtypes", "sortby", "startindex", "limit"}
                self.requests.append({"time": time.monotonic(), "method": request["method"], "path": url.path,
                                      "browse": {key: value for key, value in parse_qs(url.query).items()
                                                 if key.lower() in fields}})


def open_socket(server):
    token = server.auth.rsplit('Token="', 1)[-1][:-1]
    query = urlencode({"api_key": token, "deviceId": "visual-qa-seed"})
    return websocket.create_connection(server.origin.replace("http://", "ws://") + "/socket?" + query,
                                       timeout=3, suppress_origin=True, header={"Authorization": server.auth})


def rejected_socket(origin, token):
    query = urlencode({"api_key": token, "deviceId": "visual-qa-seed"})
    try:
        with closing(websocket.create_connection(origin.replace("http://", "ws://") + "/socket?" + query,
                                                 timeout=3, suppress_origin=True)) as socket:
            # Some servers accept the upgrade and immediately close it.
            assert not socket.recv()
            return "closed"
    except websocket.WebSocketBadStatusException as error:
        assert error.status_code in (400, 401, 403)
        return error.status_code


def receive_pending(socket):
    if socket is None:
        return []
    frames = []
    socket.settimeout(.03)
    while True:
        try:
            raw = socket.recv()
        except websocket.WebSocketTimeoutException:
            return frames
        assert raw, "The restricted account's socket closed"
        frame = json.loads(raw)
        if frame.get("MessageType") == "LibraryChanged":
            frames.append(frame)
        elif frame.get("MessageType") == "ForceKeepAlive":
            socket.send(json.dumps({"MessageType": "KeepAlive"}))


def collect(viewer, admin, seconds, *, restricted=None):
    until_time = time.monotonic() + seconds
    frames = []
    def pump():
        viewer.js("true")
        admin.js("true")
        frames.extend(receive_pending(restricted))
        return time.monotonic() >= until_time
    until("The observation window did not finish", pump, seconds + 5)
    return frames


def wait_for_event(viewer, admin, started, restricted=None):
    restricted_events = []
    def observe():
        viewer.js("true")
        admin.js("true")
        restricted_events.extend(receive_pending(restricted))
        return any(row["time"] >= started for row in viewer.library_events)
    until("No LibraryChanged frame reached the open Movies page", observe, WINDOW + 15)
    return restricted_events


def cards(browser):
    return browser.js("""[...document.querySelectorAll('#moviesPage .itemsContainer a')]
        .filter(e => e.checkVisibility() && e.href.includes('details') && e.textContent.trim())
        .map(e => e.textContent.trim()).sort()""")


def root_ids(server):
    return {folder["Name"]: folder["Id"] for folder in items(server, "/UserViews")}


def movie_ids(server):
    return {movie["Name"]: movie["Id"] for movie in items(server, "/Items?Recursive=true&IncludeItemTypes=Movie")}


def movie_at(server, path):
    for movie in items(server, "/Items?Recursive=true&IncludeItemTypes=Movie&Fields=Path"):
        source = movie.get("Path")
        matches = Path(source).name == path.name if source else movie["Name"] == path.stem
        if matches:
            return movie
    return None


def sign_in_client(admin, name, password):
    server = fixture.Server(urlsplit(admin.origin).port)
    user_id = server.sign_in(name, password)
    return server, user_id


def restricted_viewer(admin, reference):
    if not reference:
        return None
    folders = root_ids(admin)
    account = admin.call("/Users/New", {"Name": LIMITED, "Password": LIMITED_PASSWORD})
    policy = account["Policy"]
    policy.update({"EnableAllFolders": False, "EnabledFolders": [folders["Shows"]]})
    admin.call(f"/Users/{account['Id']}/Policy", policy)
    viewer, _ = sign_in_client(admin, LIMITED, LIMITED_PASSWORD)
    assert root_ids(viewer) == {"Shows": folders["Shows"]}
    assert not movie_ids(viewer)
    return viewer


def capture_phase(viewer, admin, started, old_cards, received, restricted, scan):
    current_cards = cards(viewer)
    admin.js("true")
    relative = lambda rows: [row | {"time": round(row["time"] - started, 3)}
                             for row in rows if row["time"] >= started]
    return {"viewer": relative(viewer.library_events), "admin": relative(admin.library_events),
            "restricted": restricted, "viewer_requests": relative(viewer.requests),
            "cards_before": old_cards, "cards_open": current_cards, "scan": scan,
            "catalogue_observed": received}


def stop_and_replace(web, op, admin, viewer, movies, probe, *, reference):
    started = time.monotonic()
    previous = task(admin)["LastExecutionResult"]
    old_cards = cards(web)
    old_ids = set(movie_ids(viewer).values())
    gate = movies / "Zulu Gate.mp4"
    ready = movies / "Charlie Ready.mp4"
    def stage(target):
        staged = target.with_suffix(".stage")
        shutil.copyfile(movies / "Alpha Arrival.mp4", staged)
        staged.replace(target)
    stage(ready)
    # Pinned can reach the held probe before the other movie's metadata. Give the
    # notification queue a known published addition before stopping that pass.
    if reference:
        click_run(op)
        completed = until("Pinned did not finish publishing Charlie Ready", lambda: outcome(admin, previous))
        assert_status(completed, "Completed")
        previous = completed
    stage(gate)
    if reference:
        probe.arm(gate.name)
        held, release = probe.held, probe.release
    else:
        probe.hold.write_text(gate.name)
        held, release = probe.stopped_worker, lambda pid: release_local(probe, pid)
    click_run(op)
    pid = until("The stop scan did not reach the held probe", held)
    try:
        def indexed():
            item = movie_at(viewer, ready)
            return item if item and detail(viewer, item["Id"]).get("RunTimeTicks") else None
        early = until("Earlier movie did not publish", indexed)
        held_entry = movie_at(viewer, gate)
        click_stop(op)
        stopping = task(admin)
        if reference:
            if stopping["State"] == "Idle":
                assert_status(stopping["LastExecutionResult"], "Cancelled")
            else:
                assert stopping["State"] == "Cancelling", stopping
        else:
            cancelled = until("Rust stop did not finish", lambda: outcome(admin, previous))
            assert_status(cancelled, "Cancelled")
            check_reaped(pid)
        gate.unlink()
        queue_scan(admin)
    finally:
        release(pid)
    def finished():
        result = outcome(admin, previous)
        return result if result and result["Status"] == "Completed" else None
    completed = until("The replacement did not finish", finished, 35)
    catalogue = movie_ids(viewer)
    assert set(catalogue.values()) == old_ids | {early["Id"]}
    wait_for_event(web, op, started)
    until("The open Movies page did not read the stopped scan's published addition",
          lambda: cards(web) == sorted(catalogue), 25)
    phase = capture_phase(web, op, started, old_cards, catalogue, [], completed)
    phase["held_entry_before_stop"] = held_entry and held_entry["Id"]
    phase["state_after_stop"] = stopping["State"]
    phase["published_item"] = {key: early.get(key) for key in ("Id", "Name", "Path", "RunTimeTicks")}
    phase["addition_published_by"] = "preceding scan" if reference else "stopped scan"
    return phase


def exercise(args, parent, evidence, media, admin, probe, *, reference):
    parent.mkdir()
    evidence.mkdir()
    for label in ("viewer", "admin", "fresh"):
        (evidence / label).mkdir()
    limited = restricted_viewer(admin, reference)
    viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
    revoked = None if reference else sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)[0]
    folders = root_ids(viewer)
    results = {"folders": folders, "before": movie_ids(viewer),
               "anonymous_socket": rejected_socket(admin.origin, ""),
               "invalid_socket": rejected_socket(admin.origin, "unsupported-token")}
    movies = media / "Movies"
    with (closing(open_socket(limited)) if limited else nullcontext()) as restricted, (
            closing(open_socket(revoked)) if revoked else nullcontext()) as former, chromium(
            args.browser, parent / "viewer", evidence / "viewer", viewer.origin,
            browser_type=LibraryTrace) as web, chromium(
            args.browser, parent / "admin", evidence / "admin", admin.origin, browser_type=LibraryTrace) as op:
        web_login(web, viewer, OBSERVER, OBSERVER_PASSWORD)
        web.click("a", text="Movies")
        before = until("The Movies page did not show the initial cards", lambda: cards(web) or None)
        assert before == [SIGNAL]
        dashboard(op, admin)
        until("The authenticated Web sockets did not connect",
              lambda: web.js("true") and op.js("true") and web.connected and op.connected)
        web.snap(evidence / "movies-before.png")
        if reference:
            results["startup"] = collect(web, op, WINDOW + 1, restricted=restricted)
        previous = task(admin).get("LastExecutionResult")
        started = time.monotonic()
        click_run(op)
        unchanged = until("The no-change scan did not finish", lambda: outcome(admin, previous))
        assert_status(unchanged, "Completed")
        restricted_events = collect(web, op, WINDOW + 2, restricted=restricted)
        results["no_change"] = capture_phase(web, op, started, before, movie_ids(viewer), restricted_events, unchanged)
        print("No-change observation captured", flush=True)
        if former:
            revoked.call("/Sessions/Logout", method="POST")

        stage_copy(movies, "Alpha Arrival.mp4")
        stage_copy(movies, "Beta Arrival.mp4")
        shutil.rmtree(next(movies.rglob("Signal*.mp4")).parent)
        started = time.monotonic()
        click_run(op)
        changed = until("The mixed scan did not finish", lambda: outcome(admin, unchanged))
        assert_status(changed, "Completed")
        published = time.monotonic() - started
        updated = movie_ids(viewer)
        assert set(updated) == {"Alpha Arrival", "Beta Arrival"}, updated
        results["parents"] = {title: detail(viewer, item_id).get("ParentId") for title, item_id in updated.items()}
        restricted_events = wait_for_event(web, op, started, restricted)
        cards_at_delivery = cards(web)
        web.snap(evidence / "movies-at-event.png")
        until("Stock Web did not refresh the open Movies page", lambda: cards(web) == sorted(updated), 25)
        restricted_events.extend(receive_pending(restricted))
        mixed = capture_phase(web, op, started, before, updated, restricted_events, changed)
        mixed["idle_after"] = round(published, 3)
        mixed["cards_at_delivery"] = cards_at_delivery
        results["mixed"] = mixed
        if former:
            former.settimeout(2)
            try:
                assert not former.recv(), "The logged-out socket received an update"
            except websocket.WebSocketConnectionClosedException:
                pass
            results["revoked_socket"] = "closed without a LibraryChanged frame"
        web.snap(evidence / "movies-after-refetch.png")
        (evidence / "result.json").write_text(json.dumps(results, indent=2) + "\n")

        with chromium(args.browser, parent / "fresh", evidence / "fresh", viewer.origin,
                      browser_type=LibraryTrace) as fresh:
            web_login(fresh, viewer, OBSERVER, OBSERVER_PASSWORD)
            fresh.click("a", text="Movies")
            mixed["fresh_cards"] = until("A fresh Movies browse did not show the new titles", lambda:
                                         current if (current := cards(fresh)) == sorted(updated) else None)
            mixed["fresh_requests"] = [row["browse"] for row in fresh.requests if row["path"] == "/Items"]
            fresh.snap(evidence / "movies-fresh.png")
        visible_status(op, "Last ran")
        op.snap(evidence / "admin-completed.png")
        (evidence / "result.json").write_text(json.dumps(results, indent=2) + "\n")
        results["stop_and_replace"] = stop_and_replace(web, op, admin, viewer, movies, probe, reference=reference)
        web.snap(evidence / "movies-after-stop.png")
        assert not web.subscriptions and not web.events, "Viewer received scheduled task data"
    (evidence / "result.json").write_text(json.dumps(results, indent=2) + "\n")
    validate(results, reference=reference)
    return results


def validate(results, *, reference):
    fields = {"FoldersAddedTo", "FoldersRemovedFrom", "ItemsAdded", "ItemsRemoved", "ItemsUpdated",
              "CollectionFolders", "IsEmpty"}
    assert results["anonymous_socket"] in (401, 403)
    assert results["invalid_socket"] in (401, 403)
    assert not results["no_change"]["viewer"] and not results["no_change"]["admin"]
    mixed = results["mixed"]
    viewer, = mixed["viewer"]
    admin, = mixed["admin"]
    assert viewer["frame"]["Data"] == admin["frame"]["Data"]
    for frame in mixed["restricted"]:
        data = frame["Data"]
        assert reference and data["ItemsRemoved"] == [results["before"][SIGNAL]]
        assert not any(data[key] for key in ("ItemsAdded", "ItemsUpdated", "FoldersAddedTo", "FoldersRemovedFrom"))
        assert results["folders"]["Movies"] not in data["CollectionFolders"]
    assert mixed["idle_after"] < viewer["time"]
    assert len(viewer["frame"]["MessageId"]) == 32
    assert mixed["cards_before"] == mixed["cards_at_delivery"] == [SIGNAL]
    assert mixed["cards_open"] == sorted(mixed["catalogue_observed"])
    requests = [row for row in mixed["viewer_requests"] if row["path"].lower() == "/items"
                and row["browse"].get("parentId") == [results["folders"]["Movies"]]]
    assert requests and requests[0]["time"] > viewer["time"], requests
    assert any(query.get("parentId") == [results["folders"]["Movies"]] for query in mixed["fresh_requests"])
    data = viewer["frame"]["Data"]
    assert data.keys() == fields and not data["IsEmpty"]
    assert set(results["folders"].values()) <= set(data["CollectionFolders"])
    assert set(data["ItemsAdded"]) == set(mixed["catalogue_observed"].values()), data
    assert data["ItemsRemoved"] == [results["before"][SIGNAL]]
    assert not data["ItemsUpdated"]
    assert set(data["FoldersAddedTo"]) == set(results["parents"].values()), data
    assert data["FoldersRemovedFrom"] == data["FoldersAddedTo"]
    stopped = results["stop_and_replace"]
    during_stop = stopped["held_entry_before_stop"]
    got, = stopped["viewer"]
    stopped_ids = got["frame"]["Data"]["ItemsAdded"]
    assert stopped_ids.count(stopped["published_item"]["Id"]) == 1
    if not reference:
        assert during_stop is None
        assert len(stopped_ids) == 1 and not got["frame"]["Data"]["ItemsRemoved"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", required=True)
    side = parser.add_mutually_exclusive_group()
    side.add_argument("--upstream-only", action="store_true")
    side.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="library-changed-results-", dir=WORK))
    print(evidence, flush=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="library-changed-", dir=WORK) as scratch:
        work = Path(scratch)
        media = work / "media"
        container = "jellyfin-rs-server-qa-" + work.name.rsplit("-", 1)[-1]
        with upstream(work, media, container=container) as (admin, web):
            viewer = admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
            assert viewer["Name"] == OBSERVER
            for entry in admin.call("/ScheduledTasks"):
                if entry.get("Triggers"):
                    admin.call(f"/ScheduledTasks/{entry['Id']}/Triggers", [])
            until("Pinned tasks did not settle", lambda:
                  all(entry["State"] == "Idle" for entry in admin.call("/ScheduledTasks")), 30)
            config = admin.call("/System/Configuration")
            print(f"Pinned LibraryUpdateDuration = {config['LibraryUpdateDuration']} seconds", flush=True)
            assert config["LibraryUpdateDuration"] == WINDOW
            if not args.upstream_only:
                shutil.copytree(media, work / "rust-media")
            if not args.rust_only:
                probe = PinnedProbe(container, work)
                exercise(args, work / "pinned", evidence / "upstream", media, admin, probe, reference=True)
                print("Pinned stock Web observation captured", flush=True)
            if not args.upstream_only:
                binary, data = ROOT / "target/debug/jellyfin-server", work / "db"
                port = listen_port()
                create_accounts(binary, data, admin=True)
                rust_media = work / "rust-media"
                logs = evidence / "server"
                logs.mkdir()
                probe = ScanProbe(work, probe_flag="-show_streams")
                with rust_server(binary, port, data, rust_media / "Movies", web, logs,
                                 shows=rust_media / "Shows", env=probe.env) as rust:
                    rust.sign_in()
                    exercise(args, work / "candidate", evidence / "rust", rust_media, rust, probe, reference=False)
                    print("Rust stock Web observation captured", flush=True)


if __name__ == "__main__":
    main()
