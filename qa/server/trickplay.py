# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Check chapter jumps and real trickplay pixels against Rust and pinned Jellyfin."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from io import BytesIO
import os
from pathlib import Path
import shlex
import shutil
import tempfile
from urllib.parse import urlencode

from PIL import Image
from episodes import tree
from growing_ts import stage_web
from native_quality import Desktop
from flow_desktop import Candidate, wait_for
from remux import read
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal,
    create_accounts, expect_status, fixture, listen_port, rust_server, signal_item, until,
    upstream, web_login,
)

LENGTH = 66
COLORS = ("red", "green", "blue")
CHAPTERS = ("Lantern", "Crossing", "Platform")


def movie(path, work, colors=COLORS, starts=(0, 10, 20)):
    metadata = work / "chapters.ffmetadata"
    metadata.write_text(";FFMETADATA1\n" + "".join(
        f"[CHAPTER]\nTIMEBASE=1/1000\nSTART={a*1000}\nEND={b*1000}\ntitle={name}\n"
        for a, b, name in zip(starts, (*starts[1:], LENGTH), CHAPTERS)))
    fixture.render(
        *[arg for index, color in enumerate(colors)
          for arg in ("-f", "lavfi", "-i",
                      f"color=c={color}:s=320x180:r=18:d={(*starts[1:], LENGTH)[index] - starts[index]}")],
        "-f", "lavfi", "-i", "sine=frequency=420:sample_rate=48000",
        "-i", str(metadata), "-filter_complex", "[0:v][1:v][2:v]concat=n=3:v=1:a=0[v]",
        "-map", "[v]", "-map", "3:a", "-map_chapters", "4", "-t", str(LENGTH), "-c:a", "aac",
        "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2", "-pix_fmt", "yuv420p",
        "-g", "18", "-movflags", "+faststart", str(path),
    )


def primary(pixel, color):
    channels = {"red": 0, "green": 1, "blue": 2}
    channel = channels[color]
    return pixel[channel] > 72 and all(pixel[channel] > value + 55 for i, value in enumerate(pixel[:3]) if i != channel)


def pixels(tile, layout, cells):
    image = Image.open(BytesIO(tile)).convert("RGB")
    w, h = layout["Width"], layout["Height"]
    columns, rows = layout["TileWidth"], layout["TileHeight"]
    assert image.size == (w * columns, h * rows), image.size
    for cell, color in cells:
        pixel = image.getpixel((w * (cell % columns) + w // 2, h * (cell // columns) + h // 2))
        assert primary(pixel, color), (cell, color, pixel)


def paths(server, item):
    info = server.call(f"/Items/{item}?Fields=Chapters,Trickplay")
    assert [(c["Name"], c["StartPositionTicks"]) for c in info["Chapters"]] == [
        (name, seconds * 10_000_000) for name, seconds in zip(CHAPTERS, (0, 10, 20))
    ]
    sizes = info["Trickplay"][item]
    width = min(sizes, key=int)
    layout = sizes[width]
    return f"/Videos/{item}/Trickplay/{width}/", layout


def tool_counter(work):
    tools = work / "bin"
    tools.mkdir()
    count = work / "tiles"
    command = tools / "ffmpeg"
    command.write_text(f"""#!/bin/sh
for arg do
    if [ "$arg" = image2pipe ]; then
        printf '\n' >> {shlex.quote(str(count))}
        sleep 0.2
        break
    fi
done
exec {shlex.quote(shutil.which("ffmpeg"))} "$@"
""")
    command.chmod(0o700)
    count.touch()
    return {**os.environ, "PATH": str(tools) + os.pathsep + os.environ["PATH"]}, count


def web_first(args, work, server, item, count, *, show=None):
    start_count = count.read_bytes().count(b"\n")
    with tempfile.TemporaryDirectory(prefix="jfthumbnails-") as temporary:
        alias = Path(temporary) / "run"
        alias.symlink_to(work, target_is_directory=True)
        with chromium(args.chromium, alias, work, server.origin, temporary=alias) as browser:
            web_login(browser, server)
            if show is None:
                browser.open_movie(item, SIGNAL)
                browser.click(".btnPlayOrResume, .btnPlay")
            else:
                browser.click("a", text="Shows")
                browser.click(f"a[href*='{show['series']}']", text="Night Shift")
                browser.click(f"a[href*='{show['season']}']", text="Season 1")
                browser.click(f".listItem[data-id='{item}'] .listItemImageButton")
            until("Web never presented video", lambda: (browser.time() or 0) > .25)
            assert count.read_bytes().count(b"\n") == start_count, "opening playback must not generate a tile"
            for seconds, color in ((13, "green"), (24, "blue")):
                browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=850, y=746)
                slider = until("Seek slider did not show", lambda: browser.js("""
                    [...document.querySelectorAll('.osdPositionSlider')].find(e=>e.checkVisibility())
                        ?.getBoundingClientRect().toJSON()
                """))
                x = slider["left"] + slider["width"] * seconds / LENGTH
                browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=x,
                               y=slider["top"] + slider["height"] / 2)

                def rendered():
                    thumb = browser.js("""
                        [...document.querySelectorAll('.chapterThumbWrapper')]
                            .find(e => e.checkVisibility() && e.style.backgroundImage)
                            ?.getBoundingClientRect().toJSON()
                    """)
                    if thumb and thumb["width"] > 0:
                        frame = work / "web-preview.png"
                        browser.snap(frame)
                        with Image.open(frame) as image:
                            return primary(image.getpixel((int(thumb["left"] + thumb["width"] / 2),
                                                           int(thumb["top"] + thumb["height"] / 2))), color)
                    return False

                until(f"Stock Web did not display the {color} preview", rendered, timeout=15)
            assert browser.time() < 10, "hover must leave the playback position alone"
            assert count.read_bytes().count(b"\n") == start_count + 1
            browser.click('button[aria-label="Next chapter"]')
            until("Stock Web did not jump to the embedded chapter",
                  lambda: 10 <= (browser.time() or 0) < 12)


