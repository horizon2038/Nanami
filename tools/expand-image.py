#!/usr/bin/env python3
"""Grow a Nanami GPT/ext2 image before dd. Never writes to a physical device."""
import argparse
import errno
import os
from pathlib import Path
import plistlib
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib

SECTOR = 512
ROOT_GUID = bytes.fromhex("616e616e696d534fa0004e414e414d49")


def tool(name):
    found = shutil.which(name)
    if found:
        return found
    for prefix in ("/opt/homebrew", "/usr/local"):
        candidate = Path(prefix) / "opt/e2fsprogs/sbin" / name
        if candidate.is_file():
            return str(candidate)
    raise ValueError(f"{name} is required (macOS: brew install e2fsprogs)")


def sparse_copy(source, destination, size):
    remaining = size
    while remaining:
        if hasattr(os, "SEEK_DATA"):
            current = source.tell()
            try:
                data_start = os.lseek(source.fileno(), current, os.SEEK_DATA)
            except OSError as error:
                if error.errno == errno.ENXIO:
                    data_start = current + remaining
                elif error.errno in (errno.EINVAL, errno.ENOTSUP):
                    data_start = current
                else:
                    raise
            if data_start > current:
                skipped = min(remaining, data_start - current)
                source.seek(current + skipped)
                destination.seek(skipped, os.SEEK_CUR)
                remaining -= skipped
                continue
            source.seek(current)
        data = source.read(min(1024 * 1024, remaining))
        if not data:
            raise ValueError("unexpected end of image")
        if data.count(0) == len(data):
            destination.seek(len(data), os.SEEK_CUR)
        else:
            destination.write(data)
        remaining -= len(data)


def read_header(image, lba):
    image.seek(lba * SECTOR)
    header = bytearray(image.read(SECTOR))
    if len(header) != SECTOR or header[:8] != b"EFI PART":
        raise ValueError("not a 512-byte-sector GPT image")
    size, crc = struct.unpack_from("<II", header, 12)
    if not 92 <= size <= SECTOR:
        raise ValueError("invalid GPT header size")
    struct.pack_into("<I", header, 16, 0)
    if zlib.crc32(header[:size]) != crc or struct.unpack_from("<Q", header, 24)[0] != lba:
        raise ValueError("invalid GPT header CRC or location")
    return header


def finish_header(header, current, backup, last_usable, entries_lba, entries):
    result = bytearray(header)
    struct.pack_into("<QQ", result, 24, current, backup)
    struct.pack_into("<Q", result, 48, last_usable)
    struct.pack_into("<Q", result, 72, entries_lba)
    struct.pack_into("<I", result, 88, zlib.crc32(entries))
    struct.pack_into("<I", result, 16, 0)
    size = struct.unpack_from("<I", result, 12)[0]
    struct.pack_into("<I", result, 16, zlib.crc32(result[:size]))
    return result


