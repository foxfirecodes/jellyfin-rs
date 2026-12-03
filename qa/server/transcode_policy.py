# /// script
# requires-python = ">=3.11"
# dependencies = ["websocket-client==1.9.0"]
# ///
"""Exercise stock user transcode settings and scoped playback offers."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import tempfile
from urllib.parse import urljoin
from urllib.request import urlopen

from accounts import save_profile, select_profile
from growing_ts import stage_web
from library_access import set_check
from library_changed import sign_in_client
from remux import media_urls, negotiate, read
from smoke import (
    OBSERVER, OBSERVER_PASSWORD, ROOT, SIGNAL, WORK, chromium, cleanup_on_signal, create_accounts,
    expect_status, fixture, listen_port, rust_server, signal_item, until, upstream, web_login,
)

FLAGS = {
    "audio": ("EnableAudioPlaybackTranscoding", "Allow audio playback that requires transcoding"),
    "video": ("EnableVideoPlaybackTranscoding", "Allow video playback that requires transcoding"),
    "remux": ("EnablePlaybackRemuxing", "Allow video playback that requires conversion without re-encoding"),
}
FORCE_VIDEO = {"EnableDirectPlay": False, "EnableDirectStream": False, "AllowVideoStreamCopy": False}


def prepare(media):
    fixture.make_assets(media)
    source = next((media / "Movies").rglob("Signal*.mp4"))
    replacement = media / "policy-avc.mp4"
    fixture.render("-i", str(source), "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
                   "-t", "18", "-c:v", "libx264", "-threads", "2", "-g", "48", "-pix_fmt", "yuv420p",
                   "-c:a", "aac", "-movflags", "+faststart", str(replacement))
    replacement.replace(source)
    for name, extension, audio in (("Conversion Wrap", "flv", "copy"), ("Conversion Audio", "mkv", "dca")):
        folder = media / "Movies" / name
        folder.mkdir()
        fixture.render("-i", str(source), "-map", "0:v", "-map", "0:a", "-c:v", "copy", "-c:a", audio,
                       "-strict", "-2", str(folder / f"{name}.{extension}"))
        (folder / "movie.nfo").write_text(f"<movie><title>{name}</title><lockdata>true</lockdata></movie>")


def flags(viewer):
    result = viewer.call("/Users/Me")["Policy"]
    return {key: result[name] for key, (name, _) in FLAGS.items()}


def set_flags(admin, user, enabled):
    policy = admin.call(f"/Users/{user}")["Policy"]
    policy.update({name: key in enabled for key, (name, _) in FLAGS.items()})
    admin.call(f"/Users/{user}/Policy", policy)


def classify(info):
    source = next(iter(info.get("MediaSources") or []), {})
    if source.get("SupportsDirectPlay"):
        return "direct"
    if source.get("TranscodingUrl"):
        return "hls"
    return "refused"


def offers(server, items):
    return {"direct": negotiate(server, items[SIGNAL]),
            "wrap": negotiate(server, items["Conversion Wrap"]),
            "audio": negotiate(server, items["Conversion Audio"]),
            "video": negotiate(server, items[SIGNAL], **FORCE_VIDEO)}


def activate(origin, info):
    master = urljoin(origin, info["MediaSources"][0]["TranscodingUrl"])
    manifest = urljoin(master, read(master).decode().splitlines()[-1])
    init, segments = media_urls(manifest, read(manifest).decode())
    assert read(init) and read(segments[0])
    return master, manifest, init, segments[0]


def manage(executable, work, evidence, admin, viewer, user):
    with chromium(executable, work, evidence, admin.origin) as browser:
        web_login(browser, admin)
        until("Admin did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
        select_profile(browser, admin, user)
        for _, label in FLAGS.values():
            set_check(browser, label, False)
        browser.snap(evidence / "disabled-transcoding.png")
        save_profile(browser, admin, user)
        until("Playback permissions were not stored", lambda: not any(flags(viewer).values()))


def direct_web(executable, work, evidence, admin, item):
    with chromium(executable, work, evidence, admin.origin) as browser:
        web_login(browser, admin, OBSERVER, OBSERVER_PASSWORD)
        browser.open_movie(item, SIGNAL)
        browser.click(".btnPlayOrResume, .btnPlay")
        seconds = until("Viewer with conversion disabled did not Direct Play", lambda:
                        (seconds if (seconds := browser.time()) and seconds > .7 else None))
        assert not any(".m3u8" in row["path"] for row in browser.network)
        return seconds


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/jellyfin-server")
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--pinned", action="store_true")
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "viewer").mkdir()
    WORK.mkdir(parents=True, exist_ok=True)
    rows = {}
    with cleanup_on_signal(), tempfile.TemporaryDirectory(dir=WORK, prefix="conversion-policy-") as scratch:
        work = Path(scratch)
        media, data = work / "media", work / "db"
        prepare(media)

        def start_rust():
            return rust_server(args.binary, listen_port(), data, media / "Movies", web, evidence)

        with ExitStack() as stack:
            if args.pinned:
                admin, _ = stack.enter_context(upstream(work, media))
                admin.call("/Users/New", {"Name": OBSERVER, "Password": OBSERVER_PASSWORD})
            else:
                web = stage_web(work)
                create_accounts(args.binary, data, admin=True)
                admin = stack.enter_context(start_rust())
                admin.sign_in()
            viewer, user = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
            items = {item["Name"]: item["Id"] for item in admin.call("/Items?Recursive=true&IncludeItemTypes=Movie")["Items"]}
            for label, enabled in (("copy", {"remux"}), ("audio", {"audio"}), ("video", {"video"}),
                                   ("all", set(FLAGS))):
                set_flags(admin, user, enabled)
                result = offers(viewer, items)
                rows[label] = {kind: classify(offer) for kind, offer in result.items()}
            active = [] if args.pinned else [url for kind in ("wrap", "audio", "video")
                                             for url in activate(viewer.origin, result[kind])]
            manage(args.chromium, work, evidence, admin, viewer, user)
            rows["disabled"] = {kind: classify(offer) for kind, offer in offers(viewer, items).items()}
            rows["direct_web_seconds"] = direct_web(args.chromium, work, evidence / "viewer", admin, items[SIGNAL])
            if not args.pinned:
                for url in active:
                    expect_status(404, urlopen, url)
                expect_status(403, viewer.call, f"/Users/{user}/Policy", {FLAGS["video"][0]: True})
                assert all(classify(offer) == "hls" for kind, offer in offers(admin, items).items() if kind != "direct")
                stack.close()
                admin = stack.enter_context(start_rust())
                admin.sign_in()
                viewer, same_user = sign_in_client(admin, OBSERVER, OBSERVER_PASSWORD)
                assert same_user == user and not any(flags(viewer).values())
                assert signal_item(admin)["Id"] == items[SIGNAL]
                rows["stale_routes_denied"] = len(active)
        (evidence / "results.json").write_text(json.dumps(rows, indent=2) + "\n")
    if not args.pinned:
        for label, expected in {
            "copy": ("hls", "refused", "refused"), "audio": ("refused", "hls", "refused"),
            "video": ("hls", "refused", "hls"), "all": ("hls", "hls", "hls"),
            "disabled": ("refused", "refused", "refused"),
        }.items():
            assert rows[label]["direct"] == "direct"
            assert tuple(rows[label][kind] for kind in ("wrap", "audio", "video")) == expected, (label, rows[label])


if __name__ == "__main__":
    main()
