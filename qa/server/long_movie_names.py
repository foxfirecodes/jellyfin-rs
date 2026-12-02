# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replay long but valid movie names in the Docker image."""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from urllib.request import Request, urlopen
from uuid import uuid4

from docker_image import docker
from library_scan import queue_scan, task
from movie_poster import image, paint, pictured
from scan_outcomes import assert_status, outcome
from smoke import WORK, chromium, cleanup_on_signal, fixture, queue_media_refresh, until, web_login


PAINTED = "Boundary Painted"
BARE_PREFIX = "Multibyte Bare "
UNREADABLE = "Unreadable Art"
NEIGHBOR = "Neighbor"
REFRESHED = "Long movie refreshed successfully"


def named(directory, stem):
    folder = directory / stem
    folder.mkdir()
    return folder / (stem + ".mkv")


def matching(server, name):
    return next((item for item in server.call("/Items?Recursive=true&IncludeItemTypes=Movie")["Items"]
                 if item["Name"] == name), None)


def details(server, item):
    return server.call(f"/Items/{item}")


def ready(server):
    try:
        return server.call("/System/Info/Public")
    except OSError:
        return None


def state(name):
    running, restarts, oom, status = docker(
        "inspect", "--format", "{{.State.Running}} {{.RestartCount}} {{.State.OOMKilled}} {{.State.ExitCode}}",
        name, capture_output=True).stdout.strip().split()
    return {"running": running == "true", "restarts": int(restarts), "oom_killed": oom == "true",
            "exit_code": int(status)}


@contextmanager
def container(args, mounts, label, stopped):
    name = f"jellyfin-long-names-qa-{uuid4().hex[:10]}"
    try:
        docker("run", "-d", "--pull", "never", "--name", name, "--user", f"{os.getuid()}:{os.getgid()}",
               "-p", "127.0.0.1::8096", "-e", "JELLYFIN_RS_LOG=debug", *mounts, args.image,
               "serve", "--listen", "0.0.0.0:8096", "--movies", "/library/Movies", stdout=subprocess.DEVNULL)
        port = int(docker("port", name, "8096/tcp", capture_output=True).stdout.strip().rsplit(":", 1)[1])
        server = fixture.Server(port)
        public = until("The image did not start", lambda: ready(server), timeout=25)
        server.sign_in()
        until("The startup scan did not finish", lambda: task(server)["State"] == "Idle", timeout=60)
        yield server, name, public["Id"]
    finally:
        with (args.evidence / f"{label}.log").open("w") as log:
            subprocess.run(["docker", "logs", name], stdout=log, stderr=log, check=False, timeout=10)
        try:
            docker("stop", "--time", "8", name, stdout=subprocess.DEVNULL)
            stopped[label] = state(name)
        finally:
            subprocess.run(["docker", "rm", "-f", name], stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, check=False, timeout=15)


def check_movie(server, item, file):
    sources = server.call(f"/Items/{item}/PlaybackInfo")["MediaSources"]
    source, = sources
    assert source["SupportsDirectPlay"] and source["Container"] == "mkv", sources
    request = Request(f"{server.origin}/Videos/{item}/stream.mkv?Static=true",
                      headers={"Authorization": server.auth, "Range": "bytes=0-63"})
    with urlopen(request, timeout=10) as response, file.open("rb") as media:
        assert response.status == 206 and response.read() == media.read(64)


def artwork(server, item, primary, backdrops):
    row = details(server, item)
    tag = row["ImageTags"].get("Primary")
    poster = image(server, item, tag, width=None)
    assert poster["status"] == (200 if primary else 404)
    if primary:
        assert tag and poster["color"] == primary
    else:
        assert not tag
    assert len(row["BackdropImageTags"]) == len(backdrops)
    for index, (tag, color) in enumerate(zip(row["BackdropImageTags"], backdrops)):
        assert image(server, item, tag, kind=f"Backdrop/{index}", width=None)["color"] == color
    assert image(server, item, None, kind=f"Backdrop/{len(backdrops)}", width=None)["status"] == 404
    return row


def browser_flow(args, server, work, item, tag):
    with chromium(args.browser, work, args.evidence, server.origin) as browser:
        web_login(browser, server)
        until("Stock Web did not load Home", lambda: browser.js("location.hash.startsWith('#/home')"))
        browser.open_movie(item, PAINTED)
        pictured(browser, item, tag, args.evidence / "poster.png", "lime")
        browser.click(".btnPlayOrResume, .btnPlay")
        seconds = until("Stock Web did not present advancing video",
                        lambda: value if (value := browser.time() or 0) > 1 else None)
        frames = browser.js("document.querySelector('video').getVideoPlaybackQuality().totalVideoFrames")
        assert frames > 2
        method = until("Stock Web did not report its play method", lambda: browser.js("true") and next(
            (row["method"] for row in browser.network if row["path"] == "/Sessions/Playing"
             and row.get("method")), None))
        browser.snap(args.evidence / "playing.png")
        return {"seconds": seconds, "decoded_frames": frames, "play_method": method}


