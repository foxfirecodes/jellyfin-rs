# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay stock Web user-data actions and check the saved queues after restart."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import parse_qs, urlsplit
import uuid

from episodes import detail, items, make_assets, report_stop, tree
from growing_ts import stage_web
from library_changed import sign_in_client
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, Browser, chromium, cleanup_on_signal,
    create_accounts, expect_status, fixture, listen_port, rust_server, signal_item, until, upstream, web_login,
)

ROUTES = {"favorite": "UserFavoriteItems", "played": "UserPlayedItems"}
WATCH_FIELDS = ("IsFavorite", "Played", "PlaybackPositionTicks", "PlayCount", "LastPlayedDate", "UnplayedItemCount")


class UserDataTrace(Browser):
    def __init__(self, *args):
        super().__init__(*args)
        self.actions = {}
        self.updates = []

    def observe(self, message):
        super().observe(message)
        event = message.get("method")
        params = message.get("params", {})
        request_id = params.get("requestId")
        if event == "Network.requestWillBeSent":
            request = params["request"]
            url = urlsplit(request["url"])
            if request["url"].startswith(self.origin + "/") and any(part.lower() in {"userfavoriteitems", "userplayeditems", "favoriteitems", "playeditems"}
                                                               for part in url.path.split("/")):
                self.actions[request_id] = {"path": url.path, "method": request["method"],
                                            "query_keys": sorted(parse_qs(url.query))}
        elif event == "Network.responseReceived" and request_id in self.actions:
            self.actions[request_id]["status"] = params["response"]["status"]
        elif event == "Network.loadingFinished" and request_id in self.actions:
            self.actions[request_id]["finished"] = True
        elif event == "Network.webSocketFrameReceived":
            payload = json.loads(params["response"]["payloadData"])
            if payload.get("MessageType") == "UserDataChanged":
                self.updates.append(payload.get("Data"))


def prepare(media):
    make_assets(media)
    signal = next((media / "Movies").rglob("Signal*.mp4"))
    extended = signal.with_suffix(".long.mp4")
    fixture.render("-stream_loop", "-1", "-i", str(signal), "-t", "360", "-c", "copy", str(extended))
    extended.replace(signal)


def watch(data):
    return {key: data.get(key) for key in WATCH_FIELDS}


def flags(server, item):
    return watch(detail(server, item)["UserData"])


def queues(server, series):
    return {
        "resume": {item["Name"]: item["UserData"]["PlaybackPositionTicks"]
                   for item in items(server, "/UserItems/Resume?MediaTypes=Video")},
        "next_up": [item["Name"] for item in items(server, f"/Shows/NextUp?SeriesId={series}")],
        "home_next_up": [item["Name"] for item in items(server, "/Shows/NextUp?EnableResumable=false")],
    }


def mutate(server, kind, item, enabled, **query):
    from urllib.parse import urlencode
    route = f"/{ROUTES[kind]}/{item}"
    if query:
        route += "?" + urlencode(query)
    return watch(server.call(route, method="POST" if enabled else "DELETE"))


def toggle(browser, item, kind, enabled):
    button = "ratingbutton" if kind == "favorite" else "playstatebutton"
    selector = f'button[is="emby-{button}"][data-id="{item}"]'
    attribute = "data-isfavorite" if kind == "favorite" else "data-played"
    before = set(browser.actions)
    browser.click(selector)
    request_id = until(f"Stock Web did not finish the {kind} action", lambda: browser.js("true") and next(
        (key for key, row in browser.actions.items() if key not in before and row.get("finished")), None))
    action = browser.actions[request_id]
    assert action["status"] == 200 and action["method"] == ("POST" if enabled else "DELETE"), action
    assert action["path"].rsplit("/", 1)[-1].lower() == item.lower(), action
    body = browser.invoke("Network.getResponseBody", requestId=request_id)["body"]
    action["response"] = result = watch(json.loads(body))
    field = "IsFavorite" if kind == "favorite" else "Played"
    assert result[field] is enabled, action
    until(f"Stock Web did not update the {kind} button", lambda: browser.js(
        f"[...document.querySelectorAll({json.dumps(selector)})].some(b => b.checkVisibility() && "
        f"b.getAttribute('{attribute}') === '{str(enabled).lower()}')"))
    return result


