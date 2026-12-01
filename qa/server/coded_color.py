# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Compare Tenfold's coded and tagged paths using a recorded Android request."""

import argparse
from contextlib import nullcontext, redirect_stdout
import json
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
from urllib.parse import parse_qs, urljoin, urlsplit
import uuid

from android_transcode import TRANSCODE, make_sources
from audio_conversion import probe
from index_cache import ScanProbe
from library_scan import queue_scan, task
from remux import negotiate, read
from scaling import item_id
from smoke import ROOT, WORK, cleanup_on_signal, create_accounts, fixture, listen_port, rust_server, until, upstream

FIELDS = ("color_range", "color_space", "color_transfer", "color_primaries")
WIRE = ("ColorSpace", "ColorTransfer", "ColorPrimaries", "VideoRangeType")
TAGGED = "Cobalt"


def matroska_color(path):
    # Read only the paths to Matroska's Track/Video/Colour elements.
    children = {0x18538067, 0x1654AE6B, 0xAE, 0xE0, 0x55B0}
    fields = {0x55B1: "matrix", 0x55B9: "range", 0x55BA: "transfer", 0x55BB: "primaries"}
    result = {}
    with path.open("rb") as file:
        def number(*, size):
            first = file.read(1)[0]
            width = 9 - first.bit_length()
            assert 1 <= width <= 8
            prefix = first ^ (1 << (8 - width)) if size else first
            return int.from_bytes(bytes([prefix]) + file.read(width - 1))

        def scan(end):
            while file.tell() < end:
                element, size = number(size=False), number(size=True)
                after = file.tell() + size
                assert after <= end
                if element in children:
                    scan(after)
                elif element in fields:
                    result[fields[element]] = int.from_bytes(file.read(size))
                file.seek(after)

        scan(path.stat().st_size)
    return result


def describe(path):
    stream, = probe(path, "-select_streams", "v:0", "-show_entries",
                    "stream=" + ",".join(FIELDS))["streams"]
    frame, = probe(path, "-select_streams", "v:0", "-read_intervals", "%+#1", "-show_entries",
                   "frame=" + ",".join(FIELDS))["frames"]
    trace = subprocess.run(
        ["ffmpeg", "-v", "info", "-nostdin", "-i", path, "-map", "0:v:0", "-c", "copy",
         "-bsf:v", "trace_headers", "-frames:v", "1", "-f", "null", "-"],
        capture_output=True, text=True, check=True,
    ).stderr
    vui = {key: int(value) for key, value in re.findall(
        r"(video_full_range_flag|colour_description_present_flag|colour_primaries|"
        r"transfer_characteristics|matrix_coefficients)\s+[01]+ = (\d+)", trace)}
    hashes = subprocess.check_output(
        ["ffmpeg", "-v", "error", "-nostdin", "-i", path, "-map", "0", "-c", "copy",
         "-f", "streamhash", "-"], text=True).splitlines()
    return {"container": matroska_color(path), "stream": stream, "frame": frame, "vui": vui, "hashes": hashes}


