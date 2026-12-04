from base64 import b64encode
from hashlib import sha384
from html import escape
import json
from pathlib import Path
from urllib.parse import urlencode
from uuid import uuid4

from common import KINDS, LINUX_DOWNLOAD_PATH, PRIORITIES, PROJECTS, STATUSES


CSS = Path(__file__).with_name("style.css").read_text(encoding="utf-8")
SCRIPTS = {}
for name in ("preferences.js", "ticket-dialog.js"):
    source = Path(__file__).with_name(name).read_bytes()
    SCRIPTS[f"/{name}"] = (source, "sha384-" + b64encode(sha384(source).digest()).decode("ascii"))
TAILWIND_URL = "https://cdn.jsdelivr.net/npm/@tailwindcss/browser@4.3.0/dist/index.global.js"
TAILWIND_INTEGRITY = "sha384-nWTzRTCY/9V4Bo352ehygr1c4cnst4XN6lMR3fipakEQrhVpc0hEM5Dii3Amz0sT"
PRIORITY_OPTIONS = (("", "Unassigned"), *((priority, priority.upper()) for priority in PRIORITIES))
PREFERENCES = ("/preferences.js",)
TICKET_VIEW_SCRIPTS = (*PREFERENCES, "/ticket-dialog.js")
TICKET_DIALOG = """<dialog class="ticket-dialog" aria-label="Ticket details">
<div class="ticket-dialog-toolbar">
  <a class="button button-secondary" data-ticket-fullscreen>Fullscreen</a>
  <button class="button-secondary" type="button" data-close-ticket autofocus>Close</button>
</div>
<p class="ticket-dialog-status" role="status"></p>
<div class="ticket-dialog-content" data-ticket-content></div></dialog>"""


def link(path, build="", **query):
    if build:
        query["client_build"] = build
    return escape(path + ("?" + urlencode(query) if query else ""), quote=True)


def layout(title, body, build="", *, wide=False, scripts=()):
    script = "\n".join(f'<script defer src="{path}" integrity="{SCRIPTS[path][1]}"></script>' for path in scripts)
    return f"""<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{escape(title)} · Jellyfin Rust</title>
<link rel="stylesheet" href="/style.css">
{script}
<script defer src="{TAILWIND_URL}" integrity="{TAILWIND_INTEGRITY}" crossorigin="anonymous"
    referrerpolicy="no-referrer"></script></head>
<body><header class="site-header px-4 sm:px-8">
<div class="header-inner flex flex-wrap items-center justify-between gap-3">
<div class="brand flex items-center gap-3"><span class="brand-mark" aria-hidden="true"></span>
<strong>Jellyfin Rust</strong><a href="{link('/', build)}">Tickets</a><!-- workflow navigation --></div>
<nav aria-label="Downloads" class="downloads flex flex-wrap gap-2">
<a href="/android">Android APK</a><a href="{LINUX_DOWNLOAD_PATH}">Linux AppImage</a></nav>
</div></header>
<main class="page {'page-wide' if wide else ''} px-4 sm:px-8 py-8 sm:py-10">{body}</main></body></html>"""


def options(items, selected=None):
    return "".join(f'<option value="{key}"{" selected" if key == selected else ""}>{escape(label)}</option>'
                   for key, label in items)


def scope(project):
    return {"project": project} if project else {}


def tab(label, active, build, **query):
    selected = ' aria-current="page"' if active else ""
    return f'<a href="{link("/", build, **query)}"{selected}>{label}</a>'


def ticket_toolbar(project, view, build, status=None):
    filter_query = {"status": status} if status else {}
    view_query = {"view": view, **filter_query}
    projects = "".join(
        tab(label, project == key, build, **view_query, **scope(key))
        for key, label in ((None, "All projects"), *PROJECTS.items())
    )
    views = "".join(
        tab(label, view == key, build, view=key, **filter_query, **scope(project))
        for key, label in (("list", "List"), ("board", "Board"))
    )
    return f"""<div class="page-heading flex flex-wrap items-center justify-between gap-3">
<h1>Tickets</h1><a class="button" href="{link('/new', build, **scope(project))}">New report</a></div>
<div class="toolbar flex flex-wrap items-center justify-between gap-3" data-ticket-preferences
    data-projects="{' '.join(PROJECTS)}" data-statuses="{' '.join(STATUSES)}">
<nav class="tabs" aria-label="Projects">{projects}</nav>
<nav class="tabs view-tabs" aria-label="Ticket view">{views}</nav></div>"""


