#!/usr/bin/env python3
"""Expand a flashed Nanami USB in place on macOS. Preview unless --apply is given."""
import argparse
import base64
from contextlib import contextmanager
from dataclasses import dataclass
import fcntl
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import time
import uuid
import zlib

SECTOR = 512
# Darwin sys/disk.h: _IO('d', 22). Raw-device fsync alone does not flush caches.
DKIOCSYNCHRONIZECACHE = 0x20000000 | (ord("d") << 8) | 22
MAX_TABLE_BYTES = 16 * 1024 * 1024
ROOT_GUID = bytes.fromhex("616e616e696d534fa0004e414e414d49")
EFI_GUID = bytes.fromhex("28732ac11ff8d211ba4b00a0c93ec93b")


def tool(name):
    found = shutil.which(name)
    if found:
        return found
    # Unprivileged Linux builds often omit /usr/sbin from PATH.
    if sys.platform.startswith("linux") and (Path("/usr/sbin") / name).is_file():
        return str(Path("/usr/sbin") / name)
    for prefix in ("/opt/homebrew", "/usr/local"):
        candidate = Path(prefix) / "opt/e2fsprogs/sbin" / name
        if candidate.is_file():
            return str(candidate)
    raise ValueError(f"{name} is required. Install e2fsprogs (brew install e2fsprogs on macOS)")


def read_at(stream, offset, size):
    stream.seek(offset)
    data = stream.read(size)
    if len(data) != size:
        raise ValueError("short disk read; stop and check the device")
    return data


def read_header(stream, lba):
    header = read_at(stream, lba * SECTOR, SECTOR)
    if header[:8] != b"EFI PART" or struct.unpack_from("<I", header, 8)[0] != 0x10000:
        raise ValueError("not a supported 512-byte-sector GPT disk")
    size, crc = struct.unpack_from("<II", header, 12)
    checked = bytearray(header)
    struct.pack_into("<I", checked, 16, 0)
    if not 92 <= size <= SECTOR or zlib.crc32(checked[:size]) != crc:
        raise ValueError("invalid GPT header CRC")
    if struct.unpack_from("<Q", header, 24)[0] != lba:
        raise ValueError("invalid GPT header location")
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


@dataclass(frozen=True)
class Layout:
    capacity: int
    header: bytes
    backup: bytes
    entries: bytes
    mbr: bytes
    root_index: int
    root_first: int
    root_last: int
    block_size: int
    blocks: int

    @property
    def table_sectors(self):
        return (len(self.entries) + SECTOR - 1) // SECTOR

    @property
    def last_lba(self):
        return self.capacity // SECTOR - 1

    @property
    def new_root_last(self):
        return self.last_lba - self.table_sectors - 1

    @property
    def new_blocks(self):
        return (self.new_root_last - self.root_first + 1) * SECTOR // self.block_size


