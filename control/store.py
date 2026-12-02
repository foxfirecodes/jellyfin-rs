import base64
import binascii
from contextlib import contextmanager
import json
import re
import sqlite3
from uuid import UUID

from common import KINDS, MAX_SCREENSHOT, PRIORITIES, PROJECTS, STATUSES
from evidence import valid_trace


class Invalid(ValueError):
    pass


class Missing(LookupError):
    pass


def field(data, key, limit, *, required=False):
    value = data.get(key, "")
    if not isinstance(value, str) or len(value) > limit or "\0" in value:
        raise Invalid(f"{key.replace('_', ' ').capitalize()} must be text up to {limit} characters")
    value = value.strip()
    if required and not value:
        raise Invalid(f"Enter a {key}")
    return value


def picture(data):
    if not data:
        return None, None
    if len(data) > MAX_SCREENSHOT:
        raise Invalid("Screenshots must be 5 MB or smaller")
    if data.startswith(b"\x89PNG\r\n\x1a\n"):
        return data, "image/png"
    if data.startswith(b"\xff\xd8\xff"):
        return data, "image/jpeg"
    raise Invalid("Attach a PNG or JPEG screenshot")


def submission_id(data):
    try:
        return str(UUID(field(data, "submission", 36, required=True)))
    except ValueError as error:
        raise Invalid("Invalid submission ID") from error


def project_key(value):
    if not isinstance(value, str) or value not in PROJECTS:
        raise Invalid("Choose a project")
    return value


def legacy_project(device, build):
    device = device.lower()
    if device in ("linux", "windows", "macos"):
        return "desktop"
    if device == "server":
        return "server"
    if re.search(r"\bandroid\b", device) or re.search(r"\(\d+\)(?:\s+·\s+\S+)?$", build):
        return "android"
    return "desktop"


def priority_key(value):
    if value in (None, ""):
        return None
    if value not in PRIORITIES:
        raise Invalid("Choose P0, P1, P2, P3, or Unassigned")
    return value


