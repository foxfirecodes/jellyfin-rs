import argparse
import json
import os
from pathlib import Path
import sys
from urllib.parse import urlencode
from urllib.request import Request, urlopen
from uuid import uuid4

from common import PRIORITIES, PROJECTS, STATUSES, origin


def request(server, path, data=None):
    body = json.dumps(data).encode() if data is not None else None
    headers = {"Content-Type": "application/json"} if body is not None else {}
    return urlopen(Request(server + path, data=body, headers=headers), timeout=10)


def inbox(server, since, project=None):
    query = {} if since is None else {"since": since}
    if project is not None:
        query["project"] = project
    tickets = {}
    while True:
        with request(server, "/api/inbox?" + urlencode(query)) as response:
            page = json.load(response)
        tickets.update((ticket["id"], ticket) for ticket in page["tickets"])
        cursor = page["cursor"]
        if not page["more"]:
            return {"cursor": cursor, "tickets": sorted(tickets.values(), key=lambda ticket: ticket["revision"])}
        query["after"] = cursor


def run(args, parser):
    if args.command == "inbox":
        if args.since is not None and args.since < 0:
            parser.error("The inbox cursor must be nonnegative")
        result = inbox(args.url, args.since, args.project)
        if args.json:
            print(json.dumps(result, indent=2))
        else:
            for ticket in result["tickets"]:
                note = " ".join((ticket["note"] or "").split())
                title = " ".join(ticket["title"].split())
                evidence = "".join(f" [{kind}]" for kind in ("screenshot", "trace") if ticket[f"has_{kind}"])
                build = ticket["note_build"] or ticket["client_build"]
                priority = f' · {ticket["priority"].upper()}' if ticket.get("priority") else ""
                print(f'#{ticket["id"]} {ticket["status"]} · {ticket.get("project", "desktop")}{priority}'
                      f' · {ticket["activity"]} · {title}{evidence}'
                      + (f" · {build}" if build else "")
                      + (f' · {ticket["note_kind"]} {note}' if note else ''))
            print(f'Cursor {result["cursor"]}')
        return
    if args.command == "list":
        query = {key: val for key in ("project", "status", "before") if (val := getattr(args, key)) is not None}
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
    if args.command == "trace":
        path += "/trace"
    elif args.command == "reply":
        path += "/reply"
        data = {"submission": args.submission or str(uuid4()), "note": args.note,
                "client_build": args.build, "reopen": args.reopen}
    elif args.command == "update":
        data = {key: value for key in ("project", "status", "shipped_in", "note")
                if (value := getattr(args, key)) is not None}
        if args.priority is not None:
            data["priority"] = None if args.priority == "unassigned" else args.priority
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
    listing.add_argument("--project", choices=PROJECTS)
    listing.add_argument("--status", choices=STATUSES)
    listing.add_argument("--before", type=int)
    incoming = commands.add_parser("inbox")
    incoming.add_argument("--project", choices=PROJECTS)
    incoming.add_argument("--since", type=int)
    incoming.add_argument("--json", action="store_true")
    commands.add_parser("show").add_argument("id", type=int)
    commands.add_parser("trace").add_argument("id", type=int)
    reply = commands.add_parser("reply")
    reply.add_argument("id", type=int)
    reply.add_argument("--note", default="")
    reply.add_argument("--build", default="")
    reply.add_argument("--reopen", action="store_true")
    reply.add_argument("--submission", help="A UUID to reuse when retrying the same reply")
    screenshot = commands.add_parser("screenshot")
    screenshot.add_argument("id", type=int)
    screenshot.add_argument("output", type=Path)
    update = commands.add_parser("update")
    update.add_argument("id", type=int)
    update.add_argument("--project", choices=PROJECTS)
    update.add_argument("--priority", type=str.lower, choices=(*PRIORITIES, "unassigned"))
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
