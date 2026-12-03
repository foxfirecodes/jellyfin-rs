# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Play two named file versions from one stock Web movie and verify shared resume."""

import argparse
import json
from pathlib import Path
import tempfile
from urllib.parse import parse_qs, urlsplit

from episodes import detail, items, report_stop
from growing_ts import stage_web
from smoke import (
    ROOT, SIGNAL, WORK, Browser, chromium, cleanup_on_signal, create_accounts, expect_status,
    fixture, listen_port, rust_server, signal_item, until, upstream, web_login,
)

TICKS = 224_000_000


class VersionTrace(Browser):
    def __init__(self, *args):
        super().__init__(*args)
        self.negotiations = []

    def observe(self, message):
        super().observe(message)
        if message["method"] == "Network.requestWillBeSent":
            request = message["params"]["request"]
            url = urlsplit(request["url"])
            if url.path.lower().endswith("/playbackinfo"):
                params = parse_qs(url.query)
                body = json.loads(request["postData"]) if request.get("postData") else {}
                self.negotiations.append({"path": url.path,
                    "source": body.get("MediaSourceId") or next(iter(params.get("MediaSourceId", [])), None)})


def prepare(media, *, alternate):
    fixture.make_assets(media)
    folder = media / "Movies" / "Signal (2024)"
    main = folder / "Signal (2024).mp4"
    long = folder / "main.stage"
    fixture.render("-f", "lavfi", "-i", "color=c=blue:s=320x180:r=24:d=18", "-c:v",
                   "libx264", "-threads", "2", "-pix_fmt", "yuv420p", "-f", "mp4", str(long))
    long.replace(main)
    if alternate:
        add_version(folder)
    return folder


def add_version(folder):
    seed = folder / "alternate.stage"
    target = folder / "Signal (2024) - 360p.mp4"
    fixture.render("-f", "lavfi", "-i", "color=c=yellow:s=640x360:r=24:d=18", "-c:v", "libx264",
                   "-threads", "2", "-pix_fmt", "yuv420p", "-f", "mp4", str(seed))
    fixture.render("-stream_loop", "-1", "-i", str(seed), "-t", "360", "-c", "copy", str(target))
    seed.unlink()


def details(server):
    rows = items(server, "/Items?Recursive=true&IncludeItemTypes=Movie")
    assert len(rows) == 1 and rows[0]["Name"] == SIGNAL, rows
    return detail(server, rows[0]["Id"])


def replay(args, work, evidence, server):
    server.sign_in()
    movie = details(server)
    assert len(movie["MediaSources"]) == 2
    sources = {track["Height"]: source["Id"] for source in movie["MediaSources"]
               for track in source["MediaStreams"] if track["Type"] == "Video"}
    assert set(sources) == {180, 360}
    with chromium(args.chromium, work, evidence, server.origin, browser_type=VersionTrace) as browser:
        web_login(browser, server)
        browser.open_movie(movie["Id"], SIGNAL)
        source_id = sources[360]
        choices = until("Movie versions were absent from the stock picker", lambda: browser.js(f"""
            [...document.querySelectorAll('select')].find(e => e.checkVisibility() &&
                [...e.options].some(o => o.value === '{source_id}'))?.outerHTML
        """))
        (evidence / "versions.html").write_text(choices)
        assert browser.js(f"""(() => {{
            const select = [...document.querySelectorAll('select')].find(e => e.checkVisibility() &&
                [...e.options].some(o => o.value === '{source_id}'));
            select.value = '{source_id}';
            select.dispatchEvent(new Event('change', {{bubbles: true}}));
            return true;
        }})()""")
        browser.snap(evidence / "picker.png")
        browser.click(".btnPlayOrResume, .btnPlay")
        position = until("The selected alternate video did not play", lambda: browser.js(
            "[...document.querySelectorAll('video')].find(v => v.videoHeight === 360 && !v.paused && v.currentTime > .5)?.currentTime"))
        assert any(row["source"] == source_id for row in browser.negotiations)
        browser.snap(evidence / "playing-360p.png")
    return {"id": movie["Id"], "sources": sources, "position": position, "offers": browser.negotiations}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--legacy-binary", type=Path)
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--pinned", action="store_true")
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="movie-versions-") as scratch:
        work = Path(scratch)
        media, data = work / "media", work / "db"
        folder = prepare(media, alternate=bool(args.pinned or args.legacy_binary))
        if args.pinned:
            with upstream(work, media, prepared=True) as (server, _):
                result = replay(args, work, evidence, server)
        else:
            web = stage_web(work)
            create_accounts(args.binary, data, admin=True)
            port = listen_port()

            def start(binary=args.binary):
                return rust_server(binary, port, data, media / "Movies", web, evidence)

            tokens = {}
            expected_id = None
            with start(args.legacy_binary or args.binary) as server:
                server.sign_in()
                rows = items(server, "/Items?Recursive=true&IncludeItemTypes=Movie")
                if args.legacy_binary:
                    assert len(rows) == 2
                    long = next(row for row in rows if row["RunTimeTicks"] > 1000_000_000)
                    report_stop(server, long["Id"], TICKS)
                    main = next(row for row in rows if row["Id"] != long["Id"])
                    tokens = {"legacy_alias": long["Id"], "watch": detail(server, long["Id"])["UserData"]}
                    assert tokens["watch"]["PlaybackPositionTicks"] == TICKS
                    server.call(f"/UserFavoriteItems/{long['Id']}", method="POST")
                    expected_id = main["Id"]
                else:
                    assert len(rows) == 1
                    expected_id = rows[0]["Id"]
            if not args.legacy_binary:
                add_version(folder)
            with start() as server:
                result = replay(args, work, evidence, server)
                assert result["id"] == expected_id
                long_id = result["sources"][360]
                if tokens:
                    assert long_id == tokens["legacy_alias"]
                    assert result["position"] >= TICKS / 10_000_000
                    legacy = detail(server, long_id)["UserData"]
                    assert legacy["IsFavorite"] and legacy["PlaybackPositionTicks"] == TICKS
                # Reports can name the listed movie while selecting the alternate source.
                play = "versioned-source-check"
                report = {"ItemId":result["id"], "MediaSourceId":long_id, "PlaySessionId":play, "PositionTicks":TICKS}
                server.call("/Sessions/Playing", report)
                server.call("/Sessions/Playing/Stopped", report)
                assert detail(server, result["id"])["UserData"]["PlaybackPositionTicks"] == TICKS
                assert detail(server, long_id)["UserData"]["PlaybackPositionTicks"] == TICKS
                expect_status(404, server.call, f"/Items/{result['id']}/PlaybackInfo",
                              {"MediaSourceId":"e"*32})
            with start() as server:
                server.sign_in()
                assert details(server)["UserData"]["PlaybackPositionTicks"] == TICKS
                result["shared_resume_persisted"] = True
                result["legacy_watch_migrated"] = bool(tokens)
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