def read_layout(stream, capacity):
    if capacity % SECTOR or capacity < 4096:
        raise ValueError("invalid device capacity")
    mbr = read_at(stream, 0, SECTOR)
    if mbr[510:512] != b"\x55\xaa" or mbr[450] != 0xee or any(mbr[462:510]):
        raise ValueError("expected a protective MBR, not a hybrid/legacy partition table")
    header = read_header(stream, 1)
    old_backup, first_usable, last_usable = struct.unpack_from("<QQQ", header, 32)
    entries_lba, count, stride = struct.unpack_from("<QII", header, 72)
    used_bytes = count * stride
    if stride < 128 or stride % 128 or count == 0 or used_bytes > MAX_TABLE_BYTES:
        raise ValueError("invalid GPT entry array size")
    table_sectors = (used_bytes + SECTOR - 1) // SECTOR
    if not 2 <= entries_lba or entries_lba + table_sectors > first_usable:
        raise ValueError("GPT entries overlap usable disk space")
    if not first_usable <= last_usable < old_backup < capacity // SECTOR:
        raise ValueError("GPT does not fit the device; shrinking is not supported")
    backup = read_header(stream, old_backup)
    backup_entries = struct.unpack_from("<Q", backup, 72)[0]
    if (struct.unpack_from("<Q", backup, 32)[0] != 1
            or backup[40:72] != header[40:72] or backup[80:92] != header[80:92]
            or not last_usable < backup_entries or backup_entries + table_sectors > old_backup):
        raise ValueError("inconsistent backup GPT")
    entries = read_at(stream, entries_lba * SECTOR, used_bytes)
    if zlib.crc32(entries) != struct.unpack_from("<I", header, 88)[0]:
        raise ValueError("invalid GPT entry array CRC")
    if read_at(stream, backup_entries * SECTOR, used_bytes) != entries:
        raise ValueError("backup GPT entries do not match")
    roots = [offset for offset in range(0, len(entries), stride)
             if entries[offset:offset + 16] == ROOT_GUID]
    if len(roots) != 1:
        raise ValueError("expected exactly one Nanami root partition")
    root = roots[0]
    first, last = struct.unpack_from("<QQ", entries, root + 32)
    if not first_usable <= first <= last <= last_usable:
        raise ValueError("invalid Nanami root partition bounds")
    efi_count = 0
    for offset in range(0, len(entries), stride):
        kind = entries[offset:offset + 16]
        if not any(kind) or offset == root:
            continue
        begin, end = struct.unpack_from("<QQ", entries, offset + 32)
        if kind != EFI_GUID or not first_usable <= begin <= end < first:
            raise ValueError("expected only an EFI partition before the Nanami root")
        efi_count += 1
    if efi_count != 1:
        raise ValueError("expected exactly one EFI system partition")
    superblock = read_at(stream, first * SECTOR + 1024, 1024)
    if superblock[56:58] != b"\x53\xef":
        raise ValueError("Nanami root is not ext2")
    block_shift = struct.unpack_from("<I", superblock, 24)[0]
    if block_shift not in (0, 1, 2):
        raise ValueError("unsupported ext2 block size")
    compat, incompat, ro_compat = struct.unpack_from("<III", superblock, 92)
    if compat & 4 or incompat & ~2 or ro_compat & ~3:
        raise ValueError("expected plain 32-bit ext2, not ext3/ext4")
    blocks = struct.unpack_from("<I", superblock, 4)[0]
    block_size = 1024 << block_shift
    if blocks == 0 or blocks * block_size > (last - first + 1) * SECTOR:
        raise ValueError("filesystem exceeds its current partition")
    layout = Layout(capacity, header, backup, entries, mbr, root // stride,
                    first, last, block_size, blocks)
    if layout.new_root_last < last or layout.new_blocks < blocks or layout.new_blocks > 0xffffffff:
        raise ValueError("requested growth exceeds the ext2 format or would shrink the filesystem")
    return layout


def write_at(stream, offset, data):
    stream.seek(offset)
    if stream.write(data) != len(data):
        raise OSError("short disk write; stop and retain the metadata backup")


def sync_disk(stream):
    if stat.S_ISCHR(os.fstat(stream.fileno()).st_mode):
        fcntl.ioctl(stream.fileno(), DKIOCSYNCHRONIZECACHE)
    else:
        os.fsync(stream.fileno())


def write_gpt(stream, layout):
    entries = bytearray(layout.entries)
    stride = struct.unpack_from("<I", layout.header, 84)[0]
    struct.pack_into("<Q", entries, layout.root_index * stride + 40, layout.new_root_last)
    padded = entries + bytes(layout.table_sectors * SECTOR - len(entries))
    primary_lba = struct.unpack_from("<Q", layout.header, 72)[0]
    backup_lba = layout.last_lba - layout.table_sectors
    # Make the new backup durable before replacing the primary table/header.
    write_at(stream, backup_lba * SECTOR, padded)
    write_at(stream, layout.last_lba * SECTOR,
             finish_header(layout.backup, layout.last_lba, 1, layout.new_root_last, backup_lba, entries))
    sync_disk(stream)
    write_at(stream, primary_lba * SECTOR, padded)
    write_at(stream, SECTOR,
             finish_header(layout.header, 1, layout.last_lba, layout.new_root_last, primary_lba, entries))
    mbr = bytearray(layout.mbr)
    struct.pack_into("<I", mbr, 458, min(layout.last_lba, 0xffffffff))
    write_at(stream, 0, mbr)
    sync_disk(stream)


def disk_info(device):
    return plistlib.loads(subprocess.check_output(["diskutil", "info", "-plist", device]))


