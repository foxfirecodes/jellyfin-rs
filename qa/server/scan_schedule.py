# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Save a recurring scan in stock Web and exercise its timer on disposable media."""

import argparse
import json
from pathlib import Path
import tempfile
import time

from growing_ts import stage_web
from library_changed import sign_in_client
from library_scan import task
from scan_outcomes import TaskTrace, add_daily_trigger, assert_status, dashboard, outcome
from scan_stop import stage_copy, titles
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, rust_server, until, upstream,
)


def configure(admin, args, work, evidence):
    admin.sign_in()
    admin.call(f"/ScheduledTasks/{task(admin)['Id']}/Triggers", [])
    with chromium(args.chromium, work, evidence, admin.origin, browser_type=TaskTrace) as browser:
        dashboard(browser, admin)
        return add_daily_trigger(browser, admin, evidence)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--pinned", action="store_true")
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="scan-schedule-") as scratch:
        work = Path(scratch)
        media, data = work / "media", work / "db"
        fixture.make_assets(media)
        movies = media / "Movies"
        if args.pinned:
            with upstream(work, media) as (admin, _):
                result = {"web": configure(admin, args, work, evidence)}
        else:
            web = stage_web(work)
            create_accounts(args.binary, data, admin=True)
            port = listen_port()

            def start():
                return rust_server(args.binary, port, data, movies, web, evidence)

            with start() as admin:
                row = configure(admin, args, work, evidence)
                ctl = f"/ScheduledTasks/{task(admin)['Id']}/Triggers"
                viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
                expect_status(403, viewer.call, ctl, [])
                for malformed in (0, 1, 7_000_000_000_000):
                    expect_status(400, admin.call, ctl, [{"Type": "IntervalTrigger", "IntervalTicks": malformed}])
                assert task(admin)["Triggers"] == [row]
            with start() as admin:
                admin.sign_in()
                assert task(admin)["Triggers"] == [row]
                first = task(admin).get("LastExecutionResult")
                stage_copy(movies, "Timer One.mp4")
                admin.call(ctl, [{"Type": "IntervalTrigger", "IntervalTicks": 20_000_000}])
                run = until("The real timer did not start the first scan", lambda: outcome(admin, first))
                assert_status(run, "Completed")
                assert "Timer One" in titles(admin)
                stage_copy(movies, "Timer Two.mp4")
                second = until("The interval did not repeat after completion", lambda: outcome(admin, run))
                assert_status(second, "Completed")
                assert "Timer Two" in titles(admin)
                admin.call(ctl, [])
                stage_copy(movies, "Timer Disabled.mp4")
                time.sleep(2.5)
                assert task(admin)["Triggers"] == [] and outcome(admin, second) is None
                assert "Timer Disabled" not in titles(admin)
                result = {"web": row, "persisted": True, "first": run, "second": second, "removed": True}
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
