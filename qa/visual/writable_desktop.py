# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Exercise library and admin interactions in the desktop app on a fresh writable fixture."""

import argparse
import base64
from contextlib import ExitStack
import json
from pathlib import Path
import subprocess
import time
from urllib.error import HTTPError

import fixture
from cleanup import cleanup_on_signal
from flow import checkpoint, matches, select
from flow_desktop import Candidate, wait_for
from visual import QAError, read_png
import writable


def control(client, **selector):
    def available(view):
        return view and any(
            matches(row, selector) and row["enabled"] and row["point"] is not None
            for row in view["controls"]
        )
    return select(wait_for(client.snapshot, available, str(selector), settle=False), selector)


def tap(client, name, **selector):
    client.act("click", control(client, name=name, **selector))


def save(client, run, name):
    (run / f"{name}.png").write_bytes(client.screenshot())
    (run / f"{name}.json").write_text(json.dumps(client.snapshot(), indent=2) + "\n")


def page(client, screen, title=None, **options):
    step = {"id": title or screen, "screen": screen, **options}
    if title:
        step["title"] = title
    return checkpoint(client, step)


def search(client, term):
    tap(client, "Search", group="header")
    client.window.xdo("key", "ctrl+a")
    client.window.xdo("type", "--clearmodifiers", "--delay", "28", "--", term)
    client.window.xdo("key", "Return")
    page(client, "browse", "Search results")
    tap(client, term, role="card")
    page(client, "details", term)


def cards(client, names):
    wait_for(
        client.snapshot,
        lambda view: view["ready"] and [c["name"] for c in view["controls"] if c["role"] == "card"] == names,
        f"library cards in order {names}",
        settle=False,
    )


def open_action(client, name):
    tap(client, "More", role="button", group="Details actions")
    tap(client, name)


def remove_asset(client, label, name_prefix):
    open_action(client, label)
    client.act("click", control(client, name_prefix=name_prefix))
    tap(client, "Remove permanently")
    control(client, name="Close")


def choose_file(client, run, path, title):
    window = client.window
    tap(client, "Choose file")
    picker = wait_for(lambda: window.find_window(f"^{title}$"), bool, title, settle=False)
    pid = int(subprocess.check_output(["xdotool", "getwindowpid", picker], env=window.env))
    process = Path(f"/proc/{pid}")
    environment = (process / "environ").read_bytes().split(b"\0")
    if f'DISPLAY={window.env["DISPLAY"]}'.encode() not in environment:
        raise QAError("The chooser is outside the isolated test display")
    window.xdo("windowactivate", "--sync", picker)
    # The window manager can see the portal's frame before the dialog is ready.
    time.sleep(0.8)
    (run / f"{title.lower().replace(' ', '-')}.png").write_bytes(window.screenshot(display=True))
    kde = (process / "exe").resolve().name == "xdg-desktop-portal-kde"
    window.xdo("key", "alt+n" if kde else "ctrl+l")
    time.sleep(0.35)
    window.xdo("type", "--clearmodifiers", "--delay", 9, "--", path)
    (run / f"{title.lower().replace(' ', '-')}-selected.png").write_bytes(window.screenshot(display=True))
    window.xdo("key", "Return")
    control(client, name="Upload")
    tap(client, "Upload")


def language(client, name, label=None):
    tap(client, "Language", role="select")
    client.window.type_into(control(client, name="Filter languages"), name)
    tap(client, label or name, role="option", group="Language")


