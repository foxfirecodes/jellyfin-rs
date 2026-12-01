# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Correlate Radeon UHD HLS requests and worker time with Media3 buffer samples."""

import argparse
from contextlib import contextmanager
from hashlib import file_digest
import json
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import tempfile
import time

from android_transcode import audio_track, wait_stop
from audio_conversion import ffmpeg_wrapper, job_log
from hdr10 import REFERENCE, RUNTIME, TITLE, inspect, patch_delta
from movie_srt import android_session
from remux import scratch_empty
from scaling import item_id
from smoke import ROOT, WORK, cleanup_on_signal, create_accounts, listen_port, rust_server, until
import android


@contextmanager
def adb_server(run):
    port = str(listen_port())
    exe = android.SDK / "platform-tools/adb"
    os.environ.update(ANDROID_ADB_SERVER_PORT=port, ANDROID_ADB_LOG_PATH=str(run / "adb.log"),
                      ANDROID_USER_HOME=str(run / "android-home"))
    command = [exe, "-P", port]
    android.ADB = [*command, "-s", android.SERIAL]
    subprocess.run([*command, "start-server"], check=True, timeout=12)
    try:
        yield
    finally:
        subprocess.run([*command, "kill-server"], check=False, timeout=12)


def calibrate(device):
    samples = []
    for _ in range(5):
        before = time.monotonic_ns()
        uptime = float(device.shell("cat", "/proc/uptime").split()[0])
        after = time.monotonic_ns()
        samples.append((after - before, (before + after) // 2 - round(uptime * 1e9)))
    return min(samples)


def summarize(trace, jobs, logs, player, seconds):
    first = next(row for row in player if row["playing"])
    window = [row for row in player if 0 <= row["ns"] - first["ns"] <= seconds * 1e9]
    assert window and window[-1]["ns"] - first["ns"] > (seconds - 1) * 1e9
    parts = []
    for source in trace:
        match = re.search(r"/hls1/main/(\d+)\.ts$", source["path"], re.I)
        if not match or source["status"] != 200 or "forwarded_ns" not in source:
            continue
        ordinal = int(match[1])
        # Beaconlight has fixed 6 s segments. Expose mismatches in worker count.
        start = "trim=start=" + f"{ordinal * 6:.6f}"
        runs = [job for job in jobs if (job["trim"] or "").startswith(start + ":")]
        job_samples = []
        for run in runs:
            log = (logs / f'{run["pid"]}.log').read_text(errors="replace")
            clocks = re.findall(r"rtime=(\d+\.\d+)s", log)
            frames = re.findall(r"frame=\s*(\d+)", log)
            assert (run["video"], run["hwaccel"], run["audio"]) == ("h264_vaapi", "vaapi", "copy"), run
            job_samples.append({"started_ns": run["started_ns"], "elapsed_s": float(clocks[-1]) if clocks else None,
                                "frames": int(frames[-1]) if frames else None,
                                "filter_threads": run["filter_threads"]})
        parts.append({"ordinal": ordinal, "request_ns": source["request_ns"], "ready_ns": source["headers_ns"],
                      "forwarded_ns": source["forwarded_ns"], "jobs": job_samples})
    parts.sort(key=lambda row: row["request_ns"])
    first_requests = {}
    for row in parts:
        first_requests.setdefault(row["ordinal"], row)
    assert len(first_requests) >= 4, parts
    ready = [row["ready_ns"] - row["request_ns"] for row in first_requests.values()]
    transfer = [row["forwarded_ns"] - row["ready_ns"] for row in parts]
    # A client can retry while the same worker is still running.
    completed = {job["started_ns"]: job for part in parts for job in part["jobs"]
                 if job["frames"] and job["elapsed_s"]}
    fps = [job["frames"] / job["elapsed_s"] for job in completed.values()]
    elapsed = (window[-1]["ns"] - first["ns"]) / 1e9
    buffering = sum((b["ns"] - a["ns"]) / 1e9 for a, b in zip(window, window[1:]) if a["state"] == 2)
    return {"elapsed_s": elapsed, "advanced_s": (window[-1]["position_ms"] - first["position_ms"]) / 1000,
            "buffering_s": buffering, "minimum_buffer_ms": min(row["buffered_ms"] for row in window),
            "median_ready_s": median(ready) / 1e9, "max_forward_ms": max(transfer) / 1e6,
            "median_worker_fps": median(fps), "fragments": parts}


def replay(args, run, source):
    logs = run / "ffmpeg"
    env, jobs, _ = ffmpeg_wrapper(run, encoder_option="-c:v", ffmpeg_path=args.ffmpeg,
                                  debug_logs=logs, benchmark=True)
    data = run / "db"
    create_accounts(args.server, data)
    android.WORK = run / "emulator"
    capture = run / "media"
    capture.mkdir()
    with adb_server(run), android.emulator(run) as device:
        fingerprint = device.shell("getprop", "ro.build.fingerprint").strip()
        with rust_server(args.server, listen_port(), data, source.parents[1], None, run, env=env,
                         serve_args=("--vaapi-device", "/dev/dri/renderD128")) as server:
            server.sign_in()
            item = item_id(server, TITLE)
            with android_session(android, args.apk, device, server, run, capture_playback=True,
                                 media_dir=capture, capture_timing=True) as wire:
                device.adb("logcat", "-c")
                clock_error, offset = calibrate(device)
                device.open(TITLE, wait_for_playback=False)
                until("Media3 did not start playing Beaconlight", lambda: any(
                    row.get("ticks", 0) >= 1_000_000 for row in wire
                    if row["path"] == "/Sessions/Playing/Progress"), 35)
                time.sleep(args.seconds + 1)
                device.capture("playing")
                pid = device.shell("pidof", android.PACKAGE).strip()
                audio = until("No active stereo PCM track", lambda: audio_track(device, pid), 12)
                stopped = wait_stop(device, wire, item, server)
                assert stopped["method"] == "Transcode"
                text = device.adb("logcat", "-d", "-v", "brief", "JellyfinQABuffer:I", "JellyfinMedia3:I",
                                  "*:S").decode()
                assert "Video video/avc 3840x2160" in text and "BT709" in text, text[:1600]
                player = [
                    {"ns": int(ms) * 1_000_000 + offset, "position_ms": int(position),
                     "buffered_ms": int(buffer), "state": int(state), "playing": playing == "1"}
                    for ms, position, buffer, state, playing in re.findall(
                        r"JellyfinQABuffer\(\s*\d+\): (\d+) (\d+) (\d+) (\d+) ([01])", text)
                ]
                chunk = next(row for row in wire if row["path"].endswith("/0.ts") and row.get("capture"))
                media = inspect(capture / chunk["capture"])
                video, audio_stream = media["video"], media["audio"]
                assert (video["width"], video["height"], video["avg_frame_rate"],
                        video["color_transfer"], video["color_range"]) == (3840, 2160, "24/1", "bt709", "tv"), media
                assert audio_stream["codec_name"] == "aac" and audio_stream["channels"] == 2, media
                assert patch_delta(media, REFERENCE) <= 4, media
            until("Radeon workers or scratch survived Stop", lambda: scratch_empty(data) and not any(
                Path(f"/proc/{job['pid']}").exists() for job in job_log(jobs)))
    with args.apk.open("rb") as f:
        apk_hash = file_digest(f, "sha256").hexdigest()
    return {"apk_sha256": apk_hash, "fingerprint": fingerprint, "clock_round_trip_ms": clock_error / 1e6,
            "pcm": audio, "media": media, "player": player, "wire": wire,
            "summary": summarize(wire, job_log(jobs), logs, player, args.seconds)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apk", type=Path, required=True)
    parser.add_argument("--ffmpeg", type=Path, required=True)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--seconds", type=int, default=30)
    args = parser.parse_args()
    args.evidence.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="sustain-replay-", dir=WORK) as temp:
        run = Path(temp)
        try:
            result = replay(args, run, args.source)
            (args.evidence / "timing.json").write_text(json.dumps(result, indent=2) + "\n")
            (args.evidence / "playing.png").write_bytes((run / "playing.png").read_bytes())
            print(json.dumps(result["summary"], indent=2), flush=True)
        except Exception:
            for name in ("emulator.log", "rust-server.log", "android-wire.json"):
                if (run / name).is_file():
                    (args.evidence / name).write_bytes((run / name).read_bytes())
            raise


if __name__ == "__main__":
    main()