def passive_flow(executable, work, evidence, admin, viewer, user, ids):
    movie = ids[SIGNAL]
    outputs = [evidence / name for name in ("active", "passive", "other")]
    for output in outputs:
        output.mkdir()
    changes = []
    with ExitStack() as stack:
        active, passive, other = [stack.enter_context(chromium(
            executable, work, output, viewer.origin, browser_type=UserDataTrace)) for output in outputs]
        for browser in (active, passive, other):
            if browser is other:
                web_login(other, admin)
            else:
                web_login(browser, viewer, OBSERVER, OBSERVER_PASSWORD)
            browser.open_movie(movie, SIGNAL)
        unrelated = flags(admin, movie)
        for kind, field, enabled in (
            ("favorite", "IsFavorite", True), ("favorite", "IsFavorite", False),
            ("played", "Played", True), ("played", "Played", False),
        ):
            button = "ratingbutton" if kind == "favorite" else "playstatebutton"
            attribute = "data-isfavorite" if kind == "favorite" else "data-played"
            selector = f'button[is="emby-{button}"][data-id="{movie}"]'
            before = len(passive.updates)
            toggle(active, movie, kind, enabled)

            def seen():
                passive.js("true")
                other.js("true")
                return next((row for event in passive.updates[before:] if event["UserId"] == user
                             for row in event["UserDataList"]
                             if row["ItemId"] == movie and row[field] is enabled), None)

            seen_row = until("Passive Web did not receive the saved user data", seen, timeout=25)
            until("Passive Web did not update the open detail control", lambda: passive.js(
                f"[...document.querySelectorAll({json.dumps(selector)})].some(b => b.checkVisibility() && "
                f"b.getAttribute('{attribute}') === '{str(enabled).lower()}')"))
            assert not other.updates
            assert flags(admin, movie) == unrelated
            changes.append({"field": field, "value": enabled, "row": watch(seen_row), "visible": True})
        passive.snap(outputs[1] / "details.png")
        assert all(event["UserId"] == user for event in passive.updates)
    return changes


def web_flow(executable, work, evidence, viewer, ids):
    movie, episode, series = (ids[key] for key in (SIGNAL, "Departure", "series"))
    result = {"before": queues(viewer, series)}
    assert set(result["before"]["resume"]) == {SIGNAL, "Departure"}, result
    with chromium(executable, work, evidence, viewer.origin, browser_type=UserDataTrace) as browser:
        web_login(browser, viewer, OBSERVER, OBSERVER_PASSWORD)
        browser.open_movie(movie, SIGNAL)
        until("Movie details did not load", lambda: browser.js(
            "[...document.querySelectorAll('.btnPlayOrResume, .btnPlay[data-action=resume]')].some(e=>e.checkVisibility())"))
        controls = browser.js("[...document.querySelectorAll('button')].filter(e=>e.checkVisibility()).map(e=>e.outerHTML.slice(0,600))")
        (evidence / "controls.json").write_text(json.dumps(controls, indent=2))
        assert toggle(browser, movie, "favorite", True)["PlaybackPositionTicks"] == result["before"]["resume"][SIGNAL]
        browser.invoke("Page.navigate", url=viewer.origin + "/web/#/home?tab=1")
        browser.click(f"a[href*='{movie}']", text=SIGNAL)
        toggle(browser, movie, "favorite", False)
        assert queues(viewer, series) == result["before"]
        watched = toggle(browser, movie, "played", True)
        assert watched["PlaybackPositionTicks"] == 0 and SIGNAL not in queues(viewer, series)["resume"]
        assert toggle(browser, movie, "played", False)["PlayCount"] == 0
        browser.invoke("Page.navigate", url=viewer.origin + f"/web/#/details?id={episode}")
        toggle(browser, episode, "played", True)
        result["episode_watched"] = queues(viewer, series)
        assert result["episode_watched"]["next_up"] == ["Return"] and not result["episode_watched"]["resume"], result
        browser.snap(evidence / "episode-watched.png")
        toggle(browser, episode, "played", False)
        result["episode_unwatched"] = queues(viewer, series)
        assert result["episode_unwatched"]["next_up"] == ["Departure"] and not result["episode_unwatched"]["resume"], result
        result.update(actions=list(browser.actions.values()), user_data_events=browser.updates)
    return result


