# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Import real Jellyfin 12.4 user data into separate, offline Rust libraries."""

import argparse
from contextlib import closing
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import uuid
from urllib.parse import urlencode

from episodes import detail, items, report_stop
from library_changed import sign_in_client
from library_scan import queue_scan, task
from named_libraries import episode, library_views
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, cleanup_on_signal, create_accounts,
    fixture, listen_port, rust_server, signal_item, until,
)

STOCK_GUEST = "stock-guest"
STOCK_PASSWORD = "stock-fixture-only"
RESUME = 1_200_000_000
NEW_RESUME = 1_750_000_000
LAST_PLAYED = "2024-08-12T09:11:42.369Z"


def movie(server, title):
    rows = items(server, "/Items?Recursive=true&IncludeItemTypes=Movie&Fields=Path")
    found = [item for item in rows if item["Name"] == title]
    assert len(found) == 1, (title, [(row["Name"], row.get("Path")) for row in rows])
    return found[0]


def stock_write(server, item, *, ticks=0, played=True, count=1, favorite=True):
    return server.call(f"/UserItems/{item['Id']}/UserData", {
        "Played": played, "PlaybackPositionTicks": ticks, "PlayCount": count,
        "IsFavorite": favorite, "LastPlayedDate": LAST_PLAYED,
    })


def snapshot(source, target):
    target.touch(mode=0o600, exist_ok=False)
    with closing(sqlite3.connect(f"{source.as_uri()}?mode=ro", uri=True)) as original:
        with closing(sqlite3.connect(target)) as copied:
            original.backup(copied)
            assert copied.execute("PRAGMA journal_mode=DELETE").fetchone()[0] == "delete"


def stock_snapshot(work, media):
    config, cache = (work / name for name in ("stock-config", "stock-cache"))
    for directory in (config, cache):
        directory.mkdir()
    name = "jellyfin-rs-stock-import-" + uuid.uuid4().hex[:10]
    port = listen_port()
    try:
        fixture.start(port, container=name, media=media, prepared=True, options=(
            "--pull", "never", "--user", f"{os.getuid()}:{os.getgid()}",
            "--mount", f"type=bind,src={config},dst=/config",
            "--mount", f"type=bind,src={cache},dst=/cache",
        ))
        admin = fixture.Server(port)
        admin.sign_in()
        until("Pinned stock scan did not finish", lambda: task(admin)["State"] == "Idle")
        guest_details = admin.call("/Users/New", {"Name": STOCK_GUEST, "Password": STOCK_PASSWORD})
        guest, guest_id = sign_in_client(admin, STOCK_GUEST, STOCK_PASSWORD)
        assert guest_id == guest_details["Id"]
        shows = library_views(admin)["Shows"]["Id"]
        signal = signal_item(admin)
        first = episode(admin, shows, 1)
        stock_write(admin, signal, ticks=RESUME, played=False, count=3)
        stock_write(admin, first, count=2)
        stock_write(admin, movie(admin, "Lost Film"))
        stock_write(admin, movie(admin, "Stock Versions"))
        stock_write(admin, movie(admin, "Rust Versions"))
        stock_write(guest, signal_item(guest), count=4, favorite=False)
        stock_write(guest, episode(guest, shows, 2))
    finally:
        if fixture.container_info(name):
            fixture.execute("docker", "stop", name, stdout=subprocess.DEVNULL)
    output = work / "stock.sqlite"
    snapshot(config / "data/jellyfin.db", output)
    return output, signal["Id"], first["Id"]


