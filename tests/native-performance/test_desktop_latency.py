from contextlib import redirect_stdout
import io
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
    def test_stages_use_timestamps_from_the_same_boot(self):
        samples = {"Surf mapped": [2, 1, 4], "Surf responsive": [3, 6, 4],
                   "Surf first paint": [10, 7, 5], "Surf link ready": [12, 7, 8]}
        self.assertEqual(latency.surf_stages(samples), {
            "Surf mapped to responsive": [1, 5, 0],
            "Surf responsive to first paint": [7, 1, 1],
            "Surf first paint to link ready": [2, 0, 3],
        })
        samples["Surf first paint"].pop()
        with self.assertRaises(ValueError):
            latency.surf_stages(samples)

    def test_paint_target_counts_raw_nanoseconds_and_allows_equal_milestones(self):
        before = {"Surf mapped": [1, 1], "Surf responsive": [1, 1],
                  "Surf first paint": [4_999_999_999, 5_000_000_000]}
        after = latency.surf(BROWSER)
        output = io.StringIO()
        with redirect_stdout(output):
            latency.print_surf_stages(before, after)
        self.assertIn("under 5 s, before\t1/2", output.getvalue())
        self.assertIn("under 5 s, after\t1/1", output.getvalue())
        self.assertNotIn("link ready", output.getvalue())

    def test_joint_review_uses_unrounded_elapsed_medians(self):
        self.assertEqual(latency.assessment(100, 99, 100, 99), "both faster")
        self.assertEqual(latency.assessment(10000, 9500, 100, 101), "KVM >=5% shorter, review TCG")
        self.assertEqual(latency.assessment(100000, 95001, 100, 101), "no joint gain")
        self.assertEqual(latency.assessment(100, 101, 100, 90), "no joint gain")
        self.assertEqual(latency.assessment(100, 95, 100, 200), "KVM >=5% shorter, review TCG")

    def test_joint_groups_require_independent_boots_and_qmp_data(self):
        with tempfile.TemporaryDirectory() as root:
            boots = []
            for index in range(8):
                path = Path(root) / str(index)
                path.mkdir()
                boots.append(path)
                kvm = index % 2 == 0
                device = {"accel": {"enabled": kvm}, "cache": {"no-flush": False}}
                (path / "mode.json").write_text(json.dumps(device))
                (path / "redirect").write_text("GPU\n")
                (path / "json").write_text('[{"type":"GPU"}]')
                (path / "ff.log").write_text(trials())
                (path / "browser").write_text(BROWSER.replace("=22", f"={30 + index}"))
            before, after = boots[:4], boots[4:]
            groups = latency.comparisons(before, after, "both")
            self.assertEqual(groups["kvm"][0]["Surf navigation"], [30, 32])
            self.assertEqual(groups["tcg"][1]["Surf navigation"], [35, 37])
            with self.assertRaisesRegex(ValueError, "two tcg boots"):
                latency.comparisons(before, after[:-1], "both")
            with self.assertRaisesRegex(ValueError, "used twice"):
                latency.comparisons(before, after + [before[0]], "both")
            (after[0] / "mode.json").unlink()
            with self.assertRaisesRegex(ValueError, "mode.json"):
                latency.comparisons(before, after, "both")

    def test_first_repeat_redirect_and_profile_are_separate(self):
        self.assertEqual(latency.fastfetch(trials()), {
            "Fastfetch first": [1], "Fastfetch repeat": [2, 3, 4, 5, 6], "Fastfetch file": [7],
        })

    def test_gpu_profile_rejects_failed_or_unmeasured_devices(self):
        gpu = {"type": "GPU", "result": [{"name": "llvmpipe"}], "stat": 1.5}
        for modules in ([], [gpu, gpu], [dict(gpu, error="no renderer")],
                        [dict(gpu, result=[])], [dict(gpu, result=[{}])]):
            with self.subTest(modules=modules), self.assertRaises(ValueError):
                latency.gpu_profile(modules)
        for stat in (None, True, 0, -1, "3", float("nan"), float("inf"), 1e-9):
            with self.subTest(stat=stat), self.assertRaises(ValueError):
                latency.gpu_profile([dict(gpu, stat=stat)])

    def test_gpu_module_time_is_independent_and_requires_the_same_renderer(self):
        with tempfile.TemporaryDirectory() as root:
            before, after = Path(root) / "before", Path(root) / "after"
            device = {"vendor": "Mesa", "name": "llvmpipe", "platformApi": "OpenGL 4.5"}
            for path, ms in ((before, 101.25), (after, 90)):
                path.mkdir()
                (path / "redirect").write_text("GPU\n")
                (path / "ff.log").write_text(trials())
                (path / "browser").write_text(BROWSER)
                (path / "json").write_text(json.dumps([{"type": "GPU", "stat": ms, "result": [device]}]))
            a, b = latency.comparisons([before], [after], "kvm", fastfetch_gpu=True)["kvm"]
            self.assertEqual(a["Fastfetch GPU (--stat)"], [101_250_000])
            self.assertEqual(b["Fastfetch GPU (--stat)"], [90_000_000])
            self.assertEqual(a["Fastfetch repeat"], b["Fastfetch repeat"])
            for field in device:
                gpu = {"type": "GPU", "stat": 1, "result": [{**device, field: "changed"}]}
                (after / "json").write_text(json.dumps([gpu]))
                with self.subTest(field=field), self.assertRaisesRegex(ValueError, "different Fastfetch GPU"):
                    latency.comparisons([before], [after], "kvm", fastfetch_gpu=True)
                self.assertNotIn("Fastfetch GPU (--stat)", latency.compare([before], [after], "kvm")[0])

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

    def test_browser_crash_invalidates_successful_pixel_capture(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root)
            (path / "redirect").write_text("GPU\n")
            (path / "json").write_text('[{"type":"GPU"}]')
            (path / "ff.log").write_text(trials())
            (path / "browser").write_text(BROWSER)
            stderr = path / "browser-err"
            warning = "WARNING: Disabled hardware acceleration\n"
            stderr.write_text(warning)
            self.assertEqual(latency.capture(path, "kvm")[1]["Surf navigation"], [22])
            for failure in ("malloc(): unaligned tcache chunk detected",
                            "void WebKit::WebLoaderStrategy::networkProcessCrashed()",
                            "web process terminated: crashed", "Segmentation fault",
                            "free(): invalid pointer", "double free or corruption (out)",
                            "GLib-CRITICAL: g_atomic_rc_box_release_full: assertion "
                            "'real_box->magic == G_BOX_MAGIC' failed"):
                stderr.write_text(warning + failure + "\n")
                with self.subTest(failure=failure), self.assertRaisesRegex(ValueError, "browser-err"):
                    latency.capture(path, "kvm")

    def test_fatal_guest_fault_invalidates_completed_paints(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root)
            (path / "redirect").write_text("GPU\n")
            (path / "json").write_text('[{"type":"GPU"}]')
            (path / "ff.log").write_text(trials())
            (path / "browser").write_text(BROWSER)
            serial = path / "serial.log"
            serial.write_bytes(b"\xff[alter/linux] fatal signal=11 pc=0x401781\r\n")
            self.assertEqual(latency.capture(path, "kvm")[1]["Surf navigation"], [22])
            with serial.open("ab") as log:
                log.write(b"[\x1b[33m HAL\x1b[0m] ===== FATAL FAULT HAS OCCURED =====\r\n")
            with self.assertRaisesRegex(ValueError, "serial.log reports .*FATAL FAULT"):
                latency.capture(path, "kvm")

    def test_public_and_fixture_paints_cannot_be_pooled(self):
        public = "SURF-PAGE google-home-to-images-en\n" + BROWSER.replace(
            "ping-roundtrip-ns=15", "ping-roundtrip-ns=15\nSURF-LINK ready-ns=148")
        self.assertEqual(latency.surf(public), {**latency.surf(BROWSER), "Surf link ready": [148]})
        for log in (public.replace("images-en", "other"), public + public,
                    public.replace("ready-ns=148", "ready-ns=119"),
                    public.replace("SURF-LINK ready-ns=148\n", ""),
                    public.replace("pixels=pass", "pixels=fail")):
            with self.assertRaises(ValueError):
                latency.surf(log)
        with tempfile.TemporaryDirectory() as root:
            left, right = (Path(root) / name for name in ("base", "after"))
            for path, browser in ((left, BROWSER), (right, public)):
                path.mkdir()
                (path / "redirect").write_text("GPU\n")
                (path / "json").write_text('[{"type":"GPU"}]')
                (path / "ff.log").write_text(trials())
                (path / "browser").write_text(browser)
            with self.assertRaisesRegex(ValueError, "Surf workload"):
                latency.compare([left], [right], "kvm")
            (left / "browser").write_text(public)
            before, after = latency.compare([left], [right], "kvm")
            self.assertEqual(before, after)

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
