import contextlib
import io
from pathlib import Path
import tempfile
import unittest

from venus_validation import capture_validation


INSERT = 'Insert instance layer "VK_LAYER_KHRONOS_validation"\n'
ACTIVE = 'Current Enables: VK_VALIDATION_FEATURE_ENABLE_SYNCHRONIZATION_VALIDATION_EXT.\n'
VALIDATORS = 'vkCreateInstance(): Current Validation Enabled:\n  - Core Checks\n  - Synchronization\n\n'


class HostValidation(unittest.TestCase):
    def run_clients(self, messages, count, exit_code=None, insertion=INSERT):
        with tempfile.TemporaryDirectory() as name, contextlib.redirect_stdout(io.StringIO()):
            logs = Path(name)
            (logs / "qemu.log").write_text(insertion * count)
            try:
                with capture_validation(logs) as settings:
                    self.assertEqual(settings["VK_LAYER_VALIDATE_SYNC"], "1")
                    for message in messages:
                        Path(settings["VK_LAYER_LOG_FILENAME"]).write_text(message)
                    if exit_code is not None:
                        raise SystemExit(exit_code)
            finally:
                self.assertFalse((logs / "validation.fifo").exists())
                self.assertEqual((logs / "validation.log").read_text(), "".join(messages))

    def test_separate_renderer_writers(self):
        self.run_clients([ACTIVE, ACTIVE], 2)

    def test_concurrent_loader_insertions_can_share_a_line(self):
        self.run_clients([ACTIVE, ACTIVE], 2, insertion=INSERT.rstrip())
        with self.assertRaisesRegex(RuntimeError, "incomplete"):
            self.run_clients([ACTIVE], 2, insertion=INSERT.rstrip())

    def test_validator_list_requires_synchronization_in_every_startup_block(self):
        self.run_clients([VALIDATORS, VALIDATORS], 2)
        partial = VALIDATORS.replace("  - Synchronization\n", "") + "  - Synchronization\n"
        with self.assertRaisesRegex(RuntimeError, "incomplete"):
            self.run_clients([VALIDATORS, partial], 2)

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
