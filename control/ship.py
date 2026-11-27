"""Build, verify, and publish one Android release for a batch of private tickets."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import NamedTemporaryFile, mkdtemp

from common import data_dir, origin, signing_dir
from release import ROOT, lock, publish, verified_feed
from tickets import request

FLOW_NAMES = ("background-wake", "pip-dismiss-resume", "episode-handoff")


def tracker(server, path, body=None):
    with request(server, path, body) as response:
        return json.load(response)


def ticket_revisions(args):
    revisions = []
    for ticket_id in dict.fromkeys(args.ticket):
        ticket = tracker(args.url, f"/api/tickets/{ticket_id}")
        if ticket["status"] == "closed":
            raise ValueError(f"Ticket #{ticket_id} is closed")
        revisions.append({"id": ticket_id, "revision": ticket["revision"]})
    return revisions


def run_checks(args, apk, release, signer, previous, revisions):
    selected = (["control:test", *(args.check or [])] if args.quick
                else args.check or ["check", "test", "control:test"])
    selected = list(dict.fromkeys(selected))
    for task in selected:
        subprocess.run(["mise", "run", task], cwd=ROOT, check=True)
    evidence = None
    android = []
    if args.android_flow:
        directory = ROOT / "target/visual/android"
        directory.mkdir(parents=True, exist_ok=True)
        evidence_root = Path(mkdtemp(prefix=f"ship-{release['version_code']}-", dir=directory))
        output = evidence_root / "results"
        flows = FLOW_NAMES if "all" in args.android_flow else list(dict.fromkeys(args.android_flow))
        command = ["mise", "run", "visual:android", "--", "--apk", str(apk), "--output", str(output)]
        for flow in flows:
            command.extend(("--flow", flow))
        if args.compare_previous:
            if previous is None:
                raise ValueError("No previously published APK is available for comparison")
            command.extend(("--baseline", str(args.data.resolve() / "android" / f"{previous['version_code']}.apk")))
        subprocess.run(command, cwd=ROOT, check=True)
        android = [result["flow"] for result in json.loads((output / "results.json").read_text())
                   if result["role"] == "candidate" and result["status"] == "passed"]
        if android != list(flows):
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
        temporary.replace(args.dist / f"jellyfin-rs-{code}.apk")
        temporary = None
        with NamedTemporaryFile(dir=args.dist, delete=False) as output:
            temporary = Path(output.name)
            with (args.dist / f"jellyfin-rs-{code}.apk").open("rb") as source:
                shutil.copyfileobj(source, output)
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
        raise ValueError("Tickets changed while the APK was being verified and remain available for triage: "
                         + ", ".join(f"#{ticket}" for ticket in result["conflicts"]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url", type=origin, default=os.environ.get("JELLYFIN_CONTROL_URL", "http://127.0.0.1:8787"))
    parser.add_argument("--data", type=Path, default=data_dir())
    parser.add_argument("--keys", type=Path, default=signing_dir())
    parser.add_argument("--dist", type=Path, default=ROOT / "dist")
    parser.add_argument("--ticket", type=int, action="append")
    parser.add_argument("--no-tickets", action="store_true", help="Publish an update without changing tickets")
    parser.add_argument("--resume", type=int, metavar="CODE", help="Retry delivery verification and tracker updates")
    parser.add_argument("--version")
    parser.add_argument("--code", type=int)
    parser.add_argument("--abi", action="append", choices=("arm64-v8a", "x86_64"), default=[])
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
    os.umask(0o077)
    published = args.resume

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
            publish(args, staged=verify, finished=complete)
    except (KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Android ship: {error}", file=sys.stderr)
        if published is not None:
            print(f"Delivery can be retried with the same settings and --resume {published}.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
