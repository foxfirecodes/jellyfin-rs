import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import auto_ship
import ship
from auto_ship import release_arguments


class AutoShipTest(unittest.TestCase):
    def test_batch_deduplicates_ticket_ids(self):
        self.assertEqual(
            release_arguments("42, 43\n42", ""),
            ["--ticket", "42", "--ticket", "43"],
        )

    def test_no_ticket_build_can_request_a_specific_replay(self):
        self.assertEqual(
            release_arguments("no-tickets", "pip-dismiss-resume"),
            ["--no-tickets", "--android-flow", "pip-dismiss-resume"],
        )

    def test_invalid_trailer_stops_before_calling_the_publisher(self):
        with self.assertRaises(ValueError):
            release_arguments("42, not-a-ticket", "")
        with self.assertRaises(ValueError):
            release_arguments("42", "not-a-flow")

    def test_enabling_twice_and_disabling_only_changes_the_installed_hook(self):
        with TemporaryDirectory() as directory:
            repo = Path(directory)
            env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
            with patch.dict(os.environ, env, clear=True):
                subprocess.run(["git", "init", "-q", str(repo)], check=True)
                subprocess.run(["git", "-C", str(repo), "config", "core.hooksPath", ".git/hooks"], check=True)
                source = repo / "post-commit-source"
                source.touch()
                with patch.object(auto_ship, "ROOT", repo), patch.object(auto_ship, "HOOK", source):
                    auto_ship.configure(True)
                    auto_ship.configure(True)
                    path = repo / ".git/hooks/post-commit"
                    self.assertEqual(path.readlink(), source)
                    auto_ship.configure(False)
                    self.assertFalse(path.is_symlink())
                    self.assertTrue(source.is_file())


class AndroidReleaseQaTest(unittest.TestCase):
    def test_automatic_release_checks_changes_before_the_release_commit(self):
        with TemporaryDirectory() as directory:
            repo = Path(directory)
            env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}

            def git(*args):
                return subprocess.check_output([
                    "git", "-c", "user.name=QA", "-c", "user.email=qa@example.test",
                    "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", *args,
                ], cwd=repo, env=env, text=True).strip()

            def commit(message, path=None):
                if path:
                    source = repo / path
                    source.parent.mkdir(parents=True, exist_ok=True)
                    source.write_text(message)
                    git("add", "--", path)
                git("commit", "-qm", message, "--allow-empty")
                return {"revision": git("rev-parse", "--short=12", "HEAD")}

            git("init", "-q")
            previous = commit("Published")
            commit("Fix queue", "src/app/play_queue.rs")
            release = commit("Publish queue fix")
            with patch.dict(os.environ, env, clear=True), patch.object(ship, "ROOT", repo):
                self.assertEqual(
                    ship.android_flows(["pip-dismiss-resume"], automatic=True,
                                       release=release, previous=previous),
                    ["pip-dismiss-resume", "pip-episode-handoff", "episode-handoff"],
                )
                commit("Fix Android player", "android/src/main/java/example/HostActivity.java")
                player_release = commit("Publish player fix")
                self.assertEqual(
                    ship.android_flows([], automatic=True, release=player_release, previous=release),
                    list(ship.FLOW_NAMES),
                )
                self.assertEqual(
                    ship.android_flows([], automatic=True, release=commit("Publish same files"),
                                       previous=player_release),
                    [],
                )

    def test_unavailable_baseline_runs_the_full_suite(self):
        for previous in (None, {"revision": "123456abcdef-dirty"}, {"revision": "123456abcdef"}):
            with self.subTest(previous=previous):
                self.assertEqual(
                    ship.android_flows([], automatic=True, release={"revision": "abc123def456"},
                                       previous=previous),
                    list(ship.FLOW_NAMES),
                )

    def test_manual_release_can_request_one_replay(self):
        self.assertEqual(
            ship.android_flows(["episode-handoff"], automatic=False, release={}, previous=None),
            ["episode-handoff"],
        )
