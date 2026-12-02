#!/usr/bin/env python3
"""Replay selected transcoding coverage rows against a disposable packaged server."""

import argparse
from array import array
from collections import Counter
from contextlib import contextmanager, suppress
from dataclasses import dataclass, field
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

from audio_conversion import amplitude
from remux import delete, media_urls, negotiate, scratch_empty
from smoke import ROOT, cleanup_on_signal, fixture, listen_port, until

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


@dataclass(frozen=True)
class Case:
    name: str
    asset: str
    profile: str
    transport: str
    video: str
    audio: str
    budget: int = 8_000_000
    size: tuple[int, int] = (640, 360)
    options: dict = field(default_factory=dict)


CASES = {case.name: case for case in (
    Case("avc-range", "avc.mp4", "chromium-web", "range", "copy", "copy"),
    Case("avc-copy-fmp4", "wrapper.flv", "firefox-web-aac", "mp4", "copy", "copy"),
    Case("avc-copy-ts", "wrapper.flv", "media3-phone-ts", "ts", "copy", "copy",
         options={"EnableDirectPlay": False}),
    Case("avc-audio-select", "tracks.mkv", "firefox-web-aac", "mp4", "copy", "aac",
         options={"AudioStreamIndex": 2}),
    Case("avc-resize", "avc.mp4", "avc-width-control", "mp4", "h264", "copy",
         size=(320, 180)),
    Case("hdr-8", "pq.mkv", "firefox-web-aac", "mp4", "h264", "aac", size=(1920, 1080)),
    Case("hdr-40", "pq.mkv", "firefox-web-aac", "mp4", "h264", "aac",
         budget=40_000_000, size=(3840, 2160)),
    Case("reject-ts-opus", "wrapper.flv", "opus-ts-control", "reject", "-", "-"),
    Case("reject-disabled", "pq.mkv", "firefox-web-aac", "reject", "-", "-",
         options={"EnableTranscoding": False}),
)}
QUICK = [case for case in CASES.values() if case.name != "hdr-40"]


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
    lab.render("-stream_loop", "-1", "-i", seed, "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
               "-t", str(FIXTURE_SECONDS), "-map", "0:v", "-map", "1:a", "-c:v", "copy", *PQ,
               "-c:a", "eac3", "-ac", "6", "-b:a", "384k", "-avoid_negative_ts", "make_zero", "/qa/assets/pq.mkv")
    (lab.work / "seed.mkv").unlink()


STREAMS = ("stream=index,codec_name,profile,level,width,height,pix_fmt,color_range,color_space,"
           "color_transfer,color_primaries,channels,avg_frame_rate,nb_read_frames")


def fixture_truth(lab, assets):
    truth = {}
    for name in sorted(assets):
        file = lab.work / "assets" / name
        data = lab.probe(file, "-show_entries", STREAMS + ":format=duration,start_time,format_name,bit_rate")
        tracks = data["streams"]
        assert tracks[0]["codec_name"] == ("hevc" if name == "pq.mkv" else "h264")
        assert tracks[1]["codec_name"] == ("eac3" if name == "pq.mkv" else "aac")
        assert float(data["format"]["duration"]) >= 35
        if name == "pq.mkv":
            picture = tracks[0]
            assert (picture["width"], picture["height"], picture["pix_fmt"]) == (3840, 2160, "yuv420p10le")
            assert (picture["color_space"], picture["color_transfer"], picture["color_primaries"],
                    picture["color_range"]) == ("bt2020nc", "smpte2084", "bt2020", "tv")
            assert tracks[1]["channels"] == 6 and float(data["format"]["start_time"]) == 0
            keyframes = lab.probe(file, "-select_streams", "v:0", "-skip_frame", "nokey", "-show_frames",
                                  "-show_entries", "frame=best_effort_timestamp_time:frame_side_data=side_data_type")["frames"]
            keys = [float(frame["best_effort_timestamp_time"]) for frame in keyframes]
            assert len(keys) >= 3 and min(b-a for a, b in zip(keys, keys[1:])) > 12, keys
            data["keyframe_seconds"] = keys
            static_hdr = {entry["side_data_type"] for entry in keyframes[0].get("side_data_list", [])}
            assert {"Mastering display metadata", "Content light level metadata"} <= static_hdr, static_hdr
            data["static_hdr"] = sorted(static_hdr)
        elif name == "tracks.mkv":
            assert tracks[2]["codec_name"] == "ac3" and tracks[2]["channels"] == 6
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