def check_providers(client, run, admin, route, subtitles):
    open_action(client, "Edit metadata")
    overview = "Edited in the native admin fixture."
    tap(client, "Overview", role="text")
    client.window.xdo("key", "ctrl+a")
    client.window.xdo("type", "--clearmodifiers", "--", overview)
    tap(client, "Save")
    writable.until(lambda: admin.call(route).get("Overview"), lambda text: text == overview,
                   "the saved metadata from the app")
    tap(client, "Close")

    open_action(client, "Edit images")
    tap(client, "Provider", role="select")
    tap(client, "Visual QA Artwork", role="option")
    tap(client, "Search", role="button", group="")
    control(client, name="Download Visual QA Artwork")
    save(client, run, "remote-artwork")
    tap(client, "Download Visual QA Artwork")
    preview = admin.call("/web/visual-qa-artwork.png")
    writable.until(lambda: admin.call(route + "/Images"), bool, "the downloaded artwork")
    if admin.call(route + "/Images/Primary") != preview:
        raise QAError("Jellyfin saved the wrong provider artwork")
    fixture.artwork(run, "upload-artwork", "0x2ac7a3", (320, 180))
    local = run / "upload-artwork.png"
    choose_file(client, run, local, "Choose image")
    writable.until(lambda: admin.call(route + "/Images/Primary"), lambda data: data == local.read_bytes(),
                   "the uploaded artwork from the app")
    save(client, run, "uploaded-artwork")
    tap(client, "Close")

    backdrops = []
    for index, color in enumerate(("0x2b4678", "0x803651")):
        fixture.artwork(run, f"backdrop-{index}", color, (320, 180))
        pixels = (run / f"backdrop-{index}.png").read_bytes()
        admin.call(route + "/Images/Backdrop", base64.b64encode(pixels), content_type="image/png")
        backdrops.append(pixels)
    open_action(client, "Edit images")
    tap(client, "Move right")
    writable.until(lambda: admin.call(route + "/Images/Backdrop/0"), lambda image: image == backdrops[1],
                   "the reordered backdrop to become first")
    save(client, run, "reordered-artwork")
    tap(client, "Close")

    open_action(client, "Edit subtitles")
    language(client, "Spanish", "Spanish; Castilian")
    tap(client, "Search", role="button", group="")
    control(client, name="Download Admin Test Episode Spanish.srt")
    save(client, run, "remote-subtitles")
    tap(client, "Download Admin Test Episode Spanish.srt")
    writable.until(subtitles, lambda tracks: any(track.get("Language") == "spa" for track in tracks),
                   "the downloaded Spanish subtitle")
    language(client, "French")
    local = run / "upload-subtitle.srt"
    local.write_bytes(writable.SRT)
    choose_file(client, run, local, "Choose subtitle")
    writable.until(subtitles, lambda tracks: any(track.get("Language") in ("fre", "fra") for track in tracks),
                   "the uploaded French subtitle from the app")
    save(client, run, "uploaded-subtitles")
    tap(client, "Close")


def check_viewer(binary, run, origin):
    with ExitStack() as stack:
        client = Candidate(stack, binary, run, (1280, 900), origin,
                           username=writable.VIEWER, password=writable.VIEWER_PASSWORD)
        page(client, "home")
        search(client, writable.EPISODE)
        tap(client, "More", group="Details actions")
        control(client, name="Media Info")
        restricted = {"Delete media", "Edit metadata", "Edit images", "Edit subtitles"}
        if any(row["name"] in restricted for row in client.snapshot()["controls"]):
            raise QAError("The viewer received administration controls")
        save(client, run, "viewer-menu")


def check_library(client, run):
    tap(client, "Movies", group="header")
    cards(client, ["Signal", "Vector"])
    tap(client, "Sort")
    tap(client, "Descending", group="Sort")
    cards(client, ["Vector", "Signal"])
    save(client, run, "sort-descending")
    client.window.xdo("key", "Escape")
    tap(client, "Play All")
    page(client, "playback", "Vector", paused=False, position_ms=(500, 12000))
    tap(client, "Skip to next")
    page(client, "playback", "Signal", paused=False, position_ms=(500, 12000))
    save(client, run, "play-all-next")
    tap(client, "Back")
    cards(client, ["Vector", "Signal"])
    tap(client, "Shuffle All")
    first = page(client, "playback", paused=False, position_ms=(500, 12000))["title"]
    other = {"Signal": "Vector", "Vector": "Signal"}[first]
    tap(client, "Skip to next")
    page(client, "playback", other, paused=False, position_ms=(500, 12000))
    save(client, run, "shuffle-next")
    tap(client, "Back")
    cards(client, ["Vector", "Signal"])
    tap(client, "Filter")
    tap(client, "Favorites", group="Filter")
    cards(client, ["Signal"])
    save(client, run, "favorites-filter")
    client.window.xdo("key", "Escape")
    tap(client, "Alphabet", role="select")
    tap(client, "A", group="Alphabet")
    cards(client, [])
    save(client, run, "alphabet-filter")
    tap(client, "Alphabet", role="select")
    tap(client, "All letters", group="Alphabet")
    cards(client, ["Signal"])


