import json
from pathlib import Path
import tempfile
import unittest

import desktop_latency as latency


def trials():
    targets = ["tty"] * 6 + ["redirect", "json"]
    return "".join(f"trial={i} target={name} elapsed_ns={i + 1} status=0\n"
                   for i, name in enumerate(targets)) + "FF-PASS\n"


BROWSER = """SURF-OBSERVATION discovery-visits=3 window=101
SURF-INTERACTIVE stage=first-paint x11-pixels=pass elapsed-ns=120
SURF-STARTUP mapped-ns=40 responsive-ns=90 ping-roundtrip-ns=15
SURF-INTERACTIVE stage=navigation x11-pixels=pass elapsed-ns=22
SURF-INTERACTIVE-STATUS=0
"""


class DesktopLatency(unittest.TestCase):
    def test_first_repeat_redirect_and_profile_are_separate(self):
        self.assertEqual(latency.fastfetch(trials()), {
            "Fastfetch first": [1], "Fastfetch repeat": [2, 3, 4, 5, 6], "Fastfetch file": [7],
        })

    def test_failed_partial_duplicate_and_traced_trials_are_rejected(self):
        good = trials()
        for bad in (good.replace("status=0", "status=256", 1), good.replace("trial=4", "trial=3"),
                    good.replace("FF-PASS", ""), "FF-SCOPE epoch=1\n" + good,
                    good.replace("target=redirect", "target=tty")):
            with self.subTest(log=bad), self.assertRaises(ValueError):
                latency.fastfetch(bad)

    def test_navigation_starts_at_click(self):
        self.assertEqual(latency.surf(BROWSER), {
            "Surf mapped": [40], "Surf responsive": [90],
            "Surf first paint": [120], "Surf navigation": [22],
        })

    def test_invalid_paint_order_times_and_trace(self):
        for old, new in (("x11-pixels=pass", "x11-pixels=fail"), ("STATUS=0", "STATUS=1"),
                         ("120", "80"), ("15", "51"), ("navigation", "first-paint"),
                         ("SURF-STARTUP", "SURF-SCOPE epoch=1\nSURF-STARTUP")):
            with self.subTest(old=old), self.assertRaises(ValueError):
                latency.surf(BROWSER.replace(old, new))

    def test_boot_identity_accelerator_cache_and_module_checks(self):
        with tempfile.TemporaryDirectory() as root:
            a, b, c = (Path(root) / tag for tag in "abc")
            mode = {"accel": {"enabled": True}, "cache": {"writeback": True, "no-flush": False}}
            for path in (a, b, c):
                path.mkdir()
                (path / "mode.json").write_text(json.dumps(mode))
                (path / "redirect").write_text("GPU\n")
                (path / "json").write_text('[{"type":"GPU"}]')
                (path / "ff.log").write_text(trials())
                (path / "browser").write_text(BROWSER)
            before, after = latency.compare([a, b], [c], "kvm")
            self.assertEqual(len(before["Fastfetch repeat"]), 10)
            self.assertEqual(after["Surf responsive"], [90])
            with self.assertRaisesRegex(ValueError, "used twice"):
                latency.compare([a], [a], "kvm")
            with self.assertRaisesRegex(ValueError, "accelerator"):
                latency.compare([a], [b], "tcg")
            mode["cache"]["writeback"] = False
            (b / "mode.json").write_text(json.dumps(mode))
            with self.assertRaisesRegex(ValueError, "disk cache"):
                latency.compare([a], [b], "kvm")
            (c / "json").write_text('[{"type":"CPU"}]')
            with self.assertRaisesRegex(ValueError, "module list"):
                latency.compare([a], [c], "kvm")


if __name__ == "__main__":
    unittest.main()