def prepare(work):
    stock = work / "stock-media"
    fixture.make_assets(stock)
    main = stock / "Movies/Signal (2024)/Signal (2024).mp4"
    fixture.render("-f", "lavfi", "-i", "color=blue:s=96x64:r=4", "-t", "360",
                   "-c:v", "libx264", "-threads", "1", str(main))
    for name in ("Lost Film", "Stock Versions", "Rust Versions"):
        folder = stock / "Movies" / f"{name} (2024)"
        folder.mkdir()
        shutil.copyfile(main, folder / f"{folder.name}.mp4")
        (folder / "movie.nfo").write_text(f"<movie><title>{name}</title><year>2024</year>"
                                          "<lockdata>true</lockdata></movie>")
        if name == "Stock Versions":
            shutil.copyfile(main, folder / f"{folder.name} - 360p.mp4")
    movies, shows = work / "movies-cutover", work / "shows-cutover"
    shutil.copytree(stock / "Movies", movies)
    shutil.copytree(stock / "Shows", shows)
    shutil.rmtree(movies / "Lost Film (2024)")
    rust_versions = movies / "Rust Versions (2024)"
    shutil.copyfile(main, rust_versions / f"{rust_versions.name} - 360p.mp4")
    return stock, movies, shows


def import_data(binary, source, data, mapping, movies, *, apply=False, failure=None):
    command = [binary, "import-stock", "--source", source, "--data", data,
               "--mapping", mapping, "--movies", movies]
    if apply:
        command.append("--apply")
    result = subprocess.run(command, capture_output=True, text=True)
    if failure:
        assert result.returncode and failure in result.stderr, result.stderr
        return
    assert result.returncode == 0, result.stderr
    return json.loads(result.stdout)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def watch(server, item):
    row = detail(server, item)["UserData"]
    value = {key: row[key] for key in ("Played", "PlaybackPositionTicks", "IsFavorite", "PlayCount")}
    value["LastPlayedDate"] = datetime.fromisoformat(row["LastPlayedDate"]) if row.get("LastPlayedDate") else None
    return value


def conflict_fixture(source, work, signal, first):
    modified = work / "stock-conflicts.sqlite"
    shutil.copyfile(source, modified)
    with closing(sqlite3.connect(modified)) as db, db:
        # Real episode keys normally agree. Give one old key a conflicting watch value.
        db.execute("""INSERT INTO UserData (ItemId, UserId, CustomDataKey, IsFavorite,
                    PlaybackPositionTicks, PlayCount, Played, LastPlayedDate)
                    SELECT ItemId, UserId, 'qa-conflicting-key', 0,
                    PlaybackPositionTicks, PlayCount, Played, LastPlayedDate
                    FROM UserData WHERE replace(lower(ItemId), '-', '') = ? LIMIT 1""", (first,))
        db.execute("""UPDATE BaseItems SET Path = (SELECT Path FROM BaseItems WHERE
                    replace(lower(Id), '-', '') = ?)
                    WHERE Path = '/media/Movies/Lost Film (2024)/Lost Film (2024).mp4'""", (signal,))
    return modified