def exercise(args, work):
    media, data, transcodes = (work / name for name in ("library", "data", "transcodes"))
    movies = media / "Movies"
    movies.mkdir(parents=True)
    data.mkdir()
    transcodes.mkdir()
    painted = named(movies, PAINTED.ljust(246, "a"))
    remaining = 251 - len(BARE_PREFIX)
    bare = named(movies, BARE_PREFIX + "é" * (remaining // 2) + "x" * (remaining % 2))
    assert len(os.fsencode(painted.name)) == 250 and len(os.fsencode(bare.name)) == 255
    assert len(bare.name) < 255
    fixture.render("-f", "lavfi", "-i", "testsrc2=s=160x90:r=15",
                   "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000", "-t", "10",
                   "-c:v", "libx264", "-preset", "ultrafast", "-threads", "1", "-c:a", "aac", str(painted))
    original = painted.read_bytes()
    shutil.copyfile(painted, bare)
    nfo = painted.parent / "movie.nfo"
    nfo.write_text(f"<movie><title>{PAINTED}</title></movie>")
    paint(painted.parent / "poster.png", "red")
    paint(painted.parent / "folder.png", "lime")
    paint(painted.parent / "backdrop.png", "blue", size="320x180")
    paint(painted.parent / "backdrop2.png", "red", size="320x180")
    denied = named(movies, UNREADABLE)
    shutil.copyfile(painted, denied)
    blocked = denied.parent / f"{UNREADABLE}-poster.png"
    paint(blocked, "red")
    paint(denied.parent / "folder.png", "lime")
    mounts = [
        "--mount", f"type=bind,source={data},target=/data",
        "--mount", f"type=bind,source={transcodes},target=/transcodes",
        "--mount", f"type=bind,source={media},target=/library,readonly",
    ]
    docker("run", "--rm", "-i", "--pull", "never", "--user", f"{os.getuid()}:{os.getgid()}",
           *mounts, args.image, "add-user", "--admin", fixture.USER,
           input=fixture.PASSWORD + "\n", stdout=subprocess.DEVNULL)
    blocked.chmod(0)
    states, stopped = {}, {}
    web = None
    backdrops = [] if args.baseline else ["blue", "red"]
    try:
        with container(args, mounts, "first", stopped) as (server, name, server_id):
            first, empty, denied_id = (matching(server, title)["Id"] for title in (PAINTED, bare.stem, UNREADABLE))
            artwork(server, first, None if args.baseline else "red", backdrops)
            artwork(server, empty, None, [])
            artwork(server, denied_id, None, [])
            check_movie(server, first, painted)
            check_movie(server, empty, bare)
            states["startup"] = state(name)

            (painted.parent / "poster.png").unlink()
            nfo.write_text(f"<movie><title>{PAINTED}</title><plot>{REFRESHED}</plot></movie>")
            queue_media_refresh(server, first)
            until("Explicit item refresh did not publish the revised NFO",
                  lambda: details(server, first)["Overview"] == REFRESHED)
            row = artwork(server, first, None if args.baseline else "lime", backdrops)
            states["after_refresh"] = state(name)

            neighbor = named(movies, NEIGHBOR)
            shutil.copyfile(painted, neighbor)
            paint(neighbor.parent / f"{NEIGHBOR}-poster.png", "blue")
            paint(neighbor.parent / "poster.png", "red")
            previous = task(server).get("LastExecutionResult")
            queue_scan(server)
            scan = until("The new library scan did not finish", lambda: outcome(server, previous))
            assert_status(scan, "Completed")
            neighbor_id = matching(server, NEIGHBOR)["Id"]
            artwork(server, neighbor_id, "blue", [])
            check_movie(server, neighbor_id, neighbor)
            assert matching(server, PAINTED)["Id"] == first
            states["after_scan"] = state(name)
            if args.browser:
                web = browser_flow(args, server, work, first, row["ImageTags"]["Primary"])
        assert not list(transcodes.iterdir())
        with container(args, mounts, "restart", stopped) as (server, name, restored):
            assert restored == server_id
            assert matching(server, PAINTED)["Id"] == first
            assert matching(server, bare.stem)["Id"] == empty
            assert matching(server, NEIGHBOR)["Id"] == neighbor_id
            artwork(server, first, None if args.baseline else "lime", backdrops)
            artwork(server, empty, None, [])
            check_movie(server, first, painted)
            states["restart"] = state(name)
        assert not list(transcodes.iterdir())
    finally:
        blocked.chmod(0o600)

    assert all(path.read_bytes() == original for path in (painted, bare, denied, neighbor))
    log = (args.evidence / "first.log").read_text()
    startup, separator, scan_log = log.partition("Validating media library")
    assert separator and "Library scan complete" in scan_log
    errno = "File name too long (os error 36)"
    assert (startup.count(errno), scan_log.count(errno)) == ((6, 4) if args.baseline else (0, 0))
    assert "Permission denied (os error 13)" in log
    assert all(row == {"running": True, "restarts": 0, "oom_killed": False, "exit_code": 0}
               for row in states.values()), states
    assert all(row == {"running": False, "restarts": 0, "oom_killed": False, "exit_code": 0}
               for row in stopped.values()), stopped
    return {"image": args.image, "filename_bytes": [len(os.fsencode(file.name)) for file in (painted, bare)],
            "explicit_item_refresh": "published", "scan": scan["Status"], "neighbor_indexed": True,
            "unchanged_item_ids_after_restart": True, "media_unchanged": True,
            "poster_after_refresh": None if args.baseline else "lime",
            "backdrops": backdrops, "artwork_errno_36": log.count(errno), "permission_diagnostic": True,
            "running": states, "stopped": stopped, "stock_web": web}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image")
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--baseline", action="store_true")
    parser.add_argument("--browser")
    args = parser.parse_args()
    args.evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="long-movie-names-", dir=WORK) as scratch:
        result = exercise(args, Path(scratch))
    (args.evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
