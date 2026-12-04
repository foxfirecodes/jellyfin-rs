import json
from pathlib import Path
from tempfile import TemporaryDirectory
import threading
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from urllib.parse import urlencode
from urllib.error import HTTPError
from urllib.request import Request, urlopen
from zipfile import ZipFile

import release
from server import ControlServer
from workflow import Runner, android_flows, git, integration_checks
from workflow_queue import WorkflowQueue


class WorkflowTest(unittest.TestCase):
    def setUp(self):
        scratch = Path(__file__).resolve().parent.parent / "target"
        scratch.mkdir(exist_ok=True)
        self.directory = self.enterContext(TemporaryDirectory(dir=scratch))
        self.root = Path(self.directory)
        self.queue = WorkflowQueue(self.root / "state")

    def test_small_docs_diff_keeps_the_fast_path(self):
        self.assertEqual(integration_checks({"README.md"}), [])
        self.assertEqual([check[0] for check in integration_checks({"control/server.py"})],
                         ["Tracker tests"])
        self.assertIn("Rust workspace tests", [check[0] for check in integration_checks({"src/app/tv.rs"})])

    def test_duplicate_submission_pause_and_crash_recovery(self):
        job = {"kind": "integrate", "revision": "f" * 40, "title": "Fix playback"}
        self.assertEqual(self.queue.submit(job)["id"], self.queue.submit(job)["id"])
        self.queue.configure({"paused": "1", "agent_android": "reviewer-a"})
        self.assertEqual(self.queue.settings()["agent_android"], "reviewer-a")
        self.assertIsNone(self.queue.claim())
        self.queue.configure({})
        claimed = self.queue.claim()
        self.queue.recover()
        self.assertEqual(self.queue.get(claimed["id"])["state"], "interrupted")
        self.assertNotEqual(self.queue.submit(job)["id"], claimed["id"])

    def test_docs_only_submit_integrates_and_cleans_the_staging_worktree(self):
        repo = self.root / "repo"
        repo.mkdir()
        git(repo, "init", "-qb", "main")
        git(repo, "config", "user.name", "QA")
        git(repo, "config", "user.email", "qa@example.test")
        git(repo, "config", "commit.gpgsign", "false")
        (repo / ".gitignore").write_text("/target/\n")
        git(repo, "add", ".gitignore")
        git(repo, "commit", "-qm", "Baseline")
        baseline = git(repo, "rev-parse", "HEAD")
        git(repo, "switch", "-qc", "docs")
        (repo / "README.md").write_text("# New docs\n")
        git(repo, "add", "README.md")
        git(repo, "commit", "-qm", "Docs")
        incoming = git(repo, "rev-parse", "HEAD")
        git(repo, "switch", "-q", "main")
        job = self.queue.submit({"kind": "integrate", "revision": incoming})
        Runner(repo, self.queue, "http://127.0.0.1:1").loop(once=True)
        self.assertEqual(self.queue.get(job["id"])["state"], "passed")
        self.assertEqual(git(repo, "rev-parse", "HEAD"), incoming)
        self.assertEqual(git(repo, "status", "--porcelain"), "")
        self.assertEqual(list((repo / "target" / "workflow").glob("job-*")), [])
        self.assertEqual(android_flows(repo, {"revision": baseline}, incoming), ["pip-transition"])
        self.assertIn("pip-transition", android_flows(repo, None, incoming))
        git(repo, "switch", "-qc", "failing-docs")
        (repo / "README.md").write_text("# Trailing whitespace  \n")
        git(repo, "add", "README.md")
        git(repo, "commit", "-qm", "Broken diff")
        blocked = self.queue.submit({"kind": "integrate", "revision": git(repo, "rev-parse", "HEAD")})
        git(repo, "switch", "-q", "main")
        Runner(repo, self.queue, "http://127.0.0.1:1").loop(once=True)
        self.assertEqual(self.queue.get(blocked["id"])["state"], "failed")
        self.assertEqual(git(repo, "rev-parse", "HEAD"), incoming)
        self.assertEqual(list((repo / "target" / "workflow").glob("job-*")), [])

    def test_tracker_only_accepts_jobs_on_workflow_listener(self):
        server = ControlServer(("127.0.0.1", 0), self.root / "tracker", [], workflow=True)
        origin = f"http://127.0.0.1:{server.server_port}"
        server.origins, server.hosts = {origin}, {origin.removeprefix("http://")}
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        payload = json.dumps({"kind": "android", "revision": "c" * 40}).encode()
        headers = {"Content-Type": "application/json"}
        request = Request(origin + "/api/workflow/jobs", data=payload, headers=headers)
        with urlopen(request, timeout=4) as response:
            self.assertEqual(json.load(response)["state"], "queued")
        form = Request(origin + "/workflow/settings",
                       data=urlencode({"paused": "1", "agent_android": "agent-1"}).encode(),
                       headers={"Origin": origin, "Content-Type": "application/x-www-form-urlencoded"})
        with patch("server.workflow_choices", return_value=(
            [{"id": "agent-1", "name": "<configured agent>"}],
            [{"workspaceId": "ws_1", "name": "Repair", "isolation": "worktree"}],
        )):
            with urlopen(form, timeout=4) as response:
                page = response.read().decode()
        self.assertIn("Workflow", page)
        self.assertIn('<option value="agent-1" selected>&lt;configured agent&gt;</option>', page)
        self.assertIsNone(server.workflow.claim())
        with self.assertRaises(HTTPError) as forbidden:
            urlopen(Request(request.full_url, data=payload, headers=headers | {
                "X-Forwarded-For": "192.0.2.1"}), timeout=4)
        self.assertEqual(forbidden.exception.code, 403)
        forbidden.exception.close()
        with self.assertRaisesRegex(ValueError, "loopback"):
            ControlServer(("0.0.0.0", 0), self.root / "remote", [], workflow=True)

    def test_release_refuses_to_stage_without_a_verification_callback(self):
        with self.assertRaisesRegex(ValueError, "workflow runner"):
            release.publish(None)

    def test_missing_abi_or_pip_evidence_cannot_publish_android(self):
        keys = self.root / "keys"
        keys.mkdir()
        for name in release.KEY_FILES:
            (keys / name).touch()
        data = self.root / "published"
        args = SimpleNamespace(data=data, keys=keys, notes="", notes_file=None, code=1,
                               version="0.1.0", abi=[])

        def builder(abis):
            def build(_argv, env):
                with ZipFile(env["JELLYFIN_APK_OUTPUT"], "w") as apk:
                    for abi in abis:
                        apk.writestr(f"lib/{abi}/libjellyfin_rs.so", b"ELF")
            return build

        def write_feed(stage, manifest, _key):
            feed = stage / "latest.json"
            feed.write_text(json.dumps(manifest))
            return feed

        def stage(_apk, manifest, _signer, _current):
            return {"release": manifest, "android_flows": []}

        with (patch.object(release, "build_revision", return_value="c" * 12),
              patch.object(release.subprocess, "check_output", return_value=b"pubkey"),
              patch.object(release, "apk_signer", return_value="signer"),
              patch.object(release, "write_feed", side_effect=write_feed),
              patch.object(release, "verified_feed", side_effect=lambda body, _key: json.loads(body))):
            with self.assertRaisesRegex(ValueError, "armeabi-v7a"):
                release.publish(args, staged=stage, build=builder(["arm64-v8a", "x86_64"]))
            with self.assertRaisesRegex(ValueError, "PiP"):
                release.publish(args, staged=stage, build=builder(release.APK_ABIS))

            def replace_candidate(apk, manifest, _signer, _current):
                with apk.open("ab") as output:
                    output.write(b"changed")
                return {"release": manifest, "android_flows": ["pip-transition"]}

            with self.assertRaisesRegex(ValueError, "changed during verification"):
                release.publish(args, staged=replace_candidate, build=builder(release.APK_ABIS))
        self.assertFalse((data / "android" / "latest.json").exists())
        self.assertEqual(list((data / "android").glob("*.apk")), [])


if __name__ == "__main__":
    unittest.main()
