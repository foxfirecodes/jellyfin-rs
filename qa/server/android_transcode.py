# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Replay the ordinary Rust Android Media3 profile against both Jellyfin servers."""

import argparse
from contextlib import nullcontext
from hashlib import file_digest
from io import BytesIO
import json
from pathlib import Path
import re
import subprocess
import tempfile
import uuid

from PIL import Image, ImageOps

from audio_conversion import ffmpeg_wrapper, job_log, probe
from dual_transcode import RUNTIME, TITLE as DIRECT, make_assets, reference_jobs
from main10 import STREAMS
from movie_srt import android_session
from remux import scratch_empty
from scaling import item_id
from smoke import ROOT, TICKS_PER_MS, WORK, cleanup_on_signal, create_accounts, fixture, listen_port, resume_position, rust_server, until, upstream

TRANSCODE = "Tenfold"
FORWARD, BACKWARD = 0.74, 0.28


def make_sources(media, *, coded_color=False):
    direct = make_assets(media)
    folder = media / "Movies" / TRANSCODE
    folder.mkdir()
    transcode = folder / f"{TRANSCODE}.mkv"
    encoded = media.parent / "tenfold-encoded.mkv"
    font = subprocess.check_output(["fc-match", "-f", "%{file}", "DejaVu Sans Mono"], text=True)
    labels = (("ORIGIN", 0, 35), ("FORWARD", 195, 257), ("RETURN", 66, 122))
    filters = ",".join(
        f"drawtext=fontfile={font}:text={label}:x=(w-tw)/2:y=110:fontsize=144:"
        f"fontcolor=white:box=1:boxcolor=black:boxborderw=10:enable='between(t,{lo},{hi})'"
        for label, lo, hi in labels
    )
    color = ("-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709")
    fixture.render("-threads", "2", "-i", str(direct), "-filter_threads", "2", "-vf", filters,
                   "-map", "0:v", "-map", "0:a", "-c:v", "libx265", "-preset", "ultrafast",
                   "-pix_fmt", "yuv420p10le", *color,
                   "-x265-params", "pools=2:frame-threads=2:bframes=0:keyint=48:min-keyint=48:"
                   "scenecut=0:open-gop=0:colorprim=bt709:transfer=bt709:colormatrix=bt709:range=limited:log-level=error",
                   "-c:a", "copy", str(encoded))
    # Write the same BT.709 values into Matroska Colour as in the coded HEVC VUI.
    tagged = media.parent / "Tenfold-tagged.mkv" if coded_color else transcode
    fixture.render("-i", str(encoded), "-map", "0", "-c", "copy", *color, str(tagged))
    if coded_color:
        encoded.replace(transcode)
    else:
        encoded.unlink()
    (folder / "movie.nfo").write_text(f"<movie><title>{TRANSCODE}</title><lockdata>true</lockdata></movie>")


def describe_sources(media, *, coded_color=False):
    result = {}
    for title, depth in ((DIRECT, "yuv420p"), (TRANSCODE, "yuv420p10le")):
        path = media / "Movies" / title / f"{title}.mkv"
        video, audio = probe(path, "-show_entries", STREAMS)["streams"]
        assert (video["codec_name"], video["pix_fmt"], video["width"], video["height"]) == ("hevc", depth, 1920, 1080), video
        assert audio["codec_name"] == "ac3" and audio["channels"] == 2, audio
        if title == TRANSCODE:
            assert (video.get("color_range"), video.get("color_space")) == ("tv", "bt709"), video
            for key in ("color_primaries", "color_transfer"):
                assert video.get(key) in ((None, "unknown") if coded_color else ("bt709",)), video
        result[title] = {"video": video, "audio": audio, "source_bytes": path.stat().st_size}
    return result


def audio_track(device, pid):
    # AudioFlinger's playback row names the client PID, PCM encoding,
    # stereo mask, rate and its hexadecimal server-side frame cursor.
    for line in device.shell("dumpsys", "media.audio_flinger", timeout=10).splitlines():
        match = re.search(rf"^\s+(?:F\d+\s+)?(\d+)\s+yes\s+{pid}/\s*\d+\s+.*"
                          r"\b00000001\s+00000003\s+48000\s+.*?false\s+([0-9A-Fa-f]{8})\s+\d+", line)
        if match:
            return {"id": int(match[1]), "frames": int(match[2], 16), "row": line.strip()}
    return None


