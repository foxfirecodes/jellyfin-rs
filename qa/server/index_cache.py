# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Count real FFprobe scans across stock Jellyfin Web sessions and file changes."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import json
import os
from pathlib import Path
import re
import shutil
import signal
import sqlite3
import struct
import subprocess
import tempfile
from urllib.parse import urljoin
import uuid

from long_remux import make_assets, replay
from remux import delete, media_urls, negotiate, read, relay, scratch_empty
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, cleanup_on_signal, create_accounts, expect_status,
    fixture, listen_port, refresh_media, resume_position, rust_server, until, upstream,
)


class ScanProbe:
    def __init__(self, work, *, probe_flag="-show_packets"):
        wrapper = work / "bin"
        wrapper.mkdir()
        self.log = work / "scans.jsonl"
        self.hold = work / "hold-scan"
        self.fail = work / "fail-scan"
        self.ready = work / "scan-ready"
        ffprobe = shutil.which("ffprobe")
        assert ffprobe
        executable = wrapper / "ffprobe"
        executable.write_text(f"""#!/usr/bin/env python3
import json, os, signal, subprocess, sys
from pathlib import Path

command = [{ffprobe!r}, *sys.argv[1:]]
if {probe_flag!r} not in sys.argv:
    os.execv(command[0], command)
hold = Path({str(self.hold)!r})
fail = Path({str(self.fail)!r})
path = Path(sys.argv[-1])
mode = 'hold' if hold.exists() and hold.read_text() in ('', path.name) else 'fail' if fail.exists() else 'scan'
if mode == 'hold':
    hold.unlink()
if mode == 'fail':
    fail.unlink()
stat = path.stat()
with Path({str(self.log)!r}).open('a') as log:
    log.write(json.dumps({{'pid': os.getpid(), 'file': path.name, 'device': stat.st_dev,
        'inode': stat.st_ino, 'bytes': stat.st_size, 'mtime_ns': stat.st_mtime_ns,
        'ctime_ns': stat.st_ctime_ns, 'mode': mode}}) + '\\n')
if mode == 'scan':
    os.execv(command[0], command)
output = subprocess.check_output(command)
if mode == 'hold':
    Path({str(self.ready)!r}).write_text(str(os.getpid()))
    os.kill(os.getpid(), signal.SIGSTOP)
sys.stdout.buffer.write(output)
sys.exit(23 if mode == 'fail' else 0)
""")
        executable.chmod(0o700)
        self.env = {**os.environ, "PATH": str(wrapper) + os.pathsep + os.environ["PATH"]}

    def scans(self):
        return [json.loads(line) for line in self.log.read_text().splitlines()] if self.log.exists() else []

    def stopped_worker(self):
        if not self.ready.exists() or not (value := self.ready.read_text()):
            return None
        pid = int(value)
        try:
            status = Path(f"/proc/{pid}/status").read_text()
        except FileNotFoundError:
            return None
        return pid if re.search(r"^State:\s*T", status, re.MULTILINE) else None


def render_version(path, duration, gop):
    fixture.render(
        "-f", "lavfi", "-i", f"testsrc2=s=160x90:r=12:duration={duration}",
        "-f", "lavfi", "-i", f"sine=frequency=400:sample_rate=48000:duration={duration}",
        "-f", "lavfi", "-i", f"sine=frequency=880:sample_rate=48000:duration={duration + 2}",
        "-map", "0:v", "-map", "1:a", "-map", "2:a", "-c:v", "libx264", "-preset", "ultrafast",
        "-sc_threshold", "0", "-g", str(12 * gop), "-bf", "2", "-threads", "2", "-c:a", "aac", str(path),
    )


def read_timing(manifest):
    text = read(manifest).decode()
    return [float(value) for value in re.findall(r"#EXTINF:([\d.]+),", text)]


def expect_timing(timing, first, duration):
    assert abs(timing[0] - first) < .002, timing
    assert abs(sum(timing) - duration) < .1, timing


def offer(server, item, audio=1, **options):
    response = negotiate(server, item, AudioStreamIndex=audio, EnableDirectPlay=False, **options)
    source, = response["MediaSources"]
    assert source["SupportsTranscoding"] and source["DefaultAudioStreamIndex"] == audio
    master = urljoin(server.origin, source["TranscodingUrl"])
    return response["PlaySessionId"], urljoin(master, read(master).decode().splitlines()[-1])


