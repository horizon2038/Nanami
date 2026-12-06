import base64
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import plistlib
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("expand_usb", Path(__file__).with_name("expand-usb.py"))
grow = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = grow
SPEC.loader.exec_module(grow)


def fixture(directory, block_size=4096, group_blocks=None, plain=False):
    """A small image already flashed into a larger, fixed-capacity test disk."""
    filesystem = directory / "rootfs"
    with filesystem.open("wb") as stream:
        stream.truncate(16 * 1024**2)
    command = [grow.tool("mke2fs"), "-q", "-t", "ext2", "-b", str(block_size)]
    if group_blocks:
        command += ["-g", str(group_blocks)]
    if plain:
        command += ["-O", "none,filetype", "-I", "128"]
    subprocess.run([*command, str(filesystem)], check=True)
    payload = directory / "payload"
    payload.write_bytes(b"Nanami filesystem data\n" * 4096)
    subprocess.run([grow.tool("debugfs"), "-w", "-R", f"write {payload} /payload", str(filesystem)],
                   check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    capacity = 96 * 1024**2
    old_sectors = 40 * 1024**2 // grow.SECTOR
    first = 4096
    last = first + filesystem.stat().st_size // grow.SECTOR - 1
    entries = bytearray(128 * 128)
    entries[:16] = grow.EFI_GUID
    entries[16:32] = bytes(range(16))
    struct.pack_into("<QQ", entries, 32, 2048, first - 1)
    entries[128:144] = grow.ROOT_GUID
    entries[144:160] = bytes(range(16, 32))
    struct.pack_into("<QQ", entries, 160, first, last)
    header = bytearray(grow.SECTOR)
    header[:8] = b"EFI PART"
    struct.pack_into("<II", header, 8, 0x10000, 92)
    struct.pack_into("<Q", header, 40, 34)
    header[56:72] = b"nanami-test-guid"
    struct.pack_into("<II", header, 80, 128, 128)
    mbr = bytearray(grow.SECTOR)
    mbr[447:454] = b"\x00\x02\x00\xee\xff\xff\xff"
    struct.pack_into("<II", mbr, 454, 1, old_sectors - 1)
    mbr[510:512] = b"\x55\xaa"
    disk = directory / "disk.img"
    with disk.open("w+b") as stream:
        stream.truncate(capacity)
        for lba, data in [
            (0, mbr),
            (1, grow.finish_header(header, 1, old_sectors - 1, old_sectors - 34, 2, entries)),
            (2, entries), (old_sectors - 33, entries),
            (old_sectors - 1, grow.finish_header(header, old_sectors - 1, 1, old_sectors - 34,
                                              old_sectors - 33, entries)),
            (2048, b"EFI sentinel" * 100),
        ]:
            grow.write_at(stream, lba * grow.SECTOR, data)
        grow.write_at(stream, first * grow.SECTOR, filesystem.read_bytes())
    return disk, filesystem, payload, capacity


class ExpandUsbTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="nanami-usb-test-")
        self.addCleanup(self.temp.cleanup)
        self.directory = Path(self.temp.name)
        self.disk, self.filesystem, self.payload, self.capacity = fixture(self.directory)

    def layout(self):
        with self.disk.open("rb") as stream:
            return grow.read_layout(stream, self.capacity)

    def test_gpt_growth_keeps_capacity_efi_root_data_and_identifiers(self):
        before = self.layout()
        with self.disk.open("rb") as stream:
            efi = grow.read_at(stream, 2048 * 512, 1200)
            root = grow.read_at(stream, before.root_first * 512, self.filesystem.stat().st_size)
        backup = self.directory / "gpt.json"
        with self.disk.open("r+b", buffering=0) as stream:
            grow.backup_metadata(stream, before, backup, "/dev/disk-test")
            grow.write_gpt(stream, before)
        after = self.layout()
        self.assertEqual(self.disk.stat().st_size, self.capacity)
        self.assertEqual(after.root_first, before.root_first)
        self.assertEqual(after.root_last, self.capacity // 512 - 34)
        self.assertEqual(after.entries[:168], before.entries[:168])
        self.assertEqual(after.header[56:72], before.header[56:72])
        self.assertLess(backup.stat().st_size, 64 * 1024)
        saved = json.loads(backup.read_text())
        self.assertEqual(base64.b64decode(saved["regions"][0]["base64"]), before.mbr)
        with self.disk.open("rb") as stream:
            self.assertEqual(grow.read_at(stream, 2048 * 512, len(efi)), efi)
            self.assertEqual(grow.read_at(stream, after.root_first * 512, len(root)), root)
        self.assertEqual(struct.unpack_from("<I", after.mbr, 458)[0], self.capacity // 512 - 1)

    def test_crc_and_unsupported_features_are_rejected_before_any_write(self):
        with self.disk.open("r+b") as stream:
            stream.seek(2 * 512 + 100)
            stream.write(b"\xff")
        with self.assertRaisesRegex(ValueError, "CRC"):
            self.layout()
        self.disk, _, _, _ = fixture(self.directory)
        root = self.layout().root_first * 512
        with self.disk.open("r+b") as stream:
            stream.seek(root + 1024 + 96)
            stream.write(struct.pack("<I", 0x40))  # extents: not ext2
        with self.assertRaisesRegex(ValueError, "ext3/ext4"):
            self.layout()

    def test_raw_gpt_sync_failure_preserves_the_original_primary_table(self):
        before = self.layout()
        with self.disk.open("r+b", buffering=0) as stream, \
                patch.object(grow.stat, "S_ISCHR", return_value=True), \
                patch.object(grow.fcntl, "ioctl", side_effect=OSError("cache sync failed")) as sync:
            with self.assertRaisesRegex(OSError, "cache sync failed"):
                grow.write_gpt(stream, before)
            sync.assert_called_once_with(stream.fileno(), grow.DKIOCSYNCHRONIZECACHE)
        self.assertEqual(self.layout(), before)

    def test_preview_does_not_unmount_write_or_create_backup(self):
        before = self.layout()
        with patch.object(grow, "inspect_device", return_value=("/dev/disk-test", str(self.disk), self.capacity)), \
                patch.object(grow.stat, "S_ISCHR", return_value=True), \
                patch.object(grow.subprocess, "run") as run, \
                patch.object(grow, "backup_metadata") as backup, \
                contextlib.redirect_stdout(io.StringIO()):
            grow.expand_device("/dev/disk-test")
        run.assert_not_called()
        backup.assert_not_called()
        self.assertEqual(self.layout(), before)

    def test_failed_fsck_leaves_partition_table_unchanged(self):
        before = self.layout()
        backup = self.directory / "saved.json"
        with patch.object(grow, "inspect_device", return_value=("/dev/disk-test", str(self.disk), self.capacity)), \
                patch.object(grow.stat, "S_ISCHR", return_value=True), \
                patch.object(grow.os, "geteuid", return_value=0), \
                patch.object(grow, "tool", side_effect=lambda name: name), \
                patch.object(grow, "check_unmounted"), \
                patch.object(grow, "check_unused"), \
                patch.object(grow, "verify_raw_io"), \
                patch.object(grow, "raw_io_environment", return_value=contextlib.nullcontext({})), \
                patch.object(grow.subprocess, "run") as run, \
                patch.object(grow, "run_fsck", side_effect=ValueError("damaged filesystem")), \
                contextlib.redirect_stdout(io.StringIO()):
            with self.assertRaisesRegex(ValueError, "damaged"):
                grow.expand_device("/dev/disk-test", True, backup)
        run.assert_called_once_with(["diskutil", "unmountDisk", "/dev/disk-test"], check=True)
        self.assertTrue(backup.is_file())
        self.assertEqual(self.layout(), before)

    def test_active_resize_and_missing_sync_helper_are_refused(self):
        with patch.object(grow.subprocess, "run", return_value=subprocess.CompletedProcess(
                [], 0, stdout=b"54165\n", stderr=b"")):
            with self.assertRaisesRegex(ValueError, "still open"):
                grow.check_unused("/dev/disk99", "/dev/rdisk99")
        with patch.object(grow.subprocess, "run", return_value=subprocess.CompletedProcess(
                [], 1, stdout=b"", stderr=b"usage only")) as probe:
            with self.assertRaisesRegex(ValueError, "not loaded"):
                grow.verify_raw_io(["resize2fs"], {})
            self.assertEqual(probe.call_args.args[0], ["resize2fs"])

    def test_device_validation_and_nested_mounts(self):
        info = {"WholeDisk": True, "Internal": False, "Writable": True,
                "DeviceBlockSize": 512, "DeviceIdentifier": "disk99",
                "DeviceNode": "/dev/disk99", "TotalSize": 32 * 1024**3}
        with patch.object(grow.sys, "platform", "darwin"), patch.object(grow, "disk_info", return_value=info):
            self.assertEqual(grow.inspect_device("/dev/rdisk99"),
                             ("/dev/disk99", "/dev/rdisk99", info["TotalSize"]))
            for device in ["/dev/disk99s2", str(self.disk), "/dev/disk0;echo"]:
                with self.assertRaises(ValueError):
                    grow.inspect_device(device)
        for field, value in [("WholeDisk", False), ("Internal", True), ("Writable", False),
                             ("DeviceBlockSize", 4096), ("DeviceIdentifier", "disk0"),
                             ("DeviceNode", "/dev/disk0"), ("TotalSize", 513)]:
            with patch.object(grow.sys, "platform", "darwin"), \
                    patch.object(grow, "disk_info", return_value={**info, field: value}):
                with self.assertRaises(ValueError, msg=field):
                    grow.inspect_device("/dev/disk99")
        self.assertTrue(grow.has_mounts({"AllDisksAndPartitions": [{"Partitions": [{"MountPoint": "/Volumes/USB"}]}]}))
        self.assertFalse(grow.has_mounts({"AllDisksAndPartitions": [{"Partitions": [{}]}]}))

    @unittest.skipUnless(sys.platform == "darwin" and os.environ.get("NANAMI_USB_DEVICE_TEST") == "1",
                         "opt-in test using a new, disposable macOS disk-image device")
    def test_resize_on_owned_raw_device_keeps_image_size_and_payload(self):
        for block_size, group_blocks, plain in [(4096, None, False), (1024, 1024, False), (1024, 1024, True)]:
            with self.subTest(block_size=block_size):
                self.disk, self.filesystem, self.payload, self.capacity = fixture(
                    self.directory, block_size, group_blocks, plain)
                self.resize_owned_device()
                if group_blocks:
                    with self.disk.open("rb") as stream:
                        layout = grow.read_layout(stream, self.capacity)
                        sb = grow.read_at(stream, layout.root_first * 512 + 1024, 1024)
                    first = struct.unpack_from("<I", sb, 20)[0]
                    per_group = struct.unpack_from("<I", sb, 32)[0]
                    groups = (layout.blocks - first + per_group - 1) // per_group
                    self.assertGreater(groups, 32)
                    self.assertGreater(groups * 32, block_size)

    def resize_owned_device(self):
        attached = plistlib.loads(subprocess.check_output([
            "hdiutil", "attach", "-nomount", "-imagekey", "diskimage-class=CRawDiskImage",
            "-plist", str(self.disk),
        ]))
        nodes = [item["dev-entry"] for item in attached["system-entities"]
                 if grow.re.fullmatch(r"/dev/disk[0-9]+", item.get("dev-entry", ""))]
        self.assertEqual(len(nodes), 1)
        node = nodes[0]
        # Only operate on the disk just created from this test's own backing
        # file; never discover or select an existing USB/internal disk.
        images = plistlib.loads(subprocess.check_output(["hdiutil", "info", "-plist"]))["images"]
        owned = any(Path(item.get("image-path", "")).resolve() == self.disk.resolve()
                    and any(entity.get("dev-entry") == node for entity in item.get("system-entities", []))
                    for item in images)
        self.assertTrue(owned, "refuse to modify a device not backed by this fixture")
        try:
            # The OS still enforces raw-device access. Disk images attached by
            # the current user can be writable without elevating this test.
            real_run = subprocess.run
            barriers = []

            def checked_run(command, *args, **kwargs):
                if Path(command[0]).name == "resize2fs" and "-p" in command:
                    self.assertTrue(any(arg.startswith("/dev/rdisk") and "?offset=" in arg for arg in command))
                    self.assertEqual(kwargs["env"]["UNIX_IO_FORCE_BOUNCE"], "1")
                    kwargs["env"] = {**kwargs["env"], "NANAMI_E2FS_SYNC_TRACE": "1"}
                    kwargs["stdout"] = subprocess.PIPE
                    kwargs["stderr"] = subprocess.PIPE
                    result = real_run(command, *args, **kwargs)
                    self.assertIn(b"[e2fs-raw-io] disk cache sync: 0", result.stderr)
                    barriers.append(result.stderr.count(b"disk cache sync: 0"))
                    return result
                return real_run(command, *args, **kwargs)

            with patch.object(grow.os, "geteuid", return_value=0), \
                    patch.object(grow.subprocess, "run", side_effect=checked_run):
                grow.expand_device(node, True, self.directory / "metadata.json")
            self.assertTrue(barriers)
            with self.disk.open("rb") as stream:
                self.assertEqual(grow.read_at(stream, 2048 * 512, 1200), b"EFI sentinel" * 100)
        finally:
            subprocess.run(["hdiutil", "detach", node], check=True)
        self.assertEqual(self.disk.stat().st_size, self.capacity)
        layout = self.layout()
        self.assertGreater(layout.blocks, self.filesystem.stat().st_size // layout.block_size)
        # Read only the small test partition into its own verification file.
        # Production expansion never creates a filesystem/image copy.
        with self.disk.open("rb") as source, self.filesystem.open("wb") as destination:
            source.seek(layout.root_first * 512)
            remaining = layout.blocks * layout.block_size
            while remaining:
                data = source.read(min(1024**2, remaining))
                self.assertTrue(data)
                destination.write(data)
                remaining -= len(data)
        subprocess.run([grow.tool("e2fsck"), "-f", "-n", str(self.filesystem)], check=True)
        recovered = self.directory / "recovered"
        subprocess.run([grow.tool("debugfs"), "-R", f"dump /payload {recovered}", str(self.filesystem)], check=True)
        self.assertEqual(recovered.read_bytes(), self.payload.read_bytes())
        (self.directory / "metadata.json").unlink()


if __name__ == "__main__":
    unittest.main()
