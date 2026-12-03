# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Check artwork ownership, rendered pixels and the Home opt-out in bundled Web."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
from urllib.parse import urlsplit

from PIL import Image

from episodes import report_stop
from growing_ts import stage_web
from smoke import ROOT, WORK, chromium, cleanup_on_signal, create_accounts, fixture, listen_port, rust_server, until, web_login

PREFERENCE = "useEpisodeImagesInNextUpAndResume"
RESUME = 900_000_000
EPISODE = (220, 44, 32)
THUMB = (212, 180, 28)
BACKDROP = (33, 82, 221)
POSTER = (160, 39, 192)
MOVIE = (27, 155, 73)


def assets(work):
    seed = work / "clip.mp4"
    fixture.render("-f", "lavfi", "-i", "color=c=black:s=160x90:r=5", "-t", "360",
                   "-c:v", "libx264", "-threads", "1", "-movflags", "+faststart", str(seed))
    media = work / "media"

    def picture(path, color, wide):
        Image.new("RGB", (320, 180) if wide else (240, 360), color).save(path)

    for name, kind, color, episode in [
        ("Backdrop Station", "backdrop", BACKDROP, 1),
        ("Thumb Station", "thumb", THUMB, 0),
        ("Queue Station", "backdrop", BACKDROP, 2),
        ("Poster Station", "poster", POSTER, 0),
        ("Quiet Station", None, None, 1),
    ]:
        show = media / "Shows" / name
        season = show / "Season 01"
        season.mkdir(parents=True)
        if kind:
            picture(show / f"{kind}.png", color, kind != "poster")
        for number in (1, 2):
            stem = season / f"{name} S01E{number:02d}"
            shutil.copyfile(seed, stem.with_suffix(".mp4"))
            if number == episode:
                picture(stem.with_name(stem.name + "-thumb.png"), EPISODE, True)
    movies = media / "Movies"
    movies.mkdir()
    shutil.copyfile(seed, movies / "Field Notes.mp4")
    picture(movies / "Field Notes-poster.png", MOVIE, False)
    return media


def seed_home(server):
    user = server.sign_in()
    library = server.call("/Items?Recursive=true&IncludeItemTypes=Movie,Series,Episode")["Items"]
    shows = {row["Name"]: row["Id"] for row in library if row["Type"] == "Series"}
    episodes = {(row["SeriesName"], row["IndexNumber"]): row["Id"] for row in library if row["Type"] == "Episode"}
    movie, = [row["Id"] for row in library if row["Type"] == "Movie"]
    for title in ("Backdrop Station", "Thumb Station", "Quiet Station", "Queue Station", "Poster Station"):
        item = episodes[title, 1]
        if title in ("Queue Station", "Poster Station"):
            server.call(f"/UserPlayedItems/{item}", method="POST")
        else:
            report_stop(server, item, RESUME)
    report_stop(server, movie, RESUME)
    return user, shows, episodes, movie


def rendered(browser, work, rail, item, owner=None, kind=None, color=None):
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=2, y=2)

    def read_card():
        return browser.js(f"""(() => {{
            const card = [...document.querySelectorAll('.card[data-id="{item}"]')].find(e =>
                e.checkVisibility() && e.closest('.verticalSection')?.querySelector('h2')?.textContent.trim() === {json.dumps(rail)});
            const art = card?.querySelector('.cardImageContainer');
            if (!art) return null;
            art.scrollIntoView({{block: 'center', inline: 'center'}});
            const bounds = art.getBoundingClientRect();
            return {{source: getComputedStyle(art).backgroundImage, lazy: art.dataset.src ?? '',
                    point: [bounds.x + bounds.width * .5, bounds.y + bounds.height * .23]}};
        }})()""")

    def ready():
        entry = read_card()
        if not entry:
            return None
        if owner is None:
            return entry if not entry["lazy"] and entry["source"] == "none" else None
        if entry["source"].startswith('url("'):
            path = urlsplit(entry["source"][5:-2]).path.lower()
            if path.startswith(f"/items/{owner.lower()}/images/{kind.lower()}"):
                return entry
        return None

    until(f"Wrong artwork owner/type on {rail}: {read_card()}", ready)
    if color is None:
        return

    actual = None

    def visible_pixels():
        nonlocal actual
        entry = ready()
        if entry is None:
            return None
        browser.snap(work / "sample.png")
        with Image.open(work / "sample.png") as shot:
            actual = shot.convert("RGB").getpixel(tuple(map(round, entry["point"])))
        return actual if max(abs(c - e) for c, e in zip(actual, color)) < 24 else None

    try:
        until(f"Wrong rendered artwork pixels on {rail}", visible_pixels)
    except AssertionError as error:
        requests = [entry["status"] for entry in browser.network
                    if entry["path"].lower().startswith(f"/items/{owner.lower()}/images/{kind.lower()}")]
        raise AssertionError(f"{error}. Expected {color}, saw {actual}, image responses {requests}") from None


