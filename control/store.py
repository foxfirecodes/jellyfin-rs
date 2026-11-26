import base64
import binascii
from contextlib import contextmanager
import re
import sqlite3
from uuid import UUID

from common import KINDS, MAX_SCREENSHOT, STATUSES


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
            if version == 1:
                return
            if version != 0:
                raise RuntimeError(f"Unsupported ticket database version {version}")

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
            if db.execute("PRAGMA foreign_key_check").fetchone() is not None:
                raise RuntimeError("Ticket database contains invalid note references")
            db.execute("PRAGMA user_version=1")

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
        submission = field(data, "submission", 36, required=True)
        try:
            submission = str(UUID(submission))
        except ValueError as error:
            raise Invalid("Invalid submission ID") from error
        kind = field(data, "kind", 12, required=True)
        if kind not in KINDS:
            raise Invalid("Choose a report type")
        title = field(data, "title", 140, required=True)
        description = field(data, "description", 8000)
        build = field(data, "client_build", 120)
        device = field(data, "device", 160)
        screen = field(data, "screen", 50)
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
            db.execute("""
                INSERT INTO tickets (submission, kind, title, description, client_build, device,
                                     screen, screenshot, screenshot_type)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(submission) DO NOTHING
            """, (submission, kind, title, description, build, device, screen, screenshot, screenshot_type))
            return db.execute("SELECT id FROM tickets WHERE submission=?", (submission,)).fetchone()["id"]

    def list(self, status=None, before=None):
        if status is not None and status not in STATUSES:
            raise Invalid("Unknown ticket status")
        with self.connect() as db:
            rows = db.execute("""
                SELECT id, kind, status, title, client_build, shipped_in, created,
                       screenshot_type IS NOT NULL AS has_screenshot
                FROM tickets WHERE (? IS NULL OR status=?) AND (? IS NULL OR id < ?)
                ORDER BY id DESC LIMIT 51
            """, (status, status, before, before)).fetchall()
            return {
                "tickets": [dict(row) for row in rows[:50]],
                "before": rows[49]["id"] if len(rows) > 50 else None,
            }

    def get(self, ticket_id):
        with self.connect() as db:
            row = db.execute("""
                SELECT id, kind, status, title, description, client_build, device, screen,
                       shipped_in, created, screenshot_type IS NOT NULL AS has_screenshot
                FROM tickets WHERE id=?
            """, (ticket_id,)).fetchone()
            if row is None:
                raise Missing("Ticket not found")
            ticket = dict(row)
            ticket["notes"] = [dict(note) for note in db.execute(
                "SELECT body, created FROM notes WHERE ticket_id=? ORDER BY id", (ticket_id,)
            )]
            if ticket["has_screenshot"]:
                ticket["screenshot_path"] = f"/tickets/{ticket_id}/screenshot"
            return ticket

    def update(self, ticket_id, data):
        status = field(data, "status", 12) if "status" in data else None
        if status is not None and status not in STATUSES:
            raise Invalid("Unknown ticket status")
        shipped = field(data, "shipped_in", 60) if "shipped_in" in data else None
        note = field(data, "note", 8000)
        if status is None and shipped is None and not note:
            raise Invalid("Enter a change or a note")
        with self.connect() as db:
            result = db.execute("""
                UPDATE tickets SET status=COALESCE(?, status),
                    shipped_in=CASE WHEN ? IS NULL THEN shipped_in ELSE NULLIF(?, '') END
                WHERE id=?
            """, (status, shipped, shipped, ticket_id))
            if not result.rowcount:
                raise Missing("Ticket not found")
            if note:
                db.execute("INSERT INTO notes (ticket_id, body) VALUES (?, ?)", (ticket_id, note))
        return self.get(ticket_id)

    def screenshot(self, ticket_id):
        with self.connect() as db:
            row = db.execute("SELECT screenshot, screenshot_type FROM tickets WHERE id=?", (ticket_id,)).fetchone()
            if row is None or row["screenshot"] is None:
                raise Missing("Screenshot not found")
            return row["screenshot"], row["screenshot_type"]


def positive_id(value):
    if not re.fullmatch(r"[1-9]\d{0,17}", value, re.ASCII):
        raise Invalid("Invalid ticket ID")
    return int(value)
