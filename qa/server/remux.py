# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Verify copy-only HLS negotiation and playback with stock Jellyfin Web."""

import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import tempfile
from urllib.parse import parse_qs, urljoin, urlsplit
from urllib.request import Request, urlopen
import uuid

from smoke import (
    Browser, OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, refresh_media, render_assets, resume_position, rust_server, until,
    upstream, web_login,
)

TITLE = "Relay"
HLS = {"Type": "Video", "Container": "mp4", "Protocol": "hls", "Context": "Streaming",
       "VideoCodec": "av1,h264,vp9", "AudioCodec": "aac", "MaxAudioChannels": "2"}


def make_assets(media):
    source = render_assets(media, extra=False)
    folder = media / "Movies" / TITLE
    folder.mkdir()
    video = folder / f"{TITLE}.flv"
    fixture.render("-i", str(source), "-map", "0:v:0", "-map", "0:a:0", "-c", "copy", str(video))
    (folder / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><year>2024</year><lockdata>true</lockdata></movie>")
    return video


def relay(server):
    item, = server.call(f"/Items?recursive=true&includeItemTypes=Movie&searchTerm={TITLE}")["Items"]
    assert item["Name"] == TITLE
    return item


def read(url, **headers):
    with urlopen(Request(url, headers=headers), timeout=30) as response:
        return response.read()


def negotiate(server, item, **options):
    profile = {"DirectPlayProfiles": [{"Type": "Video", "Container": "mp4", "VideoCodec": "h264", "AudioCodec": "aac"}],
               "TranscodingProfiles": [HLS]}
    defaults = {"IsPlayback": True, "DeviceProfile": profile, "SubtitleStreamIndex": "-1"}
    return server.call(f"/Items/{item}/PlaybackInfo", {**defaults, **options})


def offer(server, item, *, container="flv"):
    response = negotiate(server, item)
    source, = response["MediaSources"]
    assert source["Container"] == container
    assert not source["SupportsDirectPlay"] and not source["SupportsDirectStream"]
    assert source["SupportsTranscoding"] and source["TranscodingContainer"] == "mp4"
    assert source["TranscodingSubProtocol"] == "hls"
    master = urljoin(server.origin, source["TranscodingUrl"])
    playlist = urljoin(master, read(master).decode().splitlines()[-1])
    return response["PlaySessionId"], playlist


def delete(server, play):
    server.call(f"/Videos/ActiveEncodings?PlaySessionId={play}", method="DELETE")


def media_urls(manifest, playlist):
    init = re.search(r'#EXT-X-MAP:URI="([^"]+)"', playlist).group(1)
    parts = [line for line in playlist.splitlines() if not line.startswith("#")]
    return urljoin(manifest, init), [urljoin(manifest, part) for part in parts]


def scratch_empty(data):
    return all(not any(directory.iterdir()) for directory in data.glob("remux-*"))


def verify_packets(source, playback, playlist):
    def probe(path):
        return json.loads(subprocess.check_output([
            "ffprobe", "-v", "error", "-of", "json", "-show_packets",
            "-show_entries", "format=format_name,start_time,duration:stream=index,codec_name:packet=stream_index,dts_time,pts_time",
            str(path)
        ]))
    def hashes(path):
        return subprocess.check_output([
            "ffmpeg", "-v", "error", "-nostdin", "-i", str(path), "-map", "0:v:0", "-map", "0:a:0",
            "-c", "copy", "-bsf:v", "h264_mp4toannexb", "-bsf:a", "aac_adtstoasc", "-f", "streamhash", "-"
        ], text=True).splitlines()

    original, output = probe(source), probe(playback)
    assert "flv" in original["format"]["format_name"] and "mp4" in output["format"]["format_name"]
    assert [track["codec_name"] for track in output["streams"]] == ["h264", "aac"]
    total = sum(float(value) for value in re.findall(r"#EXTINF:([\d.]+),", playlist))
    duration = float(output["format"]["duration"])
    assert abs(duration - float(original["format"]["duration"])) < .25
    assert abs(total - duration) < .25 and "#EXT-X-ENDLIST" in playlist, (total, duration)
    for before, after in zip(original["streams"], output["streams"], strict=True):
        before_dts = [float(packet["dts_time"]) for packet in original["packets"] if packet["stream_index"] == before["index"]]
        after_dts = [float(packet["dts_time"]) for packet in output["packets"] if packet["stream_index"] == after["index"]]
        origin = float(original["format"]["start_time"])
        assert all(left < right for left, right in zip(after_dts, after_dts[1:]))
        assert max(abs(left - origin - right) for left, right in zip(before_dts, after_dts, strict=True)) < .003
    hashes_before = hashes(source)
    assert hashes_before == hashes(playback)
    return {"media_duration": duration, "playlist_duration": total, "normalized_packet_hashes": hashes_before,
            "first_timestamp": float(output["format"]["start_time"])}


def aac_priming(server, source, scratch):
    def packets(path):
        return json.loads(subprocess.check_output([
            "ffprobe", "-v", "error", "-select_streams", "a:0", "-show_packets",
            "-show_data_hash", "sha256", "-show_entries", "packet=dts_time,data_hash", "-of", "json", str(path),
        ]))["packets"]

    original = packets(source)
    assert float(original[0]["dts_time"]) < 0 and float(original[1]["dts_time"]) == 0
    item, = server.call("/Items?recursive=true&includeItemTypes=Movie&searchTerm=LeadIn")["Items"]
    play, manifest = offer(server, item["Id"], container="mkv")
    init, parts = media_urls(manifest, read(manifest).decode())
    output = scratch / "priming-fragments.mp4"
    output.write_bytes(read(init) + b"".join(read(part) for part in parts[:2]))
    delivered = packets(output)
    assert float(delivered[0]["dts_time"]) == 0, delivered[0]
    assert [packet["data_hash"] for packet in delivered] == [
        packet["data_hash"] for packet in original[1:len(delivered) + 1]
    ]
    delete(server, play)
    return {"source_start": original[0]["dts_time"], "output_start": delivered[0]["dts_time"],
            "copied_packets": len(delivered)}


def cancellation_and_failure(binary, scratch, media, source, evidence):
    b_frames = media / "Movies" / "Reference Frames.flv"
    fixture.render("-f", "lavfi", "-i", "testsrc2=s=160x90:r=12", "-f", "lavfi", "-i",
                   "sine=frequency=220:sample_rate=48000", "-t", "31", "-c:v", "libx264",
                   "-threads", "2", "-g", "71", "-sc_threshold", "0", "-force_key_frames",
                   "expr:gte(t,n_forced*17)", "-c:a", "aac", str(b_frames))
    primed = media / "Movies" / "LeadIn.mkv"
    fixture.render("-f", "lavfi", "-i", "testsrc2=s=160x90:r=24", "-f", "lavfi", "-i",
                   "sine=frequency=500:sample_rate=48000", "-t", "14", "-c:v", "libx264",
                   "-preset", "ultrafast", "-threads", "2", "-g", "48", "-sc_threshold", "0",
                   "-c:a", "aac", "-avoid_negative_ts", "disabled", str(primed))
    data = scratch / "http-db"
    create_accounts(binary, data, admin=True)
    port = listen_port()
    wrapper = scratch / "bin"
    wrapper.mkdir()
    pid_file = scratch / "ffmpeg.pid"
    hold = scratch / "hold-ffmpeg"
    bad_input = scratch / "bad-input"
    fail_package = scratch / "fail-package"
    bad_input.write_bytes(b"invalid media")
    scan_pid_file = scratch / "ffprobe.pid"
    hold_scan = scratch / "hold-ffprobe"
    ffmpeg = shutil.which("ffmpeg")
    ffprobe = shutil.which("ffprobe")
    assert ffmpeg and ffprobe
    executable = wrapper / "ffmpeg"
    executable.write_text(f"""#!/usr/bin/env python3
import os, signal, sys
from pathlib import Path
if '-version' not in sys.argv and Path({str(hold)!r}).exists():
    with Path({str(pid_file)!r}).open('a') as log:
        log.write(str(os.getpid()) + '\\n')
    os.kill(os.getpid(), signal.SIGSTOP)
if '-i' in sys.argv and Path({str(fail_package)!r}).exists():
    sys.argv[sys.argv.index('-i') + 1] = {str(bad_input)!r}
os.execv({ffmpeg!r}, [{ffmpeg!r}, *sys.argv[1:]])
""")
    executable.chmod(0o700)
    scanner = wrapper / "ffprobe"
    scanner.write_text(f"""#!/usr/bin/env python3
import os, signal, sys
from pathlib import Path
if '-show_packets' in sys.argv and Path({str(hold_scan)!r}).exists():
    Path({str(scan_pid_file)!r}).write_text(str(os.getpid()))
    os.kill(os.getpid(), signal.SIGSTOP)
os.execv({ffprobe!r}, [{ffprobe!r}, *sys.argv[1:]])
""")
    scanner.chmod(0o700)
    env = {**os.environ, "PATH": str(wrapper) + os.pathsep + os.environ["PATH"]}
    start = lambda: rust_server(binary, port, data, media / "Movies", None, evidence, env=env)
    with start() as server:
        server.sign_in()
        other = fixture.Server(port)
        other.sign_in(OBSERVER, OBSERVER_PASSWORD)
        item = relay(server)["Id"]
        for options in ({"AllowVideoStreamCopy": False}, {"AllowAudioStreamCopy": False},
                        {"EnableDirectStream": False}, {"SubtitleStreamIndex": 4},
                        {"DeviceProfile": {"TranscodingProfiles": [{**HLS, "MaxAudioChannels": "0"}]}},
                        {"DeviceProfile": {"TranscodingProfiles": [HLS], "CodecProfiles": [
                            {"Type": "Video", "Codec": "h264", "Conditions": [
                                {"Condition": "LessThanEqual", "Property": "VideoLevel", "Value": "1"}]}]}}):
            assert negotiate(server, item, **options)["ErrorCode"] == "NoCompatibleStream"
        play, manifest = offer(server, item)
        expect_status(404, read, manifest.split("&ApiKey=")[0], Authorization=other.auth)

        backup = source.with_suffix(".bak")
        source.rename(backup)
        try:
            source.write_bytes(b"invalid media")
            expect_status(409, read, manifest)
            assert scratch_empty(data)
        finally:
            backup.replace(source)
        delete(server, play)
        refresh_media(server, item)
        play, manifest = offer(server, item)
        playlist = read(manifest).decode()
        init, parts = media_urls(manifest, playlist)
        assert len(parts) > 1 and scratch_empty(data)
        expect_status(404, read, parts[0].split("&ApiKey=")[0], Authorization=other.auth)
        expect_status(404, read, parts[0].replace("/0.mp4?", "/99999.mp4?"))
        source.rename(backup)
        try:
            source.write_bytes(b"invalid media")
            expect_status(409, read, parts[0])
            assert scratch_empty(data)
        finally:
            backup.replace(source)
        delete(server, play)
        refresh_media(server, item)
        play, manifest = offer(server, item)
        playlist = read(manifest).decode()
        init, parts = media_urls(manifest, playlist)
        fail_package.touch()
        try:
            expect_status(502, read, parts[0])
            assert scratch_empty(data)
        finally:
            fail_package.unlink()
        payload = scratch / "copy.mp4"
        with payload.open("wb") as movie:
            movie.write(read(init))
            for part in parts:
                movie.write(read(part))
        size = payload.stat().st_size
        assert scratch_empty(data)
        fragment = read(parts[0])
        with urlopen(Request(parts[0], headers={"Range": "bytes=0-31"}), timeout=10) as response:
            assert response.status == 206 and response.headers["Content-Range"] == f"bytes 0-31/{len(fragment)}"
            assert response.read() == fragment[:32]
        verified = verify_packets(source, payload, playlist)
        delete(server, play)
        assert scratch_empty(data)
        expect_status(404, read, manifest)

        b_item, = server.call("/Items?recursive=true&includeItemTypes=Movie&searchTerm=Reference%20Frames")["Items"]
        play, manifest = offer(server, b_item["Id"])
        playlist = read(manifest).decode()
        init, parts = media_urls(manifest, playlist)
        assert len(parts) > 2
        header = read(init)
        sample = scratch / "independent.mp4"
        start = 0
        lengths = (float(value) for value in re.findall(r"#EXTINF:([\d.]+),", playlist))
        with payload.open("wb") as movie:
            movie.write(header)
            for part, length in zip(parts, lengths, strict=True):
                fragment = read(part)
                movie.write(fragment)
                sample.write_bytes(header + fragment)
                packets = json.loads(subprocess.check_output([
                    "ffprobe", "-v", "error", "-select_streams", "v", "-show_packets", "-count_frames",
                    "-show_entries", "packet=pts_time,flags:stream=nb_read_frames", "-of", "json", str(sample)
                ]))
                first = packets["packets"][0]
                assert first["flags"].startswith("K") and abs(float(first["pts_time"]) - start) < .04
                assert int(packets["streams"][0]["nb_read_frames"]) > 1
                start += length
        verified["with_b_frames"] = verify_packets(b_frames, payload, playlist)
        delete(server, play)
        verified["aac_priming"] = aac_priming(server, primed, scratch)

        hold.touch()
        play, manifest = offer(server, item)
        _, parts = media_urls(manifest, read(manifest).decode())
        with ThreadPoolExecutor(max_workers=2) as requests:
            def fetch():
                expect_status(404, read, parts[0])
            one = requests.submit(fetch)
            pid = until("FFmpeg did not start", lambda: int(pid_file.read_text().splitlines()[0]) if pid_file.exists() else None)
            two = requests.submit(fetch)
            delete(other, play)
            os.kill(pid, 0)
            delete(server, play)
            one.result(timeout=10)
            two.result(timeout=10)
        assert pid_file.read_text().splitlines() == [str(pid)]
        until("FFmpeg was not reaped", lambda: not Path(f"/proc/{pid}").exists())
        until("Cancelled FFmpeg request left scratch", lambda: scratch_empty(data))

        play, manifest = offer(server, item)
        _, parts = media_urls(manifest, read(manifest).decode())
        def request(part):
            connection = HTTPConnection("127.0.0.1", port, timeout=10)
            url = urlsplit(part)
            connection.request("GET", url.path + "?" + url.query)
            return connection
        connection = request(parts[1])
        try:
            obsolete = until("FFmpeg did not start for disconnect case", lambda: next_pid(pid_file, 1))
            with ThreadPoolExecutor(max_workers=1) as requests:
                pending = requests.submit(read, parts[-1])
                active = until("Overlapping seek did not start a separate fragment", lambda: next_pid(pid_file, 2))
                connection.close()
                until("A disconnected request left FFmpeg unreaped", lambda: not Path(f"/proc/{obsolete}").exists())
                os.kill(active, 0)
                os.kill(active, signal.SIGCONT)
                assert pending.result(timeout=10)
        finally:
            connection.close()
        until("A disconnected request left scratch", lambda: scratch_empty(data))
        delete(server, play)

        # A fresh inode makes this a cold scan even after the earlier successful playback.
        replacement = scratch / "same-bytes.flv"
        shutil.copy2(source, replacement)
        replacement.replace(source)
        refresh_media(server, item)
        hold_scan.touch()
        play, manifest = offer(server, item)
        connection = request(manifest)
        try:
            scanner_pid = until("The packet scan did not start", lambda: (
                int(scan_pid_file.read_text() or 0) if scan_pid_file.exists() else None))
        finally:
            connection.close()
        until("A disconnected playlist left FFprobe unreaped", lambda: not Path(f"/proc/{scanner_pid}").exists())
        hold_scan.unlink()
        assert media_urls(manifest, read(manifest).decode())[1]
        delete(server, play)

        play, manifest = offer(server, item)
        _, parts = media_urls(manifest, read(manifest).decode())
        # Keep the final request open across the server context exit.
        connection = request(parts[0])
        pid = until("FFmpeg did not start for shutdown case", lambda: next_pid(pid_file, 3))
    connection.close()
    until("Shutdown left FFmpeg running", lambda: not Path(f"/proc/{pid}").exists())
    assert not list(data.glob("remux-*"))
    return {**verified, "output_bytes": size, "ffmpeg_failure_and_retry": True,
            "cancelled_jobs": ["scoped DELETE", "superseded fragment", "packet scan disconnect", "server shutdown"]}


def next_pid(path, index):
    lines = path.read_text().splitlines()
    return int(lines[index]) if len(lines) > index else None


class Trace(Browser):
    def __init__(self, *args):
        super().__init__(*args)
        self.negotiation = []
        self.offers = []
        self.playlists = []
        self.media_requests = []
        self.reports = []

    def observe(self, message):
        super().observe(message)
        event = message.get("method")
        if event == "Network.requestWillBeSent":
            request = message["params"]["request"]
            if not request["url"].startswith(self.origin + "/"):
                return
            url = urlsplit(request["url"])
            path = url.path.lower()
            if path.endswith("/playbackinfo") and request.get("postData"):
                body = json.loads(request["postData"])
                profile = body["DeviceProfile"]
                self.negotiation.append({
                    "options": {key: body.get(key) for key in (
                        "IsPlayback", "StartTimeTicks", "AudioStreamIndex", "SubtitleStreamIndex",
                        "EnableDirectPlay", "EnableDirectStream", "AllowVideoStreamCopy", "AllowAudioStreamCopy")},
                    "direct_containers": [entry.get("Container") for entry in profile["DirectPlayProfiles"]
                                          if entry["Type"] == "Video"],
                    "hls_profiles": [entry for entry in profile["TranscodingProfiles"]
                                     if entry["Type"] == "Video" and entry["Protocol"] == "hls"],
                })
            elif path.startswith("/sessions/playing") and request.get("postData"):
                body = json.loads(request["postData"])
                self.reports.append({"path": url.path, **{
                    key: body.get(key) for key in ("PlayMethod", "PlaySessionId", "PositionTicks")}})
            elif path.startswith("/videos/"):
                headers = {key.lower(): value for key, value in request["headers"].items()}
                self.media_requests.append({"path": url.path, "method": request["method"], "range": headers.get("range"),
                                            "query_keys": sorted(parse_qs(url.query))})
        if event == "Network.responseReceived":
            response = message["params"]["response"]
            if not response["url"].startswith(self.origin + "/"):
                return
            path = urlsplit(response["url"]).path.lower()
            receipt = message["params"]["requestId"]
            if path.endswith("/playbackinfo") and response["status"] == 200:
                self.offers.append(receipt)
            if path.endswith(".m3u8") and response["status"] == 200:
                self.playlists.append((path.rsplit("/", 1)[1], receipt))

    def response_body(self, request):
        response = self.invoke("Network.getResponseBody", requestId=request)
        return base64.b64decode(response["body"]).decode() if response["base64Encoded"] else response["body"]

    def decoded(self):
        return self.js("document.querySelector('video')?.getVideoPlaybackQuality().totalVideoFrames")


def web_play(executable, profile, evidence, host, item, saved=0):
    evidence.mkdir()
    with chromium(executable, profile, evidence, host.origin, browser_type=Trace) as browser:
        web_login(browser, host)
        if saved:
            card = f"""[...document.querySelectorAll('.card[data-id="{item}"]')].find(card =>
                card.checkVisibility() && card.closest('.verticalSection')
                ?.querySelector('h2')?.textContent.trim() === 'Continue Watching')"""
            point = until("Relay did not appear in Continue Watching", lambda: browser.js(f"""
                (() => {{
                    const card = {card};
                    if (!card) return null;
                    card.scrollIntoView({{block:'center'}});
                    const rect = card.getBoundingClientRect();
                    return [rect.x + rect.width / 2, rect.y + rect.height / 3];
                }})()
            """))
            browser.snap(evidence / "web-continue-watching.png")
            browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=point[0], y=point[1])
            browser.select(f"({card})?.querySelector('button[data-action=resume]')")
        else:
            browser.open_movie(item, TITLE)
            browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
        started = until("Stock Web did not start remux playback", lambda: observed_time(browser, max(1, saved / 10_000_000 - 2)), 30)
        if saved:
            assert abs(started - saved / 10_000_000) < 4
        frames = browser.decoded()
        until("Remux video did not decode advancing frames", lambda: (browser.decoded() or 0) > frames + 4)
        browser.snap(evidence / ("web-resumed.png" if saved else "web-playing.png"))
        if not saved:
            browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=500, y=790)
            browser.click(".osdPositionSlider", fraction=.42)
            seek = until("Stock Web did not seek in remux", lambda: observed_time(browser, 130))
            assert 130 < seek < 170
            browser.snap(evidence / "web-seek.png")
        offers = []
        for received in browser.offers.copy():
            response = json.loads(browser.response_body(received))
            for source in response.get("MediaSources", []):
                offers.append({key: source.get(key) for key in (
                    "Container", "SupportsDirectPlay", "SupportsDirectStream", "SupportsTranscoding",
                    "TranscodingContainer", "TranscodingSubProtocol", "TranscodeReasons")} |
                    {"path": urlsplit(source.get("TranscodingUrl", "")).path})
        assert any(offer["TranscodingSubProtocol"] == "hls" and offer["TranscodingContainer"] == "mp4" and
                   not offer["SupportsDirectPlay"] and not offer["SupportsDirectStream"] for offer in offers)
        assert any("flv" not in ",".join(request["direct_containers"]).split(",") and
                   request["options"]["EnableDirectStream"] is None and request["options"]["EnableDirectPlay"] is None
                   for request in browser.negotiation)
        if saved:
            assert any(request["options"]["StartTimeTicks"] == saved for request in browser.negotiation)
        manifest_headers = {}
        for name, request in browser.playlists.copy():
            lines = browser.response_body(request).splitlines()
            manifest_headers[name] = [re.sub(r'\?[^"\s]+', "", line) for line in lines[:9]]
        assert "master.m3u8" in manifest_headers and "main.m3u8" in manifest_headers
        browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=550, y=790)
        browser.click_point(38, 24)
        until("Stock Web did not stop the remux", lambda: browser.js("true") and any(
            entry["path"] == "/Sessions/Playing/Stopped" and entry.get("status") == 204
            for entry in browser.network))
        stops = [report for report in browser.reports if report["path"] == "/Sessions/Playing/Stopped"]
        stop, = stops
        assert stop["PlayMethod"] == "Transcode" and stop["PlaySessionId"]
        ticks = resume_position(host, item)
        assert ticks == stop["PositionTicks"] and 1_300_000_000 < ticks < 1_800_000_000
        return {"started_seconds":started, "stopped_ticks":ticks, "reported":browser.reports,
                "request":browser.negotiation, "offers":offers, "playlists":manifest_headers,
                "media_requests":browser.media_requests}


