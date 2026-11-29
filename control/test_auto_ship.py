import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import auto_ship
from auto_ship import release_arguments


class AutoShipTest(unittest.TestCase):
    def test_batch_deduplicates_ticket_ids_and_adds_the_queue_replay(self):
        self.assertEqual(
            release_arguments("42, 43\n42", "", ["src/app/play_queue.rs"]),
            ["--ticket", "42", "--ticket", "43", "--android-flow", "episode-handoff"],
        )

    def test_native_player_changes_require_all_lifecycle_replays(self):
        for filename in ("PlaybackSurface.java", "PlaybackEngine.java", "Media3DeviceProfile.java"):
            with self.subTest(filename=filename):
                self.assertEqual(
                    release_arguments("42", "pip-dismiss-resume",
                                      [f"android/src/main/java/dev/foxfirecodes/jellyfinrs/{filename}"]),
                    ["--ticket", "42", "--android-flow", "all"],
                )

    def test_no_ticket_build_can_request_a_specific_replay(self):
        self.assertEqual(
            release_arguments("no-tickets", "pip-dismiss-resume", ["src/app.rs"]),
            ["--no-tickets", "--android-flow", "pip-dismiss-resume"],
        )

    def test_invalid_trailer_stops_before_calling_the_publisher(self):
        with self.assertRaises(ValueError):
            release_arguments("42, not-a-ticket", "", [])
        with self.assertRaises(ValueError):
            release_arguments("42", "not-a-flow", [])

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