def slices(lab, file):
    raw = lab.execute(FFMPEG, "-v", "error", "-i", lab.path(file), "-map", "0:v:0",
                      "-c", "copy", "-bsf:v", "h264_mp4toannexb", "-f", "h264", "-")
    return [sha256(nal.rstrip(b"\0")).hexdigest() for nal in re.split(rb"\x00\x00(?:\x00)?\x01", raw)
            if nal and nal[0] & 31 in (1, 5)]


def audio_hashes(lab, file):
    packets = lab.probe(file, "-select_streams", "a:0", "-show_packets", "-show_data_hash", "sha256",
                        "-show_entries", "packet=data_hash")["packets"]
    return [packet["data_hash"] for packet in packets]


def copied_aac_matches(lab, source, clip, transport):
    if transport != "ts":
        return contained(audio_hashes(lab, source), audio_hashes(lab, clip))
    normalized = clip.with_suffix(".aac.mp4")
    lab.render("-i", lab.path(clip), "-map", "0:a", "-c:a", "copy",
               "-bsf:a", "aac_adtstoasc", lab.path(normalized))
    try:
        return contained(audio_hashes(lab, source), audio_hashes(lab, normalized))
    finally:
        normalized.unlink()


def contained(expected, actual):
    return bool(actual) and any(expected[i:i+len(actual)] == actual
                                for i, value in enumerate(expected) if value == actual[0])


def decoded(lab, clip, case, start, source):
    tracks = lab.probe(clip, "-count_frames", "-show_entries", STREAMS)["streams"]
    video, audio = tracks
    assert (video["codec_name"], video["width"], video["height"]) == ("h264", *case.size), video
    assert (audio["codec_name"], audio["channels"]) == ("aac", 2), audio
    assert min(int(video["nb_read_frames"]), int(audio["nb_read_frames"])) > 1
    pixels = list(lab.execute(FFMPEG, "-v", "error", "-i", lab.path(clip), "-map", "0:v:0",
                              "-vf", "scale=4:2:flags=area,format=gray", "-frames:v", "1", "-f", "rawvideo", "-"))
    assert len(pixels) == 8 and max(pixels) - min(pixels) >= 24, pixels
    if case.asset == "pq.mkv":
        assert [video.get(key) for key in ("color_range", "color_space", "color_transfer", "color_primaries")] == [
            "tv", "bt709", "bt709", "bt709"], video
    packets = lab.probe(clip, "-show_packets", "-show_entries",
                        "packet=stream_index,pts_time,dts_time,duration_time,flags")["packets"]
    timing = {}
    for label, track in (("video", video), ("audio", audio)):
        selected = [row for row in packets if row["stream_index"] == track["index"]]
        dts = [float(row["dts_time"]) for row in selected]
        assert all(a < b for a, b in zip(dts, dts[1:])), label
        timing[label] = {"first_pts": min(float(row["pts_time"]) for row in selected),
                         "end_dts": dts[-1] + float(selected[-1].get("duration_time", dts[-1]-dts[-2])),
                         "first_dts": dts[0], "packets": len(selected), "key_start": "K" in selected[0]["flags"]}
    assert timing["video"]["key_start"] and abs(timing["video"]["first_pts"]-start) <= .13, timing
    assert abs(timing["audio"]["first_pts"]-timing["video"]["first_pts"]) <= .13, timing
    if case.video == "copy":
        assert contained(slices(lab, source), slices(lab, clip)), "copied H.264 slice hashes differ"
    if case.audio == "copy":
        assert copied_aac_matches(lab, source, clip, case.transport), "copied AAC packet hashes differ"
    sampled = lab.execute(FFMPEG, "-v", "error", "-i", lab.path(clip), "-vn", "-ac", "1", "-ar", "48000",
                          "-t", "0.3", "-f", "f32le", "-")
    samples = array("f")
    samples.frombytes(sampled)
    tones = [amplitude(samples, f) for f in (440, 880)]
    wanted = 1 if case.name == "avc-audio-select" else 0
    assert tones[wanted] > .01 and tones[wanted] > 4 * tones[1-wanted], tones
    return {"streams": tracks, "clock": timing, "tones": tones, "sampled_luma": pixels}


