"""Exercise incremental builds on disposable disks, with no network, mount or VM."""
import hashlib
import json
from pathlib import Path
import plistlib
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

import build
import update


class UpdateOptions(unittest.TestCase):
    def test_update_requires_no_tar_or_guest_recipe(self):
        with tempfile.TemporaryDirectory() as directory:
            options = ["update", "--offline", "--output", directory, "--app", "alter-linux",
                       "--app", "negoto", "--cache-dir", directory, "--builder", "docker"]
            with mock.patch.object(update, "update_disk") as run, \
                    mock.patch.object(build, "assemble", side_effect=AssertionError), \
                    mock.patch.object(build, "bootstrap", side_effect=AssertionError):
                build.main(options)
            output, apps, checksum, env = run.call_args.args
            self.assertEqual(output, Path(directory))
            self.assertEqual(apps, ["alter-linux", "negoto"])
            self.assertFalse(checksum)
            self.assertEqual(env["CARGO_NET_OFFLINE"], "true")
            self.assertEqual(env["NANAMI_BUILD_BACKEND"], "docker")
            for flags in (["disk"], ["disk", "--app", "alter-linux"], ["update", "--with-browsers"],
                          ["update", "--with-tests"], ["update", "--size-mib", "4096"]):
                with self.assertRaises(SystemExit), mock.patch("sys.stderr"):
                    build.arguments([*flags, "--output", directory])

    def test_macos_uses_one_lock_and_rejects_attached_images(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(sys, "platform", "darwin"), \
                mock.patch.object(update.fcntl, "flock", side_effect=AssertionError), \
                mock.patch.object(update.subprocess, "check_output") as info:
            image = Path(directory) / "test.img"
            with image.open("w+b") as disk:
                info.return_value = plistlib.dumps({"images": []})
                update.lock_image(image, disk)
            with image.open("r+b") as disk:
                info.return_value = plistlib.dumps({"images": [{"image-path": str(image)}]})
                with self.assertRaisesRegex(ValueError, "detach"):
                    update.lock_image(image, disk)

    def test_targeted_build_omits_boot_and_shared_trees(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(update.subprocess, "run") as run, \
                mock.patch.object(update, "native_files"):
            env = {"CARGO_NET_OFFLINE": "true", "LINUX_ROOTFS_DIR": "unexpected"}
            for apps in (["alter-linux"], []):
                update.compile_native(Path(directory), apps, {"graphics": "auto"}, env)
                cmd = run.call_args.args[0]
                self.assertEqual(cmd[2], "apps" if apps else "build")
                self.assertEqual("--output-image" in cmd, not apps)
                self.assertEqual("--rootfs-app" in cmd, bool(apps))
                self.assertIn("--graphics", cmd)
                self.assertIn("--offline", cmd)
                self.assertNotIn("--linux-rootfs-tar", cmd)
                self.assertNotIn("LINUX_ROOTFS_DIR", run.call_args.kwargs["env"])


class UpdateDisk(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        for name in ("debugfs", "e2image", "e2fsck", "mke2fs"):
            try:
                update.tool(name)
            except ValueError as error:
                raise unittest.SkipTest(str(error)) from error

    def setUp(self):
        # Reuse the USB tests' real, checksummed GPT and plain 16 MiB ext2.
        with mock.patch.object(sys, "path", [str(build.REPO), *sys.path]):
            from tools.test_expand_usb import fixture
        tmp = tempfile.TemporaryDirectory(prefix="update with spaces ")
        self.addCleanup(tmp.cleanup)
        self.output = Path(tmp.name)
        disk, root, payload, capacity = fixture(self.output, plain=True)
        self.disk = disk.rename(self.output / update.NAME)
        self.fs = f"{self.disk}?offset={4096 * 512}"
        self.journal = self.output / ".nanami-update.undo"
        self.sums = self.output / "SHA256SUMS"
        self.marker = payload.read_bytes()
        self.options = ["update", "--output", str(self.output), "--offline", "--app", "alter-linux"]
        (self.output / "manifest.json").write_text(json.dumps({
            "graphics": "auto", "suite": "trixie", "architecture": "amd64",
            "disk_size_bytes": capacity, "rootfs_size_mib": root.stat().st_size // 1024**2}))
        update.debugfs(self.fs, 'set_super_value volume_name "Nanami ext2"\n'
                      'mkdir /bin\nmkdir /alter\nmkdir /alter/linux\nwrite payload /alter/linux/keep\n'
                      'write payload /bin/alter-linux\nwrite payload /bin/negoto\n', self.output)
        self.sums.write_text(f"{self.digest()}  {update.NAME}\n")

    def digest(self):
        with self.disk.open("rb") as stream:
            return hashlib.file_digest(stream, "sha256").hexdigest()

    def patch(self, data, *args):
        with mock.patch.object(update, "compile_native", return_value={"/bin/alter-linux": (0o100755, data)}):
            build.main([*self.options, *args])

    def test_larger_then_smaller_binary_and_noop(self):
        # Cross both the single and double indirect boundaries and leave holes.
        large = (b"x" * 4096 + bytes(4096)) * 625 + b"tail"
        self.patch(large)
        self.assertFalse(self.sums.exists())
        self.assertEqual(update.debugfs(self.fs, "cat /bin/alter-linux"), large)
        stamp = self.disk.stat().st_mtime_ns
        with mock.patch.object(update, "root_changes", side_effect=AssertionError):
            self.patch(large)
        self.assertEqual(self.disk.stat().st_mtime_ns, stamp)
        self.patch(b"small", "--checksum")
        self.assertEqual(self.sums.read_text(), f"{self.digest()}  {update.NAME}\n")
        self.assertEqual(update.debugfs(self.fs, "cat /bin/alter-linux"), b"small")
        self.assertEqual(update.entries(self.fs, "/bin")["alter-linux"], (0o100755, 0, 0, 5))
        self.assertEqual(update.debugfs(self.fs, "cat /bin/negoto"), self.marker)
        self.assertEqual(update.debugfs(self.fs, "cat /alter/linux/keep"), self.marker)
        self.assertFalse(self.journal.exists())


    def test_retired_service_removed_only_by_full_update(self):
        update.debugfs(self.fs, 'write payload /bin/posix-server\n', self.output)
        self.patch(b"changed")
        self.assertEqual(update.debugfs(self.fs, "cat /bin/posix-server"), self.marker)
        files = {"/bin/alter-linux": (0o100755, b"changed")}
        with mock.patch.object(update, "compile_native", side_effect=lambda *_: files.copy()), \
                mock.patch.object(update, "efi_changes", return_value={}):
            build.main(self.options[:-2])
            self.assertNotIn("posix-server", update.entries(self.fs, "/bin"))
            self.assertEqual(update.debugfs(self.fs, "cat /bin/negoto"), self.marker)
            self.assertEqual(update.debugfs(self.fs, "cat /alter/linux/keep"), self.marker)
            with mock.patch.object(update, "root_changes", side_effect=AssertionError):
                build.main(self.options[:-2])
        self.assertFalse(self.journal.exists())

    def test_failed_write_restores_original_disk_and_checksum(self):
        old = self.digest()
        save = update.gpt.write_at
        positions = []

        def interrupt(stream, pos, data):
            positions.append(pos)
            if len(positions) == 3:
                raise OSError("failed write")
            save(stream, pos, data)

        with mock.patch.object(update.gpt, "write_at", side_effect=interrupt), \
                self.assertRaisesRegex(OSError, "failed write"):
            self.patch(b"replacement" * 3000)
        self.assertGreater(len(positions), 3)
        self.assertEqual(self.digest(), old)
        self.assertIn(old, self.sums.read_text())
        self.assertFalse(self.journal.exists())

    def test_interrupted_update_recovers_before_compiling(self):
        old = self.digest()
        with self.disk.open("r+b") as stream:
            offset = 1024 * 1024
            changes = {offset: b"a" * 4096, offset + 4096: b"b" * 4096}
            update.prepare_undo(stream, self.journal, changes)
            update.gpt.write_at(stream, offset, changes[offset])
        with mock.patch.object(update, "compile_native", side_effect=RuntimeError("stopped")), \
                self.assertRaisesRegex(RuntimeError, "stopped"):
            build.main(self.options)
        self.assertFalse(self.journal.exists())
        self.assertEqual(self.digest(), old)

    def test_recovery_refuses_conflicting_writes(self):
        with self.disk.open("r+b") as stream:
            pos = 1024 * 1024
            update.prepare_undo(stream, self.journal, {pos: bytes(4096)})
            update.gpt.write_at(stream, pos, b"modified independently")
        old = self.digest()
        with self.assertRaisesRegex(ValueError, "disk changed"):
            self.patch(b"replacement")
        self.assertEqual(self.digest(), old)
        self.assertTrue(self.journal.is_file())

    def test_debugfs_error_before_commit_and_link_refusal(self):
        old = self.digest()
        # A read-only path lookup failure still returns exit status zero in debugfs.
        with self.assertRaisesRegex(ValueError, "debugfs failed"):
            update.debugfs(self.fs, "cat /bin/missing")
        with mock.patch.object(update, "root_changes", side_effect=ValueError("bad staging")), \
                self.assertRaisesRegex(ValueError, "bad staging"):
            self.patch(b"broken")
        self.assertEqual(self.digest(), old)
        update.debugfs(self.fs, "rm /bin/alter-linux\nsymlink /bin/alter-linux /alter/linux/keep\n", self.output)
        with self.assertRaisesRegex(ValueError, "non-regular"):
            self.patch(b"refuse")
        self.assertEqual(update.debugfs(self.fs, "cat /alter/linux/keep"), self.marker)

    def test_efi_update_ignores_time_but_installs_changed_data(self):
        offset = 1024 * 1024
        bpb = bytearray(512)
        struct.pack_into("<HBHB", bpb, 11, 512, 1, 2, 2)
        struct.pack_into("<I", bpb, 36, 3)
        bpb[82:90] = b"FAT32   "
        bpb[510:] = b"\x55\xaa"
        with self.disk.open("r+b") as stream:
            update.gpt.write_at(stream, offset, bpb)
            update.gpt.write_at(stream, offset + 4096, b"INIT    ELF" + bytes(21))
        boot = self.output / "boot.img"
        shutil.copyfile(self.disk, boot)
        with boot.open("r+b") as stream:
            update.gpt.write_at(stream, offset + 4096 + 13, b"\x01\x02")
        with self.disk.open("rb") as stream:
            layout = update.gpt.read_layout(stream, self.disk.stat().st_size)
            self.assertFalse(update.efi_changes(stream, layout, boot))
            with boot.open("r+b") as new:
                update.gpt.write_at(new, offset + 4096 + 28, b"size")
                update.gpt.write_at(new, offset + 8192, b"payload")
            self.assertEqual(set(update.efi_changes(stream, layout, boot)), {offset + 4096, offset + 8192})

    def test_busy_or_invalid_image_is_rejected_before_build(self):
        with mock.patch.object(update, "compile_native", side_effect=AssertionError):
            # Hold a QEMU-style byte range in a different process. POSIX record
            # locks owned by this test process would not conflict with lockf.
            holder = ("import fcntl, sys\n"
                      "disk = open(sys.argv[1], 'rb')\n"
                      "fcntl.lockf(disk, fcntl.LOCK_SH, 1, 100)\n"
                      "print('ready', flush=True)\n"
                      "sys.stdin.read(1)\n")
            with subprocess.Popen([sys.executable, "-c", holder, self.disk],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE) as process:
                self.assertEqual(process.stdout.readline(), b"ready\n")
                with self.assertRaisesRegex(ValueError, "in use"):
                    build.main(self.options)
            with self.disk.open("r+b") as stream:
                update.gpt.write_at(stream, 512 + 16, b"fail")
            with self.assertRaisesRegex(ValueError, "GPT header CRC"):
                build.main(self.options)
            real = self.disk.rename(self.output / "other")
            self.disk.symlink_to(real)
            with self.assertRaisesRegex(ValueError, "regular"):
                build.main(self.options)
