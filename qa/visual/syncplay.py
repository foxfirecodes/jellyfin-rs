# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Run Jellyfin Desktop and Jellyfin Rust in one group on the disposable fixture."""

import argparse
import asyncio
from concurrent.futures import Future
from contextlib import ExitStack
from datetime import datetime, timezone
import json
from pathlib import Path
import threading
from uuid import uuid4

from cleanup import cleanup_on_signal
from fixture import MEDIA, ROOT, Server, render
from flow_desktop import Candidate, Official, verify_fixture, wait_for
from visual import QAError

GUEST = "syncplay-guest"
PASSWORD = "syncplay-guest-fixture"


class Network:
    """Relay the Rust client's connections with delay in each direction."""

    def __init__(self, stack, upstream_port, rtt_ms):
        self.delay = rtt_ms / 2000
        self.upstream_port = upstream_port
        self.connections = set()
        self.available = True
        self.loop = asyncio.new_event_loop()
        port = Future()

        async def listen():
            server = await asyncio.start_server(self.relay, "127.0.0.1", 0)
            port.set_result(server.sockets[0].getsockname()[1])
            return server

        def start():
            server = self.loop.run_until_complete(listen())
            self.loop.run_forever()
            server.close()
            self.loop.run_until_complete(server.wait_closed())
            self.loop.run_until_complete(self.loop.shutdown_asyncgens())
            self.loop.close()

        self.thread = threading.Thread(target=start, daemon=True)
        self.thread.start()
        self.origin = f"http://127.0.0.1:{port.result(timeout=5)}"
        stack.callback(self.close)

    async def relay(self, reader, writer):
        if not self.available:
            writer.close()
            return
        self.connections.add(writer)
        upstream = None

        async def pump(source, destination):
            # Keep successive chunks in flight instead of charging a new RTT for each read.
            chunks = asyncio.Queue(maxsize=32)

            async def receive():
                while data := await source.read(65536):
                    await chunks.put((self.loop.time() + self.delay, data))
                await chunks.put((0, b""))

            async with asyncio.TaskGroup() as stream:
                stream.create_task(receive())
                while True:
                    delivery, data = await chunks.get()
                    if not data:
                        break
                    await asyncio.sleep(max(0, delivery - self.loop.time()))
                    destination.write(data)
                    await destination.drain()

        try:
            upstream_reader, upstream = await asyncio.open_connection("127.0.0.1", self.upstream_port)
            tasks = [asyncio.create_task(pump(reader, upstream)),
                     asyncio.create_task(pump(upstream_reader, writer))]
            await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
        finally:
            self.connections.discard(writer)
            writer.close()
            if upstream is not None:
                upstream.close()

    def set_available(self, available):
        async def change():
            self.available = available
            if not available:
                for writer in self.connections:
                    writer.transport.abort()
        asyncio.run_coroutine_threadsafe(change(), self.loop).result(timeout=5)

    def close(self):
        self.set_available(False)
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(timeout=5)


def prepare(stack, server):
    server.sign_in()
    if not any(user["Name"] == GUEST for user in server.call("/Users")):
        guest = server.call("/Users/New", {"Name": GUEST, "Password": PASSWORD})
        guest["Policy"]["SyncPlayAccess"] = "CreateAndJoinGroups"
        server.call(f"/Users/{guest['Id']}/Policy", guest["Policy"])

    directory = MEDIA / "Movies" / "SyncPlay Fixture (2024)"
    directory.mkdir(parents=True, exist_ok=True)
    clip = directory / "SyncPlay Fixture (2024).mp4"
    if not clip.is_file():
        metadata = clip.with_suffix(".nfo")
        def remove_clip():
            clip.unlink(missing_ok=True)
            metadata.unlink(missing_ok=True)
            server.call("/Library/Refresh", {})

        stack.callback(remove_clip)
        metadata.write_text(
            "<movie><title>SyncPlay Fixture</title><year>2024</year><lockdata>true</lockdata></movie>\n"
        )
        render("-f", "lavfi", "-i", "color=c=0x364f6b:s=320x180:r=24",
               "-f", "lavfi", "-i", "anullsrc=channel_layout=stereo:sample_rate=48000",
               "-t", "240", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
               "-c:a", "aac", "-movflags", "+faststart", str(clip))

    def find():
        items = server.call("/Items?recursive=true&includeItemTypes=Movie&searchTerm=SyncPlay")["Items"]
        return next((item["Id"] for item in items if item["Name"] == "SyncPlay Fixture"), None)

    if not find():
        server.call("/Library/Refresh", {})
    return wait_for(find, bool, "the SyncPlay fixture movie", timeout=40, settle=False)


def control(client, name, *, timeout=10):
    def visible():
        return next((item for item in client.snapshot()["controls"]
                     if item["name"] == name and item["enabled"] and item["point"]), None)
    return wait_for(visible, bool, name, timeout=timeout)


def click(client, name):
    client.act("click", control(client, name))


