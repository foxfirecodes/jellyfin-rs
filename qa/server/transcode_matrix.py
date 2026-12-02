#!/usr/bin/env python3
"""Replay selected transcoding coverage rows against a disposable packaged server."""

import argparse
from array import array
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager, suppress
from dataclasses import replace
import fcntl
from hashlib import file_digest, sha256
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from urllib.error import HTTPError
from urllib.parse import parse_qs, urljoin, urlsplit
from urllib.request import Request, urlopen
from uuid import uuid4

from audio_conversion import amplitude, rising_edges
from remux import delete, media_urls, negotiate, scratch_empty
from smoke import ROOT, cleanup_on_signal, fixture, listen_port, until
from transcode_cases import (
    CASES, CHANNEL_TONES, COLOR_KEYS, EXTENDED, OFFERS, PARTIAL, QUICK, SDR_ASSETS,
    TAGGED, UHD_BENCH, extended_assets, video_bitrate,
)

MIB = 1024 * 1024
RUNS = ROOT / "target" / "transcode-matrix"
PROFILES_FILE = Path(__file__).with_name("transcode_profiles.json")
IMAGE = "ghcr.io/foxfirecodes/jellyfin-rs:latest"
OWNER_LABEL = "org.jellyfin-rs.transcode-matrix"
FIXTURE_SECONDS = 54
TICKS = 10_000_000
DEVICE_VENDORS = {"intel-vaapi": "0x8086", "amd-vaapi": "0x1002"}
FFMPEG = "/usr/lib/jellyfin-ffmpeg/ffmpeg"
FFPROBE = "/usr/lib/jellyfin-ffmpeg/ffprobe"
PQ = ("-color_range", "tv", "-colorspace", "bt2020nc", "-color_primaries", "bt2020",
      "-color_trc", "smpte2084")


class BudgetExceeded(Exception):
    pass


class Unavailable(Exception):
    pass


def command(*args, timeout=45, input=None, check=True):
    try:
        return subprocess.run(args, input=input, capture_output=True, check=check, timeout=timeout)
    except subprocess.CalledProcessError as error:
        if error.returncode in (-signal.SIGXFSZ, 128 + signal.SIGXFSZ):
            raise BudgetExceeded("producer exceeded per-file limit") from None
        raise


def docker(*args, **options):
    return command("docker", *args, **options)


def bytes_in(directory):
    total = 0
    for root, _, files in os.walk(directory):
        for file in files:
            with suppress(FileNotFoundError):
                entry = Path(root, file)
                if not entry.is_symlink():
                    total += entry.stat().st_size
    return total


@contextmanager
def budget(run, limit, deadline, report):
    """Bound producer time/space and unwind the owner's Docker and disk scopes."""
    stopped = threading.Event()
    sampling = threading.Lock()
    exceeded = []
    report["peak_scratch_bytes"] = 0

    def sample():
        with sampling:
            size = bytes_in(run)
            report["peak_scratch_bytes"] = max(report["peak_scratch_bytes"], size)
            return size

    def observe():
        while not stopped.wait(.08):
            if sample() > limit:
                exceeded.append("scratch byte limit")
            elif time.monotonic() >= deadline:
                exceeded.append("run wall-time limit")
            if exceeded:
                os.kill(os.getpid(), signal.SIGUSR1)
                return

    def interrupt(_signum, _frame):
        raise BudgetExceeded(exceeded[0])

    handler = signal.signal(signal.SIGUSR1, interrupt)
    watcher = threading.Thread(target=observe, daemon=True)
    watcher.start()
    try:
        yield sample
        if sample() > limit:
            raise BudgetExceeded("scratch byte limit")
    finally:
        stopped.set()
        watcher.join()
        signal.signal(signal.SIGUSR1, handler)


def remove_container(name, owner):
    info = docker("inspect", "--type", "container", name, check=False)
    if info.returncode:
        if b"No such" in info.stderr:
            return
        raise RuntimeError("Docker container ownership could not be verified")
    labels = json.loads(info.stdout)[0]["Config"]["Labels"]
    if not labels or labels.get(OWNER_LABEL) != owner:
        raise RuntimeError("refusing to remove a container with a different owner")
    docker("rm", "-f", name, timeout=15)


