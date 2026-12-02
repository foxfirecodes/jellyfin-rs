from html import escape
import json
from urllib.parse import urlencode
from uuid import uuid4

from common import KINDS, LINUX_DOWNLOAD_PATH, STATUSES


CSS = """
* {box-sizing:border-box}
:root {color-scheme:dark; font:16px/1.5 system-ui,sans-serif; background:#11141d; color:#edf1f9}
body {max-width:760px; margin:auto; padding:0 18px 40px}
header {display:flex; align-items:center; flex-wrap:wrap; gap:10px 20px; padding:20px 0; border-bottom:1px solid #343b4e}
header strong {margin-right:auto}
a {color:#8ed3ff}
h1 {font-size:1.65rem; line-height:1.2; overflow-wrap:anywhere}
.actions {display:flex; gap:10px 16px; flex-wrap:wrap; align-items:center}
.button, button {display:inline-flex; padding:9px 15px; border:0; border-radius:7px;
  background:#95d6ff; color:#0e2432; text-decoration:none; font:inherit; font-weight:650; cursor:pointer}
.card {display:block; border:1px solid #343b4e; border-radius:9px; background:#191e2a; margin:12px 0; padding:14px}
.card > a {display:block; font-weight:650; margin-bottom:4px; overflow-wrap:anywhere}
.meta {color:#b5c3d7; font-size:.9rem; overflow-wrap:anywhere}
.copy {white-space:pre-wrap; overflow-wrap:anywhere}
pre {white-space:pre-wrap; overflow-wrap:anywhere}
form {display:grid; gap:14px}
label {display:grid; gap:4px; font-weight:600}
input, select, textarea {width:100%; border:1px solid #46516a; border-radius:6px; padding:8px;
  color:inherit; background:#11141d; font:inherit}
input[type=file] {background:transparent}
textarea {resize:vertical}
img {max-width:100%; max-height:640px; object-fit:contain; border:1px solid #343b4e; border-radius:6px}
.error {color:#ffc1bd}
"""


def link(path, build="", **query):
    if build:
        query["client_build"] = build
    return escape(path + ("?" + urlencode(query) if query else ""), quote=True)


def layout(title, body, build=""):
    return f"""<!doctype html>
<html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{escape(title)} · Jellyfin Rust</title>
<link rel="stylesheet" href="/style.css">
<header><strong>Jellyfin Rust</strong><a href="{link('/', build)}">Tickets</a>
<a href="/android">Android APK</a><a href="{LINUX_DOWNLOAD_PATH}">Linux AppImage</a></header>
<main>{body}</main>
</html>"""


def options(items, selected=None):
    return "".join(f'<option value="{key}"{" selected" if key == selected else ""}>{escape(label)}</option>'
                   for key, label in items)


def inbox(data, status, build=""):
    nav = " ".join(f'<a href="{link("/", build, status=state)}">{state.capitalize()}</a>' for state in STATUSES)
    rows = "".join(
        f'<article class="card"><a href="{link("/tickets/{}".format(t["id"]), build)}">#{t["id"]} · {escape(t["title"])}</a>'
        f'<div class="meta">{KINDS[t["kind"]]} · {t["status"].capitalize()}'
        + (f' · Shipped in {escape(t["shipped_in"])}' if t["shipped_in"] else "")
        + "</div></article>" for t in data["tickets"]
    )
    older = ""
    if data["before"]:
        href = link("/", build, before=data["before"], **({"status": status} if status else {}))
        older = f'<a href="{href}">Older tickets</a>'
    body = f"""<h1>{status.capitalize() if status else 'All tickets'}</h1>
<div class="actions"><a class="button" href="{link('/new', build)}">New report</a><a href="{link('/', build)}">All</a>{nav}</div>
{rows or '<p class="meta">No tickets here.</p>'}{older}"""
    return layout("Tickets", body, build)


