import unittest
from unittest.mock import patch

from flow import control_differences, discover, discovered_controls, select
from visual import QAError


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


if __name__ == "__main__":
    unittest.main()
