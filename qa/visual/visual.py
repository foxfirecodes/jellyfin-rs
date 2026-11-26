# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Capture and compare pinned Jellyfin UI scenarios."""

import argparse
from dataclasses import dataclass
from datetime import datetime, timezone
import hashlib
from html import escape
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time
import tomllib
from urllib.request import urlopen

from PIL import Image, ImageChops, ImageDraw, UnidentifiedImageError


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
SIDES = ("reference", "candidate")
EXEMPT_COLOR = (96, 164, 255)


class QAError(Exception):
    pass


@dataclass(frozen=True)
class Exemption:
    id: str
    rect: tuple[int, int, int, int]
    reason: str

    @property
    def box(self):
        x, y, w, h = self.rect
        return x, y, x + w, y + h


@dataclass(frozen=True)
class Scenario:
    id: str
    title: str
    size: tuple[int, int]
    exemptions: tuple[Exemption, ...]


def load_scenarios(path):
    with path.open("rb") as source:
        config = tomllib.load(source)
    scenarios = {}
    for name, case in config["scenario"].items():
        if not re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", name):
            raise QAError(f"Invalid scenario name {name!r}")
        size = case["size"]
        if len(size) != 2 or any(type(n) is not int or n < 1 for n in size):
            raise QAError(f"{name} requires two positive image dimensions")
        exemptions = []
        ids = set()
        for mask in case.get("exempt", []):
            mask_id = mask["id"]
            reason = mask["reason"].strip()
            rect = mask["rect"]
            if not mask_id or mask_id in ids or not reason:
                raise QAError(f"{name} needs a unique exemption id and a reason")
            if len(rect) != 4 or any(type(n) is not int for n in rect):
                raise QAError(f"{name}/{mask_id} requires four integer coordinates")
            x, y, width, height = rect
            if min(x, y) < 0 or min(width, height) < 1 or x + width > size[0] or y + height > size[1]:
                raise QAError(f"{name}/{mask_id} is outside the {size[0]}×{size[1]} capture")
            ids.add(mask_id)
            exemptions.append(Exemption(mask_id, tuple(rect), reason))
        scenarios[name] = Scenario(name, case["title"], tuple(size), tuple(exemptions))
    if not scenarios:
        raise QAError("The scenario manifest is empty")
    return scenarios


def atomic_write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as staging:
        try:
            staging.write(data)
            staging.close()
            Path(staging.name).replace(path)
        finally:
            Path(staging.name).unlink(missing_ok=True)


def write_json(path, data):
    atomic_write(path, (json.dumps(data, indent=2, ensure_ascii=False) + "\n").encode())


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def checked_output(command, *, env=None):
    try:
        return subprocess.run(command, check=True, stdout=subprocess.PIPE, env=env, timeout=30).stdout
    except FileNotFoundError as error:
        raise QAError(f"Install {command[0]} to use this capture source") from error
    except subprocess.CalledProcessError as error:
        raise QAError(f"{command[0]} failed with exit code {error.returncode}") from error


def chromium_png(port, tab_id, size):
    import base64
    import websocket

    with urlopen(f"http://127.0.0.1:{port}/json/list", timeout=8) as response:
        tabs = json.load(response)
    matches = [tab for tab in tabs if tab.get("type") == "page" and tab.get("id") == tab_id]
    if len(matches) != 1:
        names = ", ".join(f"{tab['id']} ({tab['title']})" for tab in tabs if tab.get("type") == "page")
        raise QAError(f"Chromium tab {tab_id} was not found. Page tabs: {names}")
    endpoint = f"ws://127.0.0.1:{port}/devtools/page/{tab_id}"
    try:
        sock = websocket.create_connection(endpoint, timeout=10, suppress_origin=True)
    except websocket.WebSocketException as error:
        raise QAError(f"Chromium DevTools connection failed: {error}") from error

    def invoke(id_, method, params):
        sock.send(json.dumps({"id": id_, "method": method, "params": params}))
        while True:
            reply = json.loads(sock.recv())
            if reply.get("id") == id_:
                if "error" in reply:
                    raise QAError(f"{method}: {reply['error']['message']}")
                return reply["result"]

    try:
        width, height = size
        invoke(1, "Emulation.setDeviceMetricsOverride", {
            "width": width, "height": height, "deviceScaleFactor": 1, "mobile": False,
        })
        invoke(2, "Runtime.evaluate", {
            "expression": "document.fonts.ready.then(() => new Promise(resolve => "
                          "requestAnimationFrame(() => requestAnimationFrame(resolve))))",
            "awaitPromise": True,
        })
        result = invoke(3, "Page.captureScreenshot", {
            "format": "png", "fromSurface": True, "captureBeyondViewport": False,
        })
        return base64.b64decode(result["data"], validate=True)
    except websocket.WebSocketException as error:
        raise QAError(f"Chromium DevTools capture failed: {error}") from error
    finally:
        sock.close()


