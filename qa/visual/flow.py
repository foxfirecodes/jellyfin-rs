# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Replay and discover Jellyfin flows on the two desktop clients."""

import argparse
from collections import deque
from contextlib import ExitStack
from datetime import datetime, timezone
from html import escape
import json
from pathlib import Path
import re
import sys
import tomllib

import websocket

from fixture import Server
from flow_desktop import DISPLAY_SIZE, Candidate, Official, stable_png, verify_fixture, wait_for
from visual import HERE, ROOT, QAError, Scenario, atomic_write, compare, render_report, store_capture, write_json


def matches(control, selector):
    return all(
        control["name"].casefold().startswith(value.casefold())
        if field == "name_prefix" else control.get(field, "").casefold() == value.casefold()
        for field, value in selector.items()
    )


def select(snapshot, selector):
    found = [
        control for control in snapshot["controls"]
        if matches(control, selector) and control["enabled"] and control["point"] is not None
    ]
    if len(found) != 1:
        raise QAError(f"Expected one reachable {selector}, found {len(found)}")
    return found[0]


def observed(scene):
    return scene and scene["ready"] and (scene["screen"] != "details" or bool(scene["title"]))


def satisfies(snapshot, step):
    playback = (snapshot or {}).get("playback") or {}
    min_ms, max_ms = step.get("position_ms", (0, sys.maxsize))
    return (observed(snapshot)
            and snapshot["screen"] == step["screen"]
            and ("title" not in step or snapshot["title"] == step["title"])
            and ("paused" not in step or playback.get("paused") == step["paused"])
            and ("position_ms" not in step or min_ms <= playback.get("position_ms", -1) <= max_ms)
            and all(any(matches(control, selector) and control["enabled"] and control["point"] is not None
                        for control in snapshot["controls"]) for selector in step.get("present", [])))


def checkpoint(client, step):
    previous = None

    def settled(snapshot):
        nonlocal previous
        if not satisfies(snapshot, step):
            previous = None
            return False
        current = capture_shape(snapshot)
        stable = current == previous
        previous = current
        return stable

    return wait_for(client.snapshot, settled, step["id"], settle=False)


def capture_shape(snapshot):
    if not snapshot or not snapshot.get("playback"):
        return snapshot
    return {**snapshot, "playback": {"paused": snapshot["playback"]["paused"]}}


def playback_windowing(inventory, expected):
    main, windows = inventory
    extra = [window for window in windows if window["id"] != main]
    if not extra and any(window["id"] == main for window in windows):
        observed, player = "embedded", main
    elif len(extra) == 1 and extra[0]["kind"] == "normal" and not extra[0]["transient"]:
        observed, player = "separate", extra[0]["id"]
    else:
        observed, player = "undetermined", None
    return {
        "expected": expected, "observed": observed, "main_window": main,
        "player_window": player, "windows": windows,
    }


def save_checkpoint(run, scenario, side, build, client, snapshot, step):
    windowing = None
    expected_windowing = step.get("windowing")
    if expected_windowing:
        # Motion and the transport clock can change pixels during playback.
        # Capture a live frame bracketed by identical window inventories.
        inventory = wait_for(client.window_inventory, lambda data: bool(data[1]), "window inventory", timeout=3)
        pixels = client.screenshot(display=True)
        if inventory != client.window_inventory():
            raise QAError("The window layout changed during the display capture")
        windowing = playback_windowing(inventory, expected_windowing)
        source = "X11 full display during playback"
    elif snapshot["screen"] == "playback":
        pixels = client.screenshot()
        source = "X11 player client area"
    else:
        pixels = stable_png(client, scenario.size)
        source = "X11 flow checkpoint"
    after = client.snapshot()
    if capture_shape(after) != capture_shape(snapshot) or not satisfies(after, step):
        return None
    image = store_capture(run, scenario, side, build, source, pixels)
    write_json(image.with_suffix(".controls.json"), snapshot)
    if windowing:
        write_json(image.with_suffix(".windows.json"), windowing)
    return snapshot, windowing