def fragment_start(manifest, work, ordinal):
    init, parts = media_urls(manifest, read(manifest).decode())
    fragment = work / "fragment.mp4"
    fragment.write_bytes(read(init) + read(parts[ordinal]))
    packets = json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", "-select_streams", "v", "-show_packets",
        "-show_entries", "packet=pts_time,dts_time,flags", "-of", "json", str(fragment),
    ]))["packets"]
    first = packets[0]
    assert first["flags"].startswith("K")
    return {name: float(first[f"{name}_time"]) for name in ("pts", "dts")}


def http_cases(binary, work, evidence):
    movies = work / "Movies"
    movies.mkdir()
    source = movies / "Versioned.mp4"
    in_place = work / "in-place.mp4"
    replacement = work / "replacement.mp4"
    versions = [(source, 24, 2), (in_place, 27, 4), (replacement, 31, 5)]
    for file, length, gop in versions:
        render_version(file, length, gop)
    # The versions have identical sizes and mtime, including across the atomic rename.
    size = max(file.stat().st_size for file, _, _ in versions) + 8
    for file, _, _ in versions:
        pad = size - file.stat().st_size
        with file.open("ab") as output:
            output.write(struct.pack(">I4s", pad, b"free"))
            output.write(b"\0" * (pad - 8))
    original = source.stat()
    port, data = listen_port(), work / "db"
    create_accounts(binary, data, admin=True)
    probe = ScanProbe(work)
    with rust_server(binary, port, data, movies, None, evidence, env=probe.env) as server:
        server.sign_in()
        observer = fixture.Server(port)
        observer.sign_in(OBSERVER, OBSERVER_PASSWORD)
        item, = server.call("/Items?recursive=true&includeItemTypes=Movie")["Items"]
        item = item["Id"]
        play_a, manifest_a = offer(server, item)

        probe.fail.touch()
        expect_status(502, read, manifest_a)
        assert len(probe.scans()) == 1
        a = read_timing(manifest_a)
        expect_timing(a, 6, 24)
        init, parts = media_urls(manifest_a, read(manifest_a).decode())
        assert read(init) and read(parts[0])

        play_alt, manifest_alt = offer(observer, item, audio=2)
        alt = read_timing(manifest_alt)
        expect_timing(alt, 6, 26)
        play_encoded, manifest_encoded = offer(server, item, EnableDirectStream=False, AllowVideoStreamCopy=False)
        copied = fragment_start(manifest_a, work, 1)
        encoded = fragment_start(manifest_encoded, work, 1)
        assert abs(copied["pts"] - 6) < .005 and copied["dts"] < copied["pts"]
        assert abs(encoded["pts"] - 6) < .005 and encoded["dts"] == encoded["pts"]
        delete(server, play_encoded)
        assert len(probe.scans()) == 2
        expect_status(404, read, manifest_a.split("&ApiKey=")[0], Authorization=observer.auth)
        delete(observer, play_alt)

        source.write_bytes(in_place.read_bytes())
        os.utime(source, ns=(original.st_atime_ns, original.st_mtime_ns))
        edited = source.stat()
        assert (edited.st_ino, edited.st_size, edited.st_mtime_ns) == (
            original.st_ino, original.st_size, original.st_mtime_ns)
        assert edited.st_ctime_ns != original.st_ctime_ns
        for uri in (manifest_a, init, parts[0]):
            expect_status(409, read, uri)
        assert len(probe.scans()) == 2
        delete(server, play_a)

        refresh_media(server, item)
        probe.hold.touch()
        pending_play, pending_manifest = offer(server, item)
        with ThreadPoolExecutor(max_workers=1) as requests:
            old = requests.submit(expect_status, 409, read, pending_manifest)
            pid = until("Probe never held the complete old-version packet scan", probe.stopped_worker)
            try:
                assert len(probe.scans()) == 3
                os.utime(replacement, ns=(original.st_atime_ns, original.st_mtime_ns))
                replacement.replace(source)
                current = source.stat()
                assert current.st_ino != original.st_ino and current.st_dev == original.st_dev
                assert (current.st_size, current.st_mtime_ns) == (original.st_size, original.st_mtime_ns)
                refresh_media(server, item)
                play_c, manifest_c = offer(observer, item)
                c = read_timing(manifest_c)
                expect_timing(c, 10, 31)
                replacement_start = fragment_start(manifest_c, work, 1)
                assert abs(replacement_start["pts"] - 10) < .005
                assert len(probe.scans()) == 4
            finally:
                os.kill(pid, signal.SIGCONT)
            old.result(timeout=15)
        until("Stale scan was not reaped", lambda: not Path(f"/proc/{pid}").exists())
        expect_status(409, read, pending_manifest)
        next_play, next_manifest = offer(server, item)
        assert read_timing(next_manifest) == c
        assert len(probe.scans()) == 4
        delete(server, next_play)
        delete(server, pending_play)
        delete(observer, play_c)
        assert scratch_empty(data)

    scans = probe.scans()
    assert [row["mode"] for row in scans] == ["fail", "scan", "hold", "scan"]
    assert scans[1]["inode"] == scans[2]["inode"] != scans[3]["inode"]
    assert scans[1]["ctime_ns"] != scans[2]["ctime_ns"]
    assert len({row["bytes"] for row in scans}) == len({row["mtime_ns"] for row in scans}) == 1
    with rust_server(binary, port, data, movies, None, evidence, env=probe.env) as server:
        server.sign_in()
        play, manifest = offer(server, item)
        assert read_timing(manifest) == c
        assert fragment_start(manifest, work, 1) == replacement_start
        assert probe.scans() == scans
        delete(server, play)

    # Only the two completed valid file versions can survive restart. A broken
    # persisted payload is a cache miss and gets replaced by a real scan.
    with sqlite3.connect(data / "server.db") as db:
        assert db.execute("SELECT count(*) FROM packet_indexes").fetchone() == (2,)
        db.execute("UPDATE packet_indexes SET payload = ? WHERE rowid = (SELECT max(rowid) FROM packet_indexes)",
                   (b"broken cached payload",))
    with rust_server(binary, port, data, movies, None, evidence, env=probe.env) as server:
        server.sign_in()
        play, manifest = offer(server, item)
        assert read_timing(manifest) == c
        assert len(probe.scans()) == len(scans) + 1
        delete(server, play)
    return {"scans": scans, "original_timing": a, "alternate_audio_timing": alt, "replacement_timing": c,
            "copy_fragment_start": copied, "encoded_fragment_start": encoded, "old_bound_status": 409,
            "replacement_fragment_start": replacement_start,
            "stale_completion_status": 409, "failed_probe_status": 502,
            "restart_scans": 0, "corrupted_index_rescan": probe.scans()[-1]}


