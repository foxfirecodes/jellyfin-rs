import argparse
import base64
from email import policy
from email.parser import BytesParser
from html import escape
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from ipaddress import ip_address
import logging
import os
from pathlib import Path
import re
import shutil
from urllib.parse import parse_qs, urlencode, urlsplit

from common import LINUX_APPIMAGE, LINUX_DOWNLOAD_PATH, MAX_SCREENSHOT, STATUSES, data_dir, origin
import pages
from store import Invalid, Missing, Store, event_cursor, field, legacy_project, positive_id, project_key
from workflow_paseo import choices as workflow_choices
from workflow_queue import WorkflowQueue


MAX_BODY = (MAX_SCREENSHOT + 2) // 3 * 4 + 65536


class ControlServer(ThreadingHTTPServer):
    def __init__(self, address, directory, origins, *, workflow=False):
        if workflow and (not ip_address(address[0]).is_loopback
                         or any(urlsplit(value).hostname not in ("localhost", "127.0.0.1", "::1")
                                for value in origins)):
            raise ValueError("Enable Workflow only on a loopback control listener")
        self.store = Store(directory)
        self.workflow = WorkflowQueue(directory) if workflow else None
        self.releases = directory / "android"
        self.linux_appimage = directory / "linux" / LINUX_APPIMAGE
        self.origins = frozenset(origins)
        self.hosts = {urlsplit(value).netloc for value in origins}
        super().__init__(address, Handler)


