"""Run a separate writable Jellyfin fixture for media administration QA."""

import argparse
import base64
from contextlib import contextmanager
import fcntl
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import tarfile
from tempfile import mkdtemp
import time
from urllib.error import HTTPError
from urllib.parse import quote, urlencode

import fixture
from cleanup import cleanup_on_signal

ROOT = fixture.ROOT / "target/visual/writable"
CONTAINER = fixture.CONTAINER + "-writable"
PORT = 18103
VIEWER = "visual-qa-viewer"
VIEWER_PASSWORD = "visual-qa-viewer-fixture"
EPISODE = "Admin Test Episode"
SRT = b"1\n00:00:01,000 --> 00:00:08,000\nSynthetic subtitle fixture\n"
ASS = b"""[Script Info]
ScriptType: v4.00+
PlayResX: 320
PlayResY: 180
[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,DejaVu Sans,18,&H0000FFFF,&H000000FF,&H00000000,&H00000000,-1,0,0,0,100,100,0,0,1,1,0,8,10,10,10,1
[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.00,0:00:08.00,Default,,0,0,0,,{\\pos(160,38)}Synthetic styled sign
"""


@contextmanager
def locked():
    ROOT.mkdir(parents=True, exist_ok=True)
    if ROOT.resolve() != ROOT:
        raise RuntimeError("The writable fixture directory must stay under the repository QA output")
    with (ROOT / ".lock").open("a") as file:
        fcntl.flock(file, fcntl.LOCK_EX)
        yield


def inspect():
    info = fixture.container_info(CONTAINER)
    if info is None:
        return None
    mounts = [mount for mount in info["Mounts"] if mount["Destination"] == "/media"]
    if len(mounts) != 1:
        raise RuntimeError("Expected one generated media bind mount on the writable fixture")
    mount = mounts[0]
    media = Path(mount["Source"])
    if (mount["Type"] != "bind" or not mount["RW"] or media.name != "media"
            or media.parent.parent != ROOT or not media.parent.name.startswith("run-")):
        raise RuntimeError("Refusing to use a writable mount outside generated fixture data")
    return info, media


def prepare(media):
    stem = media / "Shows/Night Shift/Season 01/Night Shift S01E04"
    stem.parent.mkdir(parents=True)
    fixture.render("-f", "lavfi", "-i", "color=c=0x3b4458:s=320x180:r=24", "-t", "18",
                   "-c:v", "libx264", "-pix_fmt", "yuv420p", "-movflags", "+faststart",
                   str(stem.with_suffix(".mp4")))
    stem.with_suffix(".nfo").write_text(
        f"<episodedetails><title>{EPISODE}</title><season>1</season><episode>4</episode></episodedetails>\n"
    )
    stem.with_suffix(".en.srt").write_bytes(SRT)
    stem.with_suffix(".ja.ass").write_bytes(ASS)
    movie = media / "Movies/Vector (2025)"
    movie.mkdir(parents=True)
    (movie / "movie.nfo").write_text(
        "<movie><title>Vector</title><year>2025</year><lockdata>true</lockdata></movie>\n"
    )
    (movie / "Vector (2025).mp4").write_bytes(stem.with_suffix(".mp4").read_bytes())
    (movie / "Vector (2025).en.srt").write_bytes(SRT)
    (movie / "Vector (2025).ja.ass").write_bytes(ASS)