def inspect_device(device):
    if sys.platform != "darwin":
        raise ValueError("USB device mode currently requires macOS")
    match = re.fullmatch(r"/dev/r?(disk[0-9]+)", device)
    if not match:
        raise ValueError("select a whole disk, e.g. /dev/disk4, not a partition or image")
    identifier = match[1]
    node = f"/dev/{identifier}"
    info = disk_info(node)
    if (info.get("WholeDisk") is not True or info.get("Internal") is not False
            or info.get("Writable") is not True or info.get("DeviceBlockSize") != SECTOR
            or info.get("DeviceIdentifier") != identifier or info.get("DeviceNode") != node):
        raise ValueError("only writable, external, whole disks with 512-byte sectors are allowed")
    capacity = info.get("TotalSize")
    if not isinstance(capacity, int) or capacity <= 0 or capacity % SECTOR:
        raise ValueError("invalid diskutil capacity")
    return node, f"/dev/r{identifier}", capacity


def has_mounts(value):
    if isinstance(value, dict):
        return bool(value.get("MountPoint")) or any(has_mounts(child) for child in value.values())
    if isinstance(value, list):
        return any(has_mounts(child) for child in value)
    return False


def check_unmounted(node):
    listing = plistlib.loads(subprocess.check_output(["diskutil", "list", "-plist", node]))
    if has_mounts(listing):
        raise ValueError("a partition is still mounted; nothing further will be written")


def check_unused(node, raw):
    holders = subprocess.run(["/usr/sbin/lsof", "-t", node, raw], capture_output=True, check=False)
    if holders.returncode not in (0, 1):
        raise ValueError("could not verify exclusive access to the disk")
    if holders.stdout.strip():
        pids = holders.stdout.decode().split()
        raise ValueError(f"disk is still open by processes {', '.join(pids)}; stop them before retrying")


def backup_metadata(stream, layout, path, node):
    regions = [(0, SECTOR), (SECTOR, SECTOR)]
    for header in (layout.header, layout.backup):
        table = struct.unpack_from("<Q", header, 72)[0]
        regions.append((table * SECTOR, layout.table_sectors * SECTOR))
    old_backup = struct.unpack_from("<Q", layout.header, 32)[0]
    regions.append((old_backup * SECTOR, SECTOR))
    data = {"device": node, "capacity": layout.capacity, "regions": [
        {"offset": offset, "base64": base64.b64encode(read_at(stream, offset, size)).decode("ascii")}
        for offset, size in regions
    ]}
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("x") as saved:
        json.dump(data, saved)
        saved.flush()
        os.fsync(saved.fileno())


@contextmanager
def raw_io_environment():
    compiler = shutil.which("clang")
    if not compiler:
        raise ValueError("clang is required; install the macOS Command Line Tools")
    source = Path(__file__).with_name("e2fs-raw-io.c").resolve()
    with tempfile.TemporaryDirectory(prefix="nanami-e2fs-raw-") as directory:
        library = Path(directory) / "e2fs-raw-io.dylib"
        subprocess.run([compiler, "-dynamiclib", "-O2", "-Wall", "-Wextra", "-Werror",
                        "-std=c11", str(source), "-o", str(library)], check=True)
        environment = os.environ.copy()
        libraries = environment.get("DYLD_INSERT_LIBRARIES")
        environment["DYLD_INSERT_LIBRARIES"] = str(library)
        if libraries:
            environment["DYLD_INSERT_LIBRARIES"] += ":" + libraries
        # libext2fs then uses whole-block read/modify/write instead of tiny,
        # unaligned superblock writes rejected by macOS raw disk devices.
        environment["UNIX_IO_FORCE_BOUNCE"] = "1"
        yield environment


def run_fsck(program, spec, readonly=False, environment=None):
    options = ["-f", "-n"] if readonly else ["-f", "-p"]
    status = subprocess.run([program, *options, "-E", "nodiscard", spec],
                            env=environment, check=False).returncode
    allowed = (0,) if readonly else (0, 1)
    if status not in allowed:
        raise ValueError(f"e2fsck failed (status {status}); stop and check the filesystem")


def verify_raw_io(programs, environment):
    # Probe with no device argument: fail before disk writes if dyld injection
    # was ignored (for example by a protected/hardened executable).
    for program in programs:
        probe = subprocess.run([program], env={**environment, "NANAMI_E2FS_RAW_IO_CHECK": "1"},
                               capture_output=True, check=False)
        if b"NANAMI_E2FS_RAW_IO_READY" not in probe.stderr:
            raise ValueError(f"raw disk sync helper was not loaded by {program}")


