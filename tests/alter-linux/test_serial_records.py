import unittest
from itertools import zip_longest

from serial_records import (DISPLAY_BENCH, boot_record, display_ready, headless_session_ready,
                            honoka_ready, serial_record, shell_ready)


class BootRecords(unittest.TestCase):
    terminal = "[terminal-service] service registered: terminal-service"
    registration = "[    terminal-service] service registered: terminal-service\n"
    loading = "[      system-manager] loading alter-linux path=/bin/alter-linux\n"

    def test_display_registration_during_shell_startup(self):
        shell = "[               shell] font init end heap-used=0x0 heap-rem=0x8fffe0 heap-total=0x8fffe0\n"
        ready = "[              honoka] display transactions ready kind=virtual\n"
        mixed = shell[:40] + "".join(a + b for a, b in zip_longest(shell[40:], ready, fillvalue=""))
        self.assertNotIn("display transactions ready kind=virtual", mixed)
        self.assertTrue(display_ready(mixed, "virtual"))
        self.assertFalse(display_ready(mixed, "framebuffer"))
        self.assertFalse(display_ready(mixed.rstrip(), "virtual"))
        self.assertFalse(display_ready(shell + ready.replace("virtual", "framebuffer"), "virtual"))
        self.assertTrue(display_ready("[honoka.perf] display transactions presented kind=virtual\n", "virtual"))

    def test_display_tag_interleaved_with_end_of_an_earlier_record(self):
        # The other writer's opening bracket occurred before the previous
        # newline. Only the Honoka opening bracket remains in this burst.
        mixed = ("[ 7 1 5 2   i o -   q u a nhtounmo=k6a5]5 3d6i\ns\n"
                 "play transactions ready kind=virtual\n")
        self.assertTrue(display_ready(mixed, "virtual"))
        self.assertFalse(display_ready(mixed, "framebuffer"))
        self.assertFalse(display_ready(mixed[:-1], "virtual"))
        self.assertFalse(display_ready(mixed.replace("play", "pl"), "virtual"))
        self.assertFalse(display_ready(mixed.replace("play", "[shell] play"), "virtual"))
        self.assertFalse(display_ready(mixed.replace("virtual", "virtual2"), "virtual"))

    def test_another_cpu_starts_a_tag_immediately_after_the_display_kind(self):
        # A tag began between "virtual" and Honoka's newline on four
        # vCPUs. A later framebuffer record can also match a subsequence.
        ready = "[              honoka] display transactions ready kind="
        rest = " \n [              honoka] framebuffer ready vaddr=0x1090d000\n"
        for name in ("virtual", "framebuffer", "native", "unknown"):
            for end in ("[\n", "[  \r\n", "[                    \n"):
                mixed = ready + name + end + rest
                self.assertTrue(display_ready(mixed, name))
                other = "virtual" if name != "virtual" else "framebuffer"
                self.assertFalse(display_ready(mixed, other))
        self.assertFalse(display_ready(ready + "virtual[  ", "virtual"))
        self.assertFalse(display_ready(ready + "virtual2[\n", "virtual"))
        self.assertFalse(display_ready(ready + "virtual2[\n", "virtual2"))

    def test_another_cpu_can_finish_an_earlier_word_after_the_display_kind(self):
        # "nd" belongs to Alter's "file-window-bytes" on an adjacent vCPU.
        mixed = ("[               alter] file-wiantum=65536\n"
                 "[              honoka] display transactions ready kind=virtualnd\no\n"
                 "w-[b y t   e s = 2 0 9 7 1 5 2h oinoo-kqau]a nGtPuUm =s6u5r5f3a6c\n"
                 "e\n ready (shared CPU/GPU canvas)\n"
                 "[              honoka] framebuffer ready vaddr=0x1090d000\n")
        self.assertTrue(display_ready(mixed, "virtual"))
        self.assertFalse(display_ready(mixed, "framebuffer"))

    def test_io_quantum_suffix_inside_display_kind(self):
        mixed = ("[               alter] file-window-bytes=2097152 io-quantum=65um=65536\n"
                 "[              honoka] display transactions ready 5k3i6n\nd\n=virtual\n")
        self.assertTrue(display_ready(mixed, "virtual"))
        self.assertFalse(display_ready(mixed, "framebuffer"))
        self.assertFalse(display_ready(mixed[:-1], "virtual"))
        self.assertFalse(display_ready(mixed.replace("3i", "3"), "virtual"))
        self.assertFalse(display_ready(mixed.replace("3i", "3i\n[other]"), "virtual"))
        self.assertFalse(display_ready(mixed.replace("3i", "3i error "), "virtual"))
        self.assertFalse(display_ready(mixed.replace("=virtual", "=framebuffer\n=virtual"), "virtual"))

    def test_registration_during_another_cpu_load(self):
        # AArch64 can interleave the two tags and the registration itself.
        mixed = "".join(a + b for a, b in zip_longest(
            self.loading[11:], self.registration, fillvalue=""))
        burst = self.loading[:11] + mixed
        self.assertNotIn("service registered: terminal-service", burst)
        self.assertTrue(boot_record(burst, self.terminal))
        self.assertFalse(boot_record(burst, "[alter] service registered: alter-linux"))
        self.assertFalse(boot_record(burst.split("\n")[0], self.terminal))

    def test_display_split_across_multiple_alter_registration_records(self):
        # Captured on four KVM vCPUs. Both Honoka lines share bytes
        # with the registration and buffer sizes of the two personalities.
        mixed = ("[               alter] service[  r e g i s t e r e d :  a l theorn-olkian]u xd\n"
                 "i[s p  l a y           alter] file-window-bytes=4194304 io-quantum=65536\n"
                 "[            tr a n saalctteri]o nsse rrveiacdey  rkegistered: alter-freebsd\n"
                 "[         i      nadl=tveirr]t ufaill\ne\n"
                 "-[wi  n          d o wh-obnyotkeas]= G2P0U9 7s1u5r2f iaoce- qrueaandtyu m(=s6h5a5r3e6d\n"
                 " \nCPU/GPU canvas)\n")
        self.assertTrue(display_ready(mixed, "virtual"))
        self.assertFalse(display_ready(mixed, "framebuffer"))
        self.assertFalse(display_ready(mixed[:-1], "virtual"))
        self.assertFalse(display_ready(mixed.replace("=tvei", "=tei"), "virtual"))
        self.assertFalse(display_ready(mixed.replace("CPU/GPU", "CPU"), "virtual"))
        self.assertFalse(display_ready(mixed.replace("nadl=", "nadl=framebuffer"), "virtual"))
        self.assertFalse(display_ready(mixed.replace("tr a n", " " * 512 + "tr a n"), "virtual"))
        surface = "[              honoka] GPU surface ready (shared CPU/GPU canvas)\n"
        ready = "[              honoka] display transactions ready kind=virtual2\n"
        self.assertFalse(display_ready(ready + surface, "virtual"))

    def test_framebuffer_dimensions_in_a_mixed_burst_do_not_select_the_backend(self):
        mixed = ("[         [              honoka] display transactions ready kind=virtu a  l \n \n"
                 " [a l t e r ]    s e r  v i cheo nroekgai]s teGrPeUd :s uraflatceer -rferaedeyb s(ds\n"
                 "h[a r e d   C P U   / G P U   caalntvears]) \nf\n"
                 "i[l e - w i n d o w - b y t e shon=o2k0a] frame9b7u1f5f2e ri or-eaqduya nvtaudmd=r6=505x3160\n"
                 "9\n0d000 bytes=0x7e9000 size=1920x1080 stride=7680 bpp=32\n")
        self.assertTrue(boot_record(mixed, "[honoka] display transactions ready kind=framebuffer"))
        self.assertFalse(display_ready(mixed, "framebuffer"))
        self.assertTrue(display_ready(mixed, "virtual"))
        self.assertFalse(display_ready(mixed.replace("G P U", ""), "virtual"))

    def test_first_writer_finishes_before_the_other_tag(self):
        line = "[               alter] service registered: alter-linux\n"
        record = "[alter] service registered: alter-linux"
        burst = line[:10] + "[      sys" + line[10:]
        self.assertTrue(boot_record(burst, record))
        self.assertTrue(boot_record(burst + "[               alter] file-window-bytes=4194304\n", record))
        self.assertFalse(boot_record(burst.replace("alter-linux", "alter-freebsd"), record))

    def test_one_registration_split_across_two_system_manager_messages(self):
        record = "[alter] service registered: alter-linux"
        burst = ("[          [      system-manager] loaded /nanami/session-list\n"
                 "     alter] service registered: alter-l[      system-manager] session summary ok=0 failed=0\n"
                 "inux\n")
        self.assertTrue(boot_record(burst, record))
        self.assertFalse(boot_record(burst[:-5], record))

    def test_aarch64_summary_with_alter_output_and_no_second_tag(self):
        # Four vCPUs. The second system-manager tag starts in column
        # zero while Alter is still printing its file window.
        text = ("[               alter] service registered:[  a l te r- l systienmu-xm\n"
                "anager[]          l oa d e  d a l/tenra] nfailmei-/sewsinsdowi-onb-ytleis=st\n"
                "[      system-ma4na1g94e30r4] session s umimoar-y qouk=an0tum =fai6le5d=5360\n\n")
        prefix = "[              negoto] online\n"
        self.assertTrue(headless_session_ready(prefix + text + "[other] ready\n"))
        for end in range(len(text)):
            self.assertFalse(headless_session_ready(prefix + text[:end]))
        for original, changed in [("5360", "5361"), ("=fai", "=fia"),
                                  ("94e3", "94x3"), ("=st", "=ts")]:
            self.assertFalse(headless_session_ready(prefix + text.replace(original, changed)))
        self.assertFalse(headless_session_ready(text.replace("service registered:", "service rejected:")))
        self.assertTrue(headless_session_ready("[system-manager] session summary ok=0 failed=0\n"))
        self.assertFalse(headless_session_ready("[system-manager] session summary ok=0 failed=1\n"))

    def test_incomplete_and_unrelated_records(self):
        self.assertTrue(boot_record(self.registration, self.terminal))
        self.assertTrue(boot_record(self.terminal + "\n", self.terminal))
        for end in range(len(self.registration)):
            self.assertFalse(boot_record(self.registration[:end], self.terminal))
        # A broad subsequence search could infer registration by joining
        # the network registration to the next service's loading line.
        lines = ("[    terminal-service] bootstrap\n"
                 "[          net-server] service registered: network-service\n"
                 "[      system-manager] loading terminal-service path=/bin/terminal-service\n")
        self.assertTrue(serial_record(lines, self.terminal))
        self.assertFalse(boot_record(lines, self.terminal))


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
