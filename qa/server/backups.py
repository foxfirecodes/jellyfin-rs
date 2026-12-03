# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Capture a running Rust server and recover its database and uploaded artwork."""

import argparse
import base64
import gzip
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
from urllib.parse import urlencode, urlsplit
from urllib.request import Request, urlopen

from episodes import detail, report_stop
from growing_ts import stage_web
from library_changed import sign_in_client
from library_scan import queue_scan, task
from named_libraries import library_views
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal,
    create_accounts, expect_status, fixture, listen_port, rust_server, signal_item, until, web_login,
)

BACKUP = "/Backup"
OPTIONS = {"Metadata": False, "Trickplay": False, "Subtitles": False}
TRIGGERS = [{"Type": "IntervalTrigger", "IntervalTicks": 864_000_000_000}]
POSITION = 1_200_000_000


def browser_backup(executable, work, admin):
    with chromium(executable, work, work, admin.origin, final_snapshot=False) as browser:
        web_login(browser, admin)
        until("Administrator did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
        browser.invoke("Page.navigate", url=admin.origin + "/web/#/dashboard/backups")
        browser.click("button", text="Create Backup")
        browser.click('[role="dialog"] button[type=submit]', text="Create")
        until("Web did not create a backup", lambda: browser.js("true") and any(
            request["path"].lower() == "/backup/create" and request.get("status") == 200
            for request in browser.network))
        album, = admin.call(BACKUP)
        filename = Path(album["Path"]).name
        browser.select("[...document.querySelectorAll('.MuiListItemButton-root')]"
                       f".find(row => row.textContent.includes({json.dumps(filename)}))")
        until("Web did not show the backup details", lambda: browser.js(
            f"document.querySelector('[role=dialog]')?.textContent.includes({json.dumps(filename)})"))
        assert browser.js("document.querySelector('[role=dialog]').textContent.includes('12.4.0')")
        return album


def export_backup(admin, archive, manifest):
    query = urlencode({"path": manifest["Path"]})
    assert admin.call(f"{BACKUP}/Manifest?{query}") == manifest
    request = Request(f"{admin.origin}{BACKUP}/Download?{query}",
                      headers={"Authorization": admin.auth})
    with urlopen(request, timeout=12) as response:
        assert response.headers.get_content_type() == "application/gzip"
        assert response.headers["Cache-Control"] == "private, no-store"
        assert f'filename="{Path(manifest["Path"]).name}"' in response.headers["Content-Disposition"]
        archive.write_bytes(response.read())


def restore(binary, archive, destination, *, success=True):
    result = subprocess.run([binary, "restore", "--archive", archive, "--data", destination],
                            text=True, capture_output=True)
    assert (result.returncode == 0) == success, result.stderr


def invalid_archives(binary, work, exported):
    with tarfile.open(exported) as archive:
        manifest = json.load(archive.extractfile("manifest.json"))

    def make(name, metadata, entry, payload):
        candidate = work / f"{name}.tar.gz"
        with gzip.open(candidate, "wb") as archive:
            for path, content in [("manifest.json", json.dumps(metadata).encode()), (entry, payload)]:
                info = tarfile.TarInfo(path)
                info.size = len(content)
                archive.write(info.tobuf(format=tarfile.USTAR_FORMAT))
                archive.write(content)
                archive.write(bytes(-len(content) % 512))
            archive.write(bytes(1024))
        return candidate

    truncated = work / "truncated.tar.gz"
    truncated.write_bytes(exported.read_bytes()[:-5])
    wrong_format = make("upstream", {**manifest, "Format": "jellyfin"}, "server.db", b"")
    traversal = make("traversal", manifest, "../escaped", b"synthetic fixture")
    corrupt_db = make("broken-db", manifest, "server.db", b"not a SQLite file")
    before = set(work.iterdir())
    for archive in [truncated, wrong_format, traversal, corrupt_db]:
        restore(binary, archive, work / "rejected", success=False)
        assert set(work.iterdir()) == before

    occupied = work / "occupied"
    occupied.mkdir()
    marker = occupied / "sentinel"
    marker.write_text("preserve this fixture")
    restore(binary, exported, occupied, success=False)
    assert list(occupied.iterdir()) == [marker] and marker.read_text() == "preserve this fixture"


def exercise(args, work):
    source, recovered, mounted = (work / name for name in ("source", "recovered", "mounted"))
    movies, library, additional = (work / name for name in ("movies", "managed", "additional"))
    for folder in [movies, library, additional]:
        folder.mkdir()
    clip = library / "Signal.mp4"
    fixture.render("-f", "lavfi", "-i", "color=blue:s=96x64:r=4", "-t", "360",
                   "-c:v", "libx264", "-threads", "1", str(clip))
    poster = work / "poster.png"
    fixture.render("-f", "lavfi", "-i", "color=yellow:s=80x120", "-frames:v", "1",
                   "-threads", "1", str(poster))
    backdrop = work / "backdrop.png"
    fixture.render("-f", "lavfi", "-i", "color=green:s=120x80", "-frames:v", "1",
                   "-threads", "1", str(backdrop))
    web = stage_web(work) if args.web else None
    create_accounts(args.binary, source, admin=True)
    env = {key: value for key, value in os.environ.items() if not key.startswith("JELLYFIN_RS_")}
    export = work / "export.tar.gz"
    full_export = work / "with-backdrop.tar.gz"

    def start(data):
        return rust_server(args.binary, listen_port(), data, movies, web, work, env=env)

    with start(source) as admin:
        admin_id = admin.sign_in()
        server_id = admin.call("/System/Info/Public")["Id"]
        viewer, viewer_id = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        assert admin.call(BACKUP) == []
        for route in [BACKUP, f"{BACKUP}/Manifest?path=x", f"{BACKUP}/Download?path=x"]:
            expect_status(403, viewer.call, route)
        expect_status(403, viewer.call, f"{BACKUP}/Create", OPTIONS)
        expect_status(400, admin.call, f"{BACKUP}/Create", {"Database": False})
        expect_status(400, admin.call, f"{BACKUP}/Create", {"Metadata": True})

        admin.call("/Library/VirtualFolders?name=Managed&collectionType=movies&refreshLibrary=false", {
            "LibraryOptions": {"PathInfos": [{"Path": str(library)}], "EnableRealtimeMonitor": True}})
        views = {name: row["Id"] for name, row in library_views(admin).items()}
        managed = views["Managed"]
        admin.call("/Library/VirtualFolders/LibraryOptions?refreshLibrary=false", {
            "Id": managed, "LibraryOptions": {
                "PathInfos": [{"Path": str(library)}, {"Path": str(additional)}],
                "TypeOptions": [{"Type": "Movie", "MetadataFetchers": []}]}})
        admin.call(f"/Users/{viewer_id}/Policy", {"EnableAllFolders": False, "EnabledFolders": [managed]})
        task_id = task(admin)["Id"]
        queue_scan(admin)
        until("Manual scan did not complete", lambda: task(admin)["State"] == "Idle")
        admin.call(f"/ScheduledTasks/{task_id}/Triggers", TRIGGERS)
        folders = admin.call("/Library/VirtualFolders")
        movie = signal_item(viewer)["Id"]
        artwork = f"/Items/{movie}/Images/Primary"
        backdrop_route = f"/Items/{movie}/Images/Backdrop/0"
        admin.call(artwork, base64.b64encode(poster.read_bytes()), content_type="image/png")
        assert viewer.call(artwork) == poster.read_bytes()
        report_stop(viewer, movie, POSITION)
        viewer.call(f"/UserFavoriteItems/{movie}", {}, method="POST")
        original_auth = viewer.auth

        created = browser_backup(args.chromium, work, admin) if args.web else admin.call(f"{BACKUP}/Create", OPTIONS)
        assert admin.call(BACKUP) == [created]
        assert created["Options"] == {**OPTIONS, "Database": True}
        export_backup(admin, export, created)
        managed_path = Path(created["Path"])
        assert managed_path.stat().st_mode & 0o077 == 0
        outside = work / managed_path.name
        outside.write_bytes(export.read_bytes())
        expect_status(404, admin.call, f"{BACKUP}/Download?" + urlencode({"path": str(outside)}))
        link = managed_path.with_name("jellyfin-rust-backup-" + "0" * 32 + ".tar.gz")
        link.symlink_to(outside)
        expect_status(404, admin.call, f"{BACKUP}/Download?" + urlencode({"path": link.name}))
        link.unlink()

        # A failed poster capture must leave the managed directory unchanged.
        original, = (source / "artwork").glob("poster-*")
        held = work / "held-poster"
        original.rename(held)
        try:
            expect_status(500, admin.call, f"{BACKUP}/Create", OPTIONS)
            assert list(managed_path.parent.iterdir()) == [managed_path]
        finally:
            held.rename(original)

        # Retain the earlier Primary-only format and capture a second archive with both slots.
        admin.call(backdrop_route, base64.b64encode(backdrop.read_bytes()), content_type="image/png")
        assert viewer.call(backdrop_route) == backdrop.read_bytes()
        export_backup(admin, full_export, admin.call(f"{BACKUP}/Create", OPTIONS))
        with tarfile.open(full_export) as archive:
            pictures = [entry for entry in archive.getmembers() if entry.name.startswith("artwork/")]
            assert sorted(archive.extractfile(entry).read() for entry in pictures) == sorted(
                [poster.read_bytes(), backdrop.read_bytes()])
        admin.call(artwork, method="DELETE")
        admin.call(backdrop_route, method="DELETE")
        viewer.call(f"/UserFavoriteItems/{movie}", method="DELETE")
        assert not detail(viewer, movie)["UserData"]["IsFavorite"]
        restore(args.binary, export, recovered)
        assert admin.call("/System/Info/Public")["Id"] == server_id

    invalid_archives(args.binary, work, export)
    # A restore container can see a different mount path than the serving container.
    recovered.rename(mounted)
    with start(mounted) as admin:
        assert admin.call("/System/Info/Public")["Id"] == server_id
        old_client = fixture.Server(urlsplit(admin.origin).port)
        old_client.auth = original_auth
        expect_status(401, old_client.call, "/Users/Me")
        assert admin.sign_in() == admin_id
        viewer, restored_id = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        assert restored_id == viewer_id
        assert admin.call("/Library/VirtualFolders") == folders
        assert task(admin)["Triggers"] == TRIGGERS
        assert {name: row["Id"] for name, row in library_views(viewer).items()} == {"Managed": managed}
        assert signal_item(viewer)["Id"] == movie
        saved = detail(viewer, movie)["UserData"]
        assert saved["PlaybackPositionTicks"] == POSITION and saved["IsFavorite"]
        assert viewer.call(artwork) == poster.read_bytes()
        expect_status(404, viewer.call, backdrop_route)
        second = admin.call(f"{BACKUP}/Create", OPTIONS)
        with tarfile.open(second["Path"]) as archive:
            saved_poster, = [file for file in archive.getmembers() if file.name.startswith("artwork/")]
            assert archive.extractfile(saved_poster).read() == poster.read_bytes()

    combined = work / "restored-with-backdrop"
    restore(args.binary, full_export, combined)
    with start(combined) as admin:
        admin.sign_in()
        assert admin.call(artwork) == poster.read_bytes()
        assert admin.call(backdrop_route) == backdrop.read_bytes()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--web", action="store_true", help="Create and inspect the backup in stock Jellyfin Web")
    parser.add_argument("--chromium", default="chromium")
    args = parser.parse_args()
    args.binary = args.binary.resolve()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="backups-") as scratch:
        exercise(args, Path(scratch))
    print("Managed backup, restore, access controls, and corrupt-archive checks passed.")


if __name__ == "__main__":
    main()