def replay(client, steps, run, scenarios, side, build):
    outcomes = []
    snapshot = None
    for step, scenario in zip(steps, scenarios, strict=True):
        outcome = {"id": step["id"]}
        outcomes.append(outcome)
        expected_windowing = step.get("windowing")
        try:
            if "gesture" in step:
                action = {"gesture": step["gesture"], "selector": step["target"]}
                outcome["action"] = action
                control = select(snapshot, step["target"])
                action["control"] = control
                client.act(step["gesture"], control)
            for _ in range(3):
                snapshot = checkpoint(client, step)
                capture = save_checkpoint(run, scenario, side, build, client, snapshot, step)
                if capture is not None:
                    snapshot, windowing = capture
                    break
            else:
                raise QAError("Controls changed while capturing the checkpoint")
            outcome.update(status="reached", screen=snapshot["screen"])
            if transport := snapshot.get("playback"):
                outcome["playback"] = transport
            if windowing:
                outcome["windowing"] = windowing
                if windowing["observed"] != windowing["expected"]:
                    outcome.update(status="failed", reason=(
                        f"Expected {windowing['expected']} playback, observed {windowing['observed']} windowing"
                    ))
                    print(f"{side}: {step['id']} failed ({outcome['reason']})", flush=True)
                    break
            print(f"{side}: {step['id']} reached", flush=True)
        except QAError as error:
            outcome.update(status="blocked", reason=str(error))
            print(f"{side}: {step['id']} blocked ({error})", flush=True)
            current = client.snapshot()
            path = run / "failures" / side / step["id"]
            write_json(path.with_suffix(".controls.json"), current)
            atomic_write(path.with_suffix(".png"), client.screenshot(display=bool(expected_windowing)))
            outcome["evidence"] = path.with_suffix(".png").relative_to(run).as_posix()
            break
    return outcomes


def control_key(control):
    return control["role"], control["group"].casefold(), control["name"].casefold()


def capabilities(control):
    return [control["enabled"], control["point"] is not None, control["focusable"]]


def signature(snapshot):
    return (snapshot["screen"], snapshot["title"],
            tuple(sorted((control_key(c), tuple(capabilities(c))) for c in snapshot["controls"])))


def control_differences(reference, candidate):
    # Keep each observed element in the raw captures. Compare repeated semantic
    # entries as multisets so duplicate buttons retain observable differences.
    inventories = []
    for snapshot in (reference, candidate):
        inventory = {}
        for control in snapshot["controls"]:
            inventory.setdefault(control_key(control), []).append(capabilities(control))
        inventories.append(inventory)
    a, b = inventories
    return [
        {"role": role, "group": group, "name": name,
         "reference": sorted(a.get((role, group, name), [])),
         "candidate": sorted(b.get((role, group, name), []))}
        for role, group, name in sorted(a.keys() | b.keys())
        if sorted(a.get((role, group, name), [])) != sorted(b.get((role, group, name), []))
    ]


def reset(client, first):
    client.reset()
    return checkpoint(client, first)


def discovered_controls(snapshot):
    seen = set()
    for control in snapshot["controls"]:
        # Detail links and view navigation are reversible. Other buttons can
        # start playback, edit account data, or mutate server state.
        if (control["role"] not in ("navigation", "card") or not control["enabled"]
                or control["point"] is None or control["name"] in ("Home", "Back")):
            continue
        key = control_key(control)
        if key in seen:
            continue
        seen.add(key)
        yield {field: control[field] for field in ("role", "group", "name")}


def transition(client, before, selector):
    control = select(before, selector)
    client.act("click", control)
    before_id = signature(before)
    return wait_for(client.snapshot, lambda view: observed(view) and signature(view) != before_id,
                    f"new state from {selector['name']}", timeout=2.6)


def discover(client, first, depth, budget):
    root = reset(client, first)
    frontier = deque([((), root)])
    known = {signature(root)}
    edges = []
    while frontier and len(edges) < budget:
        path, scene = frontier.popleft()
        if len(path) >= depth:
            continue
        for target in discovered_controls(scene):
            if len(edges) >= budget:
                break
            steps = (*path, target)
            edge = {"path": steps}
            try:
                live = reset(client, first)
                for action in steps:
                    live = transition(client, live, action)
                edge.update(screen=live["screen"], title=live["title"], status="reached")
                identity = signature(live)
                if identity not in known:
                    known.add(identity)
                    frontier.append((steps, live))
            except QAError as error:
                edge.update(status="unconfirmed", reason=str(error))
            edges.append(edge)
    return edges


def interaction_html(scenario, result):
    if "interaction_differences" not in result:
        return ""
    differences = result["interaction_differences"]
    links = " · ".join(
        f'<a href="captures/{scenario.id}/{side}.controls.json">{side.title()} inventory</a>'
        for side in ("reference", "candidate")
    )
    def describe(entries):
        return ", ".join(
            f"{'enabled' if enabled else 'disabled'} · {'pointer' if pointer else 'no pointer'}"
            f" · {'focusable' if focus else 'no focus'}"
            for enabled, pointer, focus in entries
        ) or "Unobserved"
    rows = "".join(
        "<tr>"
        f"<td>{escape(diff['name'])}</td><td>{escape(diff['role'])} {escape(diff['group'])}</td>"
        f"<td>{describe(diff['reference'])}</td><td>{describe(diff['candidate'])}</td></tr>"
        for diff in differences
    )
    return (
        f"<h3>Interaction differences ({len(differences)})</h3><p>{links}</p>"
        "<table cellpadding='5'><thead><tr><th>Control</th><th>Context</th>"
        f"<th>Reference</th><th>Candidate</th></tr></thead><tbody>{rows}</tbody></table>"
    )


