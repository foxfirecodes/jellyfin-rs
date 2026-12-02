"""Isolate latency, media stalls and control reconnects to one QA viewer."""

import asyncio
from concurrent.futures import Future
import threading
import time
from urllib.parse import urlsplit


class Network:
    def __init__(self, stack, upstream_port, rtt_ms, *, media_bytes_per_second=None):
        milliseconds = (rtt_ms,) if isinstance(rtt_ms, int) else rtt_ms
        self.delays = tuple(ms / 2000 for ms in milliseconds)
        self.media_bytes_per_second = media_bytes_per_second
        self.upstream_port = upstream_port
        self.connections = {}
        self.relays = set()
        self.events = []
        self.available = True
        self.socket_available = True
        self.loop = asyncio.new_event_loop()
        port = Future()

        async def listen():
            self.media = asyncio.Event()
            self.media.set()
            server = await asyncio.start_server(self.relay, "127.0.0.1", 0)
            port.set_result(server.sockets[0].getsockname()[1])
            return server

        def start():
            try:
                self.server = self.loop.run_until_complete(listen())
                self.loop.run_forever()
            except Exception as error:
                if not port.done():
                    port.set_exception(error)
                else:
                    raise
            finally:
                self.loop.close()

        self.thread = threading.Thread(target=start, daemon=True)
        self.thread.start()
        self.origin = f"http://127.0.0.1:{port.result(timeout=5)}"
        stack.callback(self.close)

    async def relay(self, reader, writer):
        task = asyncio.current_task()
        self.relays.add(task)
        upstream = None

        async def pump(source, destination, *, first=b"", media=False):
            # Queue receive timestamps independently so each chunk does not pay another RTT.
            chunks = asyncio.Queue(maxsize=32)

            async def receive():
                index = 0
                data = first or await source.read(65536)
                while data:
                    delay = self.delays[index % len(self.delays)]
                    await chunks.put((self.loop.time() + delay, data))
                    index += 1
                    data = await source.read(65536)
                await chunks.put((0, b""))

            next_send = 0
            async with asyncio.TaskGroup() as stream:
                stream.create_task(receive())
                while True:
                    delivery, data = await chunks.get()
                    if not data:
                        break
                    await asyncio.sleep(max(0, delivery - self.loop.time(), next_send - self.loop.time()))
                    if media:
                        await self.media.wait()
                        if self.media_bytes_per_second:
                            next_send = self.loop.time() + len(data) / self.media_bytes_per_second
                    destination.write(data)
                    await destination.drain()

        try:
            if not self.available:
                return
            first = await reader.readline()
            words = first.split()
            path = urlsplit(words[1].decode("ascii", "replace")).path.lower() if len(words) == 3 else ""
            kind = ("socket" if path == "/socket" else "media" if path.startswith("/videos/") else "http")
            self.connections[writer] = kind
            if kind == "socket" and not self.socket_available:
                return
            if kind != "http":
                self.events.append({"time": time.monotonic(), "event": f"{kind} connection", "path": path})
            upstream_reader, upstream = await asyncio.open_connection("127.0.0.1", self.upstream_port)
            tasks = [asyncio.create_task(pump(reader, upstream, first=first)),
                     asyncio.create_task(pump(upstream_reader, writer, media=kind == "media"))]
            try:
                await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
            finally:
                for child in tasks:
                    child.cancel()
                await asyncio.gather(*tasks, return_exceptions=True)
        except (OSError, ValueError):
            pass
        finally:
            self.relays.discard(task)
            self.connections.pop(writer, None)
            writer.close()
            if upstream is not None:
                upstream.close()

    def _run(self, operation):
        return asyncio.run_coroutine_threadsafe(operation, self.loop).result(timeout=5)

    def set_available(self, available):
        async def change():
            self.available = available
            if not available:
                for writer in self.connections:
                    writer.transport.abort()
        self._run(change())

    def set_socket(self, available):
        async def change():
            self.socket_available = available
            self.events.append({"time": time.monotonic(), "event": "socket opened" if available else "socket cut"})
            if not available:
                for writer, kind in self.connections.items():
                    if kind == "socket":
                        writer.transport.abort()
        self._run(change())

    def stall_media(self, stalled):
        async def change():
            self.events.append({"time": time.monotonic(), "event": "media stalled" if stalled else "media released"})
            if stalled:
                self.media.clear()
            else:
                self.media.set()
        self._run(change())

    def close(self):
        async def stop():
            self.available = False
            self.server.close()
            await self.server.wait_closed()
            relays = list(self.relays)
            for task in relays:
                task.cancel()
            await asyncio.gather(*relays, return_exceptions=True)
        self._run(stop())
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(timeout=5)