def negotiate_case(lab, item, case, profiles, start):
    return negotiate(lab.server, item, DeviceProfile=profiles[case.profile]["profile"],
                     MaxStreamingBitrate=case.budget, StartTimeTicks=round(start*TICKS), **case.options)


def direct_range(lab, case, item, source):
    result = negotiate_case(lab, item, case, lab.args.profiles, 0)
    offer, = result["MediaSources"]
    assert offer["SupportsDirectPlay"]
    uri = f"{lab.server.origin}/Videos/{item}/stream.mp4?Static=true"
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


def hls_case(lab, case, item, source, sample):
    start = 17.0 if case.asset == "pq.mkv" else 0.0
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
        assert selected["TranscodingContainer"] == case.transport
        if case.name == "avc-audio-select":
            assert selected["DefaultAudioStreamIndex"] == 2
        master = urljoin(lab.server.origin, selected["TranscodingUrl"])
        query = {key.lower(): value[0] for key, value in parse_qs(urlsplit(master).query).items()}
        if case.asset == "pq.mkv":
            expected = 7_024_000 if case.name == "hdr-8" else 37_424_000
            assert int(query["videobitrate"]) == expected, query["videobitrate"]
        multivariant = receive(master, "master").decode()
        if case.asset == "pq.mkv":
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
        for index in window:
            dest = record(index, "initial" if index == ordinal else "sequential")
            if index == ordinal:
                first_part_elapsed = time.monotonic() - started
            if index == ordinal and case.asset == "pq.mkv" and lab.args.mode != "bench":
                with dest.open("rb") as part:
                    previous = file_digest(part, "sha256").digest()
                record(index, "repeat")
                with dest.open("rb") as part:
                    assert file_digest(part, "sha256").digest() == previous
        sequence_elapsed = time.monotonic()-first_clock
        seek_start = time.monotonic()
        seek = len(urls)-2
        record(seek, "seek_forward")
        record(0 if ordinal else 1, "seek_backward")
        seek_elapsed = time.monotonic()-seek_start
        # Decode after timing so the HTTP stress window does not include assertions.
        for index in sorted({window[0], window[1], seek, 0 if ordinal else 1}):
            clip = part_dir / f"clip-{index}.{case.transport}"
            with clip.open("wb") as out, recorded[index].open("rb") as part:
                out.write(header)
                shutil.copyfileobj(part, out)
            checked[index] = decoded(lab, clip, case, sum(lengths[:index]), source)
        a, b = [checked[index]["clock"] for index in window[:2]]
        joins = {kind: round((b[kind]["first_dts"]-a[kind]["end_dts"])*1000, 3) for kind in ("video", "audio")}
        assert max(map(abs, joins.values())) < 45, joins
        observed = jobs(lab)[initial_jobs:]
        assert observed and all(row["audio"] == case.audio for row in observed), observed
        if case.video == "copy":
            assert all(row["video"] == "copy" for row in observed), observed
        elif lab.device and case.asset == "pq.mkv":
            assert all(row["video"] == "h264_vaapi" and row["decode"] == "vaapi"
                       and row["tone_map"] in ("device", "cpu") and row["scale"] == "device"
                       for row in observed), observed
            if lab.args.require_native_tonemap:
                assert all(row["tone_map"] == "device" for row in observed), observed
        else:
            assert all(row["video"] == "libx264" for row in observed), observed
        scans = packet_scans(lab)-initial_scans
        if case.asset == "pq.mkv":
            assert scans == 0, "zero-based HDR unexpectedly scanned source packets"
            for index in (ordinal, seek):
                media_start = sum(lengths[:index])
                matches = [job for job in observed
                           if abs((job["seek_s"] or 0) - (media_start - 1)) < .01]
                assert matches and any(job["end_s"] is not None and
                                       abs(job["end_s"] - media_start - lengths[index]) < .025
                                       for job in matches), "seek did not run a bounded interval"
                if index == ordinal and lab.args.mode != "bench":
                    assert len(matches) == 1, "init and repeated opening fragment used separate jobs"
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
        return {"decoded": checked, "join_ms": joins, "packet_scans": scans,
                "reported_bitrate_bps": stats["Bitrate"] if stats else None,
                "worker_modes": {"/".join(k): v for k, v in Counter(
                    (j["video"], j["audio"], j["decode"], j["tone_map"]) for j in observed).items()},
                "jobs": observed if lab.args.mode == "bench" else len(observed),
                "requests": responses, "start_s": start, "first_part_s": round(first_part_elapsed, 3),
                "seek_pair_s": round(seek_elapsed, 4), "sequence_wall_s": round(sequence_elapsed, 4),
                "sequence_media_s": round(planned, 4), "media_per_wall": round(planned/sequence_elapsed, 4),
                "sequence_durations": [lengths[i] for i in window], "first_regular_ordinal": long_part}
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
    default_cases = QUICK if args.mode == "quick" and args.backend == "cpu" else [CASES["hdr-40"]]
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
                    (hdr_assets if hdr else sdr_assets)(lab)
                    sample()
                    truth = fixture_truth(lab, {case.asset for case in cases})
                    install_probes(lab)
                    lab.start_server()
                    items = lab.items(cases)
                    report.setdefault("fixture_groups", []).append({
                        "family": "hdr" if hdr else "sdr", "setup_s": round(time.monotonic()-setup_at, 3),
                        "inputs": truth,
                    })
                    try:
                        for case in cases:
                            source = lab.work / "assets" / case.asset
                            item = items[source.stem]
                            for repeat in range(repeats):
                                initial = len(jobs(lab))
                                if case.transport == "range":
                                    outcome = direct_range(lab, case, item, source)
                                    assert len(jobs(lab)) == initial
                                else:
                                    outcome = hls_case(lab, case, item, source, sample)
                                report["cases"].append({
                                    "name": case.name, "repeat": repeat + 1, "status": "pass",
                                    "asset": case.asset, "profile": case.profile,
                                    "budget_bps": case.budget, "transport": case.transport, **outcome,
                                })
                    finally:
                        lab.server.call("/Sessions/Logout", method="POST")
                    sample()
    report["elapsed_s"] = round(time.monotonic()-started, 3)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mode", choices=("quick", "device", "bench"), default="quick")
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
    if args.backend != "cpu" and args.case and args.case not in {"hdr-8", "hdr-40"}:
        parser.error("the starter hardware check requires the HEVC HDR fixture")
    if not (0 < args.space_mib <= 2048 and 128 <= args.memory_mib <= 8192
            and .5 <= args.cpus <= 16 and 1 <= args.repeats <= 4 and 18 <= args.window_seconds <= 30):
        parser.error("limits outside the supported test range")
    if args.time_limit is None:
        args.time_limit = {"quick": 240, "device": 900, "bench": 600}[args.mode]
    if not 0 < args.time_limit <= 900:
        parser.error("time limit must be 1–900 seconds")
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
