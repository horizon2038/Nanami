import tempfile
import unittest
from pathlib import Path

from venus_engine import IntelEngine


class EngineClients(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)
        # Build just the /proc tree used by clients(), without a real render node.
        self.engine = IntelEngine.__new__(IntelEngine)
        self.engine.qemu = self.root / "1"
        self.engine.pci = "0000:00:02.0"
        self.children(1, 1, "2 3")
        self.children(1, 4, "5")
        self.children(2, 2, "6 7")

    def children(self, pid, tid, pids):
        task = self.root / str(pid) / "task" / str(tid)
        task.mkdir(parents=True)
        (task / "children").write_text(pids)

    def client(self, pid, number, client, ns=123, pci="0000:00:02.0", driver="i915"):
        proc = self.root / str(pid)
        (proc / "fdinfo").mkdir(parents=True, exist_ok=True)
        (proc / "fd").mkdir(exist_ok=True)
        (proc / "maps").write_bytes(b"/tmp/\xff\n/usr/lib/libvulkan_intel.so\n")
        (proc / "fdinfo" / str(number)).write_text(
            f"drm-driver:\t{driver}\ndrm-pdev:\t{pci}\n"
            f"drm-client-id:\t{client}\ndrm-engine-render:\t{ns} ns\n")
        descriptor = proc / "fd" / str(number)
        descriptor.symlink_to("/dev/null")  # Character device in the test tree.
        return descriptor

    def test_only_selected_i915_clients_in_renderer_descendants(self):
        self.client(1, 8, 41)
        self.client(2, 9, 42)
        (self.root / "2/maps").write_bytes(b"libEGL.so\n")
        self.client(3, 5, 43, driver="other")
        self.client(3, 6, 44, pci="0000:01:00.0")
        self.client(5, 4, 45, ns=0)
        self.client(6, 7, 46)
        self.client(6, 8, 46)
        self.assertEqual(self.engine.clients(), {(5, 45): 0, (6, 46): 123})

    def test_skip_regular_files_and_tolerate_a_disappearing_fd(self):
        self.client(5, 9, 38)
        proc = self.root / "5"
        (proc / "fd/6").touch()
        (proc / "fdinfo/6").mkdir()  # Opening this entry as a file would fail.
        (proc / "fdinfo/7").symlink_to(proc / "gone")
        (proc / "fdinfo/8").write_bytes(b"name:\t/tmp/\xff\n")
        self.assertEqual(self.engine.clients(), {(5, 38): 123})

    def test_missing_task_and_descriptor_metadata(self):
        (self.root / "1/task/8").mkdir()
        self.client(5, 9, 38).unlink()
        self.assertEqual(self.engine.clients(), {(5, 38): 123})
        (self.root / "1/task/4/children").unlink()
        self.assertEqual(self.engine.clients(), {})

    def test_only_new_client_with_observed_progress_counts(self):
        self.client(3, 6, 7)
        self.engine.baseline = self.engine.clients()
        self.engine.first, self.engine.peak = {}, {}
        self.engine._error = None
        self.client(5, 9, 8)
        self.engine.observe_new()
        self.assertEqual(self.engine.active_clients(), 0)
        for pid, number in [(3, 6), (5, 9)]:
            fdinfo = self.root / str(pid) / "fdinfo" / str(number)
            fdinfo.write_text(fdinfo.read_text().replace("123 ns", "456 ns"))
        self.engine.observe_new()
        self.assertEqual(self.engine.active_clients(), 1)
        self.assertEqual(self.engine.peak, {(5, 8): 456})


if __name__ == "__main__":
    unittest.main()