def prepare_providers(run, port):
    if not shutil.which("dotnet"):
        raise RuntimeError("Install the .NET 10 SDK to build the Jellyfin test providers")
    build = run / "provider-build"
    refs = build / "refs"
    refs.mkdir(parents=True)
    assemblies = ("MediaBrowser.Common.dll", "MediaBrowser.Controller.dll", "MediaBrowser.Model.dll",
                  "Jellyfin.Data.dll", "Microsoft.Extensions.DependencyInjection.Abstractions.dll")
    # Compile against the exact server image that will load the plugin.
    archive = build / "refs.tar"
    with archive.open("wb") as output:
        subprocess.run(["docker", "run", "--rm", "--entrypoint", "/bin/tar", fixture.IMAGE,
                        "-C", "/jellyfin", "-cf", "-", *assemblies], stdout=output, check=True)
    with tarfile.open(archive) as package:
        for name in assemblies:
            with package.extractfile(name) as source, (refs / name).open("wb") as target:
                shutil.copyfileobj(source, target)
    archive.unlink()
    project = Path(__file__).resolve().parent / "providers/VisualQaProviders.csproj"
    fixture.execute("dotnet", "build", str(project), "--configuration", "Release",
                    "--artifacts-path", str(build / "artifacts"), "--output", str(build / "output"),
                    f"-p:JellyfinAssemblies={refs}",
                    env={**os.environ, "DOTNET_CLI_HOME": str(build), "DOTNET_NOLOGO": "1",
                         "DOTNET_GENERATE_ASPNET_CERTIFICATE": "false", "DOTNET_CLI_TELEMETRY_OPTOUT": "1"})
    config = run / "config"
    plugin = config / "plugins/VisualQaProviders"
    plugin.mkdir(parents=True)
    shutil.copyfile(build / "output/VisualQaProviders.dll", plugin / "VisualQaProviders.dll")
    (config / "config").mkdir()
    # The same loopback image URL must work inside the container and in the QA clients.
    (config / "config/network.xml").write_text(
        f"<NetworkConfiguration><InternalHttpPort>{port}</InternalHttpPort>"
        f"<PublicHttpPort>{port}</PublicHttpPort><AutoDiscovery>false</AutoDiscovery></NetworkConfiguration>\n"
    )
    fixture.artwork(run, "visual-qa-artwork", "0x7146a8", (320, 180))
    return (
        "--env", f"VISUAL_QA_ARTWORK_PORT={port}",
        "--env", f"HEALTHCHECK_URL=http://localhost:{port}/health",
        "--mount", f"type=bind,src={config},dst=/config",
        "--mount", f"type=bind,src={run / 'visual-qa-artwork.png'},"
        "dst=/jellyfin/jellyfin-web/visual-qa-artwork.png,readonly",
    )


def new_fixture(port, *, providers=False):
    if inspect():
        raise RuntimeError("Writable fixture is already up. Use down to stop it before making a fresh copy.")
    run = Path(mkdtemp(prefix="run-", dir=ROOT))
    # The container may run under a different UID. Grant traversal on synthetic files only.
    run.chmod(0o755)
    media = run / "media"
    prepare(media)
    options = prepare_providers(run, port) if providers else ()
    fixture.start(port, container=CONTAINER, media=media, readonly=False,
                  server_port=port if providers else 8096, options=options)
    _, mounted = inspect()
    if mounted != media:
        raise RuntimeError("Unexpected writable fixture media directory")
    admin = fixture.Server(port)
    admin.sign_in()
    until(lambda: admin.call("/Items?Recursive=true&IncludeItemTypes=Movie&SearchTerm=Vector")["Items"],
          lambda rows: any(row["Name"] == "Vector" for row in rows), "the second sortable movie")
    viewer = admin.call("/Users/New", {"Name": VIEWER, "Password": VIEWER_PASSWORD})
    policy = viewer["Policy"]
    policy.update(IsAdministrator=False, EnableContentDeletion=False, EnableContentDeletionFromFolders=[],
                  EnableSubtitleManagement=False)
    admin.call(f"/Users/{viewer['Id']}/Policy", policy)
    return admin, media


def stop():
    if inspect():
        fixture.execute("docker", "stop", CONTAINER, stdout=subprocess.DEVNULL)


def until(read, predicate, label, seconds=25):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = read()
        if predicate(result):
            return result
        time.sleep(.35)
    raise RuntimeError(f"Timed out waiting for {label}")


def denied(call):
    try:
        call()
    except HTTPError as error:
        if error.code in (401, 403):
            return
        raise
    raise RuntimeError("Standard user was permitted to administer fixture media")


