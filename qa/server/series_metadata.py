# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Exercise both native series providers through stock Web on the Rust fixture."""

import argparse
import json
from pathlib import Path
import shutil
from types import SimpleNamespace

from named_libraries import check_response, dashboard
from smoke import chromium, cleanup_on_signal, until


def more(browser, action):
    browser.select("[...document.querySelectorAll('[data-action=menu], .btnMoreCommands')].find(e => e.checkVisibility())")
    browser.click("button, [role=option]", text=action)


def refresh_missing(browser, item):
    before = len(browser.network)
    more(browser, "Refresh metadata")
    until("Refresh dialog missing", lambda: browser.js(
        "document.querySelector('#selectMetadataRefreshMode')?.checkVisibility()"))
    assert browser.js("""(() => {
        const select = document.querySelector('#selectMetadataRefreshMode');
        const option = [...select.options].find(o => o.textContent.trim() === 'Search for missing metadata');
        if (!option) return false;
        select.value = option.value;
        select.dispatchEvent(new Event('change', {bubbles: true}));
        return true;
    })()""")
    browser.click(".formDialogFooter button", text="Refresh")
    check_response(browser, f"/Items/{item}/Refresh", before)
    until("Refresh dialog did not close", lambda: not browser.js(
        "document.querySelector('#selectMetadataRefreshMode')?.checkVisibility()"))


def identify(browser, item, provider, provider_id, title, evidence):
    more(browser, "Identify")
    field = "[...document.querySelectorAll('input')].find(e => e.checkVisibility() && " \
        f"(e.dataset.providerid || e.dataset.id || e.id || e.name).toLowerCase().includes('{provider}'))"
    browser.select(field)
    browser.invoke("Input.insertText", text=provider_id)
    browser.click("button", text="Search")
    browser.select("[...document.querySelectorAll('.card, [data-index]')].find(e => e.checkVisibility() "
                   f"&& e.textContent.includes({json.dumps(title)}))")
    browser.snap(evidence / f"{provider}-preview.png")
    before = len(browser.network)
    browser.click("button", text="OK")
    check_response(browser, f"/Items/RemoteSearch/Apply/{item}", before)
    browser.invoke("Page.reload", ignoreCache=True)
    until(f"{provider} selected title is missing on reload",
          lambda: browser.js(f"document.body.innerText.includes({json.dumps(title)})"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("origin")
    parser.add_argument("work", type=Path)
    parser.add_argument("evidence", type=Path)
    parser.add_argument("tv_id")
    parser.add_argument("anime_id")
    parser.add_argument("anime_episode_id")
    args = parser.parse_args()
    args.evidence.mkdir(parents=True, exist_ok=True)
    with chromium(shutil.which("chromium"), args.work, args.evidence, args.origin,
                  final_snapshot=False) as browser:
        dashboard(browser, SimpleNamespace(origin=args.origin),
                  username="operator", password="test-fixture-password")
        before = len(browser.network)
        browser.select("""[...document.querySelectorAll('button')].find(e =>
            e.checkVisibility() && !e.disabled && e.innerText.includes('Scan All Libraries'))""")
        until("Scan All Libraries did not return 204", lambda: browser.js("true") and any(
            row["path"].lower().startswith("/scheduledtasks/running/") and row.get("status") == 204
            for row in browser.network[before:]))
        (args.work / "scan-submitted").touch()
        until("The provider scan did not publish", (args.work / "scan-finished").exists, 45)

        results = []
        for library, item, name, plot, chapter, provider, provider_id, selected in [
            ("Shows", args.tv_id, "Harbor Watch", "TVDB series overview", "The Breakwater",
             "tvdb", "63", "Harbor Watch Identified"),
            ("Anime", args.anime_id, "Clock of the Sky", "series overview", "The Twenty-Fourth Hour",
             "anilist", "203", "Clock of the Sky Identified"),
        ]:
            browser.invoke("Page.navigate", url=args.origin + "/web/#/home")
            browser.click("a", text=library)
            browser.click(f"a[href*='{item}']", text=name)
            until(f"{provider} plot is missing", lambda: browser.js(
                f"document.body.innerText.includes({json.dumps(plot)})"))
            until(f"{provider} poster did not load", lambda: browser.js("true") and any(
                row["path"].lower() == f"/items/{item}/images/primary" and row.get("status") == 200
                for row in browser.network))
            if provider == "tvdb":
                until("TheTVDB attribution link is missing", lambda: browser.js(
                    "[...document.querySelectorAll('a[href]')].some(a => a.checkVisibility() "
                    "&& a.hostname === 'thetvdb.com' && a.textContent.includes('TheTVDB'))"))
            browser.snap(args.evidence / f"{provider}-details.png")
            browser.click("a", text="Season 1")
            until(f"{chapter} is missing from the season", lambda: browser.js(
                f"document.body.innerText.includes({json.dumps(chapter)})"))
            browser.snap(args.evidence / f"{provider}-season.png")
            if provider == "anilist":
                browser.invoke("Page.navigate", url=f"{args.origin}/web/#/details?id={args.anime_episode_id}")
                until("Joined episode synopsis is missing",
                      lambda: browser.js("document.body.innerText.includes('TVDB synopsis from aired episode twenty-four')"))
                until("Joined TheTVDB still did not load", lambda: browser.js("true") and any(
                    row["path"].lower() == f"/items/{args.anime_episode_id}/images/primary" and row.get("status") == 200
                    for row in browser.network))
                browser.snap(args.evidence / "anilist-joined-episode.png")
            browser.invoke("Page.navigate", url=f"{args.origin}/web/#/details?id={item}")
            refresh_missing(browser, item)
            identify(browser, item, provider, provider_id, selected, args.evidence)
            results.append({"library": library, "series": name, "episode": chapter, "chosen_id": provider_id,
                            "provider": provider, "visible_after_identify": selected})
        (args.evidence / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    with cleanup_on_signal():
        main()