def browser_cases(args, work, evidence):
    media = work / "media"
    source = make_assets(media)
    port, data = listen_port(), work / "db"
    create_accounts(args.server, data)
    probe = ScanProbe(work)
    container = "jellyfin-rs-index-" + uuid.uuid4().hex[:8]
    with upstream(work, media, container=container) as (_, web):
        def start():
            return rust_server(args.server, port, data, media / "Movies", web, evidence, env=probe.env)

        with ExitStack() as instances:
            server = instances.enter_context(start())
            server.sign_in()
            item = relay(server)["Id"]
            activity = lambda: {"packet_scans": len(probe.scans())}
            assert not probe.scans()
            first = replay(args.browser, work / "first", evidence / "first", server, item, activity)
            assert first["first_frame"]["packaging"]["packet_scans"] == 1
            assert resume_position(server, item) == first["stopped_ticks"]
            until("Cold playback left scratch", lambda: scratch_empty(data))
            if args.restart:
                instances.close()
                server = instances.enter_context(start())
                server.sign_in()
                assert resume_position(server, item) == first["stopped_ticks"]
            hit = replay(args.browser, work / "cache-hit", evidence / "cache-hit", server, item, activity,
                         first["stopped_ticks"], seek_on_resume=True)
            assert first["play_session"] and hit["play_session"] and first["play_session"] != hit["play_session"]
            assert first["playlist"] == hit["playlist"]
            for stage in ("first_frame", "forward_seek", "backward_seek", "post_stop"):
                sample = hit[stage] if stage == "post_stop" else hit[stage]["packaging"]
                assert sample["packet_scans"] == 1
            until("Cached playback left scratch", lambda: scratch_empty(data))
        assert not list(data.glob("remux-*"))
    return {"source_bytes": source.stat().st_size, "scans": probe.scans(), "cold": first, "cache_hit": hit,
            "restarted": args.restart}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", default="/usr/bin/chromium")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--http-only", action="store_true")
    parser.add_argument("--restart", action="store_true", help="Restart Rust between the two Stock Web sessions")
    args = parser.parse_args()
    args.server = args.server.resolve()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="index-cache-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    results = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="index-cache-scratch-", dir=WORK) as temp:
            work = Path(temp)
            (work / "http").mkdir()
            (evidence / "http").mkdir()
            results["http"] = http_cases(args.server, work / "http", evidence / "http")
            print("HTTP failure/retry, edit/replacement, restart reuse, and corrupt index recovery passed", flush=True)
            if not args.http_only:
                (work / "browser").mkdir()
                (evidence / "browser").mkdir()
                results["browser"] = browser_cases(args, work / "browser", evidence / "browser")
                print("Stock Web → Rust long startup, seek, and resume in two sessions used one real FFprobe scan", flush=True)
    finally:
        (evidence / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
