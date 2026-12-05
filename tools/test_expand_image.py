import importlib.util
from pathlib import Path
import plistlib
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import zlib

SPEC = importlib.util.spec_from_file_location("expand_image", Path(__file__).with_name("expand-image.py"))
grow = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(grow)


class ExpandImageTests(unittest.TestCase):
    def test_target_capacity_uses_diskutil_whole_disk_attribute_without_writing(self):
        info = {"WholeDisk": True, "DeviceBlockSize": 512, "TotalSize": 32 * 1024 ** 3}
        with patch.object(grow.sys, "platform", "darwin"), \
                patch.object(grow.subprocess, "check_output", return_value=plistlib.dumps(info)) as query:
            self.assertEqual(grow.device_size("/dev/disk-test"), info["TotalSize"])
            query.assert_called_once_with(["diskutil", "info", "-plist", "/dev/disk-test"])
        for invalid in [{**info, "WholeDisk": False}, {**info, "DeviceBlockSize": 4096}]:
            with patch.object(grow.sys, "platform", "darwin"), \
                    patch.object(grow.subprocess, "check_output", return_value=plistlib.dumps(invalid)):
                with self.assertRaises(ValueError):
                    grow.device_size("/dev/disk-test")

    def test_grows_ext2_gpt_and_backup_preserving_payload_and_source(self):
        with tempfile.TemporaryDirectory(prefix="nanami-grow-test-") as directory:
            directory = Path(directory)
            filesystem = directory / "rootfs"
            with filesystem.open("wb") as image:
                image.truncate(16 * 1024 * 1024)
            subprocess.run([grow.tool("mke2fs"), "-q", "-t", "ext2", "-b", "4096", str(filesystem)], check=True)
            payload = directory / "payload"
            payload.write_bytes(b"Nanami filesystem data\n" * 4096)
            subprocess.run([grow.tool("debugfs"), "-w", "-R", f"write {payload} /payload", str(filesystem)], check=True)
            image_path = directory / "original.img"
            sectors = 40 * 1024 * 1024 // 512
            first = 4096
            last = first + filesystem.stat().st_size // 512 - 1
            entries = bytearray(128 * 128)
            entries[:16] = bytes.fromhex("28732ac11ff8d211ba4b00a0c93ec93b")
            struct.pack_into("<QQ", entries, 32, 2048, first - 1)
            entries[128:144] = grow.ROOT_GUID
            entries[144:160] = bytes(range(16))
            struct.pack_into("<QQ", entries, 160, first, last)
            header = bytearray(512)
            header[:8] = b"EFI PART"
            struct.pack_into("<II", header, 8, 0x10000, 92)
            struct.pack_into("<Q", header, 40, 34)
            header[56:72] = b"nanami-test-guid"
            struct.pack_into("<II", header, 80, 128, 128)
            esp = bytes(range(256)) * 16
            with image_path.open("w+b") as image:
                image.truncate(sectors * 512)
                image.seek(510)
                image.write(b"\x55\xaa")
                for lba, data in [
                    (1, grow.finish_header(header, 1, sectors - 1, sectors - 34, 2, entries)),
                    (2, entries), (sectors - 33, entries),
                    (sectors - 1, grow.finish_header(header, sectors - 1, 1, sectors - 34, sectors - 33, entries)),
                    (2048, esp),
                ]:
                    image.seek(lba * 512)
                    image.write(data)
                image.seek(first * 512)
                with filesystem.open("rb") as rootfs:
                    grow.sparse_copy(rootfs, image, filesystem.stat().st_size)
            with image_path.open("rb") as image:
                original_crc = zlib.crc32(image.read())
            output = directory / "expanded.img"
            grow.expand(image_path, output, 96 * 1024 * 1024)
            with image_path.open("rb") as image:
                self.assertEqual(zlib.crc32(image.read()), original_crc)
            with output.open("rb") as image:
                image.seek(446)
                protective_mbr = image.read(16)
                self.assertEqual(protective_mbr[1:8], b"\x00\x02\x00\xee\xff\xff\xff")
                self.assertEqual(struct.unpack_from("<II", protective_mbr, 8),
                                 (1, 96 * 1024 * 1024 // 512 - 1))
                primary = grow.read_header(image, 1)
                new_backup = 96 * 1024 * 1024 // 512 - 1
                grow.read_header(image, new_backup)
                self.assertEqual(struct.unpack_from("<Q", primary, 32)[0], new_backup)
                image.seek(2 * 512)
                grown_entries = image.read(len(entries))
                self.assertEqual(grown_entries[:168], entries[:168])
                root_last = struct.unpack_from("<Q", grown_entries, 168)[0]
                self.assertEqual(root_last, new_backup - 33)
                image.seek(2048 * 512)
                self.assertEqual(image.read(len(esp)), esp)
                image.seek(first * 512 + 1024)
                superblock = image.read(1024)
                self.assertGreater(struct.unpack_from("<I", superblock, 4)[0], 16 * 1024 * 1024 // 4096)
                image.seek(first * 512)
                with filesystem.open("wb") as rootfs:
                    size = (root_last - first + 1) * 512
                    rootfs.truncate(size)
                    grow.sparse_copy(image, rootfs, size)
            subprocess.run([grow.tool("e2fsck"), "-f", "-n", str(filesystem)], check=True)
            recovered = directory / "recovered"
            subprocess.run([grow.tool("debugfs"), "-R", f"dump /payload {recovered}", str(filesystem)], check=True)
            self.assertEqual(recovered.read_bytes(), payload.read_bytes())
            with self.assertRaises(ValueError):
                grow.expand(image_path, output, 128 * 1024 * 1024)
            with self.assertRaises(ValueError):
                grow.expand(image_path, image_path, 128 * 1024 * 1024)
            with image_path.open("r+b") as image:
                image.seek(2 * 512 + 100)
                image.write(b"\xff")
            invalid = directory / "invalid.img"
            with self.assertRaisesRegex(ValueError, "CRC"):
                grow.expand(image_path, invalid, 96 * 1024 * 1024)
            self.assertFalse(invalid.exists())


if __name__ == "__main__":
    unittest.main()
