from contextlib import redirect_stdout
from io import StringIO
import json
import os
from pathlib import Path
import shutil
import subprocess
from tarfile import open as open_tar
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import release_hook
import server_image


class ServerImageTest(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.repo = Path(temporary.name)
        env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
        self.enterContext(patch.dict(os.environ, env, clear=True))
        self.enterContext(patch.object(server_image, "ROOT", self.repo))
        self.git("init", "-q", "-b", "main")
        for key, value in {
            "user.name": "QA", "user.email": "qa@example.test", "commit.gpgsign": "false",
            "core.hooksPath": ".git/hooks",
        }.items():
            self.git("config", key, value)
        self.commit(".dockerignore", "**\n!server/src/**/*.rs\n!src/lib.rs\n")

    def git(self, *args):
        return server_image.git(*args)

    def write(self, path, body):
        source = self.repo / path
        source.parent.mkdir(parents=True, exist_ok=True)
        source.write_text(body)

    def commit(self, path, body, message="Change"):
        self.write(path, body)
        self.git("add", "--", path)
        self.git("commit", "-qm", message)
        return self.git("rev-parse", "HEAD")

    def test_hook_publishes_committed_image_inputs_only_on_enabled_main(self):
        source = self.commit("server/src/main.rs", "original")
        with patch.object(server_image, "publish") as publish:
            server_image.run("auto")
            publish.assert_not_called()
            self.git("config", release_hook.SERVER, "true")
            self.commit("server/README.md", "docs")
            server_image.run("auto")
            self.commit("src/client/player.rs", "client")
            server_image.run("auto")
            publish.assert_not_called()
            self.git("switch", "-qc", "feature")
            self.commit("server/src/main.rs", "feature branch")
            server_image.run("auto")
            publish.assert_not_called()
            self.git("switch", "-q", "main")
            # A delayed hook still has the applicable commit captured before a newer docs commit.
            server_image.run("auto", source)
            publish.assert_called_once_with(source)
            publish.reset_mock()
            build_change = self.commit("control/server_image.py", "image build configuration")
            server_image.run("auto")
            publish.assert_called_once_with(build_change)
            publish.reset_mock()
            with patch.object(release_hook, "setting", side_effect=[True, False]):
                server_image.run("auto")
            publish.assert_not_called()

    def test_build_uses_only_committed_files_and_labels_the_revision(self):
        revision = self.commit("server/src/main.rs", "committed")
        self.write("server/src/main.rs", "uncommitted")
        self.write("server/src/extra.rs", "untracked")

        def docker(*args, **kwargs):
            if args[0] == "build":
                self.assertIn(f"REVISION={revision}", args)
                self.assertIn("linux/amd64", args)
                with open_tar(fileobj=kwargs["stdin"], mode="r|") as source:
                    entries = {item.name: source.extractfile(item).read()
                               for item in source if item.isfile()}
                self.assertEqual(entries["server/src/main.rs"], b"committed")
                self.assertNotIn("server/src/extra.rs", entries)
            return SimpleNamespace(stdout=json.dumps([{
                "Id": "config", "Os": "linux", "Architecture": "amd64",
                "Config": {"Labels": {server_image.REVISION_LABEL: revision}},
            }]))

        with patch.object(server_image, "docker", side_effect=docker):
            self.assertEqual(server_image.build(revision), "config")

    def test_failed_promotion_reuses_the_revision_and_older_releases_keep_latest(self):
        first = self.commit("server/src/main.rs", "first")
        second = self.commit("server/src/main.rs", "second")
        registry = {}
        images = {rev: server_image.Published(rev, f"digest-{rev}", f"config-{rev}")
                  for rev in (first, second)}
        fail = True

        def docker(command, *args):
            nonlocal fail
            if command == "push":
                revision = args[0].split(":sha-", 1)[1]
                registry[f"sha-{revision}"] = images[revision]
            else:
                self.assertEqual(command, "buildx")
                if fail:
                    fail = False
                    raise subprocess.CalledProcessError(1, "promote")
                digest = args[-1].split("@")[1]
                registry["latest"] = next(image for image in images.values() if image.digest == digest)

        with (redirect_stdout(StringIO()) as output,
              patch.object(server_image, "registry_image", side_effect=registry.get),
              patch.object(server_image, "docker", side_effect=docker),
              patch.object(server_image, "build", side_effect=lambda rev: images[rev].config_id) as build):
            with self.assertRaises(subprocess.CalledProcessError):
                server_image.publish(first)
            self.assertNotIn("latest", registry)
            self.assertEqual(registry[f"sha-{first}"], images[first])
            server_image.publish(first)
            self.assertEqual(registry["latest"], images[first])
            build.assert_called_once_with(first)
            server_image.publish(second)
            server_image.publish(first)
            self.assertEqual(registry["latest"], images[second])
            self.assertEqual(build.call_count, 2)
            self.assertIn(f"Keeping newer :latest revision {second}", output.getvalue())

    def test_existing_android_hook_and_server_enablement_are_independent(self):
        hook = self.repo / "scripts/android-post-commit"
        hook.parent.mkdir()
        shutil.copy2(Path(__file__).resolve().parents[1] / "scripts/android-post-commit", hook)
        installed = self.repo / ".git/hooks/post-commit"
        installed.parent.mkdir(parents=True, exist_ok=True)
        installed.symlink_to(hook)
        self.write("control/auto_ship.py", "with open('calls', 'a') as out: out.write('Android\\n')\n")
        self.write("control/server_image.py", """import subprocess
import sys
if subprocess.check_output(['git', 'config', '--bool', 'jellyfin.serverAutoPublish']).strip() == b'true':
    with open('calls', 'a') as out:
        out.write('Server ' + sys.argv[2] + '\\n')
""")
        release_hook.configure(self.repo, hook, release_hook.SERVER, True)
        revision = self.commit("server/src/main.rs", "both", "Change\n\nAndroid-Release: no-tickets")
        calls = self.repo / "calls"
        self.assertEqual(calls.read_text().splitlines(), ["Android", f"Server {revision}"])
        release_hook.configure(self.repo, hook, release_hook.ANDROID, False)
        revision = self.commit("server/src/main.rs", "server only")
        self.assertEqual(calls.read_text().splitlines()[-1], f"Server {revision}")
        self.assertEqual(calls.read_text().splitlines().count("Android"), 1)
        release_hook.configure(self.repo, hook, release_hook.ANDROID, True)
        release_hook.configure(self.repo, hook, release_hook.SERVER, False)
        self.commit("server/src/main.rs", "android only")
        self.assertEqual(calls.read_text().splitlines()[-1], "Android")
        self.assertEqual(installed.readlink(), hook)
        release_hook.configure(self.repo, hook, release_hook.ANDROID, False)
        self.assertFalse(installed.is_symlink())
        release_hook.configure(self.repo, hook, release_hook.SERVER, True)
        self.assertTrue(installed.is_symlink())
        self.assertFalse(release_hook.setting(self.repo, release_hook.ANDROID))