def check_admin(binary, run, origin, admin, media, *, providers=False):
    item, video = writable.test_episode(admin, media)
    route = f"/Items/{item['Id']}"
    fixture.artwork(media, "editor-test", "0x884b25", (320, 180))
    picture = (media / "editor-test.png").read_bytes()
    admin.call(route + "/Images/Primary", base64.b64encode(picture), content_type="image/png")

    def subtitles():
        return [track for track in admin.call(route + "?Fields=MediaStreams")["MediaStreams"]
                if track["Type"] == "Subtitle"]

    profile = run.parent / "profile"
    with ExitStack() as stack:
        client = Candidate(stack, binary, run, (1280, 900), origin, profile=profile)
        page(client, "home")
        if not providers:
            check_library(client, run)
            tap(client, "View settings")
            tap(client, "List view", group="View settings")
            save(client, run, "library-list")
            search(client, "Vector")
            tap(client, "More")
            control(client, name="Media Info")
            save(client, run, "movie-menu")
            client.window.xdo("key", "Escape")
            tap(client, "Subtitles", role="select")
            tap(client, "Japanese - ASS - External", role="option", group="Subtitles")
            save(client, run, "movie-ass-choice")
            tap(client, "Play")
            page(client, "playback", "Vector", paused=False, position_ms=(2300, 6200))
            pixels = client.screenshot()
            image = read_png(pixels).convert("RGB")
            region = image.crop((image.width // 4, image.height // 6, image.width * 3 // 4, image.height // 2))
            if sum(r > 160 and g > 160 and b < 100 for r, g, b in region.get_flattened_data()) < 25:
                raise QAError("The yellow ASS sign was not rendered near the top of the video")
            (run / "movie-styled-subtitle.png").write_bytes(pixels)
            client.window.xdo("key", "Escape")
            page(client, "details", "Vector")

        search(client, writable.EPISODE)
        remove_asset(client, "Edit images", "Remove Primary")
        if admin.call(route + "/Images"):
            raise QAError("The fixture image still exists")
        save(client, run, "image-removed")
        tap(client, "Close")
        original = subtitles()
        remove_asset(client, "Edit subtitles", "Remove English - SUBRIP - External")
        writable.until(subtitles, lambda tracks: len(tracks) == len(original) - 1,
                       "the external subtitle removal")
        save(client, run, "subtitle-removed")
        tap(client, "Close")
        if providers:
            check_providers(client, run, admin, route, subtitles)
        open_action(client, "Delete media")
        control(client, name="Cancel")
        save(client, run, "delete-confirmation")
        tap(client, "Cancel")
        if not video.is_file() or admin.call(route)["Name"] != writable.EPISODE:
            raise QAError("Canceling deletion changed the fixture episode")
        open_action(client, "Delete media")
        tap(client, "Delete")
        page(client, "browse", "Search results")
        writable.until(video.exists, lambda exists: not exists, "the deleted media file to disappear")
        try:
            admin.call(route)
        except HTTPError as error:
            if error.code != 404:
                raise
        else:
            raise QAError("Jellyfin still serves the deleted fixture episode")
        if not video.with_name("Night Shift S01E01.mp4").is_file():
            raise QAError("Deletion affected a neighboring fixture episode")
        save(client, run, "episode-deleted")

    if providers:
        return

    restarted = run / "restarted"
    restarted.mkdir()
    with ExitStack() as stack:
        client = Candidate(stack, binary, restarted, (1280, 900), origin, profile=profile)
        page(client, "home")
        tap(client, "Movies", group="header")
        cards(client, ["Signal"])
        signal = control(client, name="Signal", role="card")
        if signal["bounds"][2] < 600:
            raise QAError("The library did not restore the list layout")
        tap(client, "Filter")
        tap(client, "Favorites", group="Filter")
        cards(client, ["Vector", "Signal"])
        save(client, restarted, "library-settings-restored")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, default=fixture.ROOT / "target/release/jellyfin-rs")
    parser.add_argument("--port", type=int, default=writable.PORT)
    parser.add_argument("--providers", action="store_true")
    args = parser.parse_args()
    try:
        with writable.locked():
            if writable.inspect():
                raise QAError("Stop the writable fixture before starting the desktop check")
            try:
                admin, media = writable.new_fixture(args.port, providers=args.providers)
                run = media.parent / "desktop"
                origin = f"http://127.0.0.1:{args.port}"
                for role in ("viewer", "admin"):
                    (run / role).mkdir(parents=True)
                check_viewer(args.bin.resolve(strict=True), run / "viewer", origin)
                check_admin(args.bin.resolve(strict=True), run / "admin", origin, admin, media,
                            providers=args.providers)
                print(f"Writable desktop checks passed. Evidence: {run}")
            finally:
                writable.stop()
    except (OSError, RuntimeError, QAError) as error:
        parser.exit(1, f"Writable desktop check: {error}\n")


if __name__ == "__main__":
    with cleanup_on_signal():
        main()