def observed_time(browser, minimum):
    timestamp = browser.time()
    return timestamp if timestamp is not None and timestamp > minimum else None


def upstream_copy_logs(container):
    logs = fixture.execute("docker", "exec", container, "ls", "-1", "/config/log", capture_output=True).stdout.splitlines()
    copy = []
    for name in logs:
        if not name.startswith("FFmpeg.Remux"):
            continue
        content = fixture.execute("docker", "exec", container, "cat", f"/config/log/{name}",
                                  capture_output=True).stdout
        if f"/{TITLE}.flv" not in content:
            continue
        mapping = re.findall(r"^  Stream #.*\(copy\)$", content, re.MULTILINE)
        assert len(mapping) == 2
        copy.append({"log": name, "mapping": mapping})
    assert copy
    return copy


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", help="Chromium executable for the stock Web replays")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/jellyfin-server")
    args = parser.parse_args()
    WORK.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="remux-results-", dir=WORK))
    print(f"Evidence: {evidence}", flush=True)
    results = {}
    try:
        with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="remux-scratch-", dir=WORK) as temporary:
            scratch = Path(temporary)
            media = scratch / "media"
            source = make_assets(media)
            binary = args.server.resolve()
            results["http"] = cancellation_and_failure(binary, scratch, media, source, evidence)
            print("HTTP remux packets, timestamps, failure/retry, and job cleanup passed", flush=True)
            if not args.browser:
                return
            container = "jellyfin-rs-remux-qa-" + uuid.uuid4().hex[:8]
            with upstream(scratch, media, container=container) as (reference, web):
                for side in ("upstream", "rust"):
                    (evidence / side).mkdir()
                    (scratch / side).mkdir()
                web_stage = lambda side, phase, host, item, saved=0: web_play(
                    args.browser, scratch / side / phase, evidence / side / phase, host, item, saved)
                item = relay(reference)["Id"]
                first = web_stage("upstream", "seek", reference, item)
                results["upstream"] = {"seek": first}
                fixture.execute("docker", "restart", container, stdout=subprocess.DEVNULL)
                reference.wait_until_ready()
                assert resume_position(reference, item) == first["stopped_ticks"]
                results["upstream"]["resume"] = web_stage("upstream", "resume", reference, item, first["stopped_ticks"])
                results["upstream"]["ffmpeg_copy"] = upstream_copy_logs(container)
                print("Stock Web → pinned upstream remux, seek, stop, restart, and resume passed", flush=True)

                port = listen_port()
                data = scratch / "web-db"
                create_accounts(binary, data)
                start = lambda: rust_server(binary, port, data, media / "Movies", web, evidence / "rust")
                with start() as host:
                    host.sign_in()
                    item = relay(host)["Id"]
                    first = web_stage("rust", "seek", host, item)
                    results["rust"] = {"seek": first}
                    auth = host.auth
                    assert scratch_empty(data)
                assert not list(data.glob("remux-*"))
                with start() as host:
                    host.auth = auth
                    assert relay(host)["Id"] == item and resume_position(host, item) == first["stopped_ticks"]
                    results["rust"]["resume"] = web_stage("rust", "resume", host, item, first["stopped_ticks"])
                    assert scratch_empty(data)
                assert not list(data.glob("remux-*"))
                print("Stock Web → Rust remux, seek, stop, restart, resume, and cleanup passed", flush=True)
    finally:
        (evidence / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