def marker_text(screenshot, columns):
    # The label is centered over the test pattern at the fixed QA viewport.
    width = columns * 39
    with Image.open(screenshot) as frame:
        label = frame.crop(((864 - width) // 2, 660, (864 + width) // 2, 714)).convert("L")
        # The controls dim both picture and label after a seek.
        label = label.point(lambda value: 0 if value >= 100 else 255)
        data = BytesIO()
        ImageOps.expand(label, border=10, fill=255).save(data, format="PNG")
    return subprocess.check_output(
        ["tesseract", "stdin", "stdout", "--psm", "7", "-c", "tessedit_char_whitelist=ABCDEFGHIJKLMNOPQRSTUVWXYZ"],
        input=data.getvalue(), stderr=subprocess.DEVNULL,
    ).decode().strip()


def checkpoint(android, device, title, label, target_ms, *, marker=None, probe_wire=None):
    def position():
        if probe_wire is not None and any(row.get("error_code") == "NoCompatibleStream" for row in probe_wire):
            raise AssertionError("PlaybackInfo returned NoCompatibleStream")
        state, ms, actual = device.media()
        return ms if state == "PLAYING" and actual == title and target_ms - 2500 <= ms < target_ms + 14_000 else None

    position_ms = android.until(f"{title} did not render near {target_ms} ms", position, 26)
    pid = device.shell("pidof", android.PACKAGE).strip()
    assert pid.isdigit(), pid
    audio = until("Media3 did not activate a stereo PCM track", lambda: audio_track(device, pid))
    android.require_moving_video(device, title, label)
    observed = None
    if marker:
        def read_label():
            nonlocal observed
            observed = marker_text(device.capture(f"{label}-marker"), len(marker))
            return observed == marker
        try:
            until(f"Tenfold did not show the {marker} marker", read_label, 4)
        except AssertionError:
            # Keep collecting both seeks, the stop and the restart evidence.
            pass
    def advanced():
        after = audio_track(device, pid)
        return after if after and after["id"] == audio["id"] and after["frames"] > audio["frames"] else None

    after = until("Media3 audio output never advanced", advanced)
    return {"position_ms": position_ms, "audio": [audio, after], "marker": marker, "observed_marker": observed}


def playback_details(device):
    # Holding the player paused keeps the controls visible during UIAutomator's dump.
    device.dispatch("pause")
    try:
        device.click(device.show_player_control("Playback information"))
        device.capture("playback-information")
        rows = [node.get("text") for node in device.nodes() if node.get("text")]
        device.click(device.control("Close"))
        return {"rows": rows}
    except AssertionError as error:
        return {"error": str(error)}
    finally:
        device.dispatch("play")


def seek(device, fraction):
    # Read the seekbar with controls held open, then seek during playback.
    device.dispatch("pause")
    x0, y0, x1, y1 = device.bounds(device.show_player_control("Seek"))
    # The 420 dpi replay uses the player's 11 dp inset on each end of the seekbar.
    inset = round(11 * 420 / 160)
    device.dispatch("play")
    device.tap(round(x0 + inset + (x1 - x0 - 2 * inset) * fraction), (y0 + y1) // 2)


def wait_stop(device, trace, item, server, *, runtime=RUNTIME):
    device.key("KEYCODE_BACK")
    stopped = until("Android did not report an accepted stop", lambda: next(
        (row for row in reversed(trace)
         if row.get("item") == item and row["path"] == "/Sessions/Playing/Stopped" and row["status"] == 204), None))
    ticks = stopped["ticks"]
    if ticks * 20 >= runtime * 10_000_000:
        assert until("Android stop did not reach Continue Watching",
                     lambda: resume_position(server, item) == ticks)
    return stopped


def play(android, args, device, server, title, evidence, result, *, saved=0):
    item = item_id(server, title)
    evidence.mkdir(parents=True)
    device.adb("logcat", "-c")
    try:
        media_dir = evidence / "media" if args.capture_media and title == TRANSCODE else None
        if media_dir is not None:
            media_dir.mkdir()
        with android_session(android, args.apk, device, server, evidence,
                             capture_playback=True, media_dir=media_dir) as trace:
            if saved and title == TRANSCODE:
                device.capture("continue-watching")
                device.tap(538, 1150)
            else:
                device.open(title, wait_for_playback=False)
            transcode = title == TRANSCODE
            marker = ("RETURN" if saved else "ORIGIN") if transcode else None
            result["start"] = checkpoint(android, device, title, "start", saved // TICKS_PER_MS, marker=marker,
                                         probe_wire=trace)
            result["player_details"] = playback_details(device)
            if not args.probe and not saved:
                points = (("forward", FORWARD), ("return", BACKWARD)) if transcode else (("return", BACKWARD),)
                for name, fraction in points:
                    seek(device, fraction)
                    result[name] = checkpoint(android, device, title, name, round(RUNTIME * fraction * 1000),
                                              marker=name.upper() if transcode else None)
            result["stop"] = wait_stop(device, trace, item, server)
            expected = "Transcode" if transcode else "DirectPlay"
            assert result["stop"]["method"] == expected, result["stop"]
            # Jellyfin's HLS URLs can spell the same item UUID with separators.
            prefix = f"/videos/{item}/".lower().replace("-", "")
            paths = [row for row in trace if row["path"].lower().replace("-", "").startswith(prefix)]
            if transcode:
                assert any(row["path"].endswith(".m3u8") and row["status"] == 200 for row in paths), paths
            else:
                assert any(row.get("range") and row["status"] == 206 for row in paths), paths
                assert not any(row["path"].endswith(".m3u8") for row in paths), paths
    finally:
        logs = device.adb("logcat", "-d", "-v", "brief", "JellyfinMedia3:I", "CCodec:I", "ExoPlayerImplInternal:E",
                          "*:S", check=False).decode()
        logs = re.sub(r"https?://\S+", "<media URL>", logs)
        lines = [line for line in logs.splitlines() if any(text in line for text in
                 ("Profile audio", "): Video video/", "): Audio audio/", "Audio output encoding",
                  "allocate(c2.", "Created component ["))]
        result["decoder_log"] = lines
        (evidence / "mediacodec.log").write_text(logs)
    video = "video/avc" if title == TRANSCODE else "video/hevc"
    sound = "audio/mp4a-latm" if title == TRANSCODE else "audio/ac3"
    assert any(f"Video {video} 1920x1080" in line for line in lines), lines
    assert any(f"Audio {sound} 2 channels" in line for line in lines), lines


def run_pair(android, args, device, start, restart, evidence, result, *, cleanup):
    titles = (TRANSCODE,) if args.tenfold_only else (DIRECT, TRANSCODE)

    def pass_items(server):
        for title in titles:
            result[title] = {}
            try:
                play(android, args, device, server, title, evidence / title / "seek", result[title])
                result[title]["worker_cleanup"] = cleanup()
            except (AssertionError, OSError, subprocess.SubprocessError) as error:
                result[title]["error"] = str(error)
                print(f"{title}: {error}", flush=True)
                if not args.probe:
                    raise
            else:
                print(f"{title}: {result[title]['stop']['method']} passed", flush=True)

    with start() as server:
        server.sign_in()
        pass_items(server)
        if args.probe:
            return
        auth = server.auth
    with restart() as server:
        server.auth = auth
        for title in reversed(titles):
            saved = result[title]["stop"]["ticks"]
            assert saved and resume_position(server, item_id(server, title)) == saved
            play(android, args, device, server, title, evidence / title / "resume",
                 result[title].setdefault("resume", {}), saved=saved)
            result[title]["resume"]["worker_cleanup"] = cleanup()
            print(f"{title}: restart resume passed", flush=True)


def pinned_cleanup(container):
    def active():
        command = 'for entry in /proc/[0-9]*/comm; do cat "$entry" 2>/dev/null || :; done'
        lines = fixture.execute("docker", "exec", container, "sh", "-c", command,
                                capture_output=True).stdout.splitlines()
        return sum(line.strip() == "ffmpeg" for line in lines)

    try:
        until("Pinned Jellyfin retained an active encode after Stop", lambda: active() == 0, 8)
        workers = 0
    except AssertionError:
        workers = active()
    except (OSError, subprocess.SubprocessError) as error:
        return {"probe_error": str(error)}
    return {"active_ffmpeg_processes_after_stop": workers}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apk", type=Path, required=True)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--media", type=Path, help="Reuse a disposable media directory made by this replay")
    parser.add_argument("--coded-color", action="store_true", help="Use Tenfold with color signaled in HEVC VUI")
    parser.add_argument("--capture-media", action="store_true", help="Save the HLS responses requested for Tenfold")
    parser.add_argument("--tenfold-only", action="store_true", help="Run just the HEVC Main10 movie")
    parser.add_argument("--probe", action="store_true", help="Capture cold playback choices, including failures")
    pairing = parser.add_mutually_exclusive_group()
    pairing.add_argument("--reference-only", action="store_true")
    pairing.add_argument("--rust-only", action="store_true")
    args = parser.parse_args()
    args.apk = args.apk.resolve()
    import android
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="android-transcode-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    with args.apk.open("rb") as file:
        result = {"apk": {"version": android.apk_build(args.apk), "sha256": file_digest(file, "sha256").hexdigest()}}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="android-transcode-scratch-", dir=WORK) as scratch:
            work = Path(scratch)
            media = args.media.resolve() if args.media else work / "media"
            if not args.media:
                make_sources(media, coded_color=args.coded_color)
            result["sources"] = describe_sources(media, coded_color=args.coded_color)
            android.WORK = work / "emulator"
            with android.emulator(evidence) as device:
                result["device"] = {key: device.shell("getprop", key).strip() for key in (
                    "ro.build.fingerprint", "ro.product.cpu.abi", "ro.build.version.sdk",
                )}
                if not args.rust_only:
                    container = "jellyfin-rs-android-hls-" + uuid.uuid4().hex[:8]
                    with upstream(work, media, container=container) as (server, _):
                        def restart():
                            fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
                            server.wait_until_ready()
                            return nullcontext(server)

                        pinned = result.setdefault("pinned", {})
                        try:
                            run_pair(android, args, device, lambda: nullcontext(server), restart,
                                     evidence / "pinned", pinned, cleanup=lambda: pinned_cleanup(container))
                        finally:
                            pinned["ffmpeg"] = reference_jobs(container, TRANSCODE)
                if not args.reference_only:
                    data, port = work / "rust-db", listen_port()
                    create_accounts(args.server, data)
                    output = evidence / "rust"
                    output.mkdir()
                    debug = work / "ffmpeg-trace" if args.capture_media else None
                    env, jobs, _ = ffmpeg_wrapper(work, encoder_option="-c:v",
                                                  debug_logs=debug, debug_jobs=args.capture_media)

                    def start():
                        return rust_server(args.server, port, data, media / "Movies", None, output, env=env)

                    def cleanup():
                        recorded = job_log(jobs)
                        until("Android Stop left a Rust worker or scratch",
                              lambda: scratch_empty(data) and not any(
                                  Path(f"/proc/{job['pid']}").exists() for job in recorded))
                        return {"active_ffmpeg_processes_after_stop": 0, "scratch_empty": True}

                    candidate = result.setdefault("rust", {})
                    try:
                        run_pair(android, args, device, start, start, output, candidate, cleanup=cleanup)
                    finally:
                        candidate["jobs"] = job_log(jobs)
                        if debug is not None:
                            for job in candidate["jobs"]:
                                log = debug / f"{job['pid']}.log"
                                if log.is_file():
                                    counts = re.findall(r"Statistics: (\d+) bytes read, \d+ seeks",
                                                        log.read_text(errors="replace"))
                                    if len(counts) == 1:
                                        job["input_bytes"] = int(counts[0])
                        assert not list(data.glob("remux-*"))
            if not args.probe:
                for name in ("pinned", "rust"):
                    if name not in result:
                        continue
                    run = result[name][TRANSCODE]
                    for point in (run["start"], run["forward"], run["return"], run["resume"]["start"]):
                        assert point["marker"] == point["observed_marker"], (name, point)
    finally:
        (evidence / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