def screenshot(args, size):
    if args.png:
        return "png import", args.png.read_bytes()
    if args.window:
        if not re.fullmatch(r"[0-9]+|0x[0-9a-fA-F]+", args.window):
            raise QAError("Supply the numeric X11 client window ID")
        display = args.display or os.environ.get("DISPLAY")
        if not display:
            raise QAError("Supply --display or set DISPLAY for the X11 capture")
        cmd = ["magick", "import", "-silent", "-window", args.window, "png:-"]
        return "X11 client window", checked_output(cmd, env={**os.environ, "DISPLAY": display})
    if args.android:
        return "ADB screen", checked_output(["adb", "-s", args.android, "exec-out", "screencap", "-p"])
    if not args.tab:
        raise QAError("Supply --tab with the Chromium page target id")
    return "Chromium viewport", chromium_png(args.chromium, args.tab, size)


def read_png(data):
    with Image.open(io.BytesIO(data), formats=("PNG",)) as png:
        png.load()
        # Most screenshots are opaque. Preserve transparency in the pixel comparison
        # so imported captures with different alpha values cannot compare as equal.
        return png.convert("RGBA")


def pixel_mask(a, b):
    r, g, blue, alpha = ImageChops.difference(a, b).split()
    channel_max = ImageChops.lighter(ImageChops.lighter(r, g), ImageChops.lighter(blue, alpha))
    return channel_max.point([0] + [255] * 255)


def apply_exemptions(mask, exemptions):
    effective = mask.copy()
    for exemption in exemptions:
        x1, y1, x2, y2 = exemption.box
        effective.paste(0, (x1, y1, x2, y2))
    return effective


def capture(args, scenario):
    if args.delay < 0 or args.stability < 0:
        raise QAError("Capture delays must be nonnegative")
    if args.delay:
        time.sleep(args.delay)
    method, data = screenshot(args, scenario.size)
    image = read_png(data)
    if image.size != scenario.size:
        raise QAError(
            f"{scenario.id} expects {scenario.size[0]}×{scenario.size[1]} pixels, "
            f"received {image.width}×{image.height}. Set the viewport before capture."
        )
    if args.stability and not args.png:
        time.sleep(args.stability)
        previous = image
        method, data = screenshot(args, scenario.size)
        image = read_png(data)
        if image.size != previous.size or apply_exemptions(pixel_mask(previous, image), scenario.exemptions).getbbox():
            raise QAError("Capture changed between samples. Wait for artwork, animation and scroll to settle.")
    path = store_capture(args.run, scenario, args.side, args.build, method, data, replace=args.replace)
    print(path)


def store_capture(run, scenario, side, build, source, data, *, replace=False):
    image = read_png(data)
    if image.size != scenario.size:
        raise QAError(f"{scenario.id} expects {scenario.size}, received {image.size}")
    if not build.strip():
        raise QAError("Enter the exact app build in --build")
    path = run / "captures" / scenario.id / f"{side}.png"
    if path.exists() and not replace:
        raise QAError(f"{path} already exists. Use a new run or explicitly pass --replace.")
    atomic_write(path, data)
    write_json(path.with_suffix(".json"), {
        "scenario": scenario.id,
        "side": side,
        "build": build.strip(),
        "source": source,
        "size": list(image.size),
        "sha256": sha256(data),
        "captured_at": datetime.now(timezone.utc).isoformat(),
    })
    return path


def read_capture(run, scenario, side):
    path = run / "captures" / scenario.id / f"{side}.png"
    data = path.read_bytes()
    meta = json.loads(path.with_suffix(".json").read_text())
    image = read_png(data)
    if scenario.id != meta["scenario"] or side != meta["side"] or sha256(data) != meta["sha256"]:
        raise QAError(f"{side} image or receipt does not match this scenario")
    if image.size != scenario.size or list(image.size) != meta["size"]:
        raise QAError(f"{side} dimensions {image.size} do not match {scenario.size}")
    return path, image, meta


def save_png(image, path):
    buffer = io.BytesIO()
    image.save(buffer, format="PNG")
    atomic_write(path, buffer.getvalue())


