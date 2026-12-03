"""Manage a disposable, loopback-only Jellyfin 12.4 visual QA server."""

import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import time
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen


ROOT = Path(__file__).resolve().parents[2]
MEDIA = ROOT / "target" / "visual" / "fixture-media"
LABEL = "org.jellyfin-rs.visual-qa"
CONTAINER = "jellyfin-rs-visual-" + hashlib.sha256(str(ROOT).encode()).hexdigest()[:10]
IMAGE = "jellyfin/jellyfin:12.4@sha256:fea863d0cd9ec445985d9c75fc6ed64e38a1d2766cf0c250a33d553f4fc1b771"
SERVER_NAME = "Visual QA"
SIGNAL_RESUME_TICKS = 65_000_000
USER = "visual-qa"
PASSWORD = "visual-qa-fixture"
AUTH = 'MediaBrowser Client="Jellyfin Visual QA", Device="Fixture", DeviceId="visual-qa-seed", Version="1"'


def execute(*argv, **options):
    return subprocess.run(argv, check=True, text=True, **options)


def container_info(container=CONTAINER):
    inspection = subprocess.run(["docker", "inspect", "--type", "container", container],
                                capture_output=True, text=True)
    if inspection.returncode:
        if "No such" in inspection.stderr:
            return None
        raise RuntimeError(inspection.stderr.strip())
    info, = json.loads(inspection.stdout)
    if info["Config"]["Labels"].get(LABEL) != str(ROOT):
        raise RuntimeError(f"Container {container} belongs to a different environment")
    return info


def render(*args):
    execute("ffmpeg", "-hide_banner", "-loglevel", "error", "-nostdin", "-y", *args)


def artwork(directory, stem, color, size):
    width, height = size
    render("-f", "lavfi", "-i",
           f"color=c={color}:s={width}x{height},"
           "drawbox=x=iw/7:y=ih/8:w=iw*4/7:h=ih*3/4:color=white@0.27:t=fill,"
           "drawbox=x=iw/2:y=ih/5:w=iw*3/7:h=ih/3:color=black@0.4:t=fill",
           "-frames:v", "1", "-update", "1", "-threads", "1", str(directory / f"{stem}.png"))


def make_assets(media=MEDIA):
    movie = media / "Movies" / "Signal (2024)"
    show = media / "Shows" / "Night Shift"
    season = show / "Season 01"
    for directory in (movie, season):
        directory.mkdir(parents=True, exist_ok=True)
    (movie / "movie.nfo").write_text(
        "<movie><title>Signal</title><year>2024</year><plot>A visual QA fixture.</plot>\n"
        "<lockdata>true</lockdata></movie>\n")
    (show / "tvshow.nfo").write_text(
        "<tvshow><title>Night Shift</title><year>2024</year><plot>A visual QA fixture.</plot>\n"
        "<lockdata>true</lockdata></tvshow>\n")
    clips = [(movie / "Signal (2024).mp4", "0x25304d")]
    for number, (name, color) in enumerate([("Arrival", "0x275651"), ("Departure", "0x73594b"),
                                             ("Return", "0x534d67")], 1):
        stem = season / f"Night Shift S01E{number:02d}"
        stem.with_suffix(".nfo").write_text(
            f"<episodedetails><title>{name}</title><season>1</season><episode>{number}</episode>"
            "</episodedetails>\n")
        artwork(season, f"{stem.name}-thumb", color, (512, 288))
        clips.append((stem.with_suffix(".mp4"), color))
    for path, color in clips:
        if not path.exists():
            render("-f", "lavfi", "-i", f"color=c={color}:s=320x180:r=24", "-t", "18",
                   "-c:v", "libx264", "-pix_fmt", "yuv420p", "-movflags", "+faststart", str(path))
    for directory, color in [(movie, "0x25304d"), (show, "0x275651")]:
        artwork(directory, "poster", color, (320, 480))
        artwork(directory, "backdrop", color, (512, 288))
    artwork(media / "Movies", "folder", "0x25304d", (512, 288))
    artwork(media / "Shows", "folder", "0x275651", (512, 288))


