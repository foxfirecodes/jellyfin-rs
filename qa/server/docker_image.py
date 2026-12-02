# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Exercise the deployment image and Compose example with disposable media and Traefik."""

import argparse
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import re
import ssl
import subprocess
import tempfile
import uuid
from urllib.request import HTTPSHandler, Request, build_opener, install_opener, urlopen

from syncplay import SyncTrace, control, menu, mouse, position
from library_scan import stop, task
from named_libraries import add_from_web, dashboard, episode, library_views, prepare_anime
from remux import scratch_empty
from smoke import (
    ROOT, SIGNAL, WORK, chromium, cleanup_on_signal, fixture, render_assets,
    resume_position, signal_item, until,
)


def docker(*args, **kwargs):
    return subprocess.run(["docker", *args], text=True, check=True, timeout=80, **kwargs)


def snapshot(media):
    files = {}
    for path in sorted(media.rglob("*")):
        if path.is_file():
            with path.open("rb") as source:
                files[str(path.relative_to(media))] = hashlib.file_digest(source, "sha256").hexdigest()
    return files


def replay(args, work, stack):
    media = work / "media"
    movie = render_assets(media, False)
    prepare_anime(media)
    beacon = media / "Movies/Beacon.mkv"
    fixture.render("-f", "lavfi", "-i", "testsrc2=s=320x180:r=15",
                   "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
                   "-t", "35", "-c:v", "mpeg4", "-g", "30", "-bf", "0",
                   "-c:a", "aac", "-pix_fmt", "yuv420p", beacon)
    original = snapshot(media)
    data, transcodes = work / "data", work / "transcodes"
    data.mkdir()
    transcodes.mkdir()
    project = "jellyfin-image-qa-" + uuid.uuid4().hex[:10]
    proxy = project + "-proxy"
    env = {
        **os.environ, "JELLYFIN_IMAGE": args.image, "JELLYFIN_DATA": str(data),
        "JELLYFIN_TRANSCODES": str(transcodes), "JELLYFIN_MEDIA": str(media),
        "JELLYFIN_UID": str(os.getuid()), "JELLYFIN_GID": str(os.getgid()),
        "JELLYFIN_HOSTNAME": "localhost", "TRAEFIK_NETWORK": project,
        "TRAEFIK_HTTPS_ENTRYPOINT": "websecure",
    }

    def compose(*command, **kwargs):
        return docker("compose", "--env-file", "/dev/null", "-p", project,
                      "-f", ROOT / "server/compose.example.yaml", *command, env=env, **kwargs)

    docker("network", "create", project, stdout=subprocess.DEVNULL)
    stack.callback(docker, "network", "rm", project)
    routes = work / "routes.yml"
    # Mirror the example router on a private bridge without mounting the host Docker socket.
    routes.write_text("""http:
  routers:
    jellyfin-rs:
      rule: Host(`localhost`)
      entryPoints: [websecure]
      tls: {}
      service: jellyfin-rs
  services:
    jellyfin-rs:
      loadBalancer:
        servers:
          - url: http://jellyfin:8096
""")
    routes.chmod(0o644)
    stack.callback(docker, "rm", "-f", proxy)
    docker("run", "-d", "--name", proxy, "--network", project, "-p", "127.0.0.1::443",
           "--mount", f"type=bind,source={routes},target=/routes.yml,readonly", "traefik:v3.7.12",
           "--entrypoints.websecure.address=:443", "--providers.file.filename=/routes.yml",
           stdout=subprocess.DEVNULL)
    stack.callback(compose, "down", "--timeout", "15")
    compose("run", "--pull", "never", "--rm", "--no-deps", "-T", "jellyfin",
            "add-user", "--data", "/data", "--admin", fixture.USER, input=fixture.PASSWORD + "\n")
    compose("up", "-d", "--pull", "never")
    port = int(docker("port", proxy, "443/tcp", capture_output=True).stdout.strip().rsplit(":", 1)[1])
    admin = fixture.Server(port)
    admin.origin = f"https://localhost:{port}"

    def ready():
        try:
            return admin.call("/System/Info/Public")
        except OSError:
            return None

    public = until("Traefik did not reach the new server", ready, timeout=25)
    user = admin.sign_in()
    assert admin.call("/Users/Me")["Policy"]["IsAdministrator"]
    container = compose("ps", "-q", "jellyfin", capture_output=True).stdout.strip()
    image_info, = json.loads(docker("image", "inspect", args.image, capture_output=True).stdout)
    container_info, = json.loads(docker("inspect", container, capture_output=True).stdout)
    assert image_info["Architecture"] == "amd64" and image_info["Id"] == container_info["Image"]
    assert {mount["Destination"]: mount["RW"] for mount in container_info["Mounts"]} == {
        "/data": True, "/transcodes": True, "/media": False,
    }
    read_only = subprocess.run(
        ["docker", "exec", "-u", "0", container, "touch", "/media/write-check"],
        capture_output=True, text=True, timeout=10)
    assert read_only.returncode and "Read-only file system" in read_only.stderr, read_only
    assert (data / "server.db").is_file()
    versions = docker("exec", container, "sh", "-ec",
                      'command -v ffmpeg ffprobe; ffmpeg -version | head -1; ffprobe -version | head -1',
                      capture_output=True).stdout.splitlines()

    with chromium(args.chromium, work, args.evidence, admin.origin, browser_type=SyncTrace) as browser:
        browser.invoke("Security.setIgnoreCertificateErrors", ignore=True)
        dashboard(browser, admin)
        for name, kind in [("Movies", "movies"), ("Shows", "tvshows"), ("Anime", "tvshows")]:
            add_from_web(browser, f"/media/{name}", name=name, kind=kind)
            until(f"{name} did not become visible", lambda: name in library_views(admin))
            until("Library scan did not finish", lambda: task(admin)["State"] == "Idle")
        views = {name: row["Id"] for name, row in library_views(admin).items()}
        assert set(views) == {"Movies", "Shows", "Anime"}
        previous = task(admin).get("LastExecutionResult")
        requests = len(browser.network)
        browser.select("[...document.querySelectorAll('button')].find(e=>e.checkVisibility()"
                       " && e.textContent.trim().includes('Scan All Libraries'))")
        until("Stock Dashboard scan did not return 204", lambda: browser.js("true") and any(
            row["path"].lower().startswith("/scheduledtasks/running/") and row.get("status") == 204
            for row in browser.network[requests:]))
        result = until("The explicit scan did not finish", lambda: (
            scan.get("LastExecutionResult") if (scan := task(admin))["State"] == "Idle"
            and scan.get("LastExecutionResult") != previous else None))
        assert result["Status"] == "Completed", result
        assert episode(admin, views["Shows"], 1) and episode(admin, views["Anime"], 1)
        browser.snap(args.evidence / "dashboard-libraries.png")

        item = signal_item(admin)["Id"]
        path = f"/Videos/{item}/stream.mp4"
        request = Request(f"{admin.origin}{path}?Static=true&MediaSourceId={item}",
                          headers={"Authorization": admin.auth, "Range": "bytes=30-93"})
        with urlopen(request, timeout=12) as response:
            assert response.status == 206
            content_range = response.headers["Content-Range"]
            assert content_range == f"bytes 30-93/{movie.stat().st_size}"
            with movie.open("rb") as source:
                source.seek(30)
                assert response.read() == source.read(64)

        browser.invoke("Page.navigate", url=admin.origin + "/web/#/home")
        browser.open_movie(item, SIGNAL)
        menu(browser)
        control(browser, "Create a new group", within="#app-sync-play-menu")
        joined = until("WebSocket group event did not traverse Traefik", lambda: browser.js("true") and next(
            (event for event in browser.sync if event.get("Data", {}).get("Type") == "GroupJoined"), None))
        menu(browser)
        control(browser, "Leave group", within="#app-sync-play-menu")
        until("WebSocket leave event did not traverse Traefik", lambda: browser.js("true") and any(
            event.get("Data", {}).get("Type") == "GroupLeft" for event in browser.sync))

        browser.click(".btnPlayOrResume, .btnPlay")
        until("Stock Web did not play Signal", lambda: (browser.time() or 0) > 1)
        mouse(browser)
        browser.click(".osdPositionSlider", fraction=.34)
        sought = until("Stock Web did not seek", lambda: value if 110 < (value := browser.time() or 0) < 135 else None)
        browser.snap(args.evidence / "signal-direct-play.png")
        playback = stop(browser)
        saved = resume_position(admin, item)
        assert playback["method"] == "DirectPlay" and playback["position_ticks"] == saved > 0

        transcode, = admin.call("/Items?Recursive=true&IncludeItemTypes=Movie&SearchTerm=Beacon")["Items"]
        browser.invoke("Page.navigate", url=admin.origin + f"/web/#/details?id={transcode['Id']}")
        browser.click(".btnPlayOrResume, .btnPlay")
        transcode_state = until("Stock Web did not decode advancing transcoded video", lambda: (
            value if (value := position(browser)) and value["seconds"] > 2 and value["frames"] > 5 else None),
            timeout=40)
        assert any(re.search(r"/hls1/main/\d+\.(mp4|ts)$", row["path"]) and row.get("status") == 200
                   for row in browser.network)
        job_root, = transcodes.glob("remux-*")
        assert not list(data.glob("remux-*"))
        browser.snap(args.evidence / "beacon-transcode.png")
        assert stop(browser)["method"] == "Transcode"
        until("Finished transcode left scratch", lambda: scratch_empty(transcodes), timeout=25)

    compose("up", "-d", "--force-recreate", "--pull", "never")
    assert compose("ps", "-q", "jellyfin", capture_output=True).stdout.strip() != container
    assert not job_root.exists(), job_root
    assert until("Recreated server did not come back", ready, timeout=25)["Id"] == public["Id"]
    assert admin.sign_in() == user
    until("The recreated server's startup scan did not finish", lambda: task(admin)["State"] == "Idle", timeout=60)
    assert {name: row["Id"] for name, row in library_views(admin).items()} == views
    assert signal_item(admin)["Id"] == item and resume_position(admin, item) == saved
    assert snapshot(media) == original
    return {
        "image": args.image, "image_id": image_info["Id"], "architecture": image_info["Architecture"],
        "versions": versions, "server_id": public["Id"], "libraries": views, "scan_result": result,
        "websocket_event": joined, "range": content_range, "direct_seek_seconds": sought,
        "resume_ticks_after_recreate": saved, "transcode": transcode_state,
        "media_files_unchanged": len(original),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", help="Local linux/amd64 image tag")
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--chromium", default="chromium")
    args = parser.parse_args()
    args.evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    # This process makes HTTPS requests only to the loopback proxy using its generated test cert.
    install_opener(build_opener(HTTPSHandler(context=ssl._create_unverified_context())))
    with cleanup_on_signal(), ExitStack() as stack:
        work = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="docker-image-", dir=WORK)))
        result = replay(args, work, stack)
    (args.evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
