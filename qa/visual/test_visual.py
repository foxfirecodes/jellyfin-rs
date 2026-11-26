import contextlib
import io
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest

from PIL import Image

from visual import Exemption, QAError, Scenario, capture, compare, load_scenarios, report


class VisualDiffTest(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.run = Path(directory.name)
        self.scenario = Scenario("test-home", "Test <Home>", (4, 3), ())

    def import_side(self, side, pixels=None, size=(4, 3)):
        path = self.run / f"input-{side}.png"
        image = Image.new("RGBA", size, (0, 0, 0, 255))
        for position, color in (pixels or {}).items():
            image.putpixel(position, color)
        image.save(path)
        args = SimpleNamespace(png=path, delay=0, stability=0.5, run=self.run,
                               side=side, build="Jellyfin <test>", replace=False)
        with contextlib.redirect_stdout(io.StringIO()):
            capture(args, self.scenario)

    def test_exact_rgba_difference_includes_single_channel_changes(self):
        self.import_side("reference")
        self.import_side("candidate", {(0, 0): (1, 0, 0, 255), (3, 2): (0, 0, 0, 254)})
        result = compare(self.run, self.scenario)
        self.assertEqual(result["status"], "different")
        self.assertEqual(result["raw_changed_pixels"], 2)
        self.assertEqual(result["changed_pixels"], 2)
        self.assertEqual(result["bounds"], (0, 0, 4, 3))
        self.assertTrue((self.run / result["diff"]).is_file())

    def test_overlapping_exemptions_mask_only_the_recorded_pixels(self):
        self.import_side("reference")
        self.import_side("candidate", {(1, 1): (0, 1, 0, 255), (3, 2): (0, 0, 1, 255)})
        scenario = Scenario(self.scenario.id, self.scenario.title, self.scenario.size, (
            Exemption("one", (0, 0, 2, 2), "First system indicator"),
            Exemption("two", (1, 1, 2, 1), "Overlapping system indicator"),
        ))
        result = compare(self.run, scenario)
        self.assertEqual(result["raw_changed_pixels"], 2)
        self.assertEqual(result["changed_pixels"], 1)
        self.assertEqual(result["exempt_changed_pixels"], 1)
        self.assertEqual(result["bounds"], (3, 2, 4, 3))

    def test_strict_gate_requires_a_valid_pair(self):
        args = SimpleNamespace(case=[], run=self.run, strict=True)
        cases = {self.scenario.id: self.scenario}
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(report(args, cases), 1)
            self.import_side("reference")
            self.import_side("candidate")
            self.assertEqual(report(args, cases), 0)
            html = (self.run / "index.html").read_text()
            self.assertIn("Test &lt;Home&gt;", html)
            self.assertIn("Jellyfin &lt;test&gt;", html)
            candidate = self.run / "captures" / self.scenario.id / "candidate.png"
            candidate.write_bytes(candidate.read_bytes() + b"tampered")
            self.assertEqual(report(args, cases), 1)

    def test_capture_rejects_wrong_dimensions(self):
        with self.assertRaisesRegex(QAError, "expects 4×3 pixels, received 3×4"):
            self.import_side("reference", size=(3, 4))

    def test_manifest_rejects_unexplained_or_out_of_bounds_exemptions(self):
        manifest = self.run / "scenarios.toml"
        for reason, rect in [("", [1, 1, 1, 1]), ("UI chrome", [3, 1, 2, 1])]:
            with self.subTest(reason=reason, rect=rect):
                manifest.write_text(
                    '[scenario.test]\ntitle = "Test"\nsize = [4, 3]\n'
                    '[[scenario.test.exempt]]\nid = "system-ui"\n'
                    f'reason = "{reason}"\nrect = {rect}\n'
                )
                with self.assertRaises(QAError):
                    load_scenarios(manifest)


if __name__ == "__main__":
    unittest.main()