class Store:
    def __init__(self, directory):
        directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.path = directory / "tickets.sqlite3"
        with self.connect() as db:
            db.execute("PRAGMA journal_mode=WAL")
            # Replacing the parent table preserves ticket IDs and their note references.
            db.execute("PRAGMA foreign_keys=OFF")
            db.execute("BEGIN IMMEDIATE")
            version = db.execute("PRAGMA user_version").fetchone()[0]
            if version == 3:
                return
            if version not in (0, 1, 2):
                raise RuntimeError(f"Unsupported ticket database version {version}")
            if version == 0:
                self.migrate_status(db)
            if version < 2:
                self.migrate_events(db)
            self.migrate_projects(db)
            if db.execute("PRAGMA foreign_key_check").fetchone() is not None:
                raise RuntimeError("Ticket database contains invalid note references")
            db.execute("PRAGMA user_version=3")

    @staticmethod
    def migrate_events(db):
        db.execute("ALTER TABLE tickets ADD COLUMN trace TEXT")
        db.execute("ALTER TABLE notes ADD COLUMN kind TEXT NOT NULL DEFAULT 'triage'")
        db.execute("ALTER TABLE notes ADD COLUMN client_build TEXT NOT NULL DEFAULT ''")
        db.execute("ALTER TABLE notes ADD COLUMN submission TEXT")
        db.execute("CREATE UNIQUE INDEX notes_submission ON notes(submission)")
        db.execute("""
            CREATE TABLE ticket_events (
                id INTEGER PRIMARY KEY,
                ticket_id INTEGER NOT NULL REFERENCES tickets(id),
                kind TEXT NOT NULL,
                note_id INTEGER REFERENCES notes(id)
            )
        """)
        db.execute("CREATE INDEX ticket_events_ticket ON ticket_events(ticket_id, id)")
        db.execute("INSERT INTO ticket_events (ticket_id, kind) SELECT id, 'report' FROM tickets ORDER BY id")

    @staticmethod
    def migrate_projects(db):
        projects = ", ".join(f"'{key}'" for key in PROJECTS)
        priorities = ", ".join(f"'{key}'" for key in PRIORITIES)
        db.execute(f"""
            ALTER TABLE tickets ADD COLUMN project TEXT NOT NULL DEFAULT 'desktop'
                CHECK (project IN ({projects}))
        """)
        db.execute(f"ALTER TABLE tickets ADD COLUMN priority TEXT CHECK (priority IN ({priorities}))")
        rows = db.execute("SELECT id, device, client_build FROM tickets").fetchall()
        db.executemany("UPDATE tickets SET project=? WHERE id=?", (
            (legacy_project(row["device"], row["client_build"]), row["id"]) for row in rows
        ))

    @staticmethod
    def migrate_status(db):
        existing = db.execute("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='tickets'").fetchone()
        table = "tickets_migrating" if existing else "tickets"
        statuses = ", ".join(f"'{status}'" for status in STATUSES)
        db.execute(f"""
            CREATE TABLE {table} (
                id INTEGER PRIMARY KEY,
                submission TEXT NOT NULL UNIQUE,
                kind TEXT NOT NULL CHECK (kind IN ('bug', 'parity', 'request')),
                status TEXT NOT NULL DEFAULT 'new' CHECK (status IN ({statuses})),
                title TEXT NOT NULL,
                description TEXT NOT NULL,
                client_build TEXT NOT NULL,
                device TEXT NOT NULL,
                screen TEXT NOT NULL,
                shipped_in TEXT,
                screenshot BLOB,
                screenshot_type TEXT,
                created TEXT NOT NULL DEFAULT (datetime('now'))
            )
        """)
        if existing:
            db.execute("""
                INSERT INTO tickets_migrating (id, submission, kind, status, title, description,
                    client_build, device, screen, shipped_in, screenshot, screenshot_type, created)
                SELECT id, submission, kind, status, title, description, client_build, device,
                    screen, shipped_in, screenshot, screenshot_type, created FROM tickets
            """)
            db.execute("DROP TABLE tickets")
            db.execute("ALTER TABLE tickets_migrating RENAME TO tickets")
        db.execute("""
            CREATE TABLE IF NOT EXISTS notes (
                id INTEGER PRIMARY KEY,
                ticket_id INTEGER NOT NULL REFERENCES tickets(id),
                body TEXT NOT NULL,
                created TEXT NOT NULL DEFAULT (datetime('now'))
            )
        """)

    @contextmanager
    def connect(self):
        db = sqlite3.connect(self.path)
        db.row_factory = sqlite3.Row
        db.execute("PRAGMA foreign_keys=ON")
        try:
            with db:
                yield db
        finally:
            db.close()

    def create(self, data, screenshot=None):
        submission = submission_id(data)
        kind = field(data, "kind", 12, required=True)
        if kind not in KINDS:
            raise Invalid("Choose a report type")
        title = field(data, "title", 140, required=True)
        description = field(data, "description", 8000)
        build = field(data, "client_build", 120)
        device = field(data, "device", 160)
        screen = field(data, "screen", 50)
        project = project_key(data["project"]) if "project" in data else legacy_project(device, build)
        priority = priority_key(data.get("priority"))
        trace = None
        if "trace" in data:
            if not valid_trace(data["trace"]):
                raise Invalid("Invalid playback trace")
            trace = json.dumps(data["trace"], separators=(",", ":"))
        if screenshot is None and "screenshot" in data:
            encoded = data["screenshot"]
            if not isinstance(encoded, str) or len(encoded) > (MAX_SCREENSHOT + 2) // 3 * 4:
                raise Invalid("Invalid screenshot")
            try:
                screenshot = base64.b64decode(encoded, validate=True)
            except (ValueError, binascii.Error) as error:
                raise Invalid("Invalid screenshot") from error
        screenshot, screenshot_type = picture(screenshot)
        with self.connect() as db:
            inserted = db.execute("""
                INSERT INTO tickets (submission, kind, title, description, client_build, device,
                                     screen, screenshot, screenshot_type, trace, project, priority)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(submission) DO NOTHING
            """, (submission, kind, title, description, build, device, screen, screenshot, screenshot_type, trace,
                  project, priority))
            if inserted.rowcount:
                self.event(db, inserted.lastrowid, "report")
            return db.execute("SELECT id FROM tickets WHERE submission=?", (submission,)).fetchone()["id"]

    def list(self, status=None, before=None, project=None):
        if status is not None and status not in STATUSES:
            raise Invalid("Unknown ticket status")
        if project is not None:
            project_key(project)
        with self.connect() as db:
            rows = db.execute("""
                SELECT id, project, priority, kind, status, title, client_build, shipped_in, created,
                       screenshot_type IS NOT NULL AS has_screenshot, trace IS NOT NULL AS has_trace
                FROM tickets WHERE (? IS NULL OR status=?) AND (? IS NULL OR id < ?)
                    AND (? IS NULL OR project=?)
                ORDER BY id DESC LIMIT 51
            """, (status, status, before, before, project, project)).fetchall()
            return {
                "tickets": [dict(row) for row in rows[:50]],
                "before": rows[49]["id"] if len(rows) > 50 else None,
            }

    def board(self, project=None):
        if project is not None:
            project_key(project)
        with self.connect() as db:
            rows = db.execute("""
                SELECT id, project, priority, kind, status, title, shipped_in, total FROM (
                    SELECT id, project, priority, kind, status, title, shipped_in,
                        count(*) OVER (PARTITION BY status) AS total,
                        row_number() OVER (
                            PARTITION BY status ORDER BY priority IS NULL, priority, id DESC
                        ) AS position
                    FROM tickets WHERE (? IS NULL OR project=?)
                ) WHERE position <= 20 ORDER BY position
            """, (project, project))
            lanes = {status: [] for status in STATUSES}
            for row in rows:
                lanes[row["status"]].append(dict(row))
            return lanes

    def inbox(self, since=None, after=0, project=None):
        if project is not None:
            project_key(project)
        with self.connect() as db:
            db.execute("BEGIN")
            rows = db.execute("""
                SELECT t.id, t.title, t.project, t.priority, t.kind, t.status, t.client_build, t.shipped_in,
                       t.trace IS NOT NULL AS has_trace, t.screenshot_type IS NOT NULL AS has_screenshot,
                       e.id AS revision, e.kind AS activity, substr(n.body, 1, 240) AS note,
                       n.kind AS note_kind, n.client_build AS note_build
                FROM tickets t JOIN ticket_events e ON e.ticket_id=t.id
                LEFT JOIN notes n ON n.id=(
                    SELECT candidate.id FROM notes candidate
                    LEFT JOIN ticket_events ne ON ne.note_id=candidate.id
                    WHERE candidate.ticket_id=t.id
                    ORDER BY COALESCE(ne.id > ? AND candidate.kind IN ('reply', 'reopened'), 0) DESC,
                             candidate.id DESC LIMIT 1
                )
                WHERE e.id=(SELECT max(id) FROM ticket_events WHERE ticket_id=t.id)
                    AND e.id > ? AND (? IS NOT NULL OR t.status!='closed')
                    AND (? IS NULL OR t.project=?)
                ORDER BY e.id LIMIT 51
            """, (since or 0, max(since or 0, after), since, project, project)).fetchall()
            more = len(rows) > 50
            cursor = (rows[49]["revision"] if more else
                      max(since or 0, after, db.execute("SELECT COALESCE(max(id), 0) FROM ticket_events").fetchone()[0]))
            return {"tickets": [dict(row) for row in rows[:50]], "cursor": cursor, "more": more}

    def get(self, ticket_id):
        with self.connect() as db:
            row = db.execute("""
                SELECT id, project, priority, kind, status, title, description, client_build, device, screen,
                       shipped_in, created, screenshot_type IS NOT NULL AS has_screenshot,
                       trace IS NOT NULL AS has_trace,
                       (SELECT max(id) FROM ticket_events WHERE ticket_id=tickets.id) AS revision
                FROM tickets WHERE id=?
            """, (ticket_id,)).fetchone()
            if row is None:
                raise Missing("Ticket not found")
            ticket = dict(row)
            ticket["notes"] = [dict(note) for note in db.execute(
                "SELECT body, created, kind, client_build FROM notes WHERE ticket_id=? ORDER BY id", (ticket_id,)
            )]
            if ticket["has_screenshot"]:
                ticket["screenshot_path"] = f"/tickets/{ticket_id}/screenshot"
            if ticket["has_trace"]:
                ticket["trace_path"] = f"/tickets/{ticket_id}/trace"
            return ticket

    @staticmethod
    def event(db, ticket_id, kind, note_id=None):
        db.execute("INSERT INTO ticket_events (ticket_id, kind, note_id) VALUES (?, ?, ?)",
                   (ticket_id, kind, note_id))

    def update(self, ticket_id, data):
        project = project_key(data["project"]) if "project" in data else None
        set_priority = "priority" in data
        priority = priority_key(data.get("priority"))
        status = field(data, "status", 12) if "status" in data else None
        if status is not None and status not in STATUSES:
            raise Invalid("Unknown ticket status")
        shipped = field(data, "shipped_in", 60) if "shipped_in" in data else None
        note = field(data, "note", 8000)
        if project is None and not set_priority and status is None and shipped is None and not note:
            raise Invalid("Enter a change or a note")
        with self.connect() as db:
            result = db.execute("""
                UPDATE tickets SET project=COALESCE(?, project), status=COALESCE(?, status),
                    priority=CASE WHEN ? THEN ? ELSE priority END,
                    shipped_in=CASE WHEN ? IS NULL THEN shipped_in ELSE NULLIF(?, '') END
                WHERE id=?
            """, (project, status, set_priority, priority, shipped, shipped, ticket_id))
            if not result.rowcount:
                raise Missing("Ticket not found")
            note_id = (db.execute("INSERT INTO notes (ticket_id, body) VALUES (?, ?)",
                                  (ticket_id, note)).lastrowid if note else None)
            self.event(db, ticket_id, "triage", note_id)
        return self.get(ticket_id)

    def reply(self, ticket_id, data):
        submission = submission_id(data)
        note = field(data, "note", 8000)
        build = field(data, "client_build", 120)
        reopen = data.get("reopen", False)
        if type(reopen) is not bool or (reopen and not build) or (not reopen and not note):
            raise Invalid("Enter a build to reopen the ticket, or add a reply")
        kind = "reopened" if reopen else "reply"
        with self.connect() as db:
            db.execute("BEGIN IMMEDIATE")
            ticket = db.execute("SELECT status, shipped_in FROM tickets WHERE id=?", (ticket_id,)).fetchone()
            if ticket is None:
                raise Missing("Ticket not found")
            existing = db.execute("SELECT ticket_id FROM notes WHERE submission=?", (submission,)).fetchone()
            if existing is not None:
                if existing["ticket_id"] != ticket_id:
                    raise Invalid("This reply belongs to another ticket")
            else:
                if reopen:
                    if ticket["status"] != "closed" or not ticket["shipped_in"]:
                        raise Invalid("Use a reply to follow up on this ticket")
                    db.execute("UPDATE tickets SET status='new' WHERE id=?", (ticket_id,))
                result = db.execute("""
                    INSERT INTO notes (ticket_id, body, kind, client_build, submission) VALUES (?, ?, ?, ?, ?)
                """, (ticket_id, note or "Still happens", kind, build, submission))
                self.event(db, ticket_id, kind, result.lastrowid)
        return self.get(ticket_id)

    def record_release(self, data):
        version = field(data, "version", 60, required=True)
        note = field(data, "note", 8000, required=True)
        tickets = data.get("tickets")
        if (not isinstance(tickets, list) or not 1 <= len(tickets) <= 100
                or any(not isinstance(row, dict) or set(row) != {"id", "revision"}
                       or any(type(value) is not int or not 0 < value < 10**18 for value in row.values())
                       for row in tickets)
                or len({row["id"] for row in tickets}) != len(tickets)):
            raise Invalid("Enter 1 to 100 distinct ticket IDs with their revisions")
        recorded, conflicts = [], []
        with self.connect() as db:
            db.execute("BEGIN IMMEDIATE")
            for ticket in tickets:
                ticket_id = ticket["id"]
                already = db.execute(
                    "SELECT 1 FROM notes WHERE ticket_id=? AND kind='release' AND body=?",
                    (ticket_id, note)).fetchone()
                if already:
                    recorded.append(ticket_id)
                    continue
                match = db.execute("""
                    UPDATE tickets SET status='closed', shipped_in=?
                    WHERE id=? AND project='android' AND status IN ('new', 'triaged', 'blocked')
                        AND ?=(SELECT max(id) FROM ticket_events WHERE ticket_id=tickets.id)
                """, (version, ticket_id, ticket["revision"]))
                if not match.rowcount:
                    conflicts.append(ticket_id)
                    continue
                inserted = db.execute("INSERT INTO notes (ticket_id, body, kind) VALUES (?, ?, 'release')",
                                      (ticket_id, note))
                self.event(db, ticket_id, "release", inserted.lastrowid)
                recorded.append(ticket_id)
        return {"recorded": recorded, "conflicts": conflicts}

    def screenshot(self, ticket_id):
        with self.connect() as db:
            row = db.execute("SELECT screenshot, screenshot_type FROM tickets WHERE id=?", (ticket_id,)).fetchone()
            if row is None or row["screenshot"] is None:
                raise Missing("Screenshot not found")
            return row["screenshot"], row["screenshot_type"]

    def trace(self, ticket_id):
        with self.connect() as db:
            row = db.execute("SELECT trace FROM tickets WHERE id=?", (ticket_id,)).fetchone()
            if row is None or row["trace"] is None:
                raise Missing("Playback trace not found")
            return row["trace"]


def positive_id(value):
    if not re.fullmatch(r"[1-9]\d{0,17}", value, re.ASCII):
        raise Invalid("Invalid ticket ID")
    return int(value)


def event_cursor(value):
    return 0 if value == "0" else positive_id(value)