def test_episode(admin, media):
    items = until(lambda: admin.call(
        "/Items?Recursive=true&IncludeItemTypes=Episode&Fields=Path,CanDelete&SearchTerm=Admin%20Test%20Episode"
    )["Items"], lambda rows: len(rows) == 1 and rows[0]["Name"] == EPISODE, "the admin test episode")
    item, = items
    relative = PurePosixPath(item["Path"]).relative_to("/media")
    video = (media / relative).resolve(strict=True)
    if not video.is_relative_to(media) or relative.name != "Night Shift S01E04.mp4":
        raise RuntimeError("Test episode must be the generated fourth episode")
    return item, video


def exercise_providers(admin, viewer, item_id, streams):
    route = f"/Items/{item_id}"
    artwork_provider = "Visual QA Artwork"
    providers = admin.call(route + "/RemoteImages/Providers")
    if not any(provider["Name"] == artwork_provider for provider in providers):
        raise RuntimeError("Jellyfin did not advertise the fixture artwork provider")
    query = urlencode({"type": "Primary", "providerName": artwork_provider})
    images = admin.call(route + "/RemoteImages?" + query)["Images"]
    if len(images) != 1 or images[0]["ProviderName"] != artwork_provider:
        raise RuntimeError("Jellyfin did not return the fixture artwork match")
    image_url = images[0]["Url"]
    if image_url != admin.origin + "/web/visual-qa-artwork.png":
        raise RuntimeError("Fixture artwork URL must be reachable at the QA server origin")
    preview = admin.call("/web/visual-qa-artwork.png")
    if not preview.startswith(b"\x89PNG"):
        raise RuntimeError("Jellyfin did not serve the fixture artwork preview")
    download = route + "/RemoteImages/Download?" + urlencode({"type": "Primary", "imageUrl": image_url})
    denied(lambda: viewer.call(download, {}))
    admin.call(download, {})
    if admin.call(route + "/Images/Primary") != preview:
        raise RuntimeError("Jellyfin did not save the artwork returned by the test provider")

    search = route + "/RemoteSearch/Subtitles"
    denied(lambda: viewer.call(search + "/spa"))
    results = admin.call(search + "/spa?isPerfectMatch=true")
    if len(results) != 1 or results[0]["ProviderName"] != "Visual QA Subtitles":
        raise RuntimeError("Jellyfin did not return the fixture subtitle match")
    if admin.call(search + "/jpn"):
        raise RuntimeError("The fixture subtitle matched an unsupported language")
    subtitle_id = quote(results[0]["Id"], safe="")
    subtitle = admin.call(f"/Providers/Subtitles/Subtitles/{subtitle_id}")
    cue = b"Spanish subtitle from the Visual QA provider."
    if cue not in subtitle:
        raise RuntimeError("Jellyfin did not return the test provider's subtitle file")
    denied(lambda: viewer.call(f"{search}/{subtitle_id}", {}))
    admin.call(f"{search}/{subtitle_id}", {})

    def spanish_track():
        return next((row for row in streams() if row["Type"] == "Subtitle"
                     and row.get("Language") == "spa" and row["IsExternal"]), None)

    index = until(spanish_track, bool, "the downloaded Spanish subtitle")["Index"]
    if cue not in admin.call(f"/Videos/{item_id}/{item_id}/Subtitles/{index}/Stream.srt"):
        raise RuntimeError("Jellyfin did not save the subtitle returned by the test provider")
    return {"remote_artwork": "passed", "remote_subtitles": "passed"}


