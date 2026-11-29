from contextlib import suppress
from pathlib import Path
import os
import select as io_select
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from flow import (control_differences, discover, discovered_controls, playback_windowing,
                  read_flow, satisfies, select)
from visual import HERE, QAError
from x11 import x11_session


def control(name, role="navigation", group="header", *, enabled=True, point=(23, 42), focusable=True):
    return {"name": name, "role": role, "group": group, "enabled": enabled,
            "point": point, "focusable": focusable}


class FlowTest(unittest.TestCase):
    def test_select_rejects_ambiguous_or_unreachable_matches(self):
        target = {"name": "Favorite", "group": "header"}
        enabled = control("Favorite")
        disabled = control("Favorite", enabled=False)
        occluded = control("Favorite", point=None)
        self.assertIs(select({"controls": [enabled, disabled, occluded]}, target), enabled)
        for invisible in ([disabled, occluded], [enabled, enabled]):
            with self.assertRaises(QAError):
                select({"controls": invisible}, target)

    def test_diff_retains_disabled_and_duplicate_controls(self):
        reference = {"controls": [control("Play"), control("Play"), control("Home")]}
        candidate = {"controls": [control("play", enabled=False, point=None), control("Home")]}
        changes = control_differences(reference, candidate)
        self.assertEqual(len(changes), 1)
        self.assertEqual(changes[0]["reference"], [[True, True, True], [True, True, True]])
        self.assertEqual(changes[0]["candidate"], [[False, False, True]])

    def test_discovery_never_dispatches_disabled_or_mutating_controls(self):
        controls = [
            control("Back"),
            control("Hidden", point=None),
            control("Delete", "button"),
            control("Disabled", enabled=False),
            control("Collection"),
        ]
        self.assertEqual([target["name"] for target in discovered_controls({"controls": controls})],
                         ["Collection"])

    def test_discovery_recovers_an_observed_path_from_home(self):
        screens = {
            "home": [control("Collection")],
            "browse": [control("New item", "card", "Collection")],
            "details": [control("Play", "button")],
        }

        class Client:
            def __init__(self):
                self.screen = "home"

            def reset(self):
                self.screen = "home"

            def snapshot(self):
                return {"screen": self.screen, "title": self.screen, "ready": True,
                        "controls": screens[self.screen]}

            def act(self, gesture, element):
                self.screen = {"Collection": "browse", "New item": "details"}[element["name"]]

        with patch("flow_desktop.time.sleep", return_value=None):
            edges = discover(Client(), {"id": "home", "screen": "home"}, depth=2, budget=6)
        self.assertEqual([edge["screen"] for edge in edges], ["browse", "details"])
        self.assertEqual([step["name"] for step in edges[-1]["path"]], ["Collection", "New item"])


class PlaybackWindowingTest(unittest.TestCase):
    def test_embedded_playback_uses_the_main_window(self):
        window = {"id": 42, "kind": "normal", "transient": False}
        observed = playback_windowing((42, [window]), "embedded")
        self.assertEqual((observed["observed"], observed["player_window"]), ("embedded", 42))

    def test_a_new_player_window_is_separate_even_if_the_main_window_is_hidden(self):
        main = {"id": 42, "kind": "normal", "transient": False}
        player = {"id": 43, "kind": "normal", "transient": False}
        for windows in ([main, player], [player]):
            with self.subTest(windows=windows):
                observed = playback_windowing((42, windows), "embedded")
                self.assertEqual((observed["observed"], observed["player_window"]), ("separate", 43))

    def test_a_dialog_does_not_identify_a_player_window(self):
        main = {"id": 42, "kind": "normal", "transient": False}
        dialog = {"id": 43, "kind": "dialog", "transient": True}
        observed = playback_windowing((42, [main, dialog]), "embedded")
        self.assertEqual((observed["observed"], observed["player_window"]), ("undetermined", None))

    def test_desktop_playback_inherits_the_browsing_checkpoint_sequence(self):
        manifest = HERE / "flows.toml"
        _, browsing_size, browsing = read_flow(manifest, "home-favorites-signal")
        _, playback_size, playback = read_flow(manifest, "desktop-playback")
        self.assertEqual(playback_size, browsing_size)
        self.assertEqual(playback[:-1], browsing)
        self.assertEqual(playback[-1]["windowing"], "embedded")

    def test_transport_checkpoint_checks_the_observed_pause_state_and_position(self):
        step = {"screen": "playback", "paused": True, "position_ms": [8000, 10000]}
        snapshot = {"screen": "playback", "ready": True, "controls": []}
        self.assertFalse(satisfies(snapshot, step))
        for paused, position, reached in [(False, 9000, False), (True, 6000, False),
                                          (True, 8000, True), (True, 9000, True)]:
            with self.subTest(paused=paused, position=position):
                snapshot["playback"] = {"paused": paused, "position_ms": position}
                self.assertEqual(satisfies(snapshot, step), reached)


class X11SessionTest(unittest.TestCase):
    def test_shutdown_removes_a_stubborn_helper_after_the_launcher_exits(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            launcher = root / "x11.sh"
            launcher.write_text('#!/bin/sh\nprintf "%s\\n" "$1" "$2"\nshift 2\n'
                                '"$@" &\nreadiness="$4"\n'
                                'while [ ! -f "$readiness" ]; do sleep .02; done\n')
            launcher.chmod(0o700)
            helper = ("import signal, sys; from pathlib import Path; "
                      "signal.signal(signal.SIGTERM, signal.SIG_IGN); "
                      "Path(sys.argv[1]).touch(); signal.pause()")
            with (patch("x11.__file__", str(launcher.with_suffix(".py"))),
                  patch("x11.WORK", root / "scratch")):
                with x11_session([sys.executable, "-c", helper, root / "ready"],
                                 stdout=subprocess.PIPE) as process:
                    self.addCleanup(self.stop_process_group, process.pid)
                    self.addCleanup(process.stdout.close)
                    self.assertEqual(process.wait(timeout=4), 0)
                    session, runtime = (Path(os.fsdecode(process.stdout.readline().strip())) for _ in range(2))
                    self.assertEqual(session.parent, root / "scratch")
                    for path in (session, runtime):
                        (path / "leftover").touch()
                ready, _, _ = io_select.select([process.stdout], [], [], 2)
                self.assertTrue(ready, "An X11 helper still held the launcher pipe open")
                self.assertEqual(process.stdout.read(1), b"")
                self.assertFalse(session.exists())
                self.assertFalse(runtime.exists())

    @staticmethod
    def stop_process_group(pid):
        with suppress(ProcessLookupError):
            os.killpg(pid, signal.SIGKILL)


if __name__ == "__main__":
    unittest.main()
