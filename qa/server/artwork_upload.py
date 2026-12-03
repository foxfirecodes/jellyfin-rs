# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Replace a movie's poster with stock Web and verify the saved original bytes."""

import argparse
import base64
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

from episodes import detail
from growing_ts import stage_web
from library_changed import sign_in_client
from named_libraries import layout
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal,
    create_accounts, expect_status, fixture, listen_port, rust_server, signal_item, until,
    upstream, web_login,
)


def upload(browser, poster, item, evidence, number):
    before = len(browser.network)
    browser.select("[...document.querySelectorAll('[data-action=menu], .btnMoreCommands')].find(e => e.checkVisibility())")
    browser.click("button, [role=option]", text="Edit images")
    try:
        until("Web did not read image infos", lambda: browser.js("true") and any(
            row["path"].lower() == f"/items/{item}/images" and row.get("status") == 200
            for row in browser.network[before:]))
    finally:
        layout(browser, evidence / f"editor-{number}.json")
        (evidence / "requests.json").write_text(json.dumps(browser.network[before:], indent=2))
    browser.click("button.btnOpenUploadMenu")
    until("The artwork upload form did not open", lambda: browser.js(
        "[...document.querySelectorAll('input[type=file]')].some(e => e.closest('form, .dialog, [role=dialog]'))"))
    layout(browser, evidence / f"upload-{number}.json")
    document = browser.invoke("DOM.getDocument")["root"]["nodeId"]
    upload_input = browser.invoke("DOM.querySelector", nodeId=document, selector="input[type=file]")["nodeId"]
    browser.invoke("DOM.setFileInputFiles", nodeId=upload_input, files=[str(poster)])
    browser.click("button", text="Upload")
    until("Stock Web did not save the poster", lambda: browser.js("true") and any(
        row["path"].lower().startswith(f"/items/{item}/images/primary") and row.get("status") == 204
        for row in browser.network[before:]))


def visual(args, work, evidence, admin, item, posters):
    source = detail(admin, item)["ImageTags"]["Primary"]
    records = []
    for number, poster in enumerate(posters, 1):
        output = evidence / f"poster-{number}"
        output.mkdir()
        with chromium(args.chromium, work, output, admin.origin) as browser:
            web_login(browser, admin)
            browser.open_movie(item, SIGNAL)
            upload(browser, poster, item, output, number)
            current = until("Poster tag did not change", lambda:
                            (tag if (tag := detail(admin, item)["ImageTags"]["Primary"]) != source else None))
            image = admin.call(f"/Items/{item}/Images/Primary")
            assert image == poster.read_bytes()
            browser.invoke("Page.navigate", url=f"{admin.origin}/web/#/details?id={item}")
            point = until("Web did not render the uploaded poster", lambda: browser.js(f"""
                (() => {{
                    const image = [...document.querySelectorAll('img, div')].find(e => e.checkVisibility() &&
                        (e.src?.includes('{current}') || e.style.backgroundImage.includes('{current}')));
                    if (!image) return null;
                    const box = image.getBoundingClientRect();
                    return box.width && box.height ? [Math.round(box.x + box.width / 2), Math.round(box.y + box.height / 2)] : null;
                }})()
            """))
            screenshot = output / "rendered.png"
            x, y = (value // 2 * 2 for value in point)
            colors = ([230, 230, 0], [0, 0, 230])
            def poster_pixel():
                browser.snap(screenshot)
                pixel = subprocess.run(["ffmpeg", "-v", "error", "-i", str(screenshot), "-vf",
                                        f"crop=2:2:{x}:{y}", "-threads", "1", "-f", "rawvideo",
                                        "-pix_fmt", "rgb24", "-"], capture_output=True, check=True).stdout[:3]
                return list(pixel) if all(abs(channel - target) <= 32 for channel, target in zip(pixel, colors[number - 1])) else None
            rendered = until("Rendered poster did not show the uploaded color", poster_pixel)
            records.append({"tag": current, "sha256": hashlib.sha256(image).hexdigest(),
                            "rendered_rgb": rendered})
            source = current
    return records


def snapshot(path):
    return {str(file.relative_to(path)): hashlib.sha256(file.read_bytes()).hexdigest()
            for file in path.rglob("*") if file.is_file()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="poster-upload-") as scratch:
        work = Path(scratch)
        media, data = work / "media", work / "db"
        fixture.make_assets(media)
        fixture.render("-f", "lavfi", "-i", "color=c=yellow:s=180x270", "-frames:v", "1", "-threads", "1", str(work / "yellow.png"))
        fixture.render("-f", "lavfi", "-i", "color=c=blue:s=220x330", "-frames:v", "1", "-threads", "1", str(work / "blue.png"))
        originals = snapshot(media)
        web = stage_web(work)
        create_accounts(args.binary, data, admin=True)

        def start():
            return rust_server(args.binary, listen_port(), data, media / "Movies", web, evidence)

        with start() as admin:
            admin.sign_in()
            item = signal_item(admin)["Id"]
            before = admin.call(f"/Items/{item}/Images/Primary")
            viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
            route = f"/Items/{item}/Images/Primary"
            expect_status(403, viewer.call, route, base64.b64encode((work / "yellow.png").read_bytes()),
                          content_type="image/png")
            expect_status(400, admin.call, route, b"not-an-image", content_type="image/png")
            result = {"uploads": visual(args, work, evidence, admin, item, [work / "yellow.png", work / "blue.png"])}
            assert len(list((data / "artwork").glob("poster-*"))) == 1
        with start() as admin:
            admin.sign_in()
            assert signal_item(admin)["Id"] == item
            assert admin.call(route) == (work / "blue.png").read_bytes()
            admin.call(route, method="DELETE")
            assert admin.call(route) == before
            assert not list((data / "artwork").glob("poster-*"))
            assert snapshot(media) == originals
            result.update(persisted=True, fallback_restored=True, media_unchanged=True)
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