def discovery_html(discovery):
    pairs = {}
    for side, edges in discovery.items():
        for edge in edges:
            path = tuple(control_key(control) for control in edge["path"])
            pairs.setdefault(path, {})[side] = edge

    def describe(edge):
        if edge is None:
            return "Unobserved"
        if edge["status"] == "reached":
            return escape(edge["screen"] + (" · " + edge["title"] if edge["title"] else ""))
        return escape(edge["reason"])

    rows = "".join(
        f"<tr><td>{escape(' → '.join(step[2] + (f' ({step[1]})' if step[1] not in ('', 'header') else '') for step in path))}</td>"
        f"<td>{describe(edges.get('reference'))}</td><td>{describe(edges.get('candidate'))}</td></tr>"
        for path, edges in pairs.items()
    )
    return (
        '<details><summary>Discovered paths</summary><p><a href="discovery.json">Discovery JSON</a></p>'
        "<table cellpadding='5'><thead><tr><th>Actions from Home</th>"
        f"<th>Reference</th><th>Candidate</th></tr></thead><tbody>{rows}</tbody></table></details>"
    )


def windowing_html(scenario, windowing):
    rows = []
    for side, layout in windowing.items():
        windows = []
        for window in layout["windows"]:
            x, y, width, height = window["bounds"]
            roles = []
            if window["id"] == layout["main_window"]:
                roles.append("main")
            if window["id"] == layout["player_window"]:
                roles.append("player")
            label = escape(window["title"] or "Untitled")
            role = " · " + " and ".join(roles) if roles else ""
            windows.append(f"<li>{label}{role} · {width} × {height} at ({x}, {y})</li>")
        inventory = f'<a href="captures/{scenario.id}/{side}.windows.json">Window inventory</a>'
        rows.append(
            f"<li><strong>{side.title()}</strong> · {escape(layout['observed'])} "
            f"(expected {escape(layout['expected'])}) · {inventory}<ul>{''.join(windows)}</ul></li>"
        )
    return "<h3>Playback windowing</h3><ul>" + "".join(rows) + "</ul>"


def write_report(run, scenarios, outcomes, discovery):
    results = []
    extra = {}
    for scenario in scenarios:
        result = compare(run, scenario)
        directory = run / "captures" / scenario.id
        if all((directory / f"{side}.controls.json").exists() for side in ("reference", "candidate")):
            a, b = (json.loads((directory / f"{side}.controls.json").read_text())
                    for side in ("reference", "candidate"))
            result["interaction_differences"] = control_differences(a, b)
            extra[scenario.id] = interaction_html(scenario, result)
        windowing = {
            side: step["windowing"]
            for side, steps in outcomes.items() for step in steps
            if step["id"] == scenario.id and "windowing" in step
        }
        if windowing:
            result["windowing"] = windowing
            extra[scenario.id] = windowing_html(scenario, windowing) + extra.get(scenario.id, "")
        results.append(result)
    def outcome_text(step):
        summary = f"{escape(step['id'])} ({escape(step.get('reason', step['status']))})"
        if "evidence" in step:
            summary += f' <a href="{escape(step["evidence"], quote=True)}">last screen</a>'
        return summary

    status = "".join(
        f"<li>{escape(side.title())} · "
        + " → ".join(outcome_text(step) for step in steps)
        + "</li>" for side, steps in outcomes.items()
    )
    introduction = "<h2>Flow replay</h2><ul>" + status + "</ul>"
    if discovery:
        introduction += discovery_html(discovery)
        write_json(run / "discovery.json", discovery)
    introduction += '<p><a href="flow.json">Machine-readable outcomes and comparisons</a></p>'
    write_json(run / "flow.json", {"replay": outcomes, "checkpoints": results})
    atomic_write(run / "index.html", render_report(results, extras=extra, introduction=introduction).encode())


