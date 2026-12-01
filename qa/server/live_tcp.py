# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Play an operator-configured loopback MPEG-TS feed with two viewers through a TCP producer restart."""

import argparse
from array import array
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import parse_qs, urlencode, urlsplit, urlunsplit

from audio_conversion import AudioTrace, amplitude, ffmpeg, probe, read_offers
from deinterlace import make_recording
from growing_ts import browser_playlist, live_offer, packet_index, playlist_info, presented, stage_web, verify_join
from index_cache import ScanProbe
from library_scan import stop
from remux import delete, read, scratch_empty
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, WORK, chromium, cleanup_on_signal, create_accounts, expect_status, fixture,
    listen_port, process, rust_server, until, web_login,
)

TITLE = "Live MPEG-TS"


@contextmanager
def publish(source, address, work):
    command = [
        "ffmpeg", "-nostdin", "-v", "error", "-readrate", "1", "-readrate_initial_burst", "24",
        "-i", source, "-map", "0:v:0", "-map", "0:a:0", "-c", "copy",
        "-muxdelay", "0", "-mpegts_copyts", "1", "-output_ts_offset", "37.25",
        "-f", "mpegts", "-listen", "1", f"tcp://{address}",
    ]
    port = address.rsplit(":", 1)[1]
    with process(command, work / "publisher.log") as child:
        def ready():
            assert child.poll() is None, (child.returncode, "publisher exited early")
            rows = subprocess.check_output(["ss", "-Htan", f"sport = :{port}"], text=True).splitlines()
            return any(row.split()[0] in ("LISTEN", "ESTAB") for row in rows)
        until("TCP MPEG-TS publisher did not listen", ready)
        yield child


def show_tone(work, window, ordinal, frequency):
    path = work / "tone.mp4"
    path.write_bytes(read(window["init"]) + read(window["parts"][ordinal]))
    samples = array("f")
    samples.frombytes(ffmpeg(path, "-map", "0:a", "-ac", "1", "-ar", "48000", "-f", "f32le"))
    tones = {tone: amplitude(samples, tone) for tone in (440, 880)}
    assert tones[frequency] > .01 and tones[frequency] > 10 * tones[1320 - frequency], tones
    return tones


def watch_reload(browser, variant, after):
    browser.js("true")
    return len([url for url in browser.variants.values() if url == variant]) > after


def upstream_connections(address):
    port = address.rsplit(":", 1)[1]
    rows = subprocess.check_output(
        ["ss", "-Htn", "state", "established", f"sport = :{port}"], text=True,
    )
    return len(rows.splitlines())


def play(browser, minimum):
    browser.variants.clear()
    browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
    variant, opening = browser_playlist(browser, minimum)
    return variant, opening, presented(browser, 5)


def stop_web(browser):
    browser.invoke("Input.dispatchMouseEvent", type="mouseMoved", x=640, y=450)
    report = stop(browser)
    assert report["method"] == "Transcode"


def advances(browser, target):
    current = until("Stock Web did not advance",
                    lambda: clock if (clock := browser.time() or 0) >= target else None, 35)
    # A live player can move closer to the live edge after refilling its buffer.
    return presented(browser, current)


def session(variant):
    return parse_qs(urlsplit(variant).query)["PlaySessionId"][0]