class Server:
    def __init__(self, port):
        self.origin = f"http://127.0.0.1:{port}"
        self.auth = AUTH

    def call(self, route, data=None, *, method=None, content_type="application/json"):
        body = data if data is None or isinstance(data, bytes) else json.dumps(data).encode()
        request = Request(self.origin + route, body, method=method,
                          headers={"Content-Type": content_type, "Authorization": self.auth})
        with urlopen(request, timeout=12) as response:
            raw = response.read()
            return json.loads(raw) if raw and response.headers.get_content_type() == "application/json" else raw or None

    def wait_until_ready(self):
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            try:
                info = self.call("/System/Info/Public")
                version = info.get("Version")
                if version:
                    if version != "12.4.0":
                        raise RuntimeError(f"Expected Jellyfin Server 12.4, got {version}")
                    return info
            except HTTPError as error:
                if error.code != 503:
                    raise
            except (OSError, json.JSONDecodeError):
                pass
            time.sleep(0.5)
        raise RuntimeError("The visual fixture server did not become ready. Check docker logs.")

    def sign_in(self, username=USER, password=PASSWORD):
        self.auth = AUTH
        auth = self.call("/Users/AuthenticateByName", {"Username": username, "Pw": password})
        self.auth = AUTH + f', Token="{auth["AccessToken"]}"'
        return auth["User"]["Id"]

    def reset_signal_progress(self):
        self.sign_in()
        items = self.call("/Items?recursive=true&includeItemTypes=Movie&searchTerm=Signal")["Items"]
        signal = [item for item in items if item["Name"] == "Signal"]
        if len(signal) != 1:
            raise RuntimeError("Expected a single Signal movie in the visual fixture")
        self.call(f"/UserItems/{signal[0]['Id']}/UserData", {
            "PlaybackPositionTicks": SIGNAL_RESUME_TICKS, "Played": False, "PlayCount": 0,
        })

    def reset_episode_progress(self):
        self.sign_in()
        episodes = self.call("/Items?recursive=true&includeItemTypes=Episode")["Items"]
        for item in episodes:
            if item.get("SeriesName") != "Night Shift":
                continue
            played = item.get("IndexNumber") == 1
            data = {"PlaybackPositionTicks": 0, "Played": played, "PlayCount": int(played)}
            if played:
                data["LastPlayedDate"] = datetime.now(timezone.utc).isoformat()
            self.call(f"/UserItems/{item['Id']}/UserData", data)

    def seed(self):
        info = self.wait_until_ready()
        if not info["StartupWizardCompleted"]:
            self.call("/Startup/Configuration", {"ServerName": SERVER_NAME,
                                                  "UICulture": "en-US", "MetadataCountryCode": "US",
                                                  "PreferredMetadataLanguage": "en"})
            self.call("/Startup/User")
            self.call("/Startup/User", {"Name": USER, "Password": PASSWORD})
            self.call("/Startup/Complete", {})
        user_id = self.sign_in()
        if info["ServerName"] != SERVER_NAME:
            config = self.call("/System/Configuration")
            config["ServerName"] = SERVER_NAME
            self.call("/System/Configuration", config)
        known = {view["Name"] for view in self.call("/UserViews")["Items"]}
        for name, kind in [("Movies", "movies"), ("Shows", "tvshows")]:
            if name not in known:
                query = urlencode({"name": name, "collectionType": kind, "paths": f"/media/{name}",
                                   "refreshLibrary": "false"})
                self.call(f"/Library/VirtualFolders?{query}", {"LibraryOptions": {
                    "EnableRealtimeMonitor": False,
                    "EnableInternetProviders": False,
                    "DisabledMetadataFetchers": ["TheMovieDb", "The Open Movie Database"],
                    "DisabledImageFetchers": ["TheMovieDb", "TheMovieDbBackdrops"],
                }})
        self.call("/Library/Refresh", {})
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline:
            items = self.call("/Items?recursive=true&includeItemTypes=Movie,Episode")["Items"]
            movie = next((item for item in items if item["Type"] == "Movie" and item["Name"] == "Signal"), None)
            episodes = {item.get("IndexNumber"): item for item in items if item["Type"] == "Episode"}
            if movie and {1, 2, 3}.issubset(episodes):
                break
            time.sleep(0.5)
        else:
            raise RuntimeError("Jellyfin did not index the four visual fixture videos")
        for item, ticks, played in [(movie, SIGNAL_RESUME_TICKS, False), (episodes[1], 0, True),
                                     (episodes[2], 0, False), (episodes[3], 0, False)]:
            data = {"PlaybackPositionTicks": ticks, "Played": played, "PlayCount": int(played)}
            if played:
                data["LastPlayedDate"] = datetime.now(timezone.utc).isoformat()
            self.call(f"/UserItems/{item['Id']}/UserData", data)
        for item in (movie, episodes[1]):
            self.call(f"/UserFavoriteItems/{item['Id']}", {})
        route = "/DisplayPreferences/usersettings?" + urlencode({"client": "emby", "userId": user_id})
        prefs = self.call(route)
        prefs["CustomPrefs"] = {"homesection0": "smalllibrarytiles", "homesection1": "resume",
                                "homesection2": "nextup", "homesection3": "latestmedia",
                                **{f"homesection{i}": "none" for i in range(4, 10)}}
        self.call(route, prefs)
        print(f"{self.origin} · {USER} / {PASSWORD}")


def start(port, *, container=CONTAINER, media=MEDIA, readonly=True, server_port=8096, options=(), prepared=False):
    info = container_info(container)
    if info is None:
        if not prepared:
            make_assets(media)
        mount = f"type=bind,src={media},dst=/media" + (",readonly" if readonly else "")
        execute("docker", "run", "--detach", "--rm", "--name", container,
                "--label", f"{LABEL}={ROOT}", "--hostname", "visual-qa",
                "--publish", f"127.0.0.1:{port}:{server_port}",
                "--mount", mount, *options, IMAGE,
                stdout=subprocess.DEVNULL)
    else:
        binding, = info["NetworkSettings"]["Ports"].get(f"{server_port}/tcp") or [{}]
        if binding.get("HostIp") != "127.0.0.1" or binding.get("HostPort") != str(port):
            raise RuntimeError("Fixture is running on another port. Run the down command first.")
    Server(port).seed()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["up", "down"])
    parser.add_argument("--port", type=int, default=18097)
    args = parser.parse_args()
    try:
        if args.action == "up":
            start(args.port)
        elif container_info():
            execute("docker", "stop", CONTAINER)
    except (RuntimeError, OSError, subprocess.CalledProcessError) as error:
        print(f"Visual fixture: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