def new_report(values=None, warning=""):
    data = values or {}
    build = data.get("client_build", "")
    message = f'<p class="error" role="alert">{escape(warning)}</p>' if warning else ""
    return layout("New report", f"""<h1>New report</h1>{message}
<form method="post" action="/new" enctype="multipart/form-data">
<input type="hidden" name="submission" value="{escape(data.get('submission') or str(uuid4()))}">
<input type="hidden" name="client_build" value="{escape(build)}">
<label>Type<select name="kind">{options(KINDS.items(), data.get('kind'))}</select></label>
<label>Title<input name="title" maxlength="140" value="{escape(data.get('title', ''))}" required></label>
<label>Description<textarea name="description" maxlength="8000" rows="5">{escape(data.get('description', ''))}</textarea></label>
<label>Screenshot <span class="meta">Optional · PNG or JPEG · up to 5 MB</span>
<input type="file" name="screenshot" accept="image/png,image/jpeg"></label>
<div><button>Send report</button></div>
</form>""", build)


def details(ticket, saved=False, *, build="", reply=None, warning=""):
    number = ticket["id"]
    title = ticket["title"]
    context = " · ".join(escape(ticket[key]) for key in ("client_build", "device", "screen") if ticket[key])
    status = options(((s, s.capitalize()) for s in STATUSES), ticket["status"])
    labels = {"triage": "Triage", "reply": "Reply", "reopened": "Still happens", "release": "Release"}
    notes = "".join(f'<div class="card"><span class="meta">{labels[n["kind"]]} · {n["created"]} UTC'
                    + (f' · {escape(n["client_build"])}' if n["client_build"] else "") + '</span>'
                    f'<div class="copy">{escape(n["body"])}</div></div>' for n in ticket["notes"])
    screenshot = ""
    if ticket["has_screenshot"]:
        path = ticket["screenshot_path"]
        screenshot = f'<p><a href="{path}"><img src="{path}" alt="Attached screenshot"></a></p>'
    result = '<p role="status">Saved.</p>' if saved else ""
    error = f'<p class="error" role="alert">{escape(warning)}</p>' if warning else ""
    trace = f'<p><a href="{link(ticket["trace_path"], build)}">Playback trace</a></p>' if ticket["has_trace"] else ""
    reopen = ('<button name="reopen" value="1">Still happens</button>'
              if ticket["status"] == "closed" and ticket["shipped_in"] else "")
    reply = reply or {}
    return layout(title, f"""<h1>#{number} · {escape(title)}</h1>
<p class="meta">{KINDS[ticket['kind']]} · {ticket['status'].capitalize()} · {ticket['created']} UTC</p>
{f'<p class="meta">{context}</p>' if context else ''}
<p class="copy">{escape(ticket['description'])}</p>{screenshot}{trace}
<h2>Activity</h2>{result}{error}{notes}
<form action="/tickets/{number}/reply" method="post">
<input type="hidden" name="submission" value="{escape(reply.get('submission') or str(uuid4()))}">
<label>Current build<input name="client_build" maxlength="120" value="{escape(build)}"></label>
<label>Reply<textarea name="note" maxlength="8000" rows="2">{escape(reply.get('note', ''))}</textarea></label>
<div class="actions"><button>Send reply</button>{reopen}</div>
</form>
<h2>Triage</h2>
<form action="/tickets/{number}" method="post">
<input type="hidden" name="client_build" value="{escape(build)}">
<label>Status<select name="status">{status}</select></label>
<label>Shipped in<input name="shipped_in" maxlength="60" value="{escape(ticket['shipped_in'] or '')}"></label>
<label>Note<textarea name="note" maxlength="8000" rows="3"></textarea></label>
<div><button>Save</button></div>
</form>
""", build)


def trace_view(ticket_id, trace, build=""):
    formatted = escape(json.dumps(trace, indent=2))
    return layout("Playback trace", f"""<h1>Playback trace</h1>
<p><a href="{link(f'/tickets/{ticket_id}', build)}">Ticket #{ticket_id}</a></p><pre>{formatted}</pre>""", build)