def expand(source_path, output_path, size_bytes):
    fsck, resize = tool("e2fsck"), tool("resize2fs")
    source_path, output_path = Path(source_path), Path(output_path)
    if not source_path.is_file() or source_path.resolve() == output_path.resolve():
        raise ValueError("source must be a regular image; output must be a different file")
    if output_path.exists() or output_path.is_symlink():
        raise ValueError("output already exists; it will not be overwritten")
    if size_bytes % SECTOR or size_bytes <= source_path.stat().st_size:
        raise ValueError("new size must be sector-aligned and larger than the source image")
    with source_path.open("rb") as source:
        header = read_header(source, 1)
        backup_lba, first_usable = struct.unpack_from("<QQ", header, 32)
        if backup_lba != source_path.stat().st_size // SECTOR - 1:
            raise ValueError("source GPT backup is not at the end of the image")
        backup = read_header(source, backup_lba)
        if backup[56:72] != header[56:72] or struct.unpack_from("<Q", backup, 32)[0] != 1:
            raise ValueError("inconsistent backup GPT")
        entries_lba, count, stride = struct.unpack_from("<QII", header, 72)
        if stride < 128 or stride % 128 or count == 0 or count * stride > 16 * 1024 * 1024:
            raise ValueError("invalid GPT entry array")
        source.seek(entries_lba * SECTOR)
        entries = bytearray(source.read(count * stride))
        if len(entries) != count * stride or zlib.crc32(entries) != struct.unpack_from("<I", header, 88)[0]:
            raise ValueError("invalid GPT entry array CRC")
        source.seek(struct.unpack_from("<Q", backup, 72)[0] * SECTOR)
        if source.read(len(entries)) != entries or backup[80:92] != header[80:92]:
            raise ValueError("inconsistent backup GPT entry array")
        roots = [offset for offset in range(0, len(entries), stride)
                 if entries[offset:offset + 16] == ROOT_GUID]
        if len(roots) != 1:
            raise ValueError("expected exactly one Nanami root partition")
        root = roots[0]
        first, old_last = struct.unpack_from("<QQ", entries, root + 32)
        if first < first_usable or old_last < first or old_last >= backup_lba:
            raise ValueError("invalid Nanami root partition bounds")
        for offset in range(0, len(entries), stride):
            if offset != root and any(entries[offset:offset + 16]):
                begin, end = struct.unpack_from("<QQ", entries, offset + 32)
                if begin < first_usable or begin > end or end >= first:
                    raise ValueError("Nanami root must be the last, non-overlapping partition")
        sectors = size_bytes // SECTOR
        table_sectors = (len(entries) + SECTOR - 1) // SECTOR
        last = sectors - table_sectors - 2
        root_bytes = (last - first + 1) * SECTOR
        with tempfile.NamedTemporaryFile(prefix="nanami-grow-", dir=output_path.parent) as filesystem:
            source.seek(first * SECTOR)
            sparse_copy(source, filesystem, (old_last - first + 1) * SECTOR)
            filesystem.truncate(root_bytes)
            filesystem.flush()
            filesystem.seek(1024)
            superblock = filesystem.read(1024)
            if superblock[56:58] != b"\x53\xef":
                raise ValueError("Nanami root is not ext2")
            block_size = 1024 << struct.unpack_from("<I", superblock, 24)[0]
            if block_size not in (1024, 2048, 4096):
                raise ValueError("unsupported ext2 block size")
            if root_bytes // block_size > 0xffffffff:
                raise ValueError("requested size exceeds Nanami's ext2 block-number format")
            checked = subprocess.run([fsck, "-f", "-p", filesystem.name], check=False)
            if checked.returncode not in (0, 1):
                raise ValueError("ext2 check failed; source was not changed")
            subprocess.run([resize, filesystem.name, str(root_bytes // block_size)], check=True)
            struct.pack_into("<Q", entries, root + 40, last)
            # Create exclusively. On any failure remove only this new output.
            output = output_path.open("xb")
            try:
                with output:
                    output.truncate(size_bytes)
                    source.seek(0)
                    sparse_copy(source, output, first * SECTOR)
                    filesystem.seek(0)
                    sparse_copy(filesystem, output, root_bytes)
                    output.seek(446)
                    mbr = bytearray(16)
                    mbr[1:4] = b"\x00\x02\x00"
                    mbr[4] = 0xee
                    mbr[5:8] = b"\xff\xff\xff"
                    struct.pack_into("<II", mbr, 8, 1, min(sectors - 1, 0xffffffff))
                    output.write(mbr)
                    for lba, data in [
                        (entries_lba, entries), (sectors - table_sectors - 1, entries),
                        (1, finish_header(header, 1, sectors - 1, last, entries_lba, entries)),
                        (sectors - 1, finish_header(header, sectors - 1, 1, last,
                                                  sectors - table_sectors - 1, entries)),
                    ]:
                        output.seek(lba * SECTOR)
                        output.write(data)
                    output.flush()
                    os.fsync(output.fileno())
            except BaseException:
                output_path.unlink()
                raise


def device_size(device):
    # Read capacity only. Neither the script nor e2fsprogs opens this device.
    if sys.platform == "darwin":
        info = plistlib.loads(subprocess.check_output(["diskutil", "info", "-plist", device]))
        if info.get("DeviceBlockSize") != SECTOR or not info.get("WholeDisk"):
            raise ValueError("select a whole disk with 512-byte logical sectors")
        return int(info["TotalSize"])
    return int(subprocess.check_output(["blockdev", "--getsize64", device]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    size = parser.add_mutually_exclusive_group(required=True)
    size.add_argument("--size-mib", type=int)
    size.add_argument("--device", help="read USB capacity only, e.g. /dev/disk4; never writes it")
    args = parser.parse_args()
    try:
        capacity = device_size(args.device) if args.device else args.size_mib * 1024 * 1024
        expand(args.image, args.output, capacity)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"expand-image: {error}\n")
    print(f"Expanded image ready: {args.output} ({capacity} bytes)")
    print("The source image is unchanged. Write the new image to the whole USB device.")


if __name__ == "__main__":
    main()