def browser_case(args, work, evidence, server, item, address, before, after, data, counter):
    entries = [("first", fixture.USER, fixture.PASSWORD), ("late", OBSERVER, OBSERVER_PASSWORD)]
    with ExitStack() as stack:
        browsers = []
        for name, username, password in entries:
            output = evidence / name
            output.mkdir(exist_ok=True)
            browser = stack.enter_context(chromium(
                args.chromium, work, output, server.origin, browser_type=AudioTrace,
            ))
            web_login(browser, server, username, password)
            browser.open_movie(item, TITLE)
            browsers.append(browser)
        first, late = browsers
        with publish(before, address, work) as producer:
            initial = [play(first, 18), play(late, 6)]
            variants = [row[0] for row in initial]
            assert session(variants[0]) != session(variants[1])
            assert producer.poll() is None and upstream_connections(address) == 1
            first_tone = show_tone(work, initial[0][1], 1, 880)
            init_hashes = [sha256(read(window["init"])).hexdigest() for _, window, _ in initial]
            # Using viewer B's token with viewer A's session still fails.
            address_a = urlsplit(variants[0])
            stolen = parse_qs(address_a.query)
            stolen["ApiKey"] = parse_qs(urlsplit(variants[1]).query)["ApiKey"]
            expect_status(404, read, urlunsplit(address_a._replace(query=urlencode(stolen, doseq=True))))
            producer.kill()
            producer.wait()
        retained = []
        for browser, (variant, opening, _) in zip(browsers, initial):
            reloads = list(browser.variants.values()).count(variant)
            until("Stock Web did not reload the playlist with the feed offline",
                  lambda: watch_reload(browser, variant, reloads))
            window = playlist_info(variant)
            assert window["parts"][:len(opening["parts"])] == opening["parts"]
            assert not window["end"]
            retained.append(window)
        assert upstream_connections(address) == 0 and not scratch_empty(data)
        with publish(after, address, work) as producer:
            resumed = [browser_playlist(browser, sum(window["lengths"]) + 12)[1]
                       for browser, window in zip(browsers, retained)]
            assert upstream_connections(address) == 1
            results = []
            for name, browser, initial_view, old, new, init_hash in zip(
                ("first", "late"), browsers, initial, retained, resumed, init_hashes,
            ):
                variant, opening, picture = initial_view
                assert new["parts"][:len(old["parts"])] == old["parts"]
                assert sha256(read(new["init"])).hexdigest() == init_hash
                assert {session(url) for url in browser.variants.values()} == {session(variant)}
                next_picture = advances(browser, sum(old["lengths"]) + 6.5)
                browser.snap(evidence / name / "live-reconnected.png")
                received = show_tone(work, new, len(new["parts"]) - 1, 440)
                join = verify_join(work, new, len(old["parts"]) - 1)
                startup = verify_join(work, new, 0)
                offer = read_offers(browser)[0]
                assert offer["hls"] == "hls" and offer["target_container"] == "mp4", offer
                results.append({"first": picture, "resumed": next_picture,
                                "initial_seconds": sum(opening["lengths"]),
                                "retained_seconds": sum(old["lengths"]),
                                "reconnected_seconds": sum(new["lengths"]),
                                "after_tones": received, "startup_join": startup,
                                "clock_join": join, "offer": offer})

            stop_web(late)
            expect_status(404, read, variants[1])
            advances(first, first.time() + 1)
            assert producer.poll() is None and upstream_connections(address) == 1

            rejoined, _, joined = play(late, 6)
            assert session(rejoined) != session(variants[1])
            stop_web(first)
            expect_status(404, read, variants[0])
            advances(late, late.time() + 1)
            assert producer.poll() is None and upstream_connections(address) == 1

            stop_web(late)
            until("Live worker files survived the last viewer's Stop", lambda: scratch_empty(data))
            producer.wait(timeout=6)
            assert upstream_connections(address) == 0
        assert not counter.scans() and not packet_index(data)
        watch = server.call(f"/Items/{item}")["UserData"]
        assert not watch["Played"] and not watch["PlaybackPositionTicks"], watch
        return {"first_viewer": results[0], "late_viewer": results[1], "before_tones": first_tone,
                "stops_both_orders": True, "rejoined": joined, "last_stop_closed_upstream": True}


def cancel_offline(server, item, data):
    play, manifest = live_offer(server, item)
    with ThreadPoolExecutor(max_workers=1) as pool:
        pending = pool.submit(expect_status, 404, read, manifest)
        until("Offline live worker did not start", lambda: not scratch_empty(data))
        delete(server, play)
        pending.result(timeout=6)
    until("Retrying live worker files survived cancellation", lambda: scratch_empty(data))


def cases(args, work, evidence):
    media = work / "media"
    (media / "Movies").mkdir(parents=True)
    before = make_recording(work, media)
    after = work / "restarted.ts"
    fixture.render("-i", str(before), "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
                   "-map", "0:v:0", "-map", "1:a", "-c:v", "copy", "-c:a", "aac", "-ac", "2",
                   "-t", "100", "-muxdelay", "0", "-f", "mpegts", str(after))
    assert abs(float(probe(before, "-show_entries", "format=start_time")["format"]["start_time"]) - 37.25) < .05
    movies = work / "movies"
    movies.mkdir()
    web = stage_web(work)
    data = work / "db"
    counter = ScanProbe(work)
    create_accounts(args.binary, data)
    port, address = listen_port(), f"127.0.0.1:{listen_port()}"
    invalid = subprocess.run([args.binary, "serve", "--data", data, "--movies", movies,
                              "--live-ts", "0.0.0.0:1234"], capture_output=True, text=True, timeout=4)
    assert invalid.returncode and "requires a loopback IP" in invalid.stderr
    with ExitStack() as stack:
        discovery = stack.enter_context(publish(before, address, work))
        server = stack.enter_context(rust_server(args.binary, port, data, movies, web, evidence, env=counter.env,
                                                serve_args=("--live-ts", address)))
        discovery.wait(timeout=6)
        server.sign_in()
        query = urlencode({"recursive": "true", "includeItemTypes": "Movie", "searchTerm": TITLE})
        only, = server.call(f"/Items?{query}")["Items"]
        assert only["Name"] == TITLE
        item = only["Id"]
        details = server.call(f"/Items/{item}")
        media_source, = server.call(f"/Items/{item}/PlaybackInfo")["MediaSources"]
        assert details.get("RunTimeTicks") is None and media_source["IsInfiniteStream"]
        assert address not in json.dumps(details) and address not in json.dumps(media_source)
        expect_status(404, read, server.origin + f"/Videos/{item}/stream.ts?Static=true", Authorization=server.auth)
        result = browser_case(args, work, evidence, server, item, address, before, after, data, counter)
        cancel_offline(server, item, data)
        assert not counter.scans() and not packet_index(data)
        result["offline_cancellation"] = True
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(mode=0o700, parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    with cleanup_on_signal(), tempfile.TemporaryDirectory(prefix="tcp-replay-", dir=WORK) as scratch:
        result = cases(args, Path(scratch), evidence)
    (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