def run(args):
    origin = f"http://127.0.0.1:{args.port}"
    verify_fixture(origin)
    server = Server(args.port)
    run_dir = args.run.resolve()
    run_dir.mkdir(parents=True, exist_ok=False)
    group_name = "SyncPlay QA " + uuid4().hex[:6]
    results = []

    def members():
        groups = server.call("/SyncPlay/List")
        return next((group["Participants"] for group in groups if group["GroupName"] == group_name), None)

    with ExitStack() as stack:
        item_id = prepare(stack, server)
        network = Network(stack, args.port, args.rtt_ms)
        size = (1280, 900)
        reference = Official(stack, args.official.resolve(), run_dir, size, origin)
        candidate = Candidate(stack, args.native.resolve(), run_dir, size, network.origin,
                              username=GUEST, password=PASSWORD)

        def checkpoint(label, paused, lower, upper):
            def playback():
                return {name: client.snapshot().get("playback")
                        for name, client in (("official", reference), ("rust", candidate))}

            def shared(states):
                values = list(states.values())
                return all(value is not None and value["paused"] == paused
                           and lower <= value["position_ms"] <= upper for value in values) and \
                       abs(values[0]["position_ms"] - values[1]["position_ms"]) <= 1250

            states = wait_for(playback, shared, label, timeout=22, settle=False)
            results.append({"checkpoint": label, **states})
            print(label, states, flush=True)

        try:
            for client in (reference, candidate):
                wait_for(client.snapshot, lambda state: state["screen"] == "home" and state["ready"],
                         "signed-in Home", timeout=16)
            click(candidate, "SyncPlay")
            for attempt in range(3):
                candidate.act("click", control(candidate, "Group name"))
                candidate.window.xdo("key", "ctrl+a", "type", "--clearmodifiers", "--", group_name)
                try:
                    create = control(candidate, "Create group", timeout=3)
                except QAError:
                    if attempt == 2:
                        raise
                else:
                    candidate.act("click", create)
                    break
            wait_for(members, bool, "group creation", settle=False)
            click(reference, "SyncPlay")
            def join_button():
                return reference.cdp.eval(f"""(() => {{
                    const rows = document.querySelectorAll('#app-sync-play-menu li');
                    const row = Array.from(rows).find(row => row.innerText.includes({json.dumps(group_name)}));
                    const button = row?.querySelector('button');
                    if (!button) return null;
                    const rect = button.getBoundingClientRect();
                    return {{name: 'Join group', enabled: !button.disabled,
                             point: [rect.x + rect.width / 2, rect.y + rect.height / 2]}};
                }})()""")

            reference.act("click", wait_for(join_button, bool, "the new group in the official picker",
                                            settle=False))
            wait_for(members, lambda people: len(people) == 2, "two group members", settle=False)
            reference.cdp.eval(f"location.hash='/details?id={item_id}'")
            click(reference, "Play")
            checkpoint("Official started both players", False, 2_000, 30_000)
            candidate.window.xdo("key", "space")
            checkpoint("Rust paused both players", True, 2_000, 32_000)
            click(candidate, "SyncPlay")
            for label in ("Stop local playback", "Stop group playback", "Leave group"):
                control(candidate, label)
            (run_dir / "rust-in-player-syncplay.png").write_bytes(candidate.screenshot())
            click(candidate, "Close")
            reference.window.xdo("key", "space")
            checkpoint("Official resumed both players", False, 2_000, 42_000)
            click(candidate, "Seek")
            checkpoint("Rust moved both players to midpoint", False, 115_000, 145_000)
            network.set_available(False)
            wait_for(members, lambda people: GUEST not in people, "Rust connection dropped",
                     timeout=12, settle=False)
            network.set_available(True)
            wait_for(members, lambda people: GUEST in people, "Rust rejoined the original group",
                     timeout=18, settle=False)
            checkpoint("Rust recovered playback after reconnect", False, 115_000, 175_000)
            reference.window.xdo("key", "space")
            checkpoint("Official paused both players after reconnect", True, 115_000, 175_000)
        finally:
            (run_dir / "results.json").write_text(json.dumps(results, indent=2) + "\n")
            for name, client in (("official", reference), ("rust", candidate)):
                (run_dir / f"{name}.png").write_bytes(client.screenshot())
    print(run_dir / "results.json")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--official", required=True, type=Path)
    parser.add_argument("--native", type=Path, default=ROOT / "target/release/jellyfin-rs")
    parser.add_argument("--port", type=int, default=18097)
    parser.add_argument("--rtt-ms", type=int, default=250)
    parser.add_argument("--run", type=Path, default=ROOT / "target/visual/flows" /
                        datetime.now(timezone.utc).strftime("syncplay-%Y%m%dT%H%M%SZ"))
    options = parser.parse_args()
    if options.rtt_ms < 0:
        parser.error("--rtt-ms must be at least zero")
    with cleanup_on_signal():
        run(options)
