import base64
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
import unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen
from uuid import uuid4

from server import ControlServer


PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j0lEAAAAASUVORK5CYII="
)


class ControlServerTest(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        server = ControlServer(("127.0.0.1", 0), Path(temp.name), ["http://example.test"])
        self.url = f"http://127.0.0.1:{server.server_port}"
        server.origins = {self.url}
        server.hosts = {self.url.split("://", 1)[1]}
        self.server = server
        thread = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.01})
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(thread.join)
        self.addCleanup(server.shutdown)

    def open(self, path, body=None, **headers):
        return urlopen(Request(self.url + path, data=body, headers=headers), timeout=5)

    def json(self, path, data=None):
        with self.open(path, None if data is None else json.dumps(data).encode(),
                       **{"Content-Type": "application/json"}) as response:
            return json.load(response)

    def test_phone_report_and_retry_keep_one_private_ticket_and_attachment(self):
        report = {
            "submission": str(uuid4()), "kind": "parity", "title": "<Playback>",
            "description": "Expected Pause to work", "client_build": "0.2.0 (12)",
            "screenshot": base64.b64encode(PNG).decode(),
        }
        receipt = self.json("/api/reports", report)
        self.assertEqual(receipt, self.json("/api/reports", report))
        self.assertEqual(len(self.json("/api/tickets")["tickets"]), 1)
        with self.open(receipt["path"]) as page:
            self.assertIn(b"&lt;Playback&gt;", page.read())
        ticket = self.json(f"/api/tickets/{receipt['id']}", {
            "status": "triaged", "note": "Use fixture Signal", "shipped_in": "0.2.1",
        })
        self.assertEqual(ticket["notes"][0]["body"], "Use fixture Signal")
        self.assertEqual(ticket["shipped_in"], "0.2.1")
        with self.open(ticket["screenshot_path"]) as attachment:
            self.assertEqual(attachment.read(), PNG)
            self.assertEqual(attachment.headers["Cache-Control"], "no-store")

    def test_browser_upload_and_edit(self):
        fields = {"submission": str(uuid4()), "kind": "bug", "title": "Playback freezes"}
        body = bytearray()
        for name, value in fields.items():
            body.extend(f'--image\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n'.encode())
        body.extend(b'--image\r\nContent-Disposition: form-data; name="screenshot"; filename="frame.png"\r\n'
                    b'Content-Type: image/png\r\n\r\n' + PNG + b"\r\n--image--\r\n")
        with self.open("/new", bytes(body), **{
                "Content-Type": "multipart/form-data; boundary=image", "Origin": self.url}) as page:
            self.assertIn(b"Attached screenshot", page.read())
        with self.open("/tickets/1", b"status=closed&shipped_in=0.2.1&note=Fixed", **{
                "Content-Type": "application/x-www-form-urlencoded", "Origin": self.url}) as page:
            self.assertIn(b"Saved.", page.read())
        self.assertEqual(self.json("/api/tickets/1")["status"], "closed")

    def test_other_origins_and_unknown_hosts_cannot_submit_or_read(self):
        with self.assertRaises(HTTPError) as error:
            self.open("/api/reports", b"{}", Origin="http://outside.test",
                      **{"Content-Type": "application/json"})
        self.assertEqual(error.exception.code, 403)
        error.exception.close()
        with self.assertRaises(HTTPError) as error:
            self.open("/api/tickets", Host="outside.test")
        self.assertEqual(error.exception.code, 421)
        error.exception.close()

    def test_invalid_attachment_leaves_no_ticket(self):
        with self.assertRaises(HTTPError) as error:
            self.json("/api/reports", {"submission": str(uuid4()), "kind": "bug", "title": "Failure",
                                       "screenshot": base64.b64encode(b"<svg></svg>").decode()})
        self.assertEqual(error.exception.code, 400)
        error.exception.close()
        self.assertFalse(self.json("/api/tickets")["tickets"])

    def test_empty_release_feed_and_streamed_apk(self):
        with self.open("/api/releases/android") as response:
            self.assertEqual(response.status, 204)
        self.server.releases.mkdir()
        (self.server.releases / "4.apk").write_bytes(b"APK bytes")
        with self.open("/downloads/android/4.apk") as response:
            self.assertEqual(response.read(), b"APK bytes")


if __name__ == "__main__":
    unittest.main()