def prepare_accounts(admin, *, pinned):
    if pinned:
        admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
    viewer, user_id = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
    ids = tree(viewer) | {SIGNAL: signal_item(viewer)["Id"]}
    for name, ticks in ((SIGNAL, 920_000_000), ("Arrival", 177_000_000), ("Departure", 1_250_000_000)):
        report_stop(viewer, ids[name], ticks)
    return viewer, user_id, ids


def focused(admin, viewer, user_id, ids):
    movie, series, episode = (ids[key] for key in (SIGNAL, "series", "Departure"))
    admin_id = admin.call("/Users/Me")["Id"]
    expect_status(403, mutate, viewer, "favorite", movie, True, UserId=admin_id)
    expect_status(403, mutate, viewer, "played", episode, True, UserId=admin_id)
    expect_status(404, mutate, viewer, "played", "f" * 32, True)
    assert mutate(viewer, "favorite", series, True, UserId=user_id)["IsFavorite"]
    favorites = items(viewer, "/Items?Recursive=true&IsFavorite=true&IncludeItemTypes=Series")
    assert [row["Name"] for row in favorites] == ["Night Shift"]
    watched = mutate(viewer, "played", ids["season"], True)
    assert watched["Played"] and watched["UnplayedItemCount"] == 0, watched
    assert not queues(viewer, series)["next_up"]
    unwatched = mutate(viewer, "played", series, False)
    assert not unwatched["Played"] and unwatched["UnplayedItemCount"] == 3, unwatched
    assert queues(viewer, series)["next_up"] == ["Arrival"]
    for name in ("Arrival", "Departure"):
        mutate(viewer, "played", ids[name], True)
    mutate(viewer, "favorite", movie, True)
    return state(viewer, ids)


def state(viewer, ids):
    return {"states": {name: flags(viewer, ids[name]) for name in (SIGNAL, "Departure", "series", "season")},
            "queues": queues(viewer, ids["series"])}


def exercise(args, work, evidence, admin, *, pinned):
    evidence.mkdir(parents=True, exist_ok=True)
    admin.sign_in()
    viewer, user_id, ids = prepare_accounts(admin, pinned=pinned)
    if args.passive_only:
        result = {"passive": passive_flow(args.chromium, work, evidence, admin, viewer, user_id, ids)}
        result["after"] = state(viewer, ids)
        return result, viewer, ids
    before = state(admin, ids)
    result = {"web": web_flow(args.chromium, work, evidence, viewer, ids)}
    result["after"] = focused(admin, viewer, user_id, ids)
    assert state(admin, ids) == before, "The viewer changed the other account"
    return result, viewer, ids


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--evidence", type=Path, required=True)
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    parser.add_argument("--passive-only", action="store_true")
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="user-data-") as scratch:
        work = Path(scratch)
        media = work / "media"
        prepare(media)
        if not args.rust_only:
            name = "jellyfin-rs-user-data-" + uuid.uuid4().hex[:8]
            with upstream(work, media, container=name) as (admin, web):
                output = evidence / "pinned"
                result, viewer, ids = exercise(args, work, output, admin, pinned=True)
                subprocess.run(["docker", "restart", name], stdout=subprocess.DEVNULL, check=True)
                admin.wait_until_ready()
                assert state(viewer, ids) == result["after"]
                result["restart"] = True
                (output / "result.json").write_text(json.dumps(result, indent=2) + "\n")
        if not args.reference_only:
            if args.rust_only:
                web = stage_web(work)
            output = evidence / "rust"
            output.mkdir(parents=True, exist_ok=True)
            data, port = work / "db", listen_port()
            create_accounts(args.binary, data, admin=True)

            def start():
                return rust_server(args.binary, port, data, media / "Movies", web, output, shows=media / "Shows")

            with start() as admin:
                result, viewer, ids = exercise(args, work, output, admin, pinned=False)
            with start():
                assert state(viewer, ids) == result["after"]
                result["restart"] = True
                (output / "result.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
