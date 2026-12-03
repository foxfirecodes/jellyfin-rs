# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Drive Identify on the synthetic Rust provider fixture started by cargo test."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit

from smoke import cleanup_on_signal, chromium, fixture, until, web_login

from flow_desktop import Candidate, DISPLAY_SIZE
from writable_desktop import control, page, search, tap

USERNAME = "operator"
PASSWORD = "metadata-fixture-password"


def desktop(binary, origin, old, new, year, work, *, rust=True, mode="identify"):
    with ExitStack() as stack:
        client = Candidate(stack, binary, work, DISPLAY_SIZE, origin, username=USERNAME,
                           password=PASSWORD, profile=work / "native-profile")
        page(client, "home")
        search(client, old)

        def open_action(name):
            tap(client, "More", role="button")
            tap(client, name)

        def replace(field, value, **selector):
            tap(client, field, **selector)
            client.window.xdo("key", "ctrl+a")
            client.window.xdo("type", "--clearmodifiers", "--delay", "28", "--", value)

        if mode == "edit":
            open_action("Edit metadata")
            replace("Title", new, role="text")
            tap(client, "Save")
            tap(client, "Close")
            page(client, "details", new)
            return

        open_action("Identify")

        def query(title):
            for field, value in (("Name", title), ("Year", year)):
                replace(field, value, group="Identify")
            tap(client, "Search", group="Identify")

        query("No Such Catalog Match")
        control(client, name="Back to search")
        assert not any(row["group"] == "Identify results" for row in client.snapshot()["controls"])
        tap(client, "Back to search")
        query(new)
        tap(client, f"Select {new}", group="Identify results")
        tap(client, "Apply match")
        tap(client, "Close")
        page(client, "details", new)

        if rust:
            open_action("Edit images")
            control(client, name="Choose file")
            controls = client.snapshot()["controls"]
            assert not any(row["name"].startswith(("Move ", "Remove ")) for row in controls)
            assert not any(row["name"] == "Search" and row["group"] == "" for row in controls)
            tap(client, "Close")


def web(origin, item, mode, old, new, year, work):
    admin = fixture.Server(urlsplit(origin).port)
    admin.sign_in(USERNAME, PASSWORD)
    path = f"/Items/{item}"
    browser_binary = os.environ.get("JELLYFIN_QA_METADATA_CHROMIUM", "chromium")
    # Chromium's DevTools sockets require a short profile path.
    with TemporaryDirectory(prefix="jfmr-") as scratch:
        alias = Path(scratch) / "run"
        alias.symlink_to(work.resolve(), target_is_directory=True)
        with chromium(browser_binary, alias, work, origin, final_snapshot=False, temporary=alias) as browser:
            web_login(browser, admin, USERNAME, PASSWORD)
            until("Web did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
            browser.invoke("Page.navigate", url=f"{origin}/web/#/details?id={item}")

            def action(name):
                browser.select("[...document.querySelectorAll('[data-action=menu], .btnMoreCommands')]"
                               ".find(e => e.checkVisibility())")
                browser.click("button, [role=option]", text=name)

            def fill(field, value):
                browser.js(f"document.querySelector({json.dumps(field)}).value = {json.dumps(value)}")

            if mode == "identify":
                action("Identify")
                until("Web did not load Identify", lambda: browser.js(
                    "document.querySelector('#txtLookupTmdb')?.checkVisibility()"))
                fill("#txtLookupName", new)
                fill("#txtLookupYear", year)
                browser.click(".popupIdentifyForm button[type=submit]", text="Search")
                browser.select("[...document.querySelectorAll('.identificationSearchResultList .card')]"
                               f".find(card => card.textContent.includes({json.dumps(new)}))")
                browser.click(".identifyOptionsForm .btnSubmit")
                until("Web did not apply the match", lambda: admin.call(path)["Name"] == new)
            else:
                action("Edit metadata")
                until("Web did not load the metadata form", lambda: browser.js(
                    "document.querySelector('#txtName')?.value") == old)
                fill("#txtName", new)
                browser.click("form:has(#txtName) button[type=submit]")
                until("Web did not save the title", lambda: admin.call(path)["Name"] == new)


def main():
    origin, item, mode, old, new, year, output = sys.argv[1:]
    with cleanup_on_signal():
        if binary := os.environ.get("JELLYFIN_QA_METADATA_DESKTOP"):
            desktop(binary, origin, old, new, year, Path(output), mode=mode)
        else:
            web(origin, item, mode, old, new, year, Path(output))
    print(f"{mode}: changed {old} to {new}")


if __name__ == "__main__":
    main()