def ticket_tags(ticket, *, show_status):
    project = ticket["project"]
    tags = [f'<span class="tag project-{project}">{PROJECTS[project]}</span>']
    if priority := ticket["priority"]:
        tags.append(f'<span class="tag priority-{priority}">{priority.upper()}</span>')
    if show_status:
        status = ticket["status"]
        tags.append(f'<span class="tag state-{status}">{status.capitalize()}</span>')
    tags.append(f'<span class="meta">{KINDS[ticket["kind"]]}</span>')
    if shipped := ticket["shipped_in"]:
        tags.append(f'<span class="meta">Shipped in {escape(shipped)}</span>')
    return "".join(tags)


def ticket_card(ticket, build, *, move_from=None, list_status=None):
    number = ticket["id"]
    destination = f"/tickets/{number}"
    move = ""
    if move_from is not None:
        choices = options(((key, key.capitalize()) for key in STATUSES), ticket["status"])
        move = f"""<details class="move"><summary>Move</summary>
<form method="post" action="{destination}" class="move-form">
<input type="hidden" name="board" value="{move_from}">
<input type="hidden" name="list_status" value="{list_status or ''}">
<input type="hidden" name="client_build" value="{escape(build)}">
<select name="status" aria-label="New status for #{number}">{choices}</select>
<button class="button-secondary" type="submit">Move</button></form></details>"""
    return f"""<article class="ticket transition-colors duration-150">
<a class="ticket-title" data-open-ticket href="{link(destination, build)}"><span class="ticket-id">#{number}</span>
 {escape(ticket["title"])}</a>
<div class="tags">{ticket_tags(ticket, show_status=move_from is None)}</div>{move}</article>"""


def inbox(data, status, build="", *, project=None):
    toolbar = ticket_toolbar(project, "list", build, status)
    statuses = "".join(
        tab(label, status == key, build, view="list", **scope(project), **({"status": key} if key else {}))
        for key, label in ((None, "All statuses"), *((key, key.capitalize()) for key in STATUSES))
    )
    rows = "".join(ticket_card(ticket, build) for ticket in data["tickets"])
    older = ""
    if data["before"]:
        query = {"status": status} if status else {}
        older = f'<a class="page-next" href="{link("/", build, view="list", before=data["before"], **query, **scope(project))}">Older tickets</a>'
    body = f"""{toolbar}<nav class="tabs status-tabs" aria-label="Status">{statuses}</nav>
<div data-ticket-results><div class="ticket-list grid gap-2">{rows or '<p class="empty">No tickets here.</p>'}</div>
{older}</div>{TICKET_DIALOG}"""
    return layout("Tickets", body, build, wide=True, scripts=TICKET_VIEW_SCRIPTS)


def board(lanes, project, build="", *, list_status=None):
    columns = []
    for status, tickets in lanes.items():
        total = tickets[0]["total"] if tickets else 0
        rows = "".join(ticket_card(ticket, build, move_from=project or "all", list_status=list_status)
                       for ticket in tickets)
        more = (f'<a class="page-next" href="{link("/", build, view="list", status=status, **scope(project))}">View all {total}</a>'
                if total > len(tickets) else "")
        columns.append(f"""<section class="lane" aria-labelledby="lane-{status}">
<h2 id="lane-{status}"><span class="lane-dot state-{status}" aria-hidden="true"></span>
{status.capitalize()}<span class="lane-count">{total}</span></h2>
<div class="grid gap-2">{rows or '<p class="empty">No tickets</p>'}</div>{more}</section>""")
    return layout("Board", ticket_toolbar(project, "board", build, list_status)
                  + '<div class="board grid gap-4 sm:grid-cols-2 xl:grid-cols-4" data-ticket-results>'
                  + "".join(columns) + "</div>" + TICKET_DIALOG,
                  build, wide=True, scripts=TICKET_VIEW_SCRIPTS)