@contextmanager
def run_lock():
    RUNS.mkdir(parents=True, exist_ok=True)
    with (RUNS / "runner.lock").open("a") as shared:
        try:
            fcntl.flock(shared, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise RuntimeError("another transcoding matrix run owns this workspace") from None
        yield


@contextmanager
def run_directory():
    # An exclusive file lock distinguishes abandoned runs from another active runner.
    for stale in RUNS.glob("run-*"):
        if stale.is_symlink() or not stale.is_dir() or stale.stat().st_uid != os.getuid():
            continue
        marker = stale / "owner"
        if marker.is_symlink() or not marker.is_file():
            continue
        with marker.open("r") as existing:
            try:
                fcntl.flock(existing, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                continue
            owner = existing.read().strip()
            if owner != f"{ROOT}:{os.getuid()}:{stale.name}":
                continue
            remove_container(stale.name.replace("run-", "jellyfin-matrix-", 1), owner)
            shutil.rmtree(stale)
    run = Path(tempfile.mkdtemp(prefix="run-", dir=RUNS))
    name = run.name.replace("run-", "jellyfin-matrix-", 1)
    owner = f"{ROOT}:{os.getuid()}:{run.name}"
    with (run / "owner").open("x") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        lock.write(owner)
        lock.flush()
        try:
            yield run, name, owner
        finally:
            remove_container(name, owner)
            shutil.rmtree(run)


class Lab:
    def __init__(self, run, name, owner, args, device, size_limit):
        self.run = run
        self.name = name
        self.owner = owner
        self.args = args
        self.device = device
        self.size_limit = size_limit
        self.port = listen_port()
        self.server = fixture.Server(self.port)
        self.work = run / "work"

    def path(self, file):
        return "/qa/" + Path(file).relative_to(self.work).as_posix()

    @contextmanager
    def running(self):
        self.work.mkdir()
        for directory in ("assets", "data", "transcodes", "tmp", "bin", "jobs", "parts"):
            (self.work / directory).mkdir()
        runtime = []
        if self.device:
            runtime = ["--device", f"{self.device}:{self.device}",
                       "--group-add", str(self.device.stat().st_gid)]
        # Bound a single file even if a worker can write faster than the directory sampler.
        file_bytes = min(self.size_limit, 256 * MIB)
        docker("run", "-d", "--pull", "never", "--name", self.name,
               "--label", f"{OWNER_LABEL}={self.owner}", "--read-only", "--log-driver", "none",
               "--user", f"{os.getuid()}:{os.getgid()}", "--cpus", str(self.args.cpus),
               "--memory", f"{self.args.memory_mib}m", "--memory-swap", f"{self.args.memory_mib}m",
               "--pids-limit", "192", "--ulimit", f"fsize={file_bytes}:{file_bytes}",
               "--ulimit", "core=0:0", "-e", "TMPDIR=/qa/tmp",
               "-p", f"127.0.0.1:{self.port}:8096",
               "--mount", f"type=bind,src={self.work},dst=/qa",
               *runtime, "--entrypoint", "/bin/sleep", self.args.image, "infinity")
        try:
            yield self
        finally:
            remove_container(self.name, self.owner)
            shutil.rmtree(self.work)

    def execute(self, *args, **options):
        return docker("exec", self.name, *args, **options).stdout

    def render(self, *args, timeout=110):
        return self.execute(FFMPEG, "-v", "error", "-nostdin", "-y", "-filter_threads", "2",
                            *args, timeout=timeout)

    def probe(self, file, *args):
        return json.loads(self.execute(FFPROBE, "-v", "error", "-of", "json", *args, self.path(file)))

    def start_server(self):
        docker("exec", "-i", self.name, "jellyfin-server", "add-user", "--data", "/qa/data",
               fixture.USER, input=(fixture.PASSWORD + "\n").encode())
        interpreter = 'export PATH=/qa/bin:$PATH; exec "$@" > /qa/server.log 2>&1'
        serve = ["jellyfin-server", "serve", "--listen", "0.0.0.0:8096", "--data", "/qa/data",
                 "--transcode-dir", "/qa/transcodes", "--movies", "/qa/assets"]
        if self.device:
            serve += ["--vaapi-device", str(self.device)]
        docker("exec", "-d", self.name, "/bin/sh", "-c", interpreter, "matrix", *serve)

        def ready():
            try:
                return self.server.call("/System/Info/Public")
            except OSError:
                log = self.work / "server.log"
                if log.exists() and "Error:" in log.read_text()[-4096:]:
                    raise RuntimeError("packaged server startup failed")
        until("packaged server did not respond", ready, timeout=25)
        self.server.sign_in()

    def items(self, cases):
        count = len({c.asset for c in cases})
        def indexed():
            rows = self.server.call("/Items?Recursive=true&IncludeItemTypes=Movie")["Items"]
            selected = {row["Name"]: row["Id"] for row in rows}
            return selected if sum(Path(asset).stem in selected for asset in {c.asset for c in cases}) == count else None
        return until("fixture catalogue did not contain the selected sources", indexed, timeout=40)


ENCODER_WRAPPER = r"""#!/bin/sh
video=copy audio=copy decode=software map=none scale=software seek=- end=- media= prior=
for arg do
    case "$prior" in
        -c:v) video="$arg" ;;
        -c:a) audio="$arg" ;;
        -hwaccel_output_format) decode="$arg" ;;
        -ss) seek="$arg" ;;
        -to) end="$arg" ;;
    esac
    case "$arg" in
        -hls_segment_filename) media=1 ;;
        *tonemap_vaapi=*) map=device ;;
        *tonemapx=*) map=cpu ;;
    esac
    case "$arg" in *scale_vaapi=*) scale=device ;; esac
    prior="$arg"
done
if [ "$media" ]; then
    printf '%s %s %s %s %s %s %s %s %s\n' "$(date +%s%N)" "$$" "$video" "$audio" \
        "$decode" "$map" "$scale" "$seek" "$end" >> /qa/jobs/encode
    if [ -e /qa/jobs/hold ]; then
        kill -STOP "$$"
    fi
    if [ -e /qa/benchmark ]; then
        exec /usr/lib/jellyfin-ffmpeg/ffmpeg "$@" -v info -nostats -benchmark 2>/qa/jobs/$$.log
    fi
fi
exec /usr/lib/jellyfin-ffmpeg/ffmpeg "$@"
"""

PROBE_WRAPPER = r"""#!/bin/sh
for arg do
    if [ "$arg" = "-show_packets" ]; then
        printf '%s\n' "$(date +%s%N)" >> /qa/jobs/packet-scan
        break
    fi
done
exec /usr/lib/jellyfin-ffmpeg/ffprobe "$@"
"""


def install_probes(lab):
    for name, script in (("ffmpeg", ENCODER_WRAPPER), ("ffprobe", PROBE_WRAPPER)):
        path = lab.work / "bin" / name
        path.write_text(script)
        path.chmod(0o700)
    if lab.args.mode == "bench":
        (lab.work / "benchmark").touch()


def sdr_assets(lab):
    """Encode once. Remux cheap variants to exercise separate decisions."""
    avc = "/qa/assets/avc.mp4"
    lab.render("-f", "lavfi", "-i", "testsrc2=s=640x360:r=24",
               "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000", "-t", "36",
               "-c:v", "libx264", "-threads:v", "2", "-preset", "veryfast", "-g", "48",
               "-sc_threshold", "0", "-pix_fmt", "yuv420p", "-bf", "0",
               "-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709",
               "-color_trc", "bt709", "-c:a", "aac", "-ac", "2", "-movflags", "+faststart+write_colr", avc)
    lab.render("-i", avc, "-c", "copy", "/qa/assets/wrapper.flv")
    lab.render("-i", avc, "-f", "lavfi", "-i", "sine=frequency=880:sample_rate=48000",
               "-map", "0:v", "-map", "0:a", "-map", "1:a", "-t", "36",
               "-c", "copy", "-c:a:1", "ac3", "-ac:a:1", "6", "-b:a:1", "384k", "/qa/assets/tracks.mkv")


def hdr_assets(lab):
    """A single 16 s GOP is encoded once and muxed into a seekable 54 s source."""
    seed = "/qa/seed.mkv"
    lab.render("-f", "lavfi", "-i", "testsrc2=s=3840x2160:r=24",
               "-t", "16", "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le",
               "-x265-params", "pools=2:frame-threads=2:keyint=384:bframes=0:scenecut=0:open-gop=0:"
               "colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:range=limited:hdr10=1:"
               "master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,50):"
               "max-cll=1000,300:log-level=error", *PQ, seed, timeout=155)
    rate = video_bitrate(lab, "seed.mkv")
    lab.render("-stream_loop", "-1", "-i", seed, "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
               "-t", str(FIXTURE_SECONDS), "-map", "0:v", "-map", "1:a", "-c:v", "copy", *PQ,
               "-metadata:s:v:0", f"BPS={rate}",
               "-c:a", "eac3", "-ac", "6", "-b:a", "384k", "-avoid_negative_ts", "make_zero", "/qa/assets/pq.mkv")
    (lab.work / "seed.mkv").unlink()


STREAMS = ("stream=index,codec_name,profile,level,width,height,pix_fmt,color_range,color_space,"
           "color_transfer,color_primaries,channels,channel_layout,avg_frame_rate,nb_read_frames")


def colors(track):
    return tuple(None if track.get(key) in (None, "unknown", "unspecified") else track[key]
                 for key in COLOR_KEYS)


def hdr10_metadata(frame):
    data = {row["side_data_type"]: row for row in frame.get("side_data_list", [])}
    mastering = data["Mastering display metadata"]
    light = data["Content light level metadata"]
    assert (mastering["min_luminance"], mastering["max_luminance"],
            light["max_content"], light["max_average"]) == ("50/10000", "10000000/10000", 1000, 300)
    return [mastering, light]


def fixture_truth(lab, assets):
    truth = {}
    for name in sorted(assets):
        file = lab.work / "assets" / name
        data = lab.probe(file, "-show_entries", STREAMS + ":format=duration,start_time,format_name,bit_rate")
        tracks = data["streams"]
        assert tuple(track["codec_name"] for track in tracks) == (
            ("hevc", "eac3") if name == "pq.mkv" else SDR_ASSETS[name]), tracks
        assert float(data["format"]["duration"]) >= 35
        if name in ("pq.mkv", "sparse.mkv"):
            picture = tracks[0]
            size = (3840, 2160) if name == "pq.mkv" else (640, 272)
            assert (picture["width"], picture["height"], picture["pix_fmt"]) == (*size, "yuv420p10le")
            assert colors(picture) == (("tv", "bt2020nc", "smpte2084", "bt2020") if name == "pq.mkv"
                                       else ("tv", None, None, None)), picture
            assert tracks[1]["channels"] == 6 and float(data["format"]["start_time"]) == 0
            keyframes = lab.probe(file, "-select_streams", "v:0", "-skip_frame", "nokey", "-show_frames",
                                  "-show_entries", "frame=best_effort_timestamp_time:frame_side_data")["frames"]
            keys = [float(frame["best_effort_timestamp_time"]) for frame in keyframes]
            assert len(keys) >= 3 and min(b-a for a, b in zip(keys, keys[1:])) > 12, keys
            data["keyframe_seconds"] = keys
            if name == "pq.mkv":
                data["static_hdr"] = hdr10_metadata(keyframes[0])
        elif name == "tracks.mkv":
            assert tracks[2]["codec_name"] == "ac3" and tracks[2]["channels"] == 6
        elif name == "native.mkv":
            assert colors(tracks[0]) == TAGGED and tracks[0]["width"] == 640 and tracks[0]["height"] == 272
        elif name == "partial.mkv":
            assert colors(tracks[0]) == PARTIAL, tracks[0]
        elif name == "channels.mkv":
            assert tracks[1]["channel_layout"] == "5.1(side)", tracks[1]
        elif name == "motion.webm":
            # WebM ordinarily leaves format bitrate blank. Check the actual file.
            assert 8 * file.stat().st_size / float(data["format"]["duration"]) > 1_500_000
            assert (tracks[0]["profile"], tracks[0]["pix_fmt"], tracks[0]["color_space"]) == (
                "Profile 0", "yuv420p", "bt709"), tracks[0]
        truth[name] = data
    return truth


def fetch(server, uri, phase, *, destination=None, headers=None):
    """Time an actual bounded response. Keep query tokens out of receipts."""
    assert urlsplit(uri).netloc == urlsplit(server.origin).netloc
    start_ns = time.time_ns()
    before = time.monotonic()
    limit = 64 * MIB if destination else 128 * 1024
    try:
        with urlopen(Request(uri, headers=headers or {}), timeout=25) as response:
            ready = time.monotonic()
            status = response.status
            if destination:
                with destination.open("wb") as output:
                    count = 0
                    while chunk := response.read(64 * 1024):
                        count += len(chunk)
                        if count > limit:
                            raise BudgetExceeded("fragment response body limit")
                        output.write(chunk)
                    payload = None
            else:
                payload = response.read(limit + 1)
                count = len(payload)
                if count > limit:
                    raise BudgetExceeded(f"{phase} response body limit")
    except HTTPError as error:
        raise AssertionError(f"{phase} returned HTTP {error.code}") from None
    end = time.monotonic()
    return payload, {"phase": phase, "status": status, "bytes": count, "start_ns": start_ns,
                     "ttfb_s": round(ready-before, 5), "body_s": round(end-ready, 5),
                     "total_s": round(end-before, 5)}


def jobs(lab):
    lines = lab.work / "jobs" / "encode"
    result = []
    if lines.exists():
        for row in lines.read_text().splitlines():
            start, pid, video, audio, decode, tone_map, scale, seek, end = row.split()
            item = dict(start_ns=int(start), pid=int(pid), video=video, audio=audio, decode=decode,
                        tone_map=tone_map, scale=scale, seek_s=None if seek == "-" else float(seek),
                        end_s=None if end == "-" else float(end))
            trace = lab.work / "jobs" / f"{pid}.log"
            if trace.exists():
                log = trace.read_text()
                timing = re.search(r"utime=([\d.]+)s stime=([\d.]+)s rtime=([\d.]+)s", log)
                rss = re.search(r"maxrss=(\d+)KiB", log)
                if timing:
                    item["cpu_user_s"], item["cpu_sys_s"], item["wall_s"] = map(float, timing.groups())
                if rss:
                    item["peak_rss_kib"] = int(rss[1])
            result.append(item)
    return result


def packet_scans(lab):
    marker = lab.work / "jobs" / "packet-scan"
    return len(marker.read_text().splitlines()) if marker.exists() else 0


def slices(lab, file, codec):
    # TS inserts framing and parameter sets that are absent from MP4 packet hashes.
    delimiter = re.compile(rb"\x00\x00(?:\x00)?\x01")
    hashes = []

    def record(nal):
        picture = nal and ((nal[0] >> 1) & 63 < 32 if codec == "hevc" else nal[0] & 31 in (1, 5))
        if picture:
            hashes.append(sha256(nal.rstrip(b"\0")).hexdigest())

    args = ("docker", "exec", lab.name, FFMPEG, "-v", "error", "-i", lab.path(file),
            "-map", "0:v:0", "-c", "copy", "-bsf:v", f"{codec}_mp4toannexb", "-f", codec, "-")
    with subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as process:
        try:
            tail = b""
            while chunk := process.stdout.read(128 * 1024):
                *complete, tail = delimiter.split(tail + chunk)
                for nal in complete:
                    record(nal)
                assert len(tail) <= 8 * MIB, "unexpectedly large coded picture unit"
            record(tail)
            assert process.wait(timeout=5) == 0, "could not read coded slices"
        finally:
            if process.poll() is None:
                process.kill()
    return hashes


def audio_hashes(lab, file, selector="a:0"):
    packets = lab.probe(file, "-select_streams", selector, "-show_packets", "-show_data_hash", "sha256",
                        "-show_entries", "packet=data_hash")["packets"]
    return [packet["data_hash"] for packet in packets]


def copied_audio_matches(lab, source, clip, case):
    source_track = case.options.get("AudioStreamIndex")
    selector = str(source_track) if source_track is not None else "a:0"
    original = audio_hashes(lab, source, selector)
    if case.transport != "ts":
        return contained(original, audio_hashes(lab, clip))
    normalized = clip.with_suffix(".aac.mp4")
    lab.render("-i", lab.path(clip), "-map", "0:a", "-c:a", "copy",
               "-bsf:a", "aac_adtstoasc", lab.path(normalized))
    try:
        return contained(original, audio_hashes(lab, normalized))
    finally:
        normalized.unlink()


def contained(expected, actual):
    return bool(actual) and any(expected[i:i+len(actual)] == actual
                                for i, value in enumerate(expected) if value == actual[0])


def decoded(lab, clip, case, start, source):
    tracks = lab.probe(clip, "-count_frames", "-show_entries", STREAMS)["streams"]
    assert len(tracks) == (1 if case.expected_audio is None else 2), tracks
    video, *audio_tracks = tracks
    assert (video["codec_name"], video["width"], video["height"]) == (case.expected_video, *case.size), video
    if audio_tracks:
        audio, = audio_tracks
        assert (audio["codec_name"], audio["channels"]) == (case.expected_audio, case.channels), audio
        if case.asset == "channels.mkv":
            assert audio["channel_layout"] == ("5.1" if case.channels == 6 else "stereo"), audio
    assert min(int(track["nb_read_frames"]) for track in tracks) > 1
    pixels = list(lab.execute(FFMPEG, "-v", "error", "-i", lab.path(clip), "-map", "0:v:0",
                              "-vf", "scale=4:2:flags=area,format=gray", "-frames:v", "1", "-f", "rawvideo", "-"))
    assert len(pixels) == 8 and max(pixels) - min(pixels) >= 24, pixels
    if case.colors:
        output = colors(video)
        if case.name == "sparse-cold" and output[0] is None:
            # AVC can leave the default limited range implicit.
            assert video["pix_fmt"] == "yuv420p", video
            output = ("tv", *output[1:])
        assert output == case.colors, video
    metadata = {}
    if case.name == "hdr-copy-tv":
        assert video["pix_fmt"] == "yuv420p10le", video
        picture = lab.probe(clip, "-read_intervals", "%+#10", "-select_streams", "v:0", "-show_frames",
                            "-show_entries", "frame=key_frame:frame_side_data")["frames"][0]
        metadata["static_hdr"] = hdr10_metadata(picture)
    packets = lab.probe(clip, "-show_packets", "-show_entries",
                        "packet=stream_index,pts_time,dts_time,duration_time,flags")["packets"]
    timing = {}
    for label, track in zip(("video", "audio"), tracks):
        selected = [row for row in packets if row["stream_index"] == track["index"]]
        dts = [float(row["dts_time"]) for row in selected]
        assert all(a < b for a, b in zip(dts, dts[1:])), label
        timing[label] = {"first_pts": min(float(row["pts_time"]) for row in selected),
                         "end_dts": dts[-1] + float(selected[-1].get("duration_time", dts[-1]-dts[-2])),
                         "first_dts": dts[0], "packets": len(selected), "key_start": "K" in selected[0]["flags"]}
    assert timing["video"]["key_start"] and abs(timing["video"]["first_pts"]-start) <= .13, timing
    if audio_tracks:
        assert abs(timing["audio"]["first_pts"]-timing["video"]["first_pts"]) <= .13, timing
    if case.video == "copy":
        assert contained(slices(lab, source, case.expected_video), slices(lab, clip, case.expected_video)), (
            "copied video slice hashes differ")
    if case.audio == "copy" and audio_tracks:
        assert copied_audio_matches(lab, source, clip, case), "copied audio packet hashes differ"
    if not audio_tracks or case.asset == "channels.mkv":
        return {"streams": tracks, "clock": timing, "sampled_luma": pixels}
    sampled = lab.execute(FFMPEG, "-v", "error", "-i", lab.path(clip), "-vn", "-ac", "1", "-ar", "48000",
                          "-t", "0.3", "-f", "f32le", "-")
    samples = array("f")
    samples.frombytes(sampled)
    tones = [amplitude(samples, f) for f in (440, 880)]
    wanted = 1 if case.tone == 880 else 0
    assert tones[wanted] > .01 and tones[wanted] > 4 * tones[1-wanted], tones
    return {"streams": tracks, "clock": timing, "tones": tones, "sampled_luma": pixels, **metadata}


def negotiate_case(lab, item, case, profiles, start):
    return negotiate(lab.server, item, DeviceProfile=profiles[case.profile]["profile"],
                     MaxStreamingBitrate=case.budget, StartTimeTicks=round(start*TICKS), **case.options)


def offer_options(selected):
    return {key.lower(): value[0]
            for key, value in parse_qs(urlsplit(selected.get("TranscodingUrl") or "").query).items()}


def assert_selection(case, selected):
    if "AudioStreamIndex" in case.options:
        assert selected["DefaultAudioStreamIndex"] == case.options["AudioStreamIndex"]


def offer_case(lab, case, item):
    initial = len(jobs(lab)), packet_scans(lab)
    response = negotiate_case(lab, item, case, lab.args.profiles, 0)
    try:
        if case.transport == "reject":
            assert response.get("ErrorCode") == "NoCompatibleStream" and not response["MediaSources"], case.name
            return {"rejection": "NoCompatibleStream"}
        assert len(response["MediaSources"]) == 1, response.get("ErrorCode", "no single media source")
        selected, = response["MediaSources"]
        assert_selection(case, selected)
        query = offer_options(selected)
        if case.transport == "range":
            assert selected["SupportsDirectPlay"] and not query, case.name
        else:
            assert selected["TranscodingContainer"] == case.transport, case.name
            assert query["videocodec"] == case.expected_video, case.name
            assert ("videobitrate" in query) == (case.video != "copy"), case.name
            assert ("audiobitrate" in query) == (case.audio != "copy"), case.name
            if case.audio == "aac":
                assert query["audiocodec"] == "aac"
                assert int(query["transcodingmaxaudiochannels"]) == case.channels
        if case.name == "offer-srt-off":
            assert selected.get("DefaultSubtitleStreamIndex") in (None, -1)
            assert "subtitlemethod" not in query
        return {"video": case.video, "audio": case.audio, "track": selected.get("DefaultAudioStreamIndex")}
    finally:
        if play := response.get("PlaySessionId"):
            delete(lab.server, play)
        assert (len(jobs(lab)), packet_scans(lab)) == initial, "offer-only started media work"


def direct_range(lab, case, item, source):
    result = negotiate_case(lab, item, case, lab.args.profiles, 0)
    offer, = result["MediaSources"]
    assert offer["SupportsDirectPlay"]
    assert_selection(case, offer)
    uri = f"{lab.server.origin}/Videos/{item}/stream{source.suffix}?Static=true"
    try:
        for offset in (0, source.stat().st_size // 2):
            data, timing = fetch(lab.server, uri, "range",
                                 headers={"Authorization": lab.server.auth, "Range": f"bytes={offset}-{offset+63}"})
            assert timing["status"] == 206
            with source.open("rb") as input_file:
                input_file.seek(offset)
                assert data == input_file.read(64)
    finally:
        delete(lab.server, result["PlaySessionId"])
    return {"ranges": 2, "jobs": 0}


def channel_mix(lab, clip, case, measured):
    """Check channel placement and a common video-flash/center-tone edge."""
    samples = array("f")
    samples.frombytes(lab.execute(FFMPEG, "-v", "error", "-i", lab.path(clip), "-vn",
                                 "-t", "2.45", "-f", "f32le", "-"))
    pcm = [samples[index::case.channels] for index in range(case.channels)]
    audio_start = measured["clock"]["audio"]["first_pts"]
    first_frame = measured["clock"]["video"]["first_pts"]
    # Test the first complete flash in this segment as well as the cut clock.
    marker = 2 * (round(first_frame / 2) + 1)
    active = round((marker + .18 - audio_start) * 48_000)
    levels = [[amplitude(channel[active:active+4800], frequency) for frequency in CHANNEL_TONES]
              for channel in pcm]
    if case.channels == 6:
        for index, row in enumerate(levels):
            assert row[index] > .035 and row[index] > 4 * max(row[:index] + row[index+1:]), levels
        center = pcm[2]
    else:
        l, r = levels
        assert l[0] > .02 and r[1] > .02 and l[0] > 4*r[0] and r[1] > 4*l[1], levels
        assert l[4] > .01 and r[5] > .01 and l[4] > 4*r[4] and r[5] > 4*l[5], levels
        assert min(l[2], r[2]) > .02 and abs(l[2]-r[2]) < .012 and max(l[3],r[3]) < .01, levels
        center = pcm[0]
    flash = lab.execute(FFMPEG, "-v", "error", "-i", lab.path(clip), "-map", "0:v:0",
                        "-vf", "crop=16:16:8:8,scale=1:1,format=gray", "-frames:v", "57", "-f", "rawvideo", "-")
    flashes = rising_edges([first_frame+i/24 for i in range(len(flash))], [px > 225 for px in flash])
    windows = range(0, len(center)-960, 960)
    clicks = rising_edges([audio_start+i/48_000 for i in windows],
                          [amplitude(center[i:i+960], 880) > .025 for i in windows])
    assert flashes and clicks, (flashes, clicks)
    delta = min(abs(a-b) for a in flashes for b in clicks)
    assert delta <= .08, (flashes, clicks)
    peak = max(map(abs, samples))
    assert peak < .95, peak
    return {"spectral_amplitude": levels, "flash_to_center_s": round(delta, 4), "max_peak": peak}


@contextmanager
def held_requests(lab, uri, destinations):
    """Hold one real worker, then let every caller unwind even on an assertion."""
    before = len(jobs(lab))
    marker = lab.work / "jobs" / "hold"
    marker.touch()
    with ThreadPoolExecutor(max_workers=len(destinations)) as pool:
        pending = [pool.submit(fetch, lab.server, uri, "held segment", destination=destination)
                   for destination in destinations]
        try:
            def appeared():
                if pending[0].done():
                    pending[0].result()
                    raise AssertionError("held request completed before worker release")
                started = jobs(lab)[before:]
                if len(started) == 1 and lab.execute(
                    "/bin/sh", "-c", 'grep -q "^State:.*T (stopped)" "/proc/$1/status" && echo stopped',
                    "matrix", str(started[0]["pid"]), check=False
                ):
                    return started
                assert len(started) <= 1, "duplicate requests started separate workers"
            started = until("segment did not reach the held encoder", appeared, timeout=8)
            assert len(started) == 1 and all(not request.done() for request in pending)
            yield pending, started[0]["pid"]
        finally:
            marker.unlink()
            for row in jobs(lab)[before:]:
                unhold(lab, row["pid"], check=False)


def unhold(lab, pid, *, check=True):
    lab.execute("/bin/sh", "-c", 'kill -CONT "$1"', "matrix", str(pid), check=check)


def hls_case(lab, case, item, source, sample):
    hdr_conversion = case.asset == "pq.mkv" and case.video == "h264"
    lifecycle = case.name == "resume-single-flight"
    start = 17.0 if hdr_conversion or case.asset == "sparse.mkv" else 0.0
    started = time.monotonic()
    responses, checked = [], {}
    initial_jobs = len(jobs(lab))
    initial_scans = packet_scans(lab)
    offer = negotiate_case(lab, item, case, lab.args.profiles, start)
    if case.transport == "reject":
        assert offer.get("ErrorCode") == "NoCompatibleStream" and not offer["MediaSources"]
        assert len(jobs(lab)) == initial_jobs and packet_scans(lab) == initial_scans
        return {"rejection": "NoCompatibleStream", "jobs": 0, "packet_scans": 0}
    play = offer["PlaySessionId"]
    part_dir = lab.work / "parts"

    def receive(uri, phase, **kwargs):
        data, row = fetch(lab.server, uri, phase, **kwargs)
        assert row["status"] == 200, (phase, row["status"])
        responses.append(row)
        sample()
        return data

    try:
        selected, = offer["MediaSources"]
        assert_selection(case, selected)
        assert selected["TranscodingContainer"] == case.transport
        master = urljoin(lab.server.origin, selected["TranscodingUrl"])
        query = offer_options(selected)
        if hdr_conversion:
            expected = 7_024_000 if case.budget == 8_000_000 else 37_424_000
            assert int(query["videobitrate"]) == expected, query["videobitrate"]
        multivariant = receive(master, "master").decode()
        if hdr_conversion:
            bandwidth = int(re.search(r"\bBANDWIDTH=(\d+)", multivariant)[1])
            assert bandwidth == case.budget, bandwidth
        manifest = urljoin(master, multivariant.splitlines()[-1])
        playlist = receive(manifest, "media").decode()
        lengths = [float(value) for value in re.findall(r"^#EXTINF:([\d.]+)", playlist, re.M)]
        duration = FIXTURE_SECONDS if case.asset == "pq.mkv" else 36
        assert "#EXT-X-ENDLIST" in playlist and abs(sum(lengths) - duration) < .3
        if case.transport == "mp4":
            init, urls = media_urls(manifest, playlist)
            header = receive(init, "init")
        else:
            header = b""
            urls = [urljoin(manifest, row) for row in playlist.splitlines() if row and not row.startswith("#")]
        assert len(urls) == len(lengths)
        subtitle_receipt = {}
        if case.name == "subtitle-srt":
            subtitle, = [row for row in selected["MediaStreams"] if row["Type"] == "Subtitle"]
            assert selected["DefaultSubtitleStreamIndex"] == 0 and subtitle["DeliveryMethod"] == "External"
            assert "subtitlemethod" not in query
            vtt = receive(urljoin(master, subtitle["DeliveryUrl"]), "external captions",
                          headers={"Authorization": lab.server.auth}).decode()
            assert vtt.startswith("WEBVTT") and "First synthetic cue" in vtt and "Cue across a seek" in vtt
            assert re.search(r"^(?:00:)?00:01\.000 --> (?:00:)?00:03\.000$", vtt, re.M), vtt
            assert re.search(r"^(?:00:)?00:21\.000 --> (?:00:)?00:29\.000$", vtt, re.M), vtt
            subtitle_receipt = {"external_vtt_cues_s": [[1, 3], [21, 29]], "cue_seek_s": 23}
        ordinal = next(i for i in range(len(lengths)) if sum(lengths[:i+1]) > start)
        first_clock = time.monotonic()
        window = []
        planned = 0
        minimum = lab.args.window_seconds if lab.args.mode == "bench" else 0
        for index in range(ordinal, len(urls)):
            window.append(index)
            planned += lengths[index]
            if len(window) >= 2 and planned >= minimum:
                break
        assert planned >= minimum, "fixture too short for requested bench window"
        recorded = {}
        def record(index, phase):
            dest = part_dir / f"{index}.{case.transport}"
            receive(urls[index], phase, destination=dest)
            responses[-1].update(ordinal=index, segment_media_s=lengths[index])
            recorded[index] = dest
            return dest
        lifecycle_receipt = {}
        for index in window:
            if lifecycle and index == window[1]:
                assert lengths[ordinal] == 2 and lengths[index] == 6, lengths
                dest = part_dir / f"{index}.mp4"
                other = part_dir / "duplicate.mp4"
                before = len(jobs(lab))
                with held_requests(lab, urls[index], (dest, other)) as (readers, pid):
                    unhold(lab, pid)
                    received = [reader.result(timeout=20)[1] for reader in readers]
                assert len(jobs(lab)) == before + 1
                assert all(row["status"] == 200 for row in received)
                assert max(row["start_ns"] for row in received) < min(
                    row["start_ns"] + row["ttfb_s"] * 1e9 for row in received
                ), "segment requests did not overlap"
                with dest.open("rb") as left, other.open("rb") as right:
                    assert file_digest(left, "sha256").digest() == file_digest(right, "sha256").digest()
                responses.extend(received)
                lifecycle_receipt["concurrent_gets"] = len(received)
                lifecycle_receipt["duplicate_worker_count"] = 1
                recorded[index] = dest
            else:
                dest = record(index, "initial" if index == ordinal else "sequential")
            if index == ordinal:
                first_part_elapsed = time.monotonic() - started
            if index == ordinal and hdr_conversion and lab.args.mode != "bench":
                with dest.open("rb") as part:
                    previous = file_digest(part, "sha256").digest()
                record(index, "repeat")
                with dest.open("rb") as part:
                    assert file_digest(part, "sha256").digest() == previous
        sequence_elapsed = time.monotonic()-first_clock
        seek_start = time.monotonic()
        seek = (next(i for i in range(len(lengths)) if sum(lengths[:i+1]) > 23)
                if case.name == "subtitle-srt" else len(urls)-2)
        record(seek, "seek_forward")
        record(0 if ordinal else 1, "seek_backward")
        seek_elapsed = time.monotonic()-seek_start
        # Decode after timing so the HTTP stress window does not include assertions.
        for index in sorted({window[0], window[1], seek, 0 if ordinal else 1}):
            clip = recorded[index]
            if header:
                clip = part_dir / f"clip-{index}.{case.transport}"
                with clip.open("wb") as out, recorded[index].open("rb") as part:
                    out.write(header)
                    shutil.copyfileobj(part, out)
            checked[index] = decoded(lab, clip, case, sum(lengths[:index]), source)
            if case.asset == "channels.mkv" and index in window[:2]:
                checked[index]["channel_mix"] = channel_mix(lab, clip, case, checked[index])
        if subtitle_receipt:
            seek_picture = checked[seek]["clock"]["video"]
            assert seek_picture["first_pts"] <= subtitle_receipt["cue_seek_s"] <= seek_picture["end_dts"]
        a, b = [checked[index]["clock"] for index in window[:2]]
        joins = {kind: round((b[kind]["first_dts"]-a[kind]["end_dts"])*1000, 3) for kind in a}
        assert abs(joins["video"]) < 4 and abs(joins.get("audio", 0)) < 25, joins
        observed = jobs(lab)[initial_jobs:]
        assert observed and all(row["audio"] == case.audio for row in observed), observed
        if case.video == "copy":
            assert all(row["video"] == "copy" for row in observed), observed
        elif lab.device and (hdr_conversion or case.name == "sparse-cold"):
            assert all(row["video"] == "h264_vaapi" and row["decode"] == "vaapi"
                       and row["tone_map"] in (("device", "cpu") if hdr_conversion else ("none",))
                       and row["scale"] == "device"
                       for row in observed), observed
            if lab.args.require_native_tonemap:
                assert all(row["tone_map"] == "device" for row in observed), observed
        else:
            assert all(row["video"] == "libx264" for row in observed), observed
        scans = packet_scans(lab)-initial_scans
        if hdr_conversion or case.asset == "sparse.mkv":
            assert scans == 0, "fixed zero-based encoding unexpectedly scanned source packets"
            for index in (ordinal, seek):
                media_start = sum(lengths[:index])
                matches = [job for job in observed
                           if abs((job["seek_s"] or 0) - (media_start - 1)) < .01]
                assert matches and any(job["end_s"] is not None and
                                       abs(job["end_s"] - media_start - lengths[index]) < .025
                                       for job in matches), "seek did not run a bounded interval"
                if index == ordinal and lab.args.mode != "bench":
                    assert len(matches) == 1, "init and repeated opening fragment used separate jobs"
        if hdr_conversion:
            session, = lab.server.call("/Sessions?DeviceId=visual-qa-seed")
            stats = session["TranscodingInfo"]
            assert stats["Bitrate"] == expected + 256_000
            assert (stats["Width"], stats["Height"], stats["AudioChannels"]) == (*case.size, 2)
        else:
            stats = None
        if lab.args.mode == "bench":
            long_part = next((index for index in window if lengths[index] >= 5.95), None)
            assert long_part is not None, "bench window did not reach a regular fragment"
        else:
            long_part = None
        if lifecycle:
            dest = part_dir / "cancelled.mp4"
            with held_requests(lab, urls[window[1]+1], (dest,)) as (readers, pid):
                delete(lab.server, play)
                try:
                    readers[0].result(timeout=8)
                except AssertionError as error:
                    assert str(error) == "held segment returned HTTP 404", str(error)
                else:
                    raise AssertionError("stopped fragment unexpectedly delivered")
                until("Stop did not reap the held worker",
                      lambda: not lab.execute("/bin/sh", "-c", 'kill -0 "$1" 2>/dev/null && echo alive',
                                              "matrix", str(pid), check=False), timeout=8)
            lifecycle_receipt["stop_cancelled_inflight"] = True
        return {"decoded": checked, "join_ms": joins, "packet_scans": scans,
                "reported_bitrate_bps": stats["Bitrate"] if stats else None,
                "worker_modes": {"/".join(k): v for k, v in Counter(
                    (j["video"], j["audio"], j["decode"], j["tone_map"]) for j in observed).items()},
                "jobs": observed if lab.args.mode == "bench" else len(observed),
                "requests": responses, "start_s": start, "first_part_s": round(first_part_elapsed, 3),
                "seek_pair_s": round(seek_elapsed, 4), "sequence_wall_s": round(sequence_elapsed, 4),
                "sequence_media_s": round(planned, 4), "media_per_wall": round(planned/sequence_elapsed, 4),
                "sequence_durations": [lengths[i] for i in window], "first_regular_ordinal": long_part,
                **lifecycle_receipt, **subtitle_receipt}
    finally:
        delete(lab.server, play)
        until("Stop did not release HLS scratch", lambda: scratch_empty(lab.work / "transcodes"), timeout=12)
        for part in part_dir.iterdir():
            part.unlink()
        sample()


def pick_device(args):
    if args.backend == "cpu":
        return None
    nodes = [args.render_node] if args.render_node else sorted(Path("/dev/dri").glob("renderD*"))
    for node in nodes:
        sysfs = Path("/sys/class/drm") / node.name / "device/vendor"
        if node.is_char_device() and sysfs.is_file() and sysfs.read_text().strip() == DEVICE_VENDORS[args.backend]:
            if os.access(node, os.R_OK | os.W_OK):
                return node
    raise Unavailable(f"{args.backend} has no accessible matching render node")


def run(args, report):
    device = pick_device(args)
    if device:
        hardware = Path("/sys/class/drm") / device.name / "device"
        report["device"] = {
            "node": device.name, "vendor": (hardware / "vendor").read_text().strip(),
            "pci_device": (hardware / "device").read_text().strip(),
            "driver": (hardware / "driver").resolve().name,
        }
    image = docker("image", "inspect", args.image, check=False)
    if image.returncode:
        if b"No such" in image.stderr:
            raise Unavailable("local image unavailable. Build or pull it before running.")
        raise Unavailable("local Docker daemon unavailable")
    image, = json.loads(image.stdout)
    report["image_id"] = image["Id"]
    report["revision"] = (image["Config"].get("Labels") or {}).get("org.opencontainers.image.revision")
    host = os.uname()
    report["host"] = {"architecture": host.machine, "kernel": host.release,
                      "logical_cpus": len(os.sched_getaffinity(0))}
    report["limits"] = {"cpus": args.cpus, "memory_mib": args.memory_mib,
                        "space_mib": args.space_mib, "seconds": args.time_limit}
    size_limit = args.space_mib*MIB
    if args.space_mib < 8:
        raise BudgetExceeded("fixture metadata and test space require at least 8 MiB")
    default_cases = {
        "quick": QUICK if args.backend == "cpu" else (UHD_BENCH,),
        "offers": OFFERS,
        "extended": (*OFFERS, *EXTENDED),
        "device": (UHD_BENCH,),
        "bench": (UHD_BENCH,),
    }[args.mode]
    selected = [CASES[args.case]] if args.case else default_cases
    repeats = args.repeats if args.mode == "bench" else 1
    started = time.monotonic()
    with run_lock(), run_directory() as (directory, name, owner):
        if shutil.disk_usage(directory).free < size_limit + 128*MIB:
            raise BudgetExceeded("insufficient free disk for scratch limit and reserve")
        with budget(directory, size_limit, started + args.time_limit, report) as sample:
            for hdr in (False, True):
                cases = [case for case in selected if (case.asset == "pq.mkv") == hdr]
                if not cases:
                    continue
                with Lab(directory, name, owner, args, device, size_limit).running() as lab:
                    setup_at = time.monotonic()
                    version = lab.execute(FFMPEG, "-version").decode().splitlines()[0]
                    report["ffmpeg"] = version
                    assets = {case.asset for case in cases}
                    if hdr:
                        hdr_assets(lab)
                    else:
                        sdr_assets(lab)
                        extended_assets(lab, assets)
                    sample()
                    truth = fixture_truth(lab, assets)
                    install_probes(lab)
                    lab.start_server()
                    items = lab.items(cases)
                    report.setdefault("fixture_groups", []).append({
                        "family": "hdr" if hdr else "sdr", "setup_s": round(time.monotonic()-setup_at, 3),
                        "inputs": truth,
                    })
                    try:
                        for case in cases:
                            report["active_case"] = case.name
                            if case.name in ("offer-avc-at-cap", "offer-avc-below-cap"):
                                bitrate = int(truth[case.asset]["format"]["bit_rate"])
                                case = replace(case, budget=bitrate - int(case.name == "offer-avc-below-cap"))
                            source = lab.work / "assets" / case.asset
                            item = items[source.stem]
                            for repeat in range(repeats):
                                initial = len(jobs(lab))
                                if case.offer_only:
                                    outcome = offer_case(lab, case, item)
                                elif case.transport == "range":
                                    outcome = direct_range(lab, case, item, source)
                                    assert len(jobs(lab)) == initial
                                else:
                                    outcome = hls_case(lab, case, item, source, sample)
                                if case.name == "resume-single-flight":
                                    fresh = hls_case(lab, replace(case, name="hdr-8"), item, source, sample)
                                    outcome["fresh_playback_after_stop"] = bool(fresh["decoded"])
                                report["cases"].append({
                                    "name": case.name, "repeat": repeat + 1, "status": "pass",
                                    "asset": case.asset, "profile": case.profile,
                                    "evidence": ("offer-only" if case.offer_only else
                                                 "rejection" if case.transport == "reject" else
                                                 "source-bytes" if case.transport == "range" else "decoded"),
                                    "budget_bps": case.budget, "transport": case.transport, **outcome,
                                })
                            report.pop("active_case")
                    finally:
                        lab.server.call("/Sessions/Logout", method="POST")
                    sample()
    report["elapsed_s"] = round(time.monotonic()-started, 3)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mode", choices=("quick", "offers", "extended", "device", "bench"), default="quick")
    parser.add_argument("--case", choices=CASES)
    parser.add_argument("--list", action="store_true", help="list executable case IDs")
    parser.add_argument("--image", default=IMAGE, help="locally available Rust server image")
    parser.add_argument("--backend", choices=("cpu", *DEVICE_VENDORS), default="cpu")
    parser.add_argument("--render-node", type=Path)
    parser.add_argument("--require-backend", action="store_true")
    parser.add_argument("--require-native-tonemap", action="store_true")
    parser.add_argument("--space-mib", type=int, default=384)
    parser.add_argument("--memory-mib", type=int, default=3072)
    parser.add_argument("--cpus", type=float, default=4)
    parser.add_argument("--time-limit", type=int, help="wall seconds including fixture setup")
    parser.add_argument("--repeats", type=int, default=2, help="bench repeats with a fresh playback offer")
    parser.add_argument("--window-seconds", type=int, default=24)
    args = parser.parse_args()
    if args.list:
        print("\n".join(CASES))
        return 0
    if args.mode == "device" and args.backend == "cpu":
        parser.error("--mode device requires an Intel or AMD VA-API backend")
    if args.render_node and args.backend == "cpu":
        parser.error("--render-node requires a VA-API backend")
    if args.require_native_tonemap and args.backend == "cpu":
        parser.error("--require-native-tonemap requires a VA-API backend")
    if args.mode == "bench" and args.case and args.case not in {"hdr-8", "hdr-40"}:
        parser.error("bench uses hdr-8 or hdr-40")
    if args.backend != "cpu" and (
        (args.case and args.case not in {"hdr-8", "hdr-40", "sparse-cold", "avc-sdr-partial"})
        or (not args.case and args.mode in {"offers", "extended"})
    ):
        parser.error("device checks use hdr-8, hdr-40, sparse-cold or avc-sdr-partial")
    if args.require_native_tonemap and args.case and args.case not in {"hdr-8", "hdr-40"}:
        parser.error("--require-native-tonemap uses an HDR conversion case")
    if not (0 < args.space_mib <= 2048 and 128 <= args.memory_mib <= 8192
            and .5 <= args.cpus <= 16 and 1 <= args.repeats <= 4 and 18 <= args.window_seconds <= 30):
        parser.error("limits outside the supported test range")
    if args.time_limit is None:
        args.time_limit = {"quick": 240, "offers": 180, "extended": 360, "device": 900, "bench": 600}[args.mode]
    max_seconds = 600 if args.mode == "extended" else 900
    if not 0 < args.time_limit <= max_seconds:
        parser.error(f"time limit must be 1–{max_seconds} seconds")
    profiles = json.loads(PROFILES_FILE.read_text())
    assert profiles["version"] == 1
    args.profiles = profiles["profiles"]
    report = {"schema": 1, "status": "pass", "mode": args.mode, "backend": args.backend,
              "image": args.image, "cases": []}
    started = time.monotonic()
    status = 0
    try:
        with cleanup_on_signal():
            run(args, report)
    except Unavailable as error:
        report.update(status="unavailable", reason=str(error))
        status = 2 if args.require_backend or args.require_native_tonemap or args.backend == "cpu" else 0
    except BudgetExceeded as error:
        report.update(status="budget-exceeded", reason=str(error))
        status = 3
    except (AssertionError, KeyError, ValueError, IndexError, OSError, RuntimeError,
            subprocess.SubprocessError) as error:
        if isinstance(error, subprocess.CalledProcessError):
            reason = f"local subprocess exited {error.returncode}"
            diagnostic = (error.stderr or b"").decode(errors="replace").strip().splitlines()
            if diagnostic:
                reason += ": " + diagnostic[-1][:180]
        else:
            reason = re.sub(r"https?://\S+", "[URL]", str(error))[:240]
        report.update(status="failed", reason=reason, error=type(error).__name__)
        status = 1
    report.setdefault("elapsed_s", round(time.monotonic()-started, 3))
    print(json.dumps(report, separators=(",", ":")))
    return status


if __name__ == "__main__":
    sys.exit(main())
