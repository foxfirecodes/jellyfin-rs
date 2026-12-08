"""The tracker-owned queue. The runner, not HTTP clients, records outcomes."""

from contextlib import closing, contextmanager
import json
from pathlib import Path
import re
import sqlite3
import time

from store import Invalid, Missing


KINDS = ("integrate", "android", "linux", "docker")
MAX_LOG = 20_000
SHA = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")
IDENTITY = re.compile(r"[a-zA-Z0-9_-]{1,80}")
PROVIDER = re.compile(r"[a-zA-Z][a-zA-Z0-9-]{0,30}/[a-zA-Z0-9][a-zA-Z0-9._:-]{0,100}")
DEFAULT = {"paused": False, "agent": "", "workspace": "", "provider": "codex/gpt-6.2-sol",
           "thinking": "xhigh", "mode": "auto-review"}
ROUTES = tuple(f"{field}_{kind}" for kind in KINDS for field in ("agent", "workspace"))
DEFAULT.update(dict.fromkeys(ROUTES, ""))


def bounded(value, limit):
    if not isinstance(value, str) or len(value) > limit or "\x00" in value:
        raise Invalid("Invalid workflow text")
    return value


class WorkflowQueue:
    def __init__(self, directory):
        self.directory = Path(directory)
        self.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.path = self.directory / "workflow.sqlite"
        with self.connect() as db:
            db.executescript("""
                CREATE TABLE IF NOT EXISTS workflow_settings (
                    id INTEGER PRIMARY KEY CHECK (id = 1), value TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS workflow_jobs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL,
                    revision TEXT NOT NULL, title TEXT NOT NULL, notes TEXT NOT NULL,
                    agent TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'queued',
                    added INTEGER NOT NULL, finished INTEGER, step TEXT NOT NULL DEFAULT '',
                    result TEXT NOT NULL DEFAULT '', log TEXT NOT NULL DEFAULT ''
                );
            """)

    @contextmanager
    def connect(self):
        with closing(sqlite3.connect(self.path, timeout=10)) as db, db:
            db.row_factory = sqlite3.Row
            db.execute("PRAGMA secure_delete = ON")
            yield db

    def settings(self):
        with self.connect() as db:
            row = db.execute("SELECT value FROM workflow_settings WHERE id = 1").fetchone()
        return DEFAULT | (json.loads(row["value"]) if row else {})

    def configure(self, values):
        config = {}
        for key in ("agent", "workspace", "thinking", "mode", *ROUTES):
            value = bounded(values.get(key, ""), 80)
            if value and not IDENTITY.fullmatch(value):
                raise Invalid("Invalid Paseo identifier")
            config[key] = value
        provider = bounded(values.get("provider", DEFAULT["provider"]), 135)
        if not PROVIDER.fullmatch(provider):
            raise Invalid("Choose a Paseo provider/model")
        config["provider"] = provider
        config["paused"] = values.get("paused") == "1"
        with self.connect() as db:
            db.execute("INSERT OR REPLACE INTO workflow_settings VALUES (1, ?)", (json.dumps(config),))

    def submit(self, data):
        kind = data.get("kind")
        revision = bounded(data.get("revision", ""), 64)
        title = bounded(data.get("title", ""), 240)
        notes = bounded(data.get("notes", ""), 1000)
        agent = bounded(data.get("agent", ""), 80)
        if kind not in KINDS or not SHA.fullmatch(revision) or agent and not IDENTITY.fullmatch(agent):
            raise Invalid("Choose a workflow and a full Git commit ID")
        with self.connect() as db:
            db.execute("BEGIN IMMEDIATE")
            same = db.execute("""
                SELECT * FROM workflow_jobs WHERE kind = ? AND revision = ?
                    AND state IN ('queued', 'running', 'passed') ORDER BY id DESC LIMIT 1
            """, (kind, revision)).fetchone()
            if same:
                return dict(same)
            count = db.execute("SELECT count(*) FROM workflow_jobs WHERE state = 'queued'").fetchone()[0]
            if count >= 64:
                raise Invalid("The workflow queue is full")
            job = db.execute("""
                INSERT INTO workflow_jobs (kind, revision, title, notes, agent, added)
                VALUES (?, ?, ?, ?, ?, ?) RETURNING *
            """, (kind, revision, title, notes, agent, int(time.time()))).fetchone()
            return dict(job)

    def list(self):
        with self.connect() as db:
            return [dict(row) for row in db.execute("""
                SELECT id, kind, revision, title, state, step, result
                FROM workflow_jobs ORDER BY id DESC LIMIT 100
            """)]

    def get(self, job_id):
        with self.connect() as db:
            row = db.execute("SELECT * FROM workflow_jobs WHERE id = ?", (job_id,)).fetchone()
        if row is None:
            raise Missing("Workflow job not found")
        return dict(row)

    def claim(self):
        with self.connect() as db:
            db.execute("BEGIN IMMEDIATE")
            row = db.execute("SELECT value FROM workflow_settings WHERE id = 1").fetchone()
            if row and json.loads(row["value"]).get("paused"):
                return None
            job = db.execute("""
                UPDATE workflow_jobs SET state = 'running', step = 'Preparing'
                WHERE id = (SELECT id FROM workflow_jobs WHERE state = 'queued' ORDER BY id LIMIT 1)
                RETURNING *
            """).fetchone()
            return dict(job) if job else None

    def step(self, job_id, step):
        with self.connect() as db:
            db.execute("UPDATE workflow_jobs SET step = ? WHERE id = ? AND state = 'running'",
                       (step, job_id))

    def finish(self, job_id, state, result, log=""):
        with self.connect() as db:
            db.execute("""
                UPDATE workflow_jobs SET state = ?, finished = ?, result = ?, log = ?
                WHERE id = ? AND state = 'running'
            """, (state, int(time.time()), result[-1000:], log[-MAX_LOG:], job_id))
            self.prune(db)

    def recover(self):
        with self.connect() as db:
            db.execute("""
                UPDATE workflow_jobs SET state = 'interrupted', finished = ?,
                    result = 'Runner stopped. Check the current revision before resubmitting.'
                WHERE state = 'running'
            """, (int(time.time()),))
            self.prune(db)

    @staticmethod
    def prune(db):
        db.execute("""
            DELETE FROM workflow_jobs WHERE id IN (
                SELECT id FROM workflow_jobs WHERE finished IS NOT NULL
                ORDER BY id DESC LIMIT -1 OFFSET 64
            )
        """)
