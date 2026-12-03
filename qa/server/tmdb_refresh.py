# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Stock Web driver for the Rust TMDb loopback fixture test."""

import argparse
import json
from pathlib import Path
import shutil
from types import SimpleNamespace
from urllib.parse import parse_qs, urlsplit

from named_libraries import dashboard
from smoke import Browser, chromium, cleanup_on_signal, until


class RefreshTrace(Browser):
    def __init__(self, *args):
        super().__init__(*args)
        self.actions = []

    def observe(self, message):
        super().observe(message)
        if message.get("method") != "Network.requestWillBeSent":
            return
        request = message["params"]["request"]
        url = urlsplit(request["url"])
        path = url.path.lower()
        if request["method"] == "POST" and (
            path.startswith("/scheduledtasks/running/") or path.endswith("/refresh")
        ):
            fields = {"metadatarefreshmode", "imagerefreshmode", "replaceallmetadata", "replaceallimages"}
            query = {key.lower(): value[0] for key, value in parse_qs(url.query).items() if key.lower() in fields}
            self.actions.append({"path": url.path, "query": query})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("origin")
    parser.add_argument("item")
    parser.add_argument("other")
    parser.add_argument("work", type=Path)
    parser.add_argument("evidence", type=Path)
    args = parser.parse_args()
    args.evidence.mkdir(parents=True, exist_ok=True)
    title = "KPop Demon Hunters"
    refresh_path = f"/items/{args.item}/refresh"
    with chromium(shutil.which("chromium"), args.work, args.evidence,
                  args.origin, browser_type=RefreshTrace) as browser:
        dashboard(browser, SimpleNamespace(origin=args.origin),
                  username="operator", password="test-fixture-password")
        scan_button = """[...document.querySelectorAll('button')].find(e =>
            e.checkVisibility() && e.textContent.trim().includes('Scan All Libraries'))"""
        until("The dashboard did not disable Scan All Libraries while Running",
              lambda: browser.js(f"({scan_button})?.disabled"))
        browser.snap(args.evidence / "scan-running.png")

        def refresh_metadata(item, method="Search for missing metadata"):
            before = len(browser.network)
            browser.select("[...document.querySelectorAll('[data-action=menu], .btnMoreCommands')].find(e => e.checkVisibility())")
            browser.click("button, [role=option]", text="Refresh metadata")
            until("The refresh dialog didn't open", lambda: browser.js(
                "document.querySelector('#selectMetadataRefreshMode')?.checkVisibility()"))
            assert browser.js("""(() => {
              const select = document.querySelector('#selectMetadataRefreshMode');
              const option = [...select.options].find(o => o.textContent.trim() === METHOD);
              if (!option) return false;
              select.value = option.value;
              select.dispatchEvent(new Event('change', {bubbles: true}));
              return true;
            })()""".replace("METHOD", json.dumps(method)))
            browser.snap(args.evidence / "search-for-missing.png")
            browser.click(".formDialogFooter button", text="Refresh")
            until("Stock Web item refresh did not return 204", lambda: browser.js("true") and any(
                row["path"].lower() == f"/items/{item}/refresh" and row.get("status") == 204
                for row in browser.network[before:]))

        browser.invoke("Page.navigate", url=f"{args.origin}/web/#/details?id={args.other}")
        refresh_metadata(args.other)
        (args.work / "item-queued").touch()
        until("The fixture startup didn't finish", (args.work / "startup-finished").exists, 20)
        browser.invoke("Page.navigate", url=args.origin + "/web/#/dashboard/libraries")
        browser.select(f"(() => {{const e = {scan_button}; return e && !e.disabled ? e : null;}})()")
        until("Stock Web did not queue Scan All Libraries", lambda: browser.js("true") and any(
            row["path"].lower().startswith("/scheduledtasks/running/") and row.get("status") == 204
            for row in browser.network))
        until("The fixture scan didn't publish", (args.work / "scan-finished").exists, 15)

        def details(revision):
            overview = f"KPop provider fixture revision {revision}"
            until(f"Stock Web didn't render {overview}", lambda: browser.js(
                f"document.body.innerText.includes({json.dumps(overview)})"))
            until("Stock Web didn't request the provider poster", lambda: browser.js("true") and any(
                row["path"].lower() == f"/items/{args.item}/images/primary" and row.get("status") == 200
                for row in browser.network))
            browser.snap(args.evidence / f"details-{revision}.png")

        browser.invoke("Page.navigate", url=f"{args.origin}/web/#/details?id={args.item}")
        details(0)
        refresh_metadata(args.item)
        refresh, = [row for row in browser.actions if row["path"].lower() == refresh_path]
        assert refresh["query"] == {
            "metadatarefreshmode": "FullRefresh", "imagerefreshmode": "FullRefresh",
            "replaceallmetadata": "false", "replaceallimages": "false",
        }, refresh
        (args.work / "healthy-requested").touch()
        until("The healthy item check didn't finish", (args.work / "missing-finished").exists, 15)
        details(0)
        refresh_metadata(args.item, "Replace all metadata")
        # The notification may be delayed. Use a fresh detail page for this check.
        until("The item refresh didn't publish", (args.work / "refresh-finished").exists, 15)
        open_overview = browser.js("document.querySelector('.itemOverview')?.innerText ?? document.body.innerText.includes('KPop provider fixture revision 1')")
        browser.snap(args.evidence / "still-open.png")
        browser.invoke("Page.reload", ignoreCache=True)
        details(1)
        until("Identify fixture checks did not finish", (args.work / "identify-ready").exists, 15)
        browser.invoke("Page.navigate", url=f"{args.origin}/web/#/details?id={args.other}")
        browser.select("[...document.querySelectorAll('[data-action=menu], .btnMoreCommands')].find(e => e.checkVisibility())")
        browser.click("button, [role=option]", text="Identify")
        fields = until("Identify form did not show the provider ID field", lambda: browser.js(
            "[...document.querySelectorAll('input')].filter(e => e.checkVisibility() && "
            "(e.dataset.providerid || e.dataset.id || e.id || e.name).toLowerCase().includes('tmdb'))"
            ".map(e => e.outerHTML).join('\\n')"))
        (args.evidence / "identify-fields.txt").write_text(fields + "\n")
        browser.select("[...document.querySelectorAll('input')].find(e => e.checkVisibility() && "
                       "(e.dataset.providerid || e.dataset.id || e.id || e.name).toLowerCase().includes('tmdb'))")
        browser.invoke("Input.insertText", text="16001")
        browser.click("button", text="Search")
        until("Identify did not show the expected preview", lambda: browser.js("document.body.innerText.includes('Lantern at Noon')"))
        browser.snap(args.evidence / "identify-preview.png")
        browser.select("[...document.querySelectorAll('.card, [data-index]')].find(e => e.checkVisibility() "
                       "&& e.textContent.includes('Lantern at Noon'))")
        browser.snap(args.evidence / "identify-confirm.png")
        browser.click("button", text="OK")
        until("Stock Web did not apply the ID", lambda: browser.js("true") and any(
            row["path"].lower() == f"/items/remotesearch/apply/{args.other}" and row.get("status") == 204
            for row in browser.network))
        browser.invoke("Page.reload", ignoreCache=True)
        until("Stock Web did not show the selected metadata", lambda: browser.js(
            "document.body.innerText.includes('Selected provider plot')"))
        browser.snap(args.evidence / "identified.png")
        (args.evidence / "actions.json").write_text(json.dumps({
            "actions": browser.actions, "open_overview_at_publication": open_overview,
        }, indent=2) + "\n")


if __name__ == "__main__":
    with cleanup_on_signal():
        main()
