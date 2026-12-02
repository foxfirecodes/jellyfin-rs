import base64
import json
from pathlib import Path
import sqlite3
from subprocess import CalledProcessError
from tempfile import TemporaryDirectory
from threading import Thread
from types import SimpleNamespace
import unittest
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen
from uuid import uuid4

from common import LINUX_APPIMAGE, LINUX_DOWNLOAD_PATH
from publish_linux import publish
from server import ControlServer
from ship import record_failure, ticket_revisions
from store import Store
from tickets import inbox


PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j0lEAAAAASUVORK5CYII="
)


class ControlServerTest(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        server = ControlServer(("127.0.0.1", 0), Path(temp.name), ["http://example.test"])
        self.url = f"http://127.0.0.1:{server.server_port}"
        server.origins = {self.url}
        server.hosts = {self.url.split("://", 1)[1]}
        self.server = server
        thread = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.01})
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(thread.join)
        self.addCleanup(server.shutdown)

    def open(self, path, body=None, **headers):
        return urlopen(Request(self.url + path, data=body, headers=headers), timeout=5)

    def json(self, path, data=None):
        with self.open(path, None if data is None else json.dumps(data).encode(),
                       **{"Content-Type": "application/json"}) as response:
            return json.load(response)

    def test_phone_report_and_retry_keep_one_private_ticket_and_attachment(self):
        report = {
            "submission": str(uuid4()), "kind": "parity", "title": "<Playback>",
            "description": "Expected Pause to work", "client_build": "0.2.0 (12)",
            "screenshot": base64.b64encode(PNG).decode(),
        }
        receipt = self.json("/api/reports", report)
        self.assertEqual(receipt, self.json("/api/reports", report))
        self.assertEqual(len(self.json("/api/tickets")["tickets"]), 1)
        with self.open(receipt["path"]) as page:
            self.assertIn(b"&lt;Playback&gt;", page.read())
        ticket = self.json(f"/api/tickets/{receipt['id']}", {
            "status": "triaged", "note": "Use fixture Signal", "shipped_in": "0.2.1",
        })
        self.assertEqual(ticket["notes"][0]["body"], "Use fixture Signal")
        self.assertEqual(ticket["shipped_in"], "0.2.1")
        with self.open(ticket["screenshot_path"]) as attachment:
            self.assertEqual(attachment.read(), PNG)
            self.assertEqual(attachment.headers["Cache-Control"], "no-store")

    def test_browser_upload_and_edit(self):
        fields = {"submission": str(uuid4()), "kind": "bug", "title": "Playback freezes"}
        body = bytearray()
        for name, value in fields.items():
            body.extend(f'--image\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n'.encode())
        body.extend(b'--image\r\nContent-Disposition: form-data; name="screenshot"; filename="frame.png"\r\n'
                    b'Content-Type: image/png\r\n\r\n' + PNG + b"\r\n--image--\r\n")
        with self.open("/new", bytes(body), **{
                "Content-Type": "multipart/form-data; boundary=image", "Origin": self.url}) as page:
            self.assertIn(b"Attached screenshot", page.read())
        with self.open("/tickets/1", b"status=blocked&note=Waiting+for+a+sample", **{
                "Content-Type": "application/x-www-form-urlencoded", "Origin": self.url}) as page:
            self.assertIn(b'<option value="blocked" selected>Blocked</option>', page.read())
        self.assertEqual([ticket["id"] for ticket in self.json("/api/tickets?status=blocked")["tickets"]], [1])
        with self.open("/?status=blocked") as page:
            self.assertIn(b"Playback freezes", page.read())
        with self.open("/tickets/1", b"status=closed&shipped_in=0.2.1&note=Fixed", **{
                "Content-Type": "application/x-www-form-urlencoded", "Origin": self.url}) as page:
            self.assertIn(b"Saved.", page.read())
        self.assertEqual(self.json("/api/tickets/1")["status"], "closed")
        self.assertFalse(self.json("/api/tickets?status=blocked")["tickets"])

    def report(self, **fields):
        return self.json("/api/reports", {"submission": str(uuid4()), "kind": "bug",
                                         "title": "Playback freezes", **fields})["id"]

    def test_web_report_confirms_submission_and_links_to_another_in_the_same_project(self):
        fields = {"submission": str(uuid4()), "kind": "bug", "title": "Report from the browser",
                  "project": "server", "client_build": "Test build"}
        headers = {"Origin": self.url, "Content-Type": "application/x-www-form-urlencoded"}
        with self.open("/new", urlencode(fields).encode(), **headers) as page:
            confirmation = page.read()
            self.assertIn("/tickets/1?reported=1&client_build=Test+build", page.url)
            self.assertIn(b'<p role="status">Ticket #1 submitted.</p>', confirmation)
            self.assertIn(b'href="/new?project=server&amp;client_build=Test+build">Submit another?', confirmation)
        with self.open("/tickets/1") as page:
            self.assertNotIn(b"Submit another?", page.read())
        with self.open("/new") as page:
            self.assertIn(b"data-remember-project", page.read())
        with self.open("/new?project=android") as page:
            form = page.read()
            self.assertIn(b'<option value="android" selected>Android</option>', form)
            self.assertNotIn(b"data-remember-project", form)
        with self.assertRaises(HTTPError) as error:
            self.open("/new", urlencode({**fields, "title": ""}).encode(), **headers)
        with error.exception as page:
            form = page.read()
            self.assertIn(b'<option value="server" selected>Server</option>', form)
            self.assertNotIn(b"data-remember-project", form)

    def test_ticket_dialog_is_available_from_list_and_board_with_a_standalone_link(self):
        ticket = self.report(project="server")
        for path in ("/?project=server&view=list", "/?project=server&view=board"):
            with self.open(path) as page:
                markup = page.read()
                self.assertIn(f'data-open-ticket href="/tickets/{ticket}"'.encode(), markup)
                self.assertIn(b'<dialog class="ticket-dialog" aria-label="Ticket details">', markup)
                self.assertIn(b'data-ticket-fullscreen>Fullscreen</a>', markup)
                self.assertIn(b'src="/ticket-dialog.js" integrity="sha384-', markup)
                self.assertIn("connect-src 'self'", page.headers["Content-Security-Policy"])
        with self.open(f"/tickets/{ticket}") as page:
            markup = page.read()
            self.assertIn(b"<article data-ticket-details>", markup)
            self.assertIn(b"Playback freezes", markup)
            self.assertNotIn(b"<dialog", markup)
        with self.open("/ticket-dialog.js") as script:
            self.assertEqual(script.headers.get_content_type(), "application/javascript")

    def test_project_and_priority_follow_browser_reports_into_the_list_and_board(self):
        with self.open("/new?project=server") as page:
            self.assertIn(b'<option value="server" selected>Server</option>', page.read())
        fields = {"submission": str(uuid4()), "kind": "bug", "title": "Fixture server report",
                  "project": "server", "priority": "p0"}
        body = bytearray()
        for name, value in fields.items():
            body.extend(f'--form\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n'.encode())
        body.extend(b"--form--\r\n")
        with self.open("/new", bytes(body), **{"Origin": self.url,
                       "Content-Type": "multipart/form-data; boundary=form"}) as page:
            self.assertIn(b'<option value="p0" selected>P0</option>', page.read())
        android = self.report(device="Fixture device · Android 16", client_build="0.3.2 (11)", title="Phone report")
        self.report(project="server", title="Unassigned report")
        (ticket, _) = self.json("/api/tickets?project=server")["tickets"][::-1]
        self.assertEqual((ticket["project"], ticket["priority"]), ("server", "p0"))
        self.assertEqual([t["id"] for t in inbox(self.url, None, "android")["tickets"]], [android])
        with self.open("/?project=server&view=board&status=blocked") as page:
            board = page.read()
            self.assertIn(b'id="lane-blocked"', board)
            self.assertNotIn(b"Phone report", board)
            self.assertLess(board.index(b"Fixture server report"), board.index(b"Unassigned report"))
            self.assertIn(b'href="/?view=list&amp;status=blocked&amp;project=server"', board)
            self.assertIn(b"script-src 'sha384-", page.headers["Content-Security-Policy"].encode())
        number = ticket["id"]
        form = {"Origin": self.url, "Content-Type": "application/x-www-form-urlencoded"}
        with self.open(f"/tickets/{number}", b"board=server&status=triaged&list_status=blocked", **form) as page:
            self.assertIn("view=board&project=server&status=blocked", page.url)
        with self.open(f"/tickets/{number}", b"project=desktop&status=blocked&priority=p2", **form) as page:
            self.assertIn(b'<option value="desktop" selected>Desktop</option>', page.read())
        moved = self.json(f"/api/tickets/{number}")
        self.assertEqual((moved["project"], moved["status"], moved["priority"]), ("desktop", "blocked", "p2"))
        self.assertIsNone(self.json(f"/api/tickets/{number}", {"priority": None})["priority"])

    def test_project_and_priority_validation_preserves_legacy_submission_retries(self):
        id_ = self.report(client_build="0.3.2 (11) · 123456789abc")
        self.assertEqual(self.json(f"/api/tickets/{id_}")["project"], "android")
        self.assertEqual(self.json(f"/api/tickets/{self.report()}")["project"], "desktop")
        for fields in ({"project": "other"}, {"project": None}, {"priority": "p4"}, {"priority": []}):
            with self.assertRaises(HTTPError) as error:
                self.report(**fields)
            with error.exception as response:
                self.assertEqual(response.code, 400)
        self.assertEqual(len(self.json("/api/tickets")["tickets"]), 2)

    def test_phone_trace_is_optional_and_rejects_fields_outside_the_allowlist(self):
        plain = self.report()
        trace = {"version": 1, "current": {"surface": 1, "playing": 0}, "last_background_ms": 160_000,
                 "events": [{"event": "foreground", "ago_ms": 450, "value": 160_000},
                            {"event": "loading", "ago_ms": 42, "value": 0}]}
        ticket = self.report(trace=trace)
        self.assertFalse(self.json(f"/api/tickets/{plain}")["has_trace"])
        self.assertTrue(self.json(f"/api/tickets/{ticket}")["has_trace"])
        with self.open(f"/api/tickets/{ticket}/trace") as attachment:
            self.assertEqual(json.load(attachment), trace)
            self.assertEqual(attachment.headers["Cache-Control"], "no-store")
        with self.open(f"/tickets/{ticket}/trace") as page:
            self.assertIn(b"foreground", page.read())
        for invalid in (dict(trace, server="https://private.example"),
                        dict(trace, current={"title": "Example"}),
                        dict(trace, events=trace["events"][::-1]),
                        dict(trace, events=[{"event": "loading", "ago_ms": 1, "value": 0}] * 65)):
            with self.assertRaises(HTTPError) as error:
                self.report(trace=invalid)
            self.assertEqual(error.exception.code, 400)
            error.exception.close()
        self.assertEqual(len(self.json("/api/tickets")["tickets"]), 2)

    def test_restart_trace_accepts_prior_checkpoints_and_rejects_private_fields(self):
        prior = {"checkpoint_ago_ms": 8600, "events": [], "current": {}, "last_background_ms": 0,
                 "startup": [{"phase": 1, "elapsed_ms": 0}, {"phase": 9, "elapsed_ms": 435}]}
        trace = {"version": 2, "events": [], "current": {"visible": 1}, "last_background_ms": 0,
                 "startup": [{"phase": 1, "elapsed_ms": 0}, {"phase": 18, "elapsed_ms": 664}],
                 "previous_sessions": [prior]}
        ticket = self.report(trace=trace)
        self.assertEqual(self.json(f"/api/tickets/{ticket}/trace"), trace)
        invalid_traces = (
            dict(trace, previous_sessions=[prior] * 4),
            dict(trace, previous_sessions=[dict(prior, checkpoint_ago_ms=86_400_001)]),
            dict(trace, previous_sessions=[dict(prior, server="https://private.example")]),
            dict(trace, previous_sessions=[dict(prior, startup=[{"phase": "token", "elapsed_ms": 0}])]),
        )
        for invalid in invalid_traces:
            with self.assertRaises(HTTPError) as error:
                self.report(trace=invalid)
            self.assertEqual(error.exception.code, 400)
            error.exception.close()

    def test_audio_trace_keeps_output_and_resume_diagnostics_across_runs(self):
        state = {"audio_output_encoding": 6, "audio_output_channels": 6, "audio_output_sample_rate": 48000}
        events = [
            {"event": "audio_output_initialized", "ago_ms": 2500, "value": 196608},
            {"event": "audio_pause_request", "ago_ms": 1800, "value": 14500},
            {"event": "audio_play_request", "ago_ms": 1000, "value": 14800},
            {"event": "audio_underrun", "ago_ms": 800, "value": 200},
            {"event": "audio_underrun_buffer", "ago_ms": 800, "value": 14600},
            {"event": "audio_position_advancing", "ago_ms": 400, "value": 0},
        ]
        current = {"current": state, "events": events, "last_background_ms": 0,
                   "startup": [{"phase": 1, "elapsed_ms": 0}]}
        trace = dict(current, version=2, previous_sessions=[dict(current, checkpoint_ago_ms=25000)])
        ticket = self.report(trace=trace)
        self.assertEqual(self.json(f"/api/tickets/{ticket}/trace"), trace)
        for invalid in (
            dict(trace, current=dict(state, audio_output_sample_rate="48000")),
            dict(trace, events=[dict(events[3], value=600001)]),
            dict(trace, events=[dict(events[3], source="private.mkv")]),
        ):
            with self.assertRaises(HTTPError) as error:
                self.report(trace=invalid)
            self.assertEqual(error.exception.code, 400)
            error.exception.close()

    def test_browser_still_happens_reopens_existing_ticket_with_current_build(self):
        ticket = self.report(client_build="0.3.10 (22)")
        url = f"/tickets/{ticket}"
        self.json("/api" + url, {"status": "closed", "shipped_in": "0.3.12 (24)"})
        cursor = inbox(self.url, None)["cursor"]
        build = "0.3.12 (24) · d4e5f6"
        with self.open(url + "?" + urlencode({"client_build": build})) as response:
            page = response.read().decode()
            self.assertIn(f'value="{build}"', page)
            self.assertIn("Still happens", page)
        form = urlencode({"submission": str(uuid4()), "client_build": build,
                          "reopen": 1, "note": "Only after deep idle"}).encode()
        for _ in range(2):
            with self.open(url + "/reply", form, **{"Origin": self.url,
                           "Content-Type": "application/x-www-form-urlencoded"}) as response:
                self.assertIn(b"Only after deep idle", response.read())
        reopened = self.json("/api" + url)
        self.assertEqual(reopened["status"], "new")
        self.assertEqual(reopened["shipped_in"], "0.3.12 (24)")
        self.assertEqual(len(reopened["notes"]), 1)
        self.assertEqual(reopened["notes"][0]["client_build"], build)
        self.json("/api" + url, {"status": "triaged", "note": "Investigating"})
        (change,) = inbox(self.url, cursor)["tickets"]
        self.assertEqual(change["note"], "Only after deep idle")
        self.assertEqual(inbox(self.url, change["revision"])["tickets"], [])

    def test_inbox_pages_by_activity_and_includes_replies_on_closed_tickets(self):
        first = self.report()
        self.json(f"/api/tickets/{first}", {"status": "closed"})
        cursor = inbox(self.url, None)["cursor"]
        for _ in range(51):
            self.report()
        self.json(f"/api/tickets/{first}/reply", {"submission": str(uuid4()), "note": "Confirmed fixed"})
        changed = inbox(self.url, cursor)
        self.assertEqual(len(changed["tickets"]), 52)
        self.assertEqual(changed["tickets"][-1]["id"], first)
        self.assertEqual(changed["tickets"][-1]["activity"], "reply")
        self.assertEqual(changed["tickets"][-1]["status"], "closed")
        self.assertEqual(inbox(self.url, changed["cursor"])["tickets"], [])

    def test_recording_release_skips_concurrent_replies_and_is_safe_to_retry(self):
        fixed, changed, server = self.report(project="android"), self.report(project="android"), self.report(project="server")
        revisions = [{"id": ticket, "revision": self.json(f"/api/tickets/{ticket}")["revision"]}
                     for ticket in (fixed, changed, server)]
        reply = {"submission": str(uuid4()), "client_build": "0.3.12 (24)", "note": "More details"}
        self.json(f"/api/tickets/{changed}/reply", reply)
        body = {"tickets": revisions, "version": "0.3.13 (25)", "note": "Passed the Android deep idle replay."}
        result = {"recorded": [fixed], "conflicts": [changed, server]}
        self.assertEqual(self.json("/api/tickets/record-release", body), result)
        self.assertEqual(self.json("/api/tickets/record-release", body), result)
        shipped = self.json(f"/api/tickets/{fixed}")
        self.assertEqual(shipped["status"], "closed")
        self.assertEqual(shipped["shipped_in"], "0.3.13 (25)")
        self.assertEqual([note["kind"] for note in shipped["notes"]], ["release"])
        self.assertEqual(self.json(f"/api/tickets/{changed}")["status"], "new")
        self.assertEqual(self.json(f"/api/tickets/{server}")["status"], "new")
        self.json(f"/api/tickets/{fixed}/reply", {**reply, "submission": str(uuid4()), "reopen": True})
        self.assertEqual(self.json("/api/tickets/record-release", body), result)
        self.assertEqual(self.json(f"/api/tickets/{fixed}")["status"], "new")

    def test_automatic_release_keeps_other_eligible_fixes_when_a_ticket_is_blocked_or_missing(self):
        fixed, blocked, closed = (self.report(project="android") for _ in range(3))
        server = self.report(project="server")
        self.json(f"/api/tickets/{blocked}", {"status": "blocked"})
        self.json(f"/api/tickets/{closed}", {"status": "closed"})
        args = SimpleNamespace(url=self.url, from_commit="123456789abc", ticket=[blocked, 999, fixed, closed, server])
        self.assertEqual(ticket_revisions(args), [
            {"id": fixed, "revision": self.json(f"/api/tickets/{fixed}")["revision"]},
        ])

    def test_automatic_release_failure_records_the_check_once_without_closing_the_ticket(self):
        fixed, blocked = self.report(project="android"), self.report(project="android")
        self.json(f"/api/tickets/{fixed}", {"status": "triaged"})
        self.json(f"/api/tickets/{blocked}", {"status": "blocked"})
        args = SimpleNamespace(url=self.url, from_commit="123456789abc")
        failure = CalledProcessError(1, ["mise", "run", "check"])
        record_failure(args, [fixed, blocked], failure)
        record_failure(args, [fixed, blocked], failure)
        ticket = self.json(f"/api/tickets/{fixed}")
        self.assertEqual(ticket["status"], "triaged")
        self.assertIsNone(ticket["shipped_in"])
        self.assertEqual(len(ticket["notes"]), 1)
        self.assertIn("`check` exited with code 1", ticket["notes"][0]["body"])
        self.assertEqual(self.json(f"/api/tickets/{blocked}")["notes"], [])

    def test_other_origins_and_unknown_hosts_cannot_submit_or_read(self):
        with self.assertRaises(HTTPError) as error:
            self.open("/api/reports", b"{}", Origin="http://outside.test",
                      **{"Content-Type": "application/json"})
        self.assertEqual(error.exception.code, 403)
        error.exception.close()
        with self.assertRaises(HTTPError) as error:
            self.open("/api/tickets", Host="outside.test")
        self.assertEqual(error.exception.code, 421)
        error.exception.close()

    def test_invalid_attachment_leaves_no_ticket(self):
        with self.assertRaises(HTTPError) as error:
            self.json("/api/reports", {"submission": str(uuid4()), "kind": "bug", "title": "Failure",
                                       "screenshot": base64.b64encode(b"<svg></svg>").decode()})
        self.assertEqual(error.exception.code, 400)
        error.exception.close()
        self.assertFalse(self.json("/api/tickets")["tickets"])

    def test_empty_release_feed_and_streamed_apk(self):
        with self.open("/api/releases/android") as response:
            self.assertEqual(response.status, 204)
        self.server.releases.mkdir()
        (self.server.releases / "4.apk").write_bytes(b"APK bytes")
        with self.open("/downloads/android/4.apk") as response:
            self.assertEqual(response.read(), b"APK bytes")

    def test_tracker_header_downloads_latest_published_linux_appimage(self):
        with self.open("/") as page:
            header = page.read().split(b"</header>", 1)[0]
            self.assertIn(b'<a href="/android">Android APK</a>', header)
            self.assertIn(f'<a href="{LINUX_DOWNLOAD_PATH}">Linux AppImage</a>'.encode(), header)
        with self.assertRaises(HTTPError) as error:
            self.open(LINUX_DOWNLOAD_PATH)
        with error.exception as response:
            self.assertEqual(response.code, 404)
            self.assertIn(b"No Linux AppImage has been published", response.read())

        directory = self.server.linux_appimage.parent.parent
        source = directory / "build.AppImage"
        appimage_header = b"\x7fELF\x02\x01\x01\0AI\x02" + b"\0" * 7 + b"\x3e\0"
        for build in (b"first build", b"updated build"):
            image = appimage_header + build
            source.write_bytes(image)
            publish(source, directory)
            with self.open(LINUX_DOWNLOAD_PATH) as response:
                self.assertEqual(response.headers["Content-Disposition"],
                                 f'attachment; filename="{LINUX_APPIMAGE}"')
                self.assertEqual(response.headers["Cache-Control"], "no-store")
                self.assertEqual(response.read(), image)

        source.write_bytes(b"not an AppImage")
        with self.assertRaisesRegex(ValueError, "Expected an x86-64 AppImage"):
            publish(source, directory)
        with urlopen(Request(self.url + LINUX_DOWNLOAD_PATH, method="HEAD"), timeout=5) as response:
            self.assertEqual(response.headers["Content-Length"], str(len(image)))
            self.assertEqual(response.read(), b"")
        with self.open(LINUX_DOWNLOAD_PATH) as response:
            self.assertEqual(response.read(), image)


