import contextlib
import io
from pathlib import Path
import tempfile
import unittest

from venus_validation import capture_validation


INSERT = 'Insert instance layer "VK_LAYER_KHRONOS_validation"\n'
ACTIVE = 'Current Enables: VK_VALIDATION_FEATURE_ENABLE_SYNCHRONIZATION_VALIDATION_EXT.\n'


class HostValidation(unittest.TestCase):
    def run_clients(self, messages, count, exit_code=None):
        with tempfile.TemporaryDirectory() as name, contextlib.redirect_stdout(io.StringIO()):
            logs = Path(name)
            (logs / "qemu.log").write_text(INSERT * count)
            try:
                with capture_validation(logs) as settings:
                    for message in messages:
                        Path(settings["VK_LAYER_LOG_FILENAME"]).write_text(message)
                    if exit_code is not None:
                        raise SystemExit(exit_code)
            finally:
                self.assertFalse((logs / "validation.fifo").exists())
                self.assertEqual((logs / "validation.log").read_text(), "".join(messages))

    def test_separate_renderer_writers(self):
        self.run_clients([ACTIVE, ACTIVE], 2)

    def test_no_layer(self):
        with self.assertRaisesRegex(RuntimeError, "incomplete"):
            self.run_clients([], 0)

    def test_one_missing_instance(self):
        with self.assertRaisesRegex(RuntimeError, "incomplete"):
            self.run_clients([ACTIVE], 2)

    def test_first_renderer_error_survives_successful_exit(self):
        for problem in ("Validation Error", "Validation Warning", "VUID-test", "SYNC-HAZARD"):
            with self.subTest(problem=problem), self.assertRaisesRegex(RuntimeError, "validation failed"):
                self.run_clients([ACTIVE + problem + "\n", ACTIVE], 2, 0)

    def test_preserve_exit_status(self):
        for status in (0, 1):
            with self.subTest(status=status), self.assertRaises(SystemExit) as exit_request:
                self.run_clients([ACTIVE], 1, status)
            self.assertEqual(exit_request.exception.code, status)
