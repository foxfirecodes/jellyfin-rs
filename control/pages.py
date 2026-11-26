from html import escape
from urllib.parse import urlencode
from uuid import uuid4

from common import KINDS, STATUSES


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
form {display:grid; gap:14px}
label {display:grid; gap:4px; font-weight:600}
input, select, textarea {width:100%; border:1px solid #46516a; border-radius:6px; padding:8px;
  color:inherit; background:#11141d; font:inherit}
input[type=file] {background:transparent}
textarea {resize:vertical}
img {max-width:100%; max-height:640px; object-fit:contain; border:1px solid #343b4e; border-radius:6px}
.error {color:#ffc1bd}
"""


def layout(title, body):
    return f"""<!doctype html>
<html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{escape(title)} · Jellyfin Rust</title>
<link rel="stylesheet" href="/style.css">
<header><strong>Jellyfin Rust</strong><a href="/">Tickets</a><a href="/android">Android APK</a></header>
<main>{body}</main>
</html>"""


def options(items, selected=None):
    return "".join(f'<option value="{key}"{" selected" if key == selected else ""}>{escape(label)}</option>'
                   for key, label in items)


def inbox(data, status):
    nav = " ".join(f'<a href="/?status={state}">{state.capitalize()}</a>' for state in STATUSES)
    rows = "".join(
        f'<article class="card"><a href="/tickets/{t["id"]}">#{t["id"]} · {escape(t["title"])}</a>'
        f'<div class="meta">{KINDS[t["kind"]]} · {t["status"].capitalize()}'
        + (f' · Shipped in {escape(t["shipped_in"])}' if t["shipped_in"] else "")
        + "</div></article>" for t in data["tickets"]
    )
    older = ""
    if data["before"]:
        query = urlencode({"before": data["before"], **({"status": status} if status else {})})
        older = f'<a href="/?{escape(query)}">Older tickets</a>'
    body = f"""<h1>{status.capitalize() if status else 'All tickets'}</h1>
<div class="actions"><a class="button" href="/new">New report</a><a href="/">All</a>{nav}</div>
{rows or '<p class="meta">No tickets here.</p>'}{older}"""
    return layout("Tickets", body)


def new_report(values=None, warning=""):
    data = values or {}
    message = f'<p class="error" role="alert">{escape(warning)}</p>' if warning else ""
    return layout("New report", f"""<h1>New report</h1>{message}
<form method="post" action="/new" enctype="multipart/form-data">
<input type="hidden" name="submission" value="{escape(data.get('submission') or str(uuid4()))}">
<label>Type<select name="kind">{options(KINDS.items(), data.get('kind'))}</select></label>
<label>Title<input name="title" maxlength="140" value="{escape(data.get('title', ''))}" required></label>
<label>Description<textarea name="description" maxlength="8000" rows="5">{escape(data.get('description', ''))}</textarea></label>
<label>Screenshot <span class="meta">Optional · PNG or JPEG · up to 5 MB</span>
<input type="file" name="screenshot" accept="image/png,image/jpeg"></label>
<div><button>Send report</button></div>
</form>""")


def details(ticket, saved=False):
    number = ticket["id"]
    title = ticket["title"]
    context = " · ".join(escape(ticket[key]) for key in ("client_build", "device", "screen") if ticket[key])
    status = options(((s, s.capitalize()) for s in STATUSES), ticket["status"])
    notes = "".join(f'<div class="card"><span class="meta">{n["created"]} UTC</span>'
                    f'<div class="copy">{escape(n["body"])}</div></div>' for n in ticket["notes"])
    screenshot = ""
    if ticket["has_screenshot"]:
        path = ticket["screenshot_path"]
        screenshot = f'<p><a href="{path}"><img src="{path}" alt="Attached screenshot"></a></p>'
    result = '<p role="status">Saved.</p>' if saved else ""
    return layout(title, f"""<h1>#{number} · {escape(title)}</h1>
<p class="meta">{KINDS[ticket['kind']]} · {ticket['status'].capitalize()} · {ticket['created']} UTC</p>
{f'<p class="meta">{context}</p>' if context else ''}
<p class="copy">{escape(ticket['description'])}</p>{screenshot}
<h2>Triage</h2>{result}
<form action="/tickets/{number}" method="post">
<label>Status<select name="status">{status}</select></label>
<label>Shipped in<input name="shipped_in" maxlength="60" value="{escape(ticket['shipped_in'] or '')}"></label>
<label>Note<textarea name="note" maxlength="8000" rows="3"></textarea></label>
<div><button>Save</button></div>
</form>
{notes}""")