def expand_device(device, apply=False, backup=None):
    node, raw, capacity = inspect_device(device)
    with open(raw, "rb", buffering=0) as stream:
        if not stat.S_ISCHR(os.fstat(stream.fileno()).st_mode):
            raise ValueError("expected a raw disk device, never an image file")
        layout = read_layout(stream, capacity)
    print(f"Device: {node}; partition: {layout.root_index + 1}; root start: LBA {layout.root_first}")
    print(f"ext2: {layout.blocks * layout.block_size / 1024**3:.3f} GiB -> "
          f"{layout.new_blocks * layout.block_size / 1024**3:.3f} GiB")
    if not apply:
        print("Preview only. No writes, no image allocation. Use --apply after checking the device.")
        return
    if os.geteuid() != 0:
        raise PermissionError("--apply requires sudo")
    fsck, resize = tool("e2fsck"), tool("resize2fs")
    # A successful non-forced unmount is required; never override a busy disk.
    subprocess.run(["diskutil", "unmountDisk", node], check=True)
    check_unmounted(node)
    check_unused(node, raw)
    if inspect_device(node) != (node, raw, capacity):
        raise ValueError("device identity or capacity changed")
    with open(raw, "rb", buffering=0) as stream:
        if read_layout(stream, capacity) != layout:
            raise ValueError("disk contents changed after the preview")
        backup_dir = Path(__file__).resolve().parents[1] / "out/usb-resize"
        path = Path(backup) if backup else backup_dir / (
            f"{Path(node).name}-{uuid.UUID(bytes_le=layout.header[56:72])}-{time.time_ns()}.json")
        backup_metadata(stream, layout, path, node)
    print(f"GPT metadata backup: {path} (not a filesystem/data backup)")
    # Use synchronous raw disk I/O, not macOS' buffered block-device path.
    # The helper retains disk-cache barriers at every e2fsprogs fsync call.
    # Always bound resize to the root partition, excluding EFI and backup GPT.
    spec = f"{raw}?offset={layout.root_first * SECTOR}"
    with raw_io_environment() as environment:
        verify_raw_io((fsck, resize), environment)
        print("[1/4] Checking ext2 before expansion...", flush=True)
        run_fsck(fsck, spec, environment=environment)
        check_unmounted(node)
        check_unused(node, raw)
        print("[2/4] Extending the root partition and GPT...", flush=True)
        with open(raw, "r+b", buffering=0) as stream:
            if read_layout(stream, capacity) != layout:
                raise ValueError("disk geometry changed during the filesystem check")
            write_gpt(stream, layout)
        # Never roll back GPT after a failed resize: ext2 may already use the
        # enlarged range. Keep the backup and repair or reflash before booting.
        print("[3/4] Growing ext2 (do not disconnect the USB)...", flush=True)
        started = time.monotonic()
        subprocess.run([resize, "-p", spec, str(layout.new_blocks)], env=environment, check=True)
        print(f"ext2 resize completed in {time.monotonic() - started:.1f}s", flush=True)
        print("[4/4] Verifying the expanded filesystem...", flush=True)
        run_fsck(fsck, spec, readonly=True, environment=environment)
    with open(raw, "rb", buffering=0) as stream:
        completed = read_layout(stream, capacity)
        # resize2fs may omit an unusably short final block group. A reported
        # success must nevertheless have grown a filesystem that had room.
        if (completed.root_last != layout.new_root_last or completed.blocks < layout.blocks
                or (layout.new_root_last > layout.root_last and layout.new_blocks > layout.blocks
                    and completed.blocks == layout.blocks)):
            raise ValueError("growth verification failed; do not boot this device yet")
    print(f"Verified ext2 size: {completed.blocks * completed.block_size / 1024**3:.3f} GiB")
    print("USB expansion finished. The original .img was not opened or changed.")
    print(f"Eject {node}, then reconnect it or boot Nanami to read the updated GPT.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--device", required=True, help="whole external USB disk, e.g. /dev/disk4")
    parser.add_argument("--apply", action="store_true", help="modify the selected unmounted USB in place")
    parser.add_argument("--backup", type=Path, help="small GPT metadata backup (default: out/usb-resize/)")
    args = parser.parse_args()
    try:
        expand_device(args.device, args.apply, args.backup)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"expand-usb: {error}\nDo not boot if a resize was interrupted. Keep the metadata backup.\n")


if __name__ == "__main__":
    main()