def home(browser, work, shows, episodes, movie, enabled):
    resume = "Continue Watching"
    next_up = "Next Up"
    for rail, title, number in ((resume, "Backdrop Station", 1), (next_up, "Queue Station", 2)):
        item = episodes[title, number]
        owner, kind, color = (item, "Primary", EPISODE) if enabled else (shows[title], "Backdrop", BACKDROP)
        rendered(browser, work, rail, item, owner, kind, color)
    rendered(browser, work, resume, episodes["Thumb Station", 1], shows["Thumb Station"], "Thumb", THUMB)
    rendered(browser, work, next_up, episodes["Poster Station", 2], shows["Poster Station"], "Primary", POSTER)
    quiet = episodes["Quiet Station", 1]
    if enabled:
        rendered(browser, work, resume, quiet, quiet, "Primary", EPISODE)
    else:
        rendered(browser, work, resume, quiet)
    rendered(browser, work, resume, movie, movie, "Primary", MOVIE)
    poster = shows["Poster Station"]
    rendered(browser, work, "Recently Added in Shows", poster, poster, "Primary", POSTER)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--web", type=Path, help="Test Web assets extracted from an already built server image")
    parser.add_argument("--chromium", default="chromium")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="episode-art-") as scratch:
        work = Path(scratch)
        media = assets(work)
        if args.web:
            web = args.web.resolve()
        else:
            web = stage_web(work)
            subprocess.run(["perl", ROOT / "server/web/home-episode-images.pl", web], check=True)
        data = work / "data"
        create_accounts(args.server, data)
        with rust_server(args.server, listen_port(), data, media / "Movies", web, work, shows=media / "Shows") as server:
            user, shows, episodes, movie = seed_home(server)
            prefs = f"/DisplayPreferences/usersettings?userId={user}&client=emby"
            assert server.call(prefs)["CustomPrefs"][PREFERENCE] == "true"
            with chromium(args.chromium, work, work, server.origin, final_snapshot=False) as browser:
                web_login(browser, server)
                home(browser, work, shows, episodes, movie, True)
                browser.click("button:has(.MuiAvatar-root), button.headerUserButton")
                browser.click("button, [role=menuitem]", text="Settings")
                browser.click("a", text="Display")
                checkbox = "[...document.querySelectorAll('label')].find(e => e.checkVisibility() && e.textContent.includes('Use episode images'))"
                until("Display did not show the enabled default", lambda:
                      browser.js(f"({checkbox})?.querySelector('input').checked") is True)
                browser.select(checkbox)
                browser.click('button[type="submit"]', text="Save")
                until("Display did not save explicit Off", lambda:
                      server.call(prefs)["CustomPrefs"][PREFERENCE] == "false")
            with chromium(args.chromium, work, work, server.origin, final_snapshot=False) as browser:
                web_login(browser, server)
                home(browser, work, shows, episodes, movie, False)
    print("Bundled Web Home artwork ownership, rendered colors, movie/group controls and persisted explicit Off passed")


if __name__ == "__main__":
    main()