def new_report(values=None, warning="", *, remember_project=False):
    data = values or {}
    build = data.get("client_build", "")
    message = f'<p class="error" role="alert">{escape(warning)}</p>' if warning else ""
    remember = " data-remember-project" if remember_project else ""
    return layout("New report", f"""<h1>New report</h1>{message}
<form class="panel shadow-lg shadow-black/20" method="post" action="/new" enctype="multipart/form-data">
<input type="hidden" name="submission" value="{escape(data.get('submission') or str(uuid4()))}">
<input type="hidden" name="client_build" value="{escape(build)}">
<div class="form-grid grid gap-4 sm:grid-cols-3">
<label>Project<select name="project" required{remember}>{options(PROJECTS.items(), data.get('project'))}</select></label>
<label>Type<select name="kind">{options(KINDS.items(), data.get('kind'))}</select></label>
<label>Priority<select name="priority">{options(PRIORITY_OPTIONS, data.get('priority') or '')}</select></label></div>
<label>Title<input name="title" maxlength="140" value="{escape(data.get('title', ''))}" required></label>
<label>Description<textarea name="description" maxlength="8000" rows="5">{escape(data.get('description', ''))}</textarea></label>
<label>Screenshot <span class="meta">Optional · PNG or JPEG · up to 5 MB</span>
<input type="file" name="screenshot" accept="image/png,image/jpeg"></label>
<div><button>Send report</button></div>
</form>""", build, scripts=PREFERENCES if remember_project else ())


def details(ticket, saved=False, *, build="", reply=None, warning="", reported=False):
    number = ticket["id"]
    title = ticket["title"]
    context = " · ".join(escape(ticket[key]) for key in ("client_build", "device", "screen") if ticket[key])
    status = options(((s, s.capitalize()) for s in STATUSES), ticket["status"])
    labels = {"triage": "Triage", "reply": "Reply", "reopened": "Still happens", "release": "Release"}
    notes = "".join(f'<div class="note"><span class="meta">{labels[n["kind"]]} · {n["created"]} UTC'
                    + (f' · {escape(n["client_build"])}' if n["client_build"] else "") + '</span>'
                    f'<div class="copy">{escape(n["body"])}</div></div>' for n in ticket["notes"])
    screenshot = ""
    if ticket["has_screenshot"]:
        path = ticket["screenshot_path"]
        screenshot = f'<p><a href="{path}"><img src="{path}" alt="Attached screenshot"></a></p>'
    result = '<p role="status">Saved.</p>' if saved else ""
    toast = ""
    if reported:
        project = ticket["project"]
        toast = f"""<div class="report-toast" data-reported-project="{project}">
<p role="status">Ticket #{number} submitted.</p>
<a class="button" href="{link('/new', build, project=project)}">Submit another?</a>
<button class="toast-dismiss" type="button" aria-label="Dismiss confirmation" hidden>×</button></div>"""
    error = f'<p class="error" role="alert">{escape(warning)}</p>' if warning else ""
    trace = f'<p><a href="{link(ticket["trace_path"], build)}">Playback trace</a></p>' if ticket["has_trace"] else ""
    reopen = ('<button name="reopen" value="1">Still happens</button>'
              if ticket["status"] == "closed" and ticket["shipped_in"] else "")
    reply = reply or {}
    return layout(title, f"""{toast}<article data-ticket-details>
<a class="breadcrumb" href="{link('/', build, project=ticket['project'])}">{PROJECTS[ticket['project']]} tickets</a>
<h1><span class="ticket-id">#{number}</span> {escape(title)}</h1>
<div class="tags">{ticket_tags(ticket, show_status=True)}<span class="meta">{ticket['created']} UTC</span></div>
{f'<p class="meta">{context}</p>' if context else ''}
<p class="copy">{escape(ticket['description'])}</p>{screenshot}{trace}
<h2 class="section-title">Activity</h2>{result}{error}{notes}
<form class="panel" action="/tickets/{number}/reply" method="post">
<input type="hidden" name="submission" value="{escape(reply.get('submission') or str(uuid4()))}">
<label>Current build<input name="client_build" maxlength="120" value="{escape(build)}"></label>
<label>Reply<textarea name="note" maxlength="8000" rows="2">{escape(reply.get('note', ''))}</textarea></label>
<div class="actions"><button>Send reply</button>{reopen}</div>
</form>
<h2 class="section-title">Triage</h2>
<form class="panel" action="/tickets/{number}" method="post">
<input type="hidden" name="client_build" value="{escape(build)}">
<div class="form-grid grid gap-4 sm:grid-cols-3">
<label>Project<select name="project">{options(PROJECTS.items(), ticket['project'])}</select></label>
<label>Status<select name="status">{status}</select></label>
<label>Priority<select name="priority">{options(PRIORITY_OPTIONS, ticket['priority'] or '')}</select></label></div>
<label>Shipped in<input name="shipped_in" maxlength="60" value="{escape(ticket['shipped_in'] or '')}"></label>
<label>Note<textarea name="note" maxlength="8000" rows="3"></textarea></label>
<div><button>Save</button></div>
</form>
</article>""", build, scripts=PREFERENCES if reported else ())