def rust_http(server, source, work, count, item):
    route, layout = paths(server, item)
    query = urlencode({"Version": layout["JellyfinRustVersion"]})

    def request(suffix, extra=query):
        return read(server.origin + route + suffix + "?" + extra, Authorization=server.auth)

    assert layout["ThumbnailCount"] == 7 and layout["Interval"] == 10000, layout
    manifest = request("tiles.m3u8").decode()
    assert "#EXT-X-TILES:RESOLUTION=320x180,LAYOUT=3x2,DURATION=10" in manifest
    assert "#EXTINF:60," in manifest and "#EXTINF:10," in manifest
    access_count = count.read_bytes().count(b"\n")
    with ThreadPoolExecutor(max_workers=4) as clients:
        copies = list(clients.map(lambda _: request("1.jpg"), range(4)))
    assert all(tile == copies[0] for tile in copies)
    assert count.read_bytes().count(b"\n") == access_count + 1, "requests must coalesce"
    pixels(copies[0], layout, [(0, "blue")])
    listed_tile = next(line for line in manifest.splitlines() if line.startswith("1.jpg?"))
    assert read(server.origin + route + listed_tile) == copies[0], "manifest URI must be usable"
    before = request("0.jpg")
    pixels(before, layout, [(0, "red"), (1, "green"), (2, "blue"), (3, "blue")])
    versions = server.call(f"/Items/{item}?Fields=MediaSources")["MediaSources"]
    alternate, = [version["Id"] for version in versions if version["Id"] != item]
    alternate_detail = server.call(f"/Items/{alternate}?Fields=Chapters,Trickplay")
    assert [chapter["StartPositionTicks"] for chapter in alternate_detail["Chapters"]] == [
        0, 70_000_000, 170_000_000,
    ]
    alternate_layout = alternate_detail["Trickplay"][alternate]["320"]
    alternate_query = urlencode({"MediaSourceId": alternate, "Version": alternate_layout["JellyfinRustVersion"]})
    pixels(request("0.jpg", alternate_query), alternate_layout, [(0, "blue")])
    expect_status(404, request, "2.jpg")
    expect_status(401, read, server.origin + route + "0.jpg")
    viewer = fixture.Server(int(server.origin.rsplit(":", 1)[1]))
    owner = viewer.sign_in(OBSERVER, OBSERVER_PASSWORD)
    show_library = next(row["Id"] for row in server.call("/UserViews")["Items"] if row["Name"] == "Shows")
    server.call(f"/Users/{owner}/Policy", {"EnableAllFolders": False, "EnabledFolders": [show_library]})
    for endpoint in ("tiles.m3u8", "0.jpg"):
        expect_status(404, viewer.call, route + endpoint)
    episode = viewer.call("/Items?Recursive=true&IncludeItemTypes=Episode")["Items"][0]["Id"]
    expect_status(404, request, "0.jpg", query + "&MediaSourceId=" + episode)
    show_tiles = viewer.call(f"/Items/{episode}?Fields=Trickplay")["Trickplay"][episode]["320"]
    assert show_tiles["ThumbnailCount"] > 0
    pixels(viewer.call(f"/Videos/{episode}/Trickplay/320/0.jpg"), show_tiles, [])
    replacement = work / "replacement.mp4"
    movie(replacement, work, ("blue", "red", "green"))
    replacement.replace(source)
    expect_status(409, request, "0.jpg")
    server.call("/Library/Refresh", {})
    until("New media version did not index", lambda: paths(server, item)[1]["JellyfinRustVersion"]
          != layout["JellyfinRustVersion"], timeout=40)
    expect_status(409, request, "0.jpg")
    replacement_tile = request("0.jpg", "")
    assert replacement_tile != before
    pixels(replacement_tile, layout, [(0, "blue"), (1, "red"), (2, "green")])