class TicketMigrationTest(unittest.TestCase):
    def test_existing_tickets_keep_their_ids_notes_and_attachments(self):
        with TemporaryDirectory() as temp:
            directory = Path(temp)
            with sqlite3.connect(directory / "tickets.sqlite3") as db:
                db.execute("PRAGMA foreign_keys=ON")
                db.executescript("""
                    CREATE TABLE tickets (
                        id INTEGER PRIMARY KEY, submission TEXT NOT NULL UNIQUE,
                        kind TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'new'
                            CHECK (status IN ('new', 'triaged', 'closed')),
                        title TEXT NOT NULL, description TEXT NOT NULL, client_build TEXT NOT NULL,
                        device TEXT NOT NULL, screen TEXT NOT NULL, shipped_in TEXT, screenshot BLOB,
                        screenshot_type TEXT, created TEXT NOT NULL DEFAULT (datetime('now'))
                    );
                    CREATE TABLE notes (
                        id INTEGER PRIMARY KEY, ticket_id INTEGER NOT NULL REFERENCES tickets(id),
                        body TEXT NOT NULL, created TEXT NOT NULL DEFAULT (datetime('now'))
                    );
                """)
                db.execute("INSERT INTO tickets VALUES (42, ?, 'bug', 'triaged', 'Playback', 'Details',"
                           " '0.2.1', 'Phone', 'Player', NULL, ?, 'image/png', '2026-01-01 00:00:00')",
                           (str(uuid4()), PNG))
                db.execute("INSERT INTO notes (ticket_id, body) VALUES (42, 'Existing note')")

            store = Store(directory)
            ticket = store.get(42)
            self.assertEqual(ticket["status"], "triaged")
            self.assertEqual(ticket["created"], "2026-01-01 00:00:00")
            self.assertEqual(ticket["notes"][0]["body"], "Existing note")
            self.assertEqual(store.inbox()["tickets"][0]["note"], "Existing note")
            self.assertEqual(store.screenshot(42), (PNG, "image/png"))
            self.assertEqual(store.update(42, {"status": "blocked"})["status"], "blocked")

            restarted = Store(directory)
            self.assertEqual(restarted.get(42)["status"], "blocked")
            new_id = restarted.create({"submission": str(uuid4()), "kind": "bug", "title": "New report"})
            self.assertEqual(new_id, 43)
            self.assertEqual(restarted.get(new_id)["status"], "new")


if __name__ == "__main__":
    unittest.main()