def compare(run, scenario):
    result = {
        "id": scenario.id, "title": scenario.title, "size": list(scenario.size),
        "exemptions": [
            {"id": e.id, "rect": list(e.rect), "reason": e.reason} for e in scenario.exemptions
        ],
    }
    captures = {}
    problems = []
    for side in SIDES:
        try:
            path, image, meta = read_capture(run, scenario, side)
            captures[side] = image
            result[side] = {**meta, "image": path.relative_to(run).as_posix()}
        except FileNotFoundError:
            problems.append(f"Missing {side} PNG or receipt")
        except (QAError, UnidentifiedImageError, ValueError, KeyError, OSError) as error:
            problems.append(f"{side} capture: {error}")
    if problems:
        return {**result, "status": "incomplete", "problems": problems}

    a, b = (captures[side] for side in SIDES)
    raw = pixel_mask(a, b)
    diff = apply_exemptions(raw, scenario.exemptions)
    raw_count = raw.histogram()[255]
    effective_count = diff.histogram()[255]
    path = run / "diffs" / f"{scenario.id}.png"
    tinted = ImageChops.multiply(b.convert("RGB"), Image.new("RGB", b.size, (73, 73, 73)))
    tinted.paste((255, 55, 139), (0, 0, *b.size), diff)
    tinted.paste(EXEMPT_COLOR, (0, 0, *b.size), ImageChops.subtract(raw, diff))
    outlines = ImageDraw.Draw(tinted)
    for exemption, entry in zip(scenario.exemptions, result["exemptions"], strict=True):
        x1, y1, x2, y2 = exemption.box
        entry["changed_pixels"] = raw.crop(exemption.box).histogram()[255]
        outlines.rectangle((x1, y1, x2 - 1, y2 - 1), outline=EXEMPT_COLOR)
    save_png(tinted, path)

    return {
        **result,
        "status": "different" if effective_count else "match",
        "raw_changed_pixels": raw_count,
        "changed_pixels": effective_count,
        "exempt_changed_pixels": raw_count - effective_count,
        "bounds": diff.getbbox(),
        "diff": path.relative_to(run).as_posix(),
    }


def panel(title, path, detail, label):
    return (
        f'<figure><figcaption>{escape(title)}<small>{escape(detail)}</small></figcaption>'
        f'<a href="{escape(path, quote=True)}"><img loading="lazy" '
        f'src="{escape(path, quote=True)}" alt="{escape(label, quote=True)}"></a></figure>'
    )


def render_case(result, extra=""):
    title = result["title"]
    case = escape(title)
    id_ = escape(result["id"])
    status = result["status"]
    w, h = result["size"]
    if status == "incomplete":
        problems = "".join(f"<li>{escape(problem)}</li>" for problem in result["problems"])
        return f'<section id="{id_}"><h2>{case}</h2><p>{w} × {h} · Incomplete</p><ul>{problems}</ul>{extra}</section>'
    changed = result["changed_pixels"]
    raw = result["raw_changed_pixels"]
    waived = result["exempt_changed_pixels"]
    summary = f"{changed:,} different pixels ({100 * changed / (w * h):.3f}%) · {raw:,} raw · {waived:,} exempt"
    images = "".join(
        panel(side.title(), result[side]["image"],
              f"{result[side]['build']} · {result[side]['source']}",
              f"{title} {side}") for side in SIDES
    )
    images += panel("Difference", result["diff"], "Pink pixels differ · Blue marks exemptions", f"{title} pixel diff")
    overlay_id = f"overlay-{id_}"
    before, after = (escape(result[side]["image"], quote=True) for side in SIDES)
    overlay = (
        f'<details><summary>Overlay</summary>'
        f'<p><label for="{overlay_id}-slider">Candidate opacity</label> '
        f'<input id="{overlay_id}-slider" type="range" min="0" max="100" value="50" '
        'oninput="this.closest(&quot;details&quot;).style.setProperty(&quot;--candidate&quot;, this.value + &quot;%&quot;)"></p>'
        f'<div class="overlay" id="{overlay_id}"><img src="{before}" alt="Reference" loading="lazy">'
        f'<img src="{after}" alt="Candidate" loading="lazy"></div></details>'
    )
    bounds = result["bounds"]
    box = f"<p>Changed bounds (left, top, right, bottom) {tuple(bounds)}</p>" if bounds else ""
    exemptions = "".join(
        f"<li><strong>{escape(e['id'])}</strong> {tuple(e['rect'])} · "
        f"{e['changed_pixels']:,} changed pixels. {escape(e['reason'])}</li>" for e in result["exemptions"]
    )
    notes = f"<h3>Exemptions</h3><ul>{exemptions}</ul>" if exemptions else ""
    return (
        f'<section id="{id_}"><h2>{case}</h2>'
        f'<p><strong class="{status}">{status.title()}</strong> · {w} × {h} · {summary}</p>'
        f'<div class="images">{images}</div>{overlay}{box}{notes}{extra}</section>'
    )