def desktop(args, run, server, *, check_alternate=False):
    with ExitStack() as stack:
        player = Candidate(stack, args.desktop, run, (1280, 900), server.origin)
        client = Desktop(player, None, from_library=True)
        client.position(paused=False)
        client.show_controls()
        client.click("Pause")
        client.show_controls()
        seek = wait_for(lambda: next((row for row in player.snapshot()["controls"]
                                     if row["name"] == "Seek" and row["point"]), None),
                        bool, "Seek control")
        x, y, w, h = seek["bounds"]
        for secs, color in ((13, "green"), (24, "blue")):
            at = int(x + w * secs / LENGTH)
            player.window.pointer((at, y + h / 2))

            def preview_visible():
                with Image.open(BytesIO(player.screenshot())) as image:
                    return primary(image.getpixel((at, int(y - 54))), color)

            until(f"Desktop {color} preview did not render", preview_visible, timeout=12)
        client.click("Chapters")
        client.click("Crossing", group="Chapters")
        client.position(paused=True, near=10_000)
        client.show_controls()
        client.click("Chapters")
        client.click("Platform", group="Chapters")
        client.position(paused=True, near=20_000)
        if check_alternate:
            client.show_controls()
            client.click("Back", group="header")
            client.click("Version", group="Playback options")
            client.click("Alternate", group="Version")
            client.click("Play")
            client.position(paused=False)
            client.show_controls()
            client.click("Pause")
            client.click("Chapters")
            client.click("Crossing", group="Chapters")
            client.position(paused=True, near=7_000)


def prepare_stock(server, item):
    library = next(row for row in server.call("/Library/VirtualFolders") if row["Name"] == "Movies")
    options = library["LibraryOptions"]
    options["EnableTrickplayImageExtraction"] = True
    server.call("/Library/VirtualFolders/LibraryOptions", {
        "Id": library["ItemId"], "LibraryOptions": options,
    })
    task = next(task for task in server.call("/ScheduledTasks") if task["Key"] == "RefreshTrickplayImages")
    server.call("/ScheduledTasks/Running/" + task["Id"], method="POST")
    until("Pinned generated no trickplay", lambda: server.call(f"/Items/{item}?Fields=Trickplay").get("Trickplay"),
          timeout=100)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--desktop", type=Path)
    parser.add_argument("--pinned", action="store_true")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="trickplay-", dir=WORK) as temporary:
        work = Path(temporary)
        media = work / "media"
        fixture.make_assets(media)
        source = next((media / "Movies").rglob("Signal*.mp4"))
        movie(source, work)
        if args.pinned:
            with upstream(work, media, prepared=True) as (server, _):
                item = signal_item(server)["Id"]
                prepare_stock(server, item)
                assert args.desktop is not None
                desktop(args, work, server)
            print("Linux Desktop read pinned stock tiles, displayed two previews and jumped while paused")
        else:
            alternate = source.with_stem(source.stem + " - Alternate")
            movie(alternate, work, ("blue", "green", "red"), (0, 7, 17))
            movie(next((media / "Shows").rglob("*S01E02.mp4")), work)
            web = stage_web(work)
            data = work / "db"
            create_accounts(args.server, data, admin=True)
            env, count = tool_counter(work)
            with rust_server(args.server, listen_port(), data, media / "Movies", web, work,
                             shows=media / "Shows", env=env) as server:
                server.sign_in()
                item = signal_item(server)["Id"]
                show = tree(server)
                episode = show["Departure"]
                route = f"/Shows/{show['series']}/Episodes?StartItemId={episode}&Limit=1"
                unrequested, = server.call(route)["Items"]
                assert not unrequested.get("Trickplay")
                episode_row, = server.call(route + "&Fields=Chapters,MediaSources,Trickplay")["Items"]
                assert episode_row["Id"] == episode
                assert episode_row["Trickplay"] == server.call(f"/Items/{episode}")["Trickplay"]
                assert episode_row["Trickplay"][episode]["320"]["ThumbnailCount"] == 7
                web_first(args, work, server, item, count)
                web_first(args, work, server, episode, count, show=show)
                if args.desktop:
                    desktop(args, work, server, check_alternate=True)
                rust_http(server, source, work, count, item)
            print("Rust tiles, lazy first Web scrub, ACLs, single-flight and source replacement passed")


if __name__ == "__main__":
    main()
