# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Verify embedded chapter titles and seek positions in the stock Web player."""

import argparse
import json
from pathlib import Path
import tempfile

from episodes import detail
from growing_ts import stage_web
from smoke import (
    ROOT, SIGNAL, WORK, chromium, cleanup_on_signal, create_accounts,
    fixture, listen_port, rust_server, signal_item, until, upstream, web_login,
)

CHAPTERS = [("Lantern", 0, 5300), ("Crossing", 5300, 11200), ("Platform", 11200, 18000)]


def prepare(media, work):
    fixture.make_assets(media)
    source = next((media / "Movies").rglob("Signal*.mp4"))
    metadata = work / "chapters.ffmetadata"
    metadata.write_text(";FFMETADATA1\n" + "".join(
        f"[CHAPTER]\nTIMEBASE=1/1000\nSTART={start}\nEND={end}\ntitle={name}\n"
        for name, start, end in CHAPTERS))
    replacement = work / "chapters.mp4"
    fixture.render("-f", "lavfi", "-i", "testsrc2=s=320x180:r=24:d=18", "-i", str(metadata),
                   "-map", "0:v", "-map_chapters", "1", "-c:v", "libx264", "-threads", "2",
                   "-pix_fmt", "yuv420p", "-movflags", "+faststart", str(replacement))
    replacement.replace(source)


def exercise(args, work, evidence, server):
    server.sign_in()
    item = signal_item(server)["Id"]
    chapters = detail(server, item)["Chapters"]
    wanted = [(name, start * 10000) for name, start, _ in CHAPTERS]
    assert [(chapter["Name"], chapter["StartPositionTicks"]) for chapter in chapters] == wanted, chapters
    with chromium(args.chromium, work, evidence, server.origin) as browser:
        web_login(browser, server)
        browser.open_movie(item, SIGNAL)
        browser.click(".btnPlayOrResume, .btnPlay")
        until("Web did not start chapter fixture", lambda: (browser.time() or 0) > .3)
        browser.commands(("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": 900, "y": 750}))
        controls = browser.js("[...document.querySelectorAll('button')].filter(e => e.checkVisibility()).map(e => e.outerHTML.slice(0,400))")
        (evidence / "player-controls.json").write_text(json.dumps(controls, indent=2))
        browser.snap(evidence / "player-controls.png")
        positions = []
        for name, start, _ in CHAPTERS[1:]:
            browser.click('button[aria-label="Next chapter"]')
            seconds = start / 1000
            position = until(f"{name} did not start near its chapter timestamp", lambda: browser.js(f"""
            (() => {{
                const video = [...document.querySelectorAll('video')].find(v => !v.paused && v.readyState >= 2);
                const frames = video?.getVideoPlaybackQuality().totalVideoFrames;
                return frames > 1 && video.currentTime >= {seconds} && video.currentTime < {seconds + 1.5}
                    ? {{seconds: video.currentTime, frames}} : null;
            }})()
            """))
            positions.append(position | {"chapter": name})
        browser.snap(evidence / "chapter-playing.png")
    return {"item": item, "chapters": chapters, "playback": positions}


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
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="chapters-") as scratch:
        work = Path(scratch)
        media, data = work / "media", work / "db"
        prepare(media, work)
        if args.pinned:
            with upstream(work, media) as (server, _):
                result = exercise(args, work, evidence, server)
        else:
            web = stage_web(work)
            create_accounts(args.binary, data, admin=True)

            def start():
                return rust_server(args.binary, listen_port(), data, media / "Movies", web, evidence)

            with start() as server:
                result = exercise(args, work, evidence, server)
            with start() as server:
                server.sign_in()
                assert detail(server, result["item"])["Chapters"] == result["chapters"]
                result["persisted"] = True
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