def render_report(results, *, extras=None, introduction=""):
    summary = " · ".join(
        f"{sum(case['status'] == status for case in results)} {status}"
        for status in ("match", "different", "incomplete")
    )
    links = "".join(
        f'<li><a href="#{escape(case["id"])}">{escape(case["title"])}</a></li>' for case in results
    )
    sections = "\n".join(render_case(case, (extras or {}).get(case["id"], "")) for case in results)
    return f"""<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Jellyfin visual QA</title>
<style>
:root {{ color-scheme: dark; font-family: system-ui; }}
body {{ margin: 2rem auto; padding: 0 2vw; max-width: 1800px; background: #14161a; color: #eceff4; }}
a {{ color: #9bd8ff; }}
section {{ border-top: 1px solid #515866; padding: 1rem 0; }}
.images {{ display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 1rem; }}
figure {{ margin: 0; min-width: 0; }}
figcaption {{ font-weight: 600; margin-bottom: .5rem; }}
small {{ display: block; font-weight: normal; margin: .2rem 0; color: #c0c5cf; overflow-wrap: anywhere; }}
img {{ display: block; width: 100%; height: auto; }}
.match {{ color: #9deab1; }} .different {{ color: #ff9fc4; }}
details {{ margin-top: 1rem; --candidate: 50%; }} summary {{ cursor: pointer; }}
.overlay {{ position: relative; max-width: 850px; }}
.overlay img + img {{ position: absolute; inset: 0; opacity: var(--candidate); }}
@media (max-width: 720px) {{ .images {{ grid-template-columns: 1fr; }} }}
</style>
<main>
<h1>Jellyfin visual QA</h1>
<p>{summary}</p>
{introduction}
<nav aria-label="Scenarios"><ul>{links}</ul></nav>
{sections}
</main>
"""


def report(args, scenarios):
    selected = list(dict.fromkeys(args.case)) if args.case else list(scenarios)
    results = []
    for case_id in selected:
        if case_id not in scenarios:
            raise QAError(f"Unknown scenario {case_id!r}")
        result = compare(args.run, scenarios[case_id])
        results.append(result)
        detail = (f" ({result['changed_pixels']:,} px outside exemptions)"
                  if "changed_pixels" in result else f" ({', '.join(result['problems'])})")
        print(f"{case_id}: {result['status']}{detail}")
    write_json(args.run / "report.json", results)
    index = args.run / "index.html"
    atomic_write(index, render_report(results).encode())
    print(index)
    return int(args.strict and any(result["status"] != "match" for result in results))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    cap = commands.add_parser("capture", help="Capture or import a PNG with build provenance")
    rep = commands.add_parser("report", help="Render the report and optionally enforce exact parity")
    for command in (cap, rep):
        command.add_argument("--manifest", type=Path, default=HERE / "scenarios.toml")
        command.add_argument("--run", type=Path, default=ROOT / "target" / "visual" / "current")
    cap.add_argument("case")
    cap.add_argument("side", choices=SIDES)
    cap.add_argument("--build", required=True, help="Exact build or revision visible in this capture")
    source = cap.add_mutually_exclusive_group(required=True)
    source.add_argument("--png", type=Path, help="Import a PNG from a host such as Windows or Wayland")
    source.add_argument("--window", help="X11 client window ID")
    source.add_argument("--android", help="ADB serial")
    source.add_argument("--chromium", type=int, metavar="PORT", help="Loopback Chromium DevTools port")
    cap.add_argument("--display", help="X11 display (defaults to DISPLAY)")
    cap.add_argument("--tab", help="Chromium page target ID from /json/list")
    cap.add_argument("--delay", type=float, default=0.0, help="Seconds to wait before capturing")
    cap.add_argument("--stability", type=float, default=0.5, help="Seconds between exact stability samples (0 disables)")
    cap.add_argument("--replace", action="store_true", help="Explicitly replace a previous capture and its receipt")
    rep.add_argument("--case", action="append", help="Report one scenario. Repeat for more.")
    rep.add_argument("--strict", action="store_true", help="Fail if pixels differ or captures are incomplete")
    commands.add_parser("test", help="Test pixel diffs, receipts and QA gate")
    args = parser.parse_args()
    if args.action == "test":
        import unittest

        suite = unittest.defaultTestLoader.discover(str(HERE), pattern="test_*.py")
        return int(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())
    try:
        scenarios = load_scenarios(args.manifest)
        if args.action == "capture":
            if args.case not in scenarios:
                raise QAError(f"Unknown scenario {args.case!r}")
            capture(args, scenarios[args.case])
            return 0
        return report(args, scenarios)
    except (QAError, OSError, ValueError, KeyError, subprocess.TimeoutExpired) as error:
        print(f"Visual QA: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
