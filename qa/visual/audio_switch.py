# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Replay a desktop audio device gap using a private PipeWire graph."""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory, mkdtemp

import fixture
from cleanup import cleanup_on_signal
from flow import checkpoint, select
from flow_desktop import Candidate, wait_for


TITLE = "QA Audio Switch"


def daemon(stack, log, *command):
    with log.open("wb") as output:
        process = subprocess.Popen(command, stdout=output, stderr=subprocess.STDOUT)

    def stop():
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()

    stack.callback(stop)


def graph():
    result = subprocess.run(["pw-dump"], capture_output=True, timeout=4)
    return json.loads(result.stdout) if result.returncode == 0 else []


def nodes(objects):
    return {row["id"]: row["info"]["props"] for row in objects if row["type"] == "PipeWire:Interface:Node"}


def create_sink(name):
    fixture.execute("pw-cli", "create-node", "adapter",
                    f"{{ factory.name=support.null-audio-sink node.name={name} "
                    "media.class=Audio/Sink audio.position=[FL FR] object.linger=true }")
    return wait_for(lambda: next((id_ for id_, props in nodes(graph()).items()
                                 if props.get("node.name") == name), None),
                    bool, f"the {name} output", settle=False)


def routed_to(objects, sink):
    by_id = nodes(objects)
    for row in objects:
        if row["type"] == "PipeWire:Interface:Link":
            link = row["info"]
            source = by_id.get(link["output-node-id"], {})
            output = by_id.get(link["input-node-id"], {})
            if (link["state"] == "active" and source.get("media.class") == "Stream/Output/Audio"
                    and output.get("node.name") == sink):
                return True
    return False


def audio_session(stack, run, *, scratch_parent=None):
    scratch = Path(stack.enter_context(TemporaryDirectory(
        prefix="ja.", dir=scratch_parent or os.environ.get("XDG_RUNTIME_DIR"))))
    pulse = scratch / "pulse.conf"
    pulse.write_text("autospawn = no\n")
    alsa = scratch / "alsa.conf"
    alsa.write_text("pcm.!default { type hw card 999 }\n")
    os.environ.update(
        PIPEWIRE_RUNTIME_DIR=str(scratch), PIPEWIRE_REMOTE="pipewire-0",
        PULSE_SERVER=f"unix:{scratch}/unused-pulse", PULSE_CLIENTCONFIG=str(pulse),
        ALSA_CONFIG_PATH=str(alsa), SDL_AUDIODRIVER="pipewire", JACK_NO_START_SERVER="1",
        XDG_CONFIG_HOME=str(scratch / "config"), XDG_STATE_HOME=str(scratch / "state"), TMPDIR=str(scratch),
    )
    daemon(stack, run / "pipewire.log", "pipewire")
    wait_for(graph, bool, "the private PipeWire server", settle=False)
    daemon(stack, run / "wireplumber.log", "wireplumber", "--profile=policy")


def open_details(client):
    home = checkpoint(client, {"id": "home", "screen": "home"})
    client.act("click", select(home, {"name": "Search", "group": "header"}))
    client.window.xdo("type", "--clearmodifiers", "--delay", "28", "--", TITLE)
    client.window.xdo("key", "Return")
    results = checkpoint(client, {"id": "search", "screen": "browse", "title": "Search results",
                                  "present": [{"name": TITLE, "role": "card"}]})
    client.act("click", select(results, {"name": TITLE, "role": "card"}))
    return checkpoint(client, {"id": "details", "screen": "details", "title": TITLE,
                               "present": [{"name": "Play", "role": "button"}]})


def replay(client, first, run):
    details = open_details(client)
    fixture.execute("pw-cli", "destroy", str(first))
    wait_for(graph, lambda objects: not any(props.get("media.class") == "Audio/Sink"
                                            for props in nodes(objects).values()),
             "the output to disappear", settle=False)
    client.act("click", select(details, {"name": "Play", "role": "button"}))
    silent = checkpoint(client, {"id": "starts without output", "screen": "playback", "title": TITLE,
                                 "paused": False, "position_ms": (2_000, 20_000)})
    (run / "during-gap.png").write_bytes(client.screenshot())

    create_sink("qa-replacement")
    wait_for(graph, lambda objects: routed_to(objects, "qa-replacement"),
             "audio to reach the replacement output", timeout=12, settle=False)
    recovered = checkpoint(client, {
        "id": "playback after device recovery", "screen": "playback", "title": TITLE,
        "paused": False, "position_ms": (silent["playback"]["position_ms"] + 500, 30_000),
    })
    (run / "recovered.png").write_bytes(client.screenshot())
    (run / "results.json").write_text(json.dumps({
        "before_ms": silent["playback"]["position_ms"],
        "after_ms": recovered["playback"]["position_ms"], "output": "qa-replacement",
    }, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, default=fixture.ROOT / "target/release/jellyfin-rs")
    parser.add_argument("--port", type=int, default=18104)
    args = parser.parse_args()
    out = fixture.ROOT / "target/visual/audio-switch"
    out.mkdir(parents=True, exist_ok=True)
    run = Path(mkdtemp(prefix="run-", dir=out))
    run.chmod(0o755)
    print(f"Desktop audio evidence: {run}", flush=True)
    media = run / "media"
    movie = media / "Movies" / TITLE
    movie.mkdir(parents=True)
    (movie / "movie.nfo").write_text(f"<movie><title>{TITLE}</title><lockdata>true</lockdata></movie>\n")
    fixture.render("-f", "lavfi", "-i", "testsrc2=s=320x180:r=24",
                   "-f", "lavfi", "-i", "sine=frequency=430:sample_rate=48000", "-t", "35",
                   "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", str(movie / f"{TITLE}.mp4"))
    container = f"{fixture.CONTAINER}-audio-{run.name}"
    try:
        fixture.start(args.port, container=container, media=media)
        with ExitStack() as stack:
            audio_session(stack, run)
            first = create_sink("qa-first")
            client = Candidate(stack, args.bin.resolve(strict=True), run, (1240, 840),
                               f"http://127.0.0.1:{args.port}")
            replay(client, first, run)
    finally:
        if fixture.container_info(container):
            fixture.execute("docker", "stop", container, stdout=subprocess.DEVNULL)
    print("Desktop audio recovered and playback continued")


if __name__ == "__main__":
    with cleanup_on_signal():
        main()
