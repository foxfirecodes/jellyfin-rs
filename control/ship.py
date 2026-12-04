"""Build, verify, and publish one Android release for a batch of private tickets."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import NamedTemporaryFile, mkdtemp
from urllib.error import HTTPError

from common import data_dir, origin, signing_dir
from release import APK_ABIS, ROOT, lock, publish, verified_feed
from tickets import request

FLOW_NAMES = ("initial-resume", "audio-focus-start", "background-wake", "pip-transition",
              "pip-dismiss-resume", "pip-episode-handoff", "episode-handoff", "background-refresh")
PLAYBACK_FILES = {
    "android/src/main/AndroidManifest.xml",
    "android/media3/build.gradle",
    "src/platform/android.rs",
    "src/playback.rs",
    "vendor/winit/src/platform_impl/android/mod.rs",
}
PLAYER_CLASSES = {"HostActivity", "Media3DeviceProfile", "PlaybackEngine",
                  "PlaybackService", "PlaybackSurface", "VideoControls"}


def tracker(server, path, body=None):
    with request(server, path, body) as response:
        return json.load(response)


def ticket_revisions(args):
    revisions = []
    for ticket_id in dict.fromkeys(args.ticket):
        try:
            ticket = tracker(args.url, f"/api/tickets/{ticket_id}")
        except HTTPError as error:
            if not args.from_commit or error.code != 404:
                raise
            error.close()
            print(f"Ticket #{ticket_id} no longer exists", file=sys.stderr)
            continue
        if ticket.get("project", "android") != "android":
            message = f"Ticket #{ticket_id} belongs to {ticket['project']}."
            if not args.from_commit:
                raise ValueError(message)
            print(message + " Leaving it out of this Android build.", file=sys.stderr)
            continue
        if args.from_commit and ticket["status"] in ("blocked", "closed"):
            print(f"Ticket #{ticket_id} is {ticket['status']}. Leaving it out of this build.", file=sys.stderr)
            continue
        if ticket["status"] == "closed":
            raise ValueError(f"Ticket #{ticket_id} is closed")
        revisions.append({"id": ticket_id, "revision": ticket["revision"]})
    return revisions


def android_flows(requested, *, automatic, release, previous):
    flows = list(dict.fromkeys(requested or ()))
    if "all" in flows:
        return list(FLOW_NAMES)
    if not automatic:
        return flows
    # Use the signed baseline selected under the release lock.
    base = (previous or {}).get("revision") or ""
    if not re.fullmatch(r"[a-f0-9]{12,64}", base):
        return list(FLOW_NAMES)
    result = subprocess.run(
        ["git", "diff", "--name-only", "--no-renames", "-z", base, release["revision"], "--"],
        cwd=ROOT, capture_output=True, check=False,
    )
    if result.returncode:
        return list(FLOW_NAMES)
    paths = os.fsdecode(result.stdout).split("\0")
    if any(path in PLAYBACK_FILES or path.startswith("src/playback/")
           or path.startswith("android/src/main/java/") and Path(path).stem in PLAYER_CLASSES
           for path in paths):
        return list(FLOW_NAMES)
    if "src/app/play_queue.rs" in paths:
        flows.extend(("episode-handoff", "pip-episode-handoff"))
    return [flow for flow in FLOW_NAMES if flow in flows]


def run_checks(args, apk, release, signer, previous, revisions):
    selected = (["control:test", *(args.check or [])] if args.quick
                else args.check or ["check", "test", "control:test"])
    selected = list(dict.fromkeys(selected))
    for task in selected:
        subprocess.run(["mise", "run", task], cwd=ROOT, check=True)
    evidence = None
    android = []
    flows = android_flows(args.android_flow, automatic=bool(args.from_commit),
                          release=release, previous=previous)
    if "pip-transition" not in flows:
        flows.insert(0, "pip-transition")
    if flows:
        directory = ROOT / "target/visual/android"
        directory.mkdir(parents=True, exist_ok=True)
        evidence_root = Path(mkdtemp(prefix=f"ship-{release['version_code']}-", dir=directory))
        output = evidence_root / "results"
        command = ["mise", "run", "visual:android", "--", "--apk", str(apk), "--output", str(output)]
        for flow in flows:
            command.extend(("--flow", flow))
        if args.compare_previous:
            if previous is None:
                raise ValueError("No previously published APK is available for comparison")
            command.extend(("--baseline", str(args.data.resolve() / "android" / f"{previous['version_code']}.apk")))
        replay = subprocess.run(command, cwd=ROOT)
        results_path = output / "results.json"
        results = json.loads(results_path.read_text()) if results_path.is_file() else []
        if replay.returncode and args.from_commit:
            failed = [f"{result['flow']}: {result['error']}" for result in results
                      if result["role"] == "candidate" and result["status"] == "failed"]
            if failed:
                raise ValueError("Android replay failed. " + " ".join(failed))
        replay.check_returncode()
        android = [result["flow"] for result in results
                   if result["role"] == "candidate" and result["status"] == "passed"]
        if android != flows:
            raise ValueError("Evidence is missing a passing result for one or more selected Android flows")
        evidence = str(output.relative_to(ROOT))
    return {"release": release, "signer": signer, "tickets": revisions,
            "checks": selected, "android_flows": android, "evidence": evidence}


def serve_verified_apk(args, receipt):
    release = receipt["release"]
    code = release["version_code"]
    with request(args.url, "/api/releases/android") as response:
        served = verified_feed(response.read(), args.keys / "feed.pem")
    if served != release:
        raise ValueError(f"The control server is not serving the signed release for build {code}")
    args.dist.mkdir(parents=True, exist_ok=True)
    temporary = None
    try:
        with request(args.url, f"/downloads/android/{code}.apk") as response:
            if response.headers.get("Content-Length") != str(release["size"]):
                raise ValueError("Served APK size differs from the signed feed")
            with NamedTemporaryFile(dir=args.dist, delete=False) as output:
                temporary = Path(output.name)
                digest = hashlib.sha256()
                for block in iter(lambda: response.read(256 * 1024), b""):
                    digest.update(block)
                    output.write(block)
                if output.tell() != release["size"] or digest.hexdigest() != release["sha256"]:
                    raise ValueError("Served APK bytes differ from the signed feed")
        temporary.replace(args.dist / "jellyfin-rs-android.apk")
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def finish(args, receipt):
    release = receipt["release"]
    code = release["version_code"]
    serve_verified_apk(args, receipt)
    version = f"{release['version']} ({code})"
    checks = ", ".join(receipt["checks"])
    note = (f"Shipped Android {version} from {release['revision']}. "
            f"Verified the APK signer, signed update feed, and served APK SHA-256. Passed {checks}.")
    if receipt["evidence"]:
        flows = ", ".join(receipt["android_flows"])
        note += f" Passed Android flows {flows}. Private QA evidence is in {receipt['evidence']}."
    print(f"Verified served APK for Android {version} and updated {args.dist}")
    if not receipt["tickets"]:
        return
    result = tracker(args.url, "/api/tickets/record-release",
                     {"tickets": receipt["tickets"], "version": version, "note": note})
    if result["recorded"]:
        print("Recorded release on " + ", ".join(f"#{ticket}" for ticket in result["recorded"]))
    if result["conflicts"]:
        message = "Tickets changed while the APK was being verified and remain available for triage: " + ", ".join(
            f"#{ticket}" for ticket in result["conflicts"]
        )
        if not args.from_commit:
            raise ValueError(message)
        print(message, file=sys.stderr)


def record_failure(args, ticket_ids, error):
    if isinstance(error, subprocess.CalledProcessError):
        command = error.cmd
        step = command[2] if len(command) >= 3 and command[:2] == ["mise", "run"] else Path(command[0]).name
        detail = f"`{step}` exited with code {error.returncode}. See the release command output for the failing check."
    elif isinstance(error, ValueError):
        detail = str(error)
    else:
        detail = type(error).__name__ + ". See the release command output for details."
    note = f"Android auto-publish for {args.from_commit} stopped before publication. {detail}"
    for ticket_id in ticket_ids:
        path = f"/api/tickets/{ticket_id}"
        try:
            ticket = tracker(args.url, path)
            if ticket.get("project", "android") == "android" and ticket["status"] not in ("closed", "blocked") and not any(
                entry["body"] == note for entry in ticket["notes"]
            ):
                tracker(args.url, path, {"note": note})
        except (OSError, ValueError, KeyError) as note_error:
            print(f"Could not record the auto-publish failure on ticket #{ticket_id}: {note_error}", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url", type=origin, default=os.environ.get("JELLYFIN_CONTROL_URL", "http://127.0.0.1:8787"))
    parser.add_argument("--data", type=Path, default=data_dir())
    parser.add_argument("--keys", type=Path, default=signing_dir())
    parser.add_argument("--dist", type=Path, default=ROOT / "dist")
    parser.add_argument("--ticket", type=int, action="append")
    parser.add_argument("--no-tickets", action="store_true", help="Publish an update without changing tickets")
    parser.add_argument("--resume", type=int, metavar="CODE", help="Retry delivery verification and tracker updates")
    parser.add_argument("--from-commit", help=argparse.SUPPRESS)
    parser.add_argument("--version")
    parser.add_argument("--code", type=int)
    parser.add_argument("--abi", action="append", choices=APK_ABIS, default=[])
    parser.add_argument("--quick", action="store_true", help="Run control tests plus any selected checks or Android flows")
    parser.add_argument("--check", action="append", choices=("check", "test", "control:test", "visual:test"),
                        help="Choose the checks for this release")
    parser.add_argument("--android-flow", action="append", choices=(*FLOW_NAMES, "all"))
    parser.add_argument("--compare-previous", action="store_true", help="Also replay against the previous published APK")
    notes = parser.add_mutually_exclusive_group()
    notes.add_argument("--notes", default="")
    notes.add_argument("--notes-file", type=Path)
    args = parser.parse_args()
    if (sum((args.resume is not None, args.ticket is not None, args.no_tickets)) != 1
            or args.ticket and (min(args.ticket) < 1 or max(args.ticket) >= 10**18 or len(set(args.ticket)) > 100)
            or args.resume is not None and not 0 < args.resume <= 2_100_000_000):
        parser.error("Provide 1 to 100 positive --ticket IDs, --no-tickets, or --resume CODE")
    if args.compare_previous and not args.android_flow:
        parser.error("--compare-previous needs at least one --android-flow")
    if args.from_commit is not None and (args.resume is not None or not 12 <= len(args.from_commit) <= 64
                                         or any(c not in "0123456789abcdef" for c in args.from_commit)):
        parser.error("Automatic releases require an abbreviated Git revision")
    os.umask(0o077)
    published = args.resume
    revisions = []

    def verify(apk, release, signer, previous):
        return run_checks(args, apk, release, signer, previous, revisions)

    def complete(receipt):
        nonlocal published
        published = receipt["release"]["version_code"]
        finish(args, receipt)

    try:
        if args.resume is not None:
            directory = args.data.resolve() / "android"
            with lock(directory):
                finish(args, json.loads((directory / f"{args.resume}.ship.json").read_text()))
        else:
            # Confirm the server is reachable and speaks the cursor API before staging a release.
            tracker(args.url, "/api/inbox?since=0")
            revisions = [] if args.no_tickets else ticket_revisions(args)
            if args.from_commit and args.ticket and not revisions:
                print("No eligible tickets in the Android fix commit")
                return 0
            publish(args, staged=verify, finished=complete, expected_revision=args.from_commit)
    except (KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Android ship: {error}", file=sys.stderr)
        if published is not None:
            print(f"Delivery can be retried with the same settings and --resume {published}.", file=sys.stderr)
        elif args.from_commit:
            record_failure(args, [ticket["id"] for ticket in revisions] or args.ticket or [], error)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