def exercise(admin, media, port, *, providers=False):
    item, video = test_episode(admin, media)
    route = f"/Items/{item['Id']}"
    viewer = fixture.Server(port)
    viewer.sign_in(VIEWER, VIEWER_PASSWORD)
    if viewer.call(route + "?Fields=CanDelete").get("CanDelete") or not item.get("CanDelete"):
        raise RuntimeError("Unexpected episode deletion permissions")
    denied(lambda: viewer.call(route, method="DELETE"))
    if not video.is_file():
        raise RuntimeError("Standard user removed the fixture video")
    original = admin.call(route)
    overview = "Metadata round trip from the writable fixture."
    admin.call(route, {**original, "Overview": overview})
    if admin.call(route).get("Overview") != overview:
        raise RuntimeError("Metadata did not persist")
    image = media / "replacement.png"
    fixture.artwork(media, "replacement", "0x884b25", (320, 180))
    picture = route + "/Images/Primary"
    admin.call(picture, base64.b64encode(image.read_bytes()), content_type="image/png")
    if not admin.call(picture).startswith(b"\x89PNG"):
        raise RuntimeError("Uploaded image was not served by Jellyfin")
    admin.call(picture, method="DELETE")
    uploads = f"/Videos/{item['Id']}/Subtitles"

    def streams():
        return admin.call(route + "?Fields=MediaStreams").get("MediaStreams") or []

    codecs = {row.get("Codec") for row in streams() if row["Type"] == "Subtitle"}
    if "ass" not in codecs or not {"srt", "subrip"} & codecs:
        raise RuntimeError(f"Expected generated SRT and ASS tracks, got {sorted(codecs)}")
    admin.call(uploads, {"Data": base64.b64encode(SRT).decode(), "Format": "srt",
                         "Language": "fre", "IsForced": True, "IsHearingImpaired": False})

    def french_subtitle(row):
        return row["Type"] == "Subtitle" and row.get("Language") in ("fre", "fra")
    tracks = until(streams, lambda rows: any(map(french_subtitle, rows)), "the uploaded external subtitle")
    uploaded = next(filter(french_subtitle, tracks))
    admin.call(f"{uploads}/{uploaded['Index']}", method="DELETE")
    until(streams, lambda rows: not any(map(french_subtitle, rows)), "the removed external subtitle")
    provider_results = exercise_providers(admin, viewer, item["Id"], streams) if providers else {}
    admin.call(route, method="DELETE")
    until(video.exists, lambda exists: not exists, "Jellyfin to remove the generated file")
    def removed():
        try:
            admin.call(route)
        except HTTPError as error:
            if error.code == 404:
                return True
            raise
        return False
    until(removed, bool, "the removed item to return 404")
    if not video.with_name("Night Shift S01E01.mp4").is_file():
        raise RuntimeError("Deletion affected a neighboring fixture episode")
    receipt = {"server": "12.4.0", "role_denial": "passed", "metadata": "passed",
               "image_upload_delete": "passed", "subtitle_upload_delete": "passed",
               "episode_delete": "passed", "fixture_subtitle_codecs": sorted(codecs), **provider_results}
    output = media.parent / "results.json"
    output.write_text(json.dumps(receipt, indent=2) + "\n")
    print(f"Writable fixture checks passed. Evidence: {output}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("up", "down", "check"))
    parser.add_argument("--port", type=int, default=PORT)
    parser.add_argument("--providers", action="store_true", help="install the synthetic artwork and subtitle providers")
    args = parser.parse_args()
    if not 1 <= args.port <= 65535:
        parser.error("--port must be between 1 and 65535")
    os.umask(0o022)
    try:
        with locked():
            if args.action == "down":
                stop()
            elif args.action == "up":
                _, media = new_fixture(args.port, providers=args.providers)
                print(f"Generated media: {media}\nStandard user: {VIEWER} / {VIEWER_PASSWORD}")
            else:
                if inspect():
                    raise RuntimeError("Stop the writable fixture before starting a fresh destructive check")
                try:
                    admin, media = new_fixture(args.port, providers=args.providers)
                    exercise(admin, media, args.port, providers=args.providers)
                finally:
                    # The lock prevents another harness invocation from taking ownership.
                    stop()
    except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Writable Jellyfin fixture: {error}\n")


if __name__ == "__main__":
    with cleanup_on_signal():
        main()