class Handler(BaseHTTPRequestHandler):
    def setup(self):
        super().setup()
        self.connection.settimeout(20)

    def log_message(self, fmt, *args):
        # A report URL and client address do not need to enter the service log.
        pass

    def begin(self, status, mime, length):
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(length))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Referrer-Policy", "same-origin")
        self.send_header("Cross-Origin-Resource-Policy", "same-origin")
        integrity = " ".join(f"'{hash_}'" for _, hash_ in pages.SCRIPTS.values())
        presentation = (
            f"script-src '{pages.TAILWIND_INTEGRITY}' {integrity}; "
            "style-src 'self' 'unsafe-inline'; connect-src 'self'; "
            if mime.startswith("text/html") else "style-src 'self'; "
        )
        self.send_header("Content-Security-Policy", "default-src 'none'; " + presentation
                         + "img-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'")

    def send(self, status, data=b"", mime="application/json"):
        if isinstance(data, str):
            data = data.encode("utf-8")
        self.begin(status, mime, len(data))
        self.end_headers()
        if self.command != "HEAD" and data:
            self.wfile.write(data)

    def document(self, body, status=200):
        if self.server.workflow is not None:
            body = body.replace("<!-- workflow navigation -->", '<a href="/workflow">Workflow</a>', 1)
        self.send(status, body, "text/html; charset=utf-8")

    def json(self, body, status=200):
        self.send(status, json.dumps(body))

    def redirect(self, path):
        self.begin(303, "text/plain; charset=utf-8", 0)
        self.send_header("Location", path)
        self.end_headers()

    def download(self, path, filename, mime, missing_message):
        try:
            source = path.open("rb")
        except FileNotFoundError as error:
            raise Missing(missing_message) from error
        with source:
            self.begin(200, mime, os.fstat(source.fileno()).st_size)
            self.send_header("Content-Disposition", f'attachment; filename="{filename}"')
            self.end_headers()
            if self.command != "HEAD":
                shutil.copyfileobj(source, self.wfile, 256 * 1024)

    def body(self):
        raw = self.headers.get("Content-Length", "")
        if not re.fullmatch(r"\d{1,9}", raw):
            raise Invalid("A content length is required")
        size = int(raw)
        if size > MAX_BODY:
            raise Invalid("Report is too large")
        body = self.rfile.read(size)
        if len(body) != size:
            raise Invalid("Incomplete request")
        return body

    def json_body(self):
        if self.headers.get_content_type() != "application/json":
            raise Invalid("Send application/json")
        try:
            data = json.loads(self.body())
        except (UnicodeError, json.JSONDecodeError) as error:
            raise Invalid("Invalid JSON") from error
        if not isinstance(data, dict):
            raise Invalid("Send a JSON object")
        return data

    def form(self):
        mime = self.headers.get_content_type()
        if mime == "application/x-www-form-urlencoded":
            return {k: values[-1] for k, values in parse_qs(
                self.body().decode("utf-8", errors="replace"), keep_blank_values=True,
                max_num_fields=20,
            ).items()}, None
        if mime != "multipart/form-data":
            raise Invalid("Expected a form submission")
        content_type = self.headers["Content-Type"]
        header = ("Content-Type: " + content_type + "\r\nMIME-Version: 1.0\r\n\r\n").encode("ascii")
        multipart = BytesParser(policy=policy.default).parsebytes(header + self.body())
        if not multipart.is_multipart() or multipart.defects:
            raise Invalid("Invalid form upload")
        fields = {}
        screenshot = None
        for part in multipart.iter_parts():
            name = part.get_param("name", header="content-disposition")
            if name == "screenshot":
                screenshot = part.get_payload(decode=True)
            elif name in ("submission", "project", "priority", "kind", "title", "description", "client_build"):
                fields[name] = part.get_payload(decode=True).decode("utf-8", errors="replace")
        return fields, screenshot

    def route(self):
        if self.headers.get("Host", "").lower() not in self.server.hosts:
            self.send(421, "Unknown control server address", "text/plain; charset=utf-8")
            return
        target = urlsplit(self.path)
        if target.scheme or target.netloc:
            raise Invalid("Invalid request path")
        path = target.path
        post = self.command == "POST"
        if post:
            caller = self.headers.get("Origin")
            if (caller is not None and caller not in self.server.origins
                    or self.headers.get("Sec-Fetch-Site") == "cross-site"
                    or not path.startswith("/api/") and caller is None):
                self.send(403, "This form must be submitted from the control server",
                          "text/plain; charset=utf-8")
                return
        store = self.server.store
        if path == "/workflow" or path.startswith("/workflow/") or path.startswith("/api/workflow/"):
            self.workflow(path, post)
        elif path == "/api/inbox" and not post:
            query = parse_qs(target.query, max_num_fields=8)
            since = query.get("since", [None])[-1]
            after = query.get("after", ["0"])[-1]
            project = query.get("project", [None])[-1]
            self.json(store.inbox(event_cursor(since) if since is not None else None, event_cursor(after), project))
        elif path in ("/", "/api/tickets") and not post:
            query = parse_qs(target.query, max_num_fields=8)
            status = query.get("status", [None])[-1]
            before = query.get("before", [None])[-1]
            project = query.get("project", [None])[-1]
            view = query.get("view", ["list"])[-1]
            if path == "/" and view == "board":
                if status is not None and status not in STATUSES:
                    raise Invalid("Unknown ticket status")
                build = field({"client_build": query.get("client_build", [""])[-1]}, "client_build", 120)
                self.document(pages.board(store.board(project), project, build, list_status=status))
            else:
                tickets = store.list(status, positive_id(before) if before is not None else None, project)
                if path == "/":
                    build = field({"client_build": query.get("client_build", [""])[-1]}, "client_build", 120)
                    self.document(pages.inbox(tickets, status, build, project=project))
                else:
                    self.json(tickets)
        elif path == "/style.css" and not post:
            self.send(200, pages.CSS, "text/css; charset=utf-8")
        elif path in pages.SCRIPTS and not post:
            self.send(200, pages.SCRIPTS[path][0], "application/javascript; charset=utf-8")
        elif path == "/new":
            if not post:
                query = parse_qs(target.query, max_num_fields=8)
                build = field({"client_build": query.get("client_build", [""])[-1]}, "client_build", 120)
                project = project_key(query.get("project", [legacy_project("", build)])[-1])
                self.document(pages.new_report({"client_build": build, "project": project},
                                               remember_project="project" not in query))
                return
            fields, screenshot = self.form()
            try:
                ticket_id = store.create(fields, screenshot)
            except Invalid as error:
                self.document(pages.new_report(fields, str(error)), 400)
            else:
                build = field(fields, "client_build", 120)
                confirmation = {"reported": 1}
                if build:
                    confirmation["client_build"] = build
                self.redirect(f"/tickets/{ticket_id}?" + urlencode(confirmation))
        elif path == "/api/reports" and post:
            ticket_id = store.create(self.json_body())
            self.json({"id": ticket_id, "path": f"/tickets/{ticket_id}"}, 201)
        elif path == "/api/tickets/record-release" and post:
            self.json(store.record_release(self.json_body()))
        elif match := re.fullmatch(r"(/api)?/tickets/([1-9]\d{0,17})(?:/(screenshot|trace|reply))?", path, re.ASCII):
            api, identifier, action = match.groups()
            ticket_id = int(identifier)
            if action == "screenshot" and not post:
                data, mime = store.screenshot(ticket_id)
                self.send(200, data, mime)
            elif action == "trace" and not post:
                trace = store.trace(ticket_id)
                if api:
                    self.send(200, trace)
                else:
                    query = parse_qs(target.query, max_num_fields=8)
                    build = field({"client_build": query.get("client_build", [""])[-1]}, "client_build", 120)
                    self.document(pages.trace_view(ticket_id, json.loads(trace), build))
            elif action == "reply" and post and api:
                self.json(store.reply(ticket_id, self.json_body()))
            elif action == "reply" and post:
                data, _ = self.form()
                build = field(data, "client_build", 120)
                data["reopen"] = data.get("reopen") == "1"
                try:
                    store.reply(ticket_id, data)
                except Invalid as error:
                    self.document(pages.details(store.get(ticket_id), build=build, reply=data, warning=str(error)), 400)
                else:
                    self.redirect(f"/tickets/{ticket_id}?" + urlencode({"saved": 1, "client_build": build}))
            elif action:
                raise Missing("Unknown endpoint")
            elif post and api:
                self.json(store.update(ticket_id, self.json_body()))
            elif post:
                data, _ = self.form()
                build = field(data, "client_build", 120)
                if "board" in data:
                    scope = data["board"]
                    query = {} if scope == "all" else {"project": project_key(scope)}
                    list_status = field(data, "list_status", 12)
                    if list_status:
                        if list_status not in STATUSES:
                            raise Invalid("Unknown ticket status")
                        query["status"] = list_status
                    store.update(ticket_id, {"status": field(data, "status", 12, required=True)})
                    if build:
                        query["client_build"] = build
                    self.redirect("/?" + urlencode({"view": "board", **query}))
                else:
                    store.update(ticket_id, data)
                    self.redirect(f"/tickets/{ticket_id}?" + urlencode({"saved": 1, "client_build": build}))
            elif api:
                self.json(store.get(ticket_id))
            else:
                query = parse_qs(target.query, max_num_fields=8)
                build = field({"client_build": query.get("client_build", [""])[-1]}, "client_build", 120)
                self.document(pages.details(store.get(ticket_id), query.get("saved") == ["1"], build=build,
                                            reported=query.get("reported") == ["1"]))
        elif path == "/api/releases/android" and not post:
            try:
                manifest = (self.server.releases / "latest.json").read_bytes()
            except FileNotFoundError:
                self.send(204)
            else:
                self.send(200, manifest)
        elif path == "/android" and not post:
            try:
                envelope = json.loads((self.server.releases / "latest.json").read_bytes())
            except FileNotFoundError as error:
                raise Missing("No Android release has been published") from error
            release = json.loads(base64.b64decode(envelope["payload"], validate=True))
            self.redirect(f"/downloads/android/{positive_id(str(release['version_code']))}.apk")
        elif not post and (match := re.fullmatch(r"/downloads/android/([1-9]\d{0,9})\.apk", path, re.ASCII)):
            version = match.group(1)
            self.download(self.server.releases / f"{version}.apk", f"jellyfin-rs-{version}.apk",
                          "application/vnd.android.package-archive", "Android release not found")
        elif path == LINUX_DOWNLOAD_PATH and not post:
            self.download(self.server.linux_appimage, LINUX_APPIMAGE, "application/octet-stream",
                          "No Linux AppImage has been published")
        else:
            raise Missing("Unknown endpoint")

    def workflow(self, path, post):
        queue = self.server.workflow
        if queue is None:
            raise Missing("Workflow is available on the local control listener")
        if any(header in self.headers for header in ("Forwarded", "X-Forwarded-For", "X-Real-IP")):
            self.failure(403, "Use the local control listener directly")
            return
        if path == "/api/workflow/jobs" and post:
            self.json(queue.submit(self.json_body()))
        elif not post and (match := re.fullmatch(r"/api/workflow/jobs/([1-9]\d{0,17})", path)):
            self.json(queue.get(int(match[1])))
        elif path == "/workflow" and not post:
            self.document(pages.workflow(queue.settings(), queue.list(), *workflow_choices()))
        elif path == "/workflow/settings" and post:
            values, _ = self.form()
            queue.configure(values)
            self.redirect("/workflow")
        elif not post and (match := re.fullmatch(r"/workflow/([1-9]\d{0,17})", path)):
            self.document(pages.workflow_job(queue.get(int(match[1]))))
        else:
            raise Missing("Unknown workflow endpoint")

    def dispatch(self):
        try:
            self.route()
        except (BrokenPipeError, ConnectionResetError, TimeoutError):
            pass
        except ValueError as error:
            self.failure(400, str(error) if isinstance(error, Invalid) else "Invalid request")
        except Missing as error:
            self.failure(404, str(error))
        except Exception:
            logging.exception("Control request failed")
            self.failure(500, "Control server error")

    def failure(self, status, message):
        if self.path.startswith("/api/"):
            self.json({"error": message}, status)
        else:
            self.document(pages.layout("Request failed", f'<h1>{escape(message)}</h1><a href="/">Tickets</a>'),
                          status)

    do_GET = dispatch
    do_HEAD = dispatch
    do_POST = dispatch


def main():
    parser = argparse.ArgumentParser(description="Private Jellyfin Rust control server")
    parser.add_argument("--data", type=Path, default=data_dir())
    parser.add_argument("--bind", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=8787)
    parser.add_argument("--origin", type=origin, action="append", default=[])
    parser.add_argument("--workflow", action="store_true", help="Enable the workflow queue on loopback")
    args = parser.parse_args()
    os.umask(0o077)
    origins = args.origin or [f"http://{args.bind}:{args.port}", f"http://localhost:{args.port}"]
    with ControlServer((args.bind, args.port), args.data, origins, workflow=args.workflow) as server:
        print(f"Jellyfin Rust control listening on {args.bind}:{server.server_port}", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