def exercise(binary, work):
    stock_media, movies, shows = prepare(work)
    source, stock_movie, stock_episode = stock_snapshot(work, stock_media)
    source_hash = digest(source)
    data, mapping = work / "rust-data", work / "mapping.json"
    mapping.write_text(json.dumps({"roots": [{"stock": "/media/Movies", "rust": str(movies)},
                                             {"stock": "/media/Shows", "rust": str(shows)}],
                                   "users": [{"stock": fixture.USER, "rust": OBSERVER},
                                             {"stock": STOCK_GUEST, "rust": fixture.USER}]}))
    create_accounts(binary, data, admin=True)
    env = {key: value for key, value in os.environ.items() if not key.startswith("JELLYFIN_RS_")}

    def start():
        return rust_server(binary, listen_port(), data, movies, None, work, env=env)

    def run(*, apply=False, snapshot=source, target=data, failure=None):
        return import_data(binary, snapshot, target, mapping, movies, apply=apply, failure=failure)

    with start() as admin:
        admin.sign_in()
        query = urlencode({"name": "Managed Shows", "collectionType": "tvshows", "paths": str(shows),
                           "refreshLibrary": "false"})
        admin.call(f"/Library/VirtualFolders?{query}", {})
        queue_scan(admin)
        until("Rust did not finish indexing the migration fixture", lambda: task(admin)["State"] == "Idle")
        rust_views = library_views(admin)
        shows_id = rust_views["Managed Shows"]["Id"]
        movie_id = signal_item(admin)["Id"]
        episode1 = episode(admin, shows_id, 1)["Id"]
        episode2 = episode(admin, shows_id, 2)["Id"]
        admin.call(f"/UserFavoriteItems/{episode2}", method="DELETE")
        run(apply=True, failure="stop the Rust server")
        assert not watch(admin, movie_id)["Played"]

    absent = work / "absent"
    run(target=absent, failure="open existing Rust data directory")
    assert not absent.exists()
    old = work / "old"
    old.mkdir()
    with closing(sqlite3.connect(old / "server.db")) as db:
        db.execute("PRAGMA user_version=8")
    old_hash = digest(old / "server.db")
    run(target=old, failure="unsupported Rust database schema 8")
    assert [file.name for file in old.iterdir()] == ["server.db"] and digest(old / "server.db") == old_hash

    target_db = data / "server.db"
    before = {file.name: digest(file) for file in data.iterdir() if file.is_file()}
    preview = run()
    assert preview["inserted"] is None and preview["to_insert"] == 3, preview
    assert [root["rust_library_id"] for root in preview["roots"]] == [rust_views["Movies"]["Id"], shows_id]
    first_plan, second_plan = preview["users"]
    assert first_plan["identical_alias_rows"] >= 1
    assert first_plan["skipped_counts"] == {"stock_version_group": 1, "rust_file_unavailable": 1,
                                             "rust_version_group": 1}, first_plan
    assert second_plan["skipped_counts"] == {"existing_rust_state": 1}, second_plan
    conflict = run(snapshot=conflict_fixture(source, work, stock_movie, stock_episode))
    reasons = conflict["users"][0]["skipped_counts"]
    assert reasons["conflicting_stock_rows"] == 1 and reasons["duplicate_stock_path"] >= 1, conflict

    original = work / "same-shows-root"
    shows.rename(original)
    shows.mkdir()
    try:
        wrong_root = run()
        assert wrong_root["roots"][1]["rust_available"] is False
        assert wrong_root["users"][0]["skipped_counts"]["rust_root_unavailable"] == 1
    finally:
        shows.rmdir()
        original.rename(shows)
    assert {file.name: digest(file) for file in data.iterdir() if file.is_file()} == before
    assert run(apply=True)["inserted"] == 3
    assert digest(source) == source_hash
    with closing(sqlite3.connect(f"{target_db.as_uri()}?mode=ro", uri=True)) as database:
        assert database.execute("SELECT count(*) FROM watch").fetchone() == (4,)

    expected_date = datetime.fromisoformat(LAST_PLAYED)
    with start() as admin:
        admin.sign_in()
        viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        assert signal_item(viewer)["Id"] == movie_id
        assert watch(viewer, movie_id) == {"Played": False, "PlaybackPositionTicks": RESUME,
                                         "IsFavorite": True, "PlayCount": 3, "LastPlayedDate": expected_date}
        assert watch(viewer, episode1) == {"Played": True, "PlaybackPositionTicks": 0,
                                         "IsFavorite": True, "PlayCount": 2, "LastPlayedDate": expected_date}
        assert watch(admin, movie_id) == {"Played": True, "PlaybackPositionTicks": 0,
                                         "IsFavorite": False, "PlayCount": 4, "LastPlayedDate": expected_date}
        assert not watch(admin, episode2)["IsFavorite"]
        viewer.call(f"/UserFavoriteItems/{movie_id}", method="DELETE")
        report_stop(viewer, movie_id, NEW_RESUME)
        changed = watch(viewer, movie_id)
        assert changed["PlaybackPositionTicks"] == NEW_RESUME and not changed["IsFavorite"]

    retry = run(apply=True)
    assert retry["inserted"] == retry["to_insert"] == 0
    assert retry["users"][0]["skipped_counts"]["existing_rust_state"] == 1
    assert retry["users"][0]["already_matches"] == 1
    with start() as admin:
        admin.sign_in()
        viewer, _ = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
        assert watch(viewer, movie_id) == changed
    assert digest(source) == source_hash


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="stock-import-") as scratch:
        exercise(args.binary.resolve(), Path(scratch))
    print("Pinned stock 12.4 import, safe preview, conflict skips, and retry checks passed.")


if __name__ == "__main__":
    main()
