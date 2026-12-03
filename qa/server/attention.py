# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Fix a broken synthetic movie and retry it from the admin attention list."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from episodes import items
from growing_ts import stage_web
from library_changed import sign_in_client
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, rust_server, until, web_login,
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="attention-") as scratch:
        work = Path(scratch)
        data, media = work / "db", work / "media"
        fixture.make_assets(media)
        movies = media / "Movies"
        broken = movies / "Recovered Feature.mp4"
        broken.write_bytes(b"synthetic failed-media fixture")
        web = stage_web(work)
        create_accounts(args.binary, data, admin=True)
        with rust_server(args.binary, listen_port(), data, movies, web, evidence) as admin:
            admin.sign_in()
            viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
            expect_status(403, viewer.call, "/ServerDiagnostics")
            before = admin.call("/ServerDiagnostics")["Attention"]
            assert len(before) == 1 and before[0]["Name"] == broken.name and not before[0]["IdentifyId"]
            with chromium(args.chromium, work, evidence, admin.origin) as browser:
                web_login(browser, admin)
                until("Admin did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
                browser.invoke("Page.navigate", url=admin.origin + "/web/server-diagnostics.html")
                until("Broken media was absent from the admin attention list", lambda: browser.js(
                    "document.body.innerText.includes('Recovered Feature.mp4') && document.body.innerText.includes('Media probe failed')"))
                browser.snap(evidence / "media-probe-failure.png")
                replacement = work / "replacement.mp4"
                shutil.copyfile(next(movies.rglob("Signal*.mp4")), replacement)
                replacement.replace(broken)
                browser.click("button", text="Retry")
                item = until("Retry from the attention list did not index the corrected movie", lambda:
                             next((row for row in items(viewer, "/Items?Recursive=true&IncludeItemTypes=Movie")
                                   if row["Name"] == "Recovered Feature"), None))
                until("Resolved issue remained visible", lambda: browser.js(
                    "document.body.innerText.includes('No scan or matching issues recorded.')"))
                browser.snap(evidence / "retry-cleared.png")
                assert not admin.call("/ServerDiagnostics")["Attention"]
            result = {"issue": before[0]["Reason"], "visible_after_retry": item["Name"], "viewer_denied": True}
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
