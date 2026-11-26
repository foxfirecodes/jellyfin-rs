import argparse
import json
import os
from pathlib import Path
import sys
from urllib.parse import urlencode
from urllib.request import Request, urlopen

from common import STATUSES, origin


def request(server, path, data=None):
    body = json.dumps(data).encode() if data is not None else None
    headers = {"Content-Type": "application/json"} if body is not None else {}
    return urlopen(Request(server + path, data=body, headers=headers), timeout=10)


def run(args, parser):
    if args.command == "list":
        query = {key: val for key in ("status", "before") if (val := getattr(args, key)) is not None}
        path = "/api/tickets?" + urlencode(query)
    else:
        if args.id < 1:
            parser.error("Ticket IDs are positive integers")
        path = f"/api/tickets/{args.id}"
    if args.command == "screenshot":
        with request(args.url, path + "/screenshot") as response:
            with args.output.open("xb") as output:
                output.write(response.read())
        print(args.output)
        return
    data = None
    if args.command == "update":
        data = {key: value for key in ("status", "shipped_in", "note")
                if (value := getattr(args, key)) is not None}
        if args.note_file:
            data["note"] = args.note_file.read_text()
        if not data:
            parser.error("Provide a status, shipped version, or note")
    with request(args.url, path, data) as response:
        print(json.dumps(json.load(response), indent=2))


def main():
    parser = argparse.ArgumentParser(description="Read or triage private Jellyfin Rust tickets")
    parser.add_argument("--url", type=origin,
                        default=os.environ.get("JELLYFIN_CONTROL_URL", "http://127.0.0.1:8787"))
    commands = parser.add_subparsers(dest="command", required=True)
    listing = commands.add_parser("list")
    listing.add_argument("--status", choices=STATUSES)
    listing.add_argument("--before", type=int)
    commands.add_parser("show").add_argument("id", type=int)
    screenshot = commands.add_parser("screenshot")
    screenshot.add_argument("id", type=int)
    screenshot.add_argument("output", type=Path)
    update = commands.add_parser("update")
    update.add_argument("id", type=int)
    update.add_argument("--status", choices=STATUSES)
    update.add_argument("--shipped-in")
    notes = update.add_mutually_exclusive_group()
    notes.add_argument("--note")
    notes.add_argument("--note-file", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    try:
        run(args, parser)
    except (OSError, ValueError) as error:
        print(f"Tickets: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