def sample(server, url, output):
    master = urljoin(server.origin, url)
    variant = urljoin(master, next(line for line in read(master).decode().splitlines() if line and not line.startswith("#")))
    playlist = read(variant).decode()
    segment = urljoin(variant, next(line for line in playlist.splitlines() if line and not line.startswith("#")))
    init = re.search(r'#EXT-X-MAP:URI="([^"]+)"', playlist)
    output.write_bytes((read(urljoin(variant, init[1])) if init else b"") + read(segment))
    streams = probe(output, "-show_entries", "stream=codec_name,width,height,pix_fmt," + ",".join(FIELDS))["streams"]
    # Compare large static color regions, away from the seek labels and moving edge.
    raw = subprocess.check_output(
        ["ffmpeg", "-v", "error", "-nostdin", "-threads", "2", "-i", output, "-an", "-frames:v", "1",
         "-filter_threads", "2", "-vf", "scale=32:18:flags=area", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"])
    assert len(raw) == 32 * 18 * 3
    patches = [list(raw[(y * 32 + x) * 3:][:3]) for x, y in [(2, 2), (7, 2), (25, 2), (3, 12), (25, 12), (28, 15)]]
    return {"streams": streams, "patches": patches}


def playback(server, request, titles, scratch, *, deliver):
    user = server.sign_in()
    results = {}
    for title in titles:
        item = item_id(server, title)
        details = server.call(f"/Users/{user}/Items/{item}")
        video = next(track for track in details["MediaStreams"] if track["Type"] == "Video")
        response = negotiate(server, item, **request)
        source = next(iter(response["MediaSources"]), {})
        video_offer = next((track for track in source.get("MediaStreams", []) if track["Type"] == "Video"), {})
        url = source.get("TranscodingUrl")
        results[title] = result = {
            "catalogue": {key: video.get(key) for key in WIRE},
            "offer": {key: video_offer.get(key) for key in WIRE},
            "error": response.get("ErrorCode"),
            "direct_play": source.get("SupportsDirectPlay"), "hls": source.get("TranscodingContainer"),
            "reasons": parse_qs(urlsplit(url).query).get("TranscodeReasons") if url else None,
        }
        if deliver and url:
            try:
                result["media"] = sample(server, url, scratch / f"{title}.media")
            finally:
                play = response["PlaySessionId"]
                device = parse_qs(urlsplit(url).query).get("DeviceId", ["visual-qa-seed"])[0]
                server.call(f"/Videos/ActiveEncodings?DeviceId={device}&PlaySessionId={play}", method="DELETE")
    return results


def controls(movies, original):
    # Remux conflicting or incomplete container metadata without changing the VUI.
    fixture.render("-i", str(original), "-t", "3", "-map", "0", "-c", "copy",
                   "-colorspace", "bt709", "-color_range", "tv", "-color_trc", "iec61966-2-1",
                   str(movies / "Explicit.mkv"))
    # These are probe controls with coded color markers. Color rendering is checked on Tenfold.
    for title, matrix, params in [
        ("Unspecified", "bt709", ""),
        ("Perceptual", "bt2020nc", ":colorprim=bt2020:colormatrix=bt2020nc:transfer=smpte2084"),
        ("Hybrid", "bt2020nc", ":colorprim=bt2020:colormatrix=bt2020nc:transfer=arib-std-b67"),
    ]:
        fixture.render("-f", "lavfi", "-i", "testsrc2=s=320x180:r=24:d=3",
                       "-c:v", "libx265", "-pix_fmt", "yuv420p10le", "-preset", "ultrafast",
                       "-threads", "2", "-x265-params", "pools=1:frame-threads=2:range=limited:log-level=error" + params,
                       "-color_range", "tv", "-colorspace", matrix, str(movies / f"{title}.mkv"))


def check(results, scans):
    expected = {
        TRANSCODE: ("bt709", "bt709", "bt709", "SDR"),
        TAGGED: ("bt709", "bt709", "bt709", "SDR"),
        "Explicit": ("bt709", "iec61966-2-1", "bt709", "SDR"),
        "Unspecified": ("bt709", None, None, "SDR"),
        "Perceptual": ("bt2020nc", "smpte2084", "bt2020", "HDR10"),
        "Hybrid": ("bt2020nc", "arib-std-b67", "bt2020", "HLG"),
    }
    for title, want in expected.items():
        entry = results[title]
        for field, value in zip(WIRE, want):
            actual = entry["catalogue"][field]
            assert actual == value or (value is None and actual == "unknown"), (title, entry)
    container = results[TRANSCODE]["hls"]
    assert container in ("ts", "mp4"), results[TRANSCODE]
    for title in (TRANSCODE, TAGGED):
        entry = results[title]
        assert entry["offer"] == entry["catalogue"] and not entry["error"] and entry["direct_play"] is False, entry
        assert entry["hls"] == container, entry
    assert sorted(scan["file"] for scan in scans) == sorted(
        [f"{TRANSCODE}.mkv", "Explicit.mkv", "Unspecified.mkv", "Perceptual.mkv", "Hybrid.mkv"]
    ), scans
    if "media" in results[TRANSCODE]:
        coded, tagged = (results[title]["media"] for title in (TRANSCODE, TAGGED))
        assert coded == tagged, (coded, tagged)
        assert [stream["codec_name"] for stream in coded["streams"]] == ["h264", "aac"], coded
        assert tuple(coded["streams"][0][field] for field in FIELDS) == ("tv", "bt709", "bt709", "bt709"), coded


def cancel_frame_probe(server, movies, original, probe, request, container):
    previous = task(server).get("LastExecutionResult")
    title = "ProbeGate"
    name = f"{title}.mkv"
    shutil.copy2(original, movies / name)
    probe.hold.write_text(name)
    queue_scan(server)
    pid = until("Scan never reached the supplemental frame probe", probe.stopped_worker)

    def finished(old):
        row = task(server)
        result = row.get("LastExecutionResult")
        return result if row["State"] == "Idle" and result != old else None

    try:
        server.call(f"/ScheduledTasks/Running/{task(server)['Id']}", method="DELETE")
        cancelled = until("Scan did not complete cancellation", lambda: finished(previous))
        assert cancelled["Status"] == "Cancelled", cancelled
        assert not Path(f"/proc/{pid}").exists(), pid
        assert not server.call(f"/Items?recursive=true&searchTerm={title}")["Items"]
    finally:
        if probe.stopped_worker() == pid:
            os.kill(pid, signal.SIGCONT)
    queue_scan(server)
    retried = until("Retry did not complete", lambda: finished(cancelled))
    assert retried["Status"] == "Completed", retried
    offer = playback(server, request, (title,), movies.parent, deliver=False)[title]
    assert offer["hls"] == container, offer
    return {"cancelled": cancelled["Status"], "probe_reaped": True, "retry": retried["Status"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--android-wire", type=Path, required=True)
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--media", type=Path, help="Reuse a coded-color Android fixture and adjacent tagged file")
    parser.add_argument("--reference", action="store_true")
    parser.add_argument("--deliver", action="store_true")
    parser.add_argument("--check", action="store_true", help="Also check the fixed Rust probe and merge behavior")
    args = parser.parse_args()
    request = next(row["playback_request"] for row in json.loads(args.android_wire.read_text())
                   if row.get("playback_request"))
    WORK.mkdir(parents=True, exist_ok=True)
    with redirect_stdout(sys.stderr), cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="coded-color-http-", dir=WORK) as scratch:
        work = Path(scratch)
        media = args.media or work / "media"
        if not args.media:
            make_sources(media, coded_color=True)
        original = media / "Movies" / TRANSCODE / f"{TRANSCODE}.mkv"
        tagged = media.parent / "Tenfold-tagged.mkv"
        result = {"source": describe(original), "tagged": describe(tagged)}
        assert result["source"]["hashes"] == result["tagged"]["hashes"], result
        assert result["source"]["vui"] == result["tagged"]["vui"] == {
            "video_full_range_flag": 0, "colour_description_present_flag": 1, "colour_primaries": 1,
            "transfer_characteristics": 1, "matrix_coefficients": 1,
        }, result
        assert not (result["source"]["container"].keys() & {"transfer", "primaries"}), result
        assert result["tagged"]["container"] == {"matrix": 1, "range": 1, "transfer": 1, "primaries": 1}, result
        library = work / "library"
        shutil.copytree(media, library)
        folder = library / "Movies" / TAGGED
        folder.mkdir()
        shutil.copy2(tagged, folder / f"{TAGGED}.mkv")
        (folder / "movie.nfo").write_text(f"<movie><title>{TAGGED}</title><lockdata>true</lockdata></movie>")
        reference = upstream(work, library, container="jellyfin-rs-color-" + uuid.uuid4().hex[:8]) if args.reference else nullcontext()
        with reference as pair:
            titles = (TRANSCODE, TAGGED)
            if pair:
                result["pinned"] = playback(pair[0], request, titles, work, deliver=args.deliver)
            data = work / "db"
            create_accounts(args.server, data, admin=args.check)
            instrumentation = ScanProbe(work, probe_flag="-show_frames")
            if args.check:
                controls(library / "Movies", original)
            with rust_server(args.server, listen_port(), data, library / "Movies", None, work,
                             env=instrumentation.env) as server:
                result["rust"] = playback(server, request, titles, work, deliver=args.deliver)
                if args.check:
                    result["rust"].update(playback(server, request, ("Explicit", "Unspecified", "Perceptual", "Hybrid"),
                                                   work, deliver=False))
                    # A new PlaybackInfo session reuses the published descriptor.
                    again = playback(server, request, (TRANSCODE,), work, deliver=False)
                    assert again[TRANSCODE]["offer"] == result["rust"][TRANSCODE]["offer"], again
                result["frame_probes"] = instrumentation.scans()
                if args.check:
                    result["frame_probe_cancellation"] = cancel_frame_probe(
                        server, library / "Movies", original, instrumentation, request,
                        result["rust"][TRANSCODE]["hls"])
    print(json.dumps(result, indent=2))
    if args.check:
        check(result["rust"], result["frame_probes"])
        if args.reference and args.deliver:
            pinned = result["pinned"]
            assert pinned[TRANSCODE]["media"] == pinned[TAGGED]["media"], pinned
            reference = pinned[TRANSCODE]["media"]["patches"]
            candidate = result["rust"][TRANSCODE]["media"]["patches"]
            assert max(abs(a - b) for ref, out in zip(reference, candidate, strict=True)
                       for a, b in zip(ref, out, strict=True)) <= 3, (reference, candidate)


if __name__ == "__main__":
    main()