def read_flow(path, name):
    with path.open("rb") as source:
        flows = tomllib.load(source)["flow"]
    flow = flows[name]
    steps = list(flow["step"])
    size = flow.get("size")
    ancestors = {name}
    while parent := flow.get("extends"):
        if parent in ancestors:
            raise QAError(f"Flow inheritance cycle at {parent}")
        ancestors.add(parent)
        flow = flows[parent]
        steps = flow["step"] + steps
        if size is None:
            size = flow.get("size")
    size = tuple(size or ())
    if len(size) != 2 or any(type(n) is not int or n < 1 for n in size):
        raise QAError("Flow size must contain two positive pixel dimensions")
    if not steps or steps[0]["screen"] != "home" or "gesture" in steps[0]:
        raise QAError("The first checkpoint must be Home")
    ids = set()
    for index, step in enumerate(steps):
        id_ = step["id"]
        if not re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", id_) or id_ in ids:
            raise QAError(f"Invalid or duplicate step id {id_!r}")
        ids.add(id_)
        if "windowing" in step and (
                step["screen"] != "playback" or step["windowing"] not in ("embedded", "separate")):
            raise QAError(f"{id_}: windowing must be embedded or separate on a playback checkpoint")
        if "paused" in step and (step["screen"] != "playback" or type(step["paused"]) is not bool):
            raise QAError(f"{id_}: paused must be a boolean on a playback checkpoint")
        if "position_ms" in step:
            position = step["position_ms"]
            if (step["screen"] != "playback" or not isinstance(position, list) or len(position) != 2
                    or any(type(value) is not int for value in position) or not 0 <= position[0] <= position[1]):
                raise QAError(f"{id_}: position_ms must be an inclusive playback range in milliseconds")
        if index and (step.get("gesture") not in ("click", "hover", "context", "scroll-down", "scroll-up")
                      or not step.get("target")):
            raise QAError(f"{id_} requires a gesture and target")
    return flows[name]["title"], size, steps


def run_flow(args):
    title, size, steps = read_flow(args.manifest, args.flow)
    scenarios = [Scenario(step["id"], f"{index}. {step['id'].replace('-', ' ').title()}",
                          DISPLAY_SIZE if "windowing" in step else size, ())
                 for index, step in enumerate(steps, 1)]
    run = args.run.resolve()
    run.mkdir(parents=True, exist_ok=False)
    origin = f"http://127.0.0.1:{args.port}"
    verify_fixture(origin)
    fixture = Server(args.port) if any(step["screen"] == "playback" for step in steps) else None
    print(f"{title} · {run}", flush=True)
    outcomes = {}
    discovery = {}
    for side, driver, binary, build in (
        ("reference", Official, args.official, args.reference_build),
        ("candidate", Candidate, args.native, args.candidate_build),
    ):
        try:
            if fixture:
                fixture.reset_signal_progress()
                fixture.reset_episode_progress()
            with ExitStack() as stack:
                client = driver(stack, binary.resolve(), run, size, origin)
                if args.discover:
                    discovery[side] = discover(client, steps[0], args.depth, args.budget)
                    reached = sum(edge["status"] == "reached" for edge in discovery[side])
                    print(f"{side}: {reached} confirmed discovery edges", flush=True)
                    client.reset()
                outcomes[side] = replay(client, steps, run, scenarios, side, build)
        except (QAError, RuntimeError, OSError, websocket.WebSocketException) as error:
            outcomes.setdefault(side, []).append({"id": "session", "status": "blocked", "reason": str(error)})
            print(f"{side}: {error}", flush=True)
    write_report(run, scenarios, outcomes, discovery)
    print(run / "index.html")
    if fixture:
        fixture.reset_signal_progress()
    return int(any(len(items) != len(steps) or any(item["status"] != "reached" for item in items)
                   for items in outcomes.values()))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flow", nargs="?", default="home-favorites-signal")
    parser.add_argument("--manifest", type=Path, default=HERE / "flows.toml")
    parser.add_argument("--official", type=Path, required=True, help="Official Jellyfin Desktop AppImage or AppRun")
    parser.add_argument("--native", type=Path, default=ROOT / "target" / "release" / "jellyfin-rs")
    parser.add_argument("--reference-build", default="Jellyfin Desktop 2.1.0-pre2 · Web 12.4")
    parser.add_argument("--candidate-build", default="Jellyfin Rust · local flow-qa build")
    parser.add_argument("--run", type=Path, default=ROOT / "target" / "visual" / "flows" /
                        datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ"))
    parser.add_argument("--port", type=int, default=18097, help="Loopback fixture port")
    parser.add_argument("--discover", action="store_true")
    parser.add_argument("--depth", type=int, default=2)
    parser.add_argument("--budget", type=int, default=20)
    args = parser.parse_args(argv)
    try:
        if args.depth < 0 or args.budget < 1:
            raise QAError("Discovery depth must be nonnegative and the budget positive")
        return run_flow(args)
    except (QAError, OSError, ValueError, KeyError, websocket.WebSocketException) as error:
        print(f"Flow QA: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
