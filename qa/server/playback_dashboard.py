# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Observe actual simultaneous Direct Play, remux, and audio encode in the admin UI."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import subprocess
import tempfile
from urllib.request import urlopen

from episodes import items
from growing_ts import stage_web
from library_changed import sign_in_client
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, rust_server, until, web_login,
)
from remux import negotiate
from transcode_policy import FORCE_VIDEO, activate, prepare

METHODS = {SIGNAL: "DirectPlay", "Conversion Wrap": "DirectStream", "Conversion Audio": "Transcode"}


def exercise(args, work, evidence, admin):
    admin.sign_in()
    viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
    expect_status(403, viewer.call, "/ServerDiagnostics")
    assert not viewer.call("/Sessions")
    movies = {item["Name"]: item["Id"] for item in items(admin, "/Items?Recursive=true&IncludeItemTypes=Movie")}
    with ExitStack() as stack:
        players = {}
        for index, title in enumerate(METHODS):
            output = evidence / f"viewer-{index}"
            output.mkdir()
            player = stack.enter_context(chromium(args.chromium, work, output, admin.origin))
            if title == SIGNAL:
                web_login(player, admin)
            else:
                web_login(player, viewer, OBSERVER, OBSERVER_PASSWORD)
            player.open_movie(movies[title], title)
            player.click(".btnPlayOrResume, .btnPlay")
            until(f"Stock Web playback did not advance for {title}", lambda: (player.time() or 0) > .6)
            player.commands(("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": 900, "y": 750}))
            player.click('button[aria-label="Pause"]')
            players[title] = player

        def active():
            data = admin.call("/ServerDiagnostics")
            rows = data["Sessions"]
            return data if {row["NowPlayingItem"]["Name"]: row["PlayState"]["PlayMethod"] for row in rows} == METHODS else None

        current = until("The admin did not see all three actual playback paths", active)
        by_title = {row["NowPlayingItem"]["Name"]: row for row in current["Sessions"]}
        assert len({row["UserId"] for row in by_title.values()}) == 2
        assert len({row["DeviceId"] for row in by_title.values()}) == 3
        assert "TranscodingInfo" not in by_title[SIGNAL]
        for title, audio in (("Conversion Wrap", "Copy"), ("Conversion Audio", "AAC (CPU)")):
            row = by_title[title]
            observation = row["RustPlaybackDiagnostics"]
            assert observation["LastFragmentWaitMs"] >= 0 and not observation["LastFragmentError"]
            assert observation["LastSuccessfulJob"]["VideoEncode"] == "Copy"
            assert observation["LastSuccessfulJob"]["Audio"] == audio
            assert row["TranscodingInfo"]["TranscodeReasons"]
        output = evidence / "admin"
        output.mkdir()
        with chromium(args.chromium, work, output, admin.origin) as browser:
            web_login(browser, admin)
            until("Admin did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
            browser.invoke("Page.navigate", url=admin.origin + "/web/#/dashboard")
            until("Stock Dashboard did not show active playback", lambda: browser.js(
                "document.body.innerText.includes('Conversion Audio') && document.body.innerText.includes('Signal')"))
            browser.snap(output / "stock-dashboard.png")
            browser.invoke("Page.navigate", url=admin.origin + "/web/server-diagnostics.html")
            until("The diagnostics page did not render the live stages", lambda: browser.js(
                "document.body.innerText.includes('Conversion Audio') && document.body.innerText.includes('AAC (CPU)')"
                " && document.body.innerText.includes('Direct Stream') && document.body.innerText.includes('Software')"))
            browser.snap(output / "diagnostics.png")
            for player in players.values():
                player.commands(("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": 900, "y": 85}))
                player.click('button[aria-label="Back"]')
            until("Stopped playback still appeared as active", lambda: not admin.call("/Sessions"))
            if args.vaapi_device:
                hardware = admin.call("/ServerDiagnostics")["Playback"]["Hardware"]
                assert hardware["Device"] == str(args.vaapi_device) and hardware["H264ScaleEncodeProbe"]
                item = movies[SIGNAL]
                offer = negotiate(viewer, item, **FORCE_VIDEO)
                _, _, init, first = activate(viewer.origin, offer)
                fragment = work / "qa-hardware.mp4"
                with fragment.open("wb") as asset:
                    for url in (init, first):
                        with urlopen(url, timeout=10) as response:
                            asset.write(response.read())
                decoded = subprocess.run(["ffmpeg", "-v", "error", "-i", str(fragment), "-map", "0:v:0",
                                          "-frames:v", "2", "-f", "null", "-"], check=True, capture_output=True)
                assert not decoded.stderr
                record = {"ItemId":item, "MediaSourceId":item, "PlaySessionId":offer["PlaySessionId"],
                          "PositionTicks":0, "PlayMethod":"Transcode"}
                viewer.call("/Sessions/Playing", record)
                observed = admin.call("/ServerDiagnostics")["Sessions"][0]["RustPlaybackDiagnostics"]
                assert observed["LastSuccessfulJob"]["VideoEncode"] == "h264_vaapi"
                current["HardwareJob"] = observed
                until("Admin page did not render the real hardware job", lambda: browser.js(
                    "document.body.innerText.includes('h264_vaapi') && document.body.innerText.includes('/dev/dri/render')"))
                browser.snap(output / "hardware.png")
                viewer.call("/Sessions/Playing/Stopped", record)
    return current


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--vaapi-device", type=Path)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="playback-dashboard-") as scratch:
        work = Path(scratch)
        data, media = work / "db", work / "media"
        prepare(media)
        web = stage_web(work)
        create_accounts(args.binary, data, admin=True)
        serve_args = ("--vaapi-device", str(args.vaapi_device)) if args.vaapi_device else ()
        with rust_server(args.binary, listen_port(), data, media / "Movies", web, evidence,
                         serve_args=serve_args) as admin:
            result = exercise(args, work, evidence, admin)
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
