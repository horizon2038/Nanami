"""Check the link probe used by the freestanding Intel drivers."""
import importlib.util
from pathlib import Path
import unittest


server = Path(__file__).resolve().parents[2] / "nanami/servers/core-services/intel-graphics-server"
spec = importlib.util.spec_from_file_location("intel_link", server / "mesa/native/link.py")
intel_link = importlib.util.module_from_spec(spec)
spec.loader.exec_module(intel_link)


class IntelToolchainTests(unittest.TestCase):
    archives = ["/cache/" + name for name in ("libc++abi.a", "libc++.a", "libunwind.a", "libcompiler_rt.a")]
    probe = "ld.lld -o '/build directory/toolchain' " + " ".join(archives)
    output = Path("/build directory/toolchain")

    def test_cold_and_warm_runtime_caches(self):
        startup = "ld.lld -r -o /cache/crt1.o /cache/start.o\n"
        for trace in (self.probe, startup + self.probe, self.probe + "\n" + startup):
            self.assertEqual(intel_link.toolchain_archives(trace, self.output), self.archives)

    def test_reject_ambiguous_or_incomplete_runtime(self):
        for trace in ("ld.lld -r -o /cache/crt1.o", self.probe + "\n" + self.probe,
                      self.probe.replace(self.archives[0], ""), self.probe + " /other/libc++.a"):
            with self.assertRaises(ValueError):
                intel_link.toolchain_archives(trace, self.output)
