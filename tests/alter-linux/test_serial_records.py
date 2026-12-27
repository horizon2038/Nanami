import unittest

from serial_records import DISPLAY_BENCH, honoka_ready, serial_record, shell_ready


class DisplayRecords(unittest.TestCase):
    def test_display_bench_waits_for_the_complete_value(self):
        line = ("[       display.bench] samples=16 local-clock=true info-ns=27281 "
                "sleep-ns=2646539 private-ns=1503410")
        for end in range(len(line) + 1):
            self.assertIsNone(DISPLAY_BENCH.search(line[:end]))
        for newline in ("\n", "\r\n"):
            self.assertEqual(DISPLAY_BENCH.search(line + newline)[0], line)
        self.assertIsNone(DISPLAY_BENCH.search(line + "[other] 123\n"))


class ShellStartup(unittest.TestCase):
    def test_concurrent_renderer_and_compositor(self):
        start = "[              honoka] initial render start\n"
        done = "0".join("[              honoka] initial render done") + "\n"
        shell = "[               shell] input-ready\n"
        self.assertFalse(honoka_ready(start + shell))
        self.assertFalse(honoka_ready(done + shell))
        self.assertFalse(honoka_ready(start + done))
        self.assertTrue(honoka_ready(start + done + shell))
        self.assertTrue(honoka_ready("[              honoka] online\n"))

    def test_startup_text_is_not_a_readiness_event(self):
        startup = ("[               shell] start input-init\n"
                   "[      system-manager] ready\n"
                   "[              honoka] initial render done\n"
                   "[              honoka] online\n")
        self.assertTrue(serial_record(startup, "[shell] input-ready"))
        self.assertFalse(shell_ready(startup))
        self.assertTrue(shell_ready(startup + "[               shell] input-ready\n"))

    def test_interleaved_handoff_requires_the_whole_message(self):
        expected = "[               shell] input-ready"
        start = "[              honoka] online\n"
        partial = start + "0".join(expected[:-1])
        self.assertFalse(shell_ready(partial))
        self.assertTrue(shell_ready(partial + "0y"))

    def test_exact_marker_before_other_cpu_logs(self):
        self.assertTrue(shell_ready("[shell] input-ready\n[              honoka] online\n"))
        self.assertFalse(shell_ready("[shell] start input-init\n"))