def trace_view(ticket_id, trace, build=""):
    formatted = escape(json.dumps(trace, indent=2))
    return layout("Playback trace", f"""<h1>Playback trace</h1>
<p><a href="{link(f'/tickets/{ticket_id}', build)}">Ticket #{ticket_id}</a></p><pre>{formatted}</pre>""", build)


def workflow(settings, jobs, agents, workspaces):
    def choices(items, id_field, label_field, selected, empty):
        options = [(str(item[id_field]), str(item.get(label_field) or item[id_field]))
                   for item in items if item.get(id_field)]
        if selected and all(key != selected for key, _ in options):
            options.append((selected, f"{selected} (unavailable)"))
        return "".join(
            f'<option value="{escape(key, quote=True)}"{" selected" if selected == key else ""}>'
            f"{escape(label)}</option>" for key, label in [("", empty), *options]
        )

    agent_options = choices(agents, "id", "name", settings["agent"], "No fallback agent")
    isolated = [w for w in workspaces if w.get("isolation") == "worktree"]
    workspace_options = choices(isolated, "workspaceId", "name", settings["workspace"],
                                "Do not start a new agent")
    routes = []
    for kind, label in (("integrate", "Integration"), ("android", "Android"),
                        ("linux", "Linux"), ("docker", "Docker")):
        agent = choices(agents, "id", "name", settings[f"agent_{kind}"], "Use default")
        workspace = choices(isolated, "workspaceId", "name", settings[f"workspace_{kind}"], "Use default")
        routes.append(f"""<fieldset><legend>{label}</legend>
<label>Agent<select name="agent_{kind}">{agent}</select></label>
<label>Workspace<select name="workspace_{kind}">{workspace}</select></label></fieldset>""")
    fields = "".join(
        f'<label>{label}<input name="{name}" maxlength="{limit}" '
        f'value="{escape(settings[name], quote=True)}"></label>'
        for label, name, limit in (("Provider/model", "provider", 135), ("Thinking", "thinking", 80),
                                   ("Mode", "mode", 80))
    )
    rows = "".join(
        f'<li class="ticket-card"><a href="/workflow/{job["id"]}">#{job["id"]} '
        f'{escape(job["title"] or job["kind"])}</a> '
        f'<span>{escape(job["kind"])} · {escape(job["state"])} · '
        f'{escape(job["result"] or job["step"])}</span></li>' for job in jobs
    )
    body = f"""<h1>Workflow</h1>
<form action="/workflow/settings" method="post">
  <fieldset><legend>Failure routing</legend>
    <label>Fallback agent<select name="agent">{agent_options}</select></label>
    <label>Workspace for a new agent<select name="workspace">{workspace_options}</select></label>
    {fields}
  </fieldset>
  <details><summary>Overrides by job type</summary>{''.join(routes)}</details>
  <label><input type="checkbox" name="paused" value="1"{" checked" if settings["paused"] else ""}>
    Pause new jobs</label>
  <button class="button" type="submit">Save settings</button>
</form>
<h2>Jobs</h2>
<ul>{rows or "<li>No jobs submitted yet.</li>"}</ul>"""
    return layout("Workflow", body)


def workflow_job(job):
    body = f"""<p><a href="/workflow">Workflow</a></p>
<h1>#{job["id"]} {escape(job["title"] or job["kind"])}</h1>
<p>{escape(job["kind"])} · {escape(job["state"])}</p>
<p><code>{escape(job["revision"])}</code></p>
<p>{escape(job["result"] or job["step"])}</p>
<pre>{escape(job["log"])}</pre>"""
    return layout(f"Workflow job {job['id']}", body)
