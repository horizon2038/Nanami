"""Refresh native code in a stopped Nanami disk without importing the Debian tree."""
import errno
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import plistlib
import re
import stat
import struct
import subprocess
import sys
import tempfile

REPO = Path(__file__).resolve().parents[2]
# Share the USB tool's primary/backup GPT, partition and ext2 validation.
_spec = importlib.util.spec_from_file_location("expand_usb", REPO / "tools/expand-usb.py")
gpt = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = gpt
_spec.loader.exec_module(gpt)

BLOCK = 4096
ZERO = bytes(BLOCK)
NAME = "nanami-debian.img"
tool = gpt.tool


def debugfs(fs, request, directory=None):
    options = ["-R", request] if directory is None else ["-w", "-f", "-"]
    result = subprocess.run([tool("debugfs"), *options, fs], cwd=directory,
                            input=request.encode() if directory is not None else None,
                            capture_output=True, env={**os.environ, "LC_ALL": "C", "DEBUGFS_PAGER": "cat"})
    # debugfs reports many command errors on stderr with a zero exit status.
    errors = [s for s in result.stderr.splitlines() if not re.match(rb"debugfs \d+\.", s)]
    if errors or result.returncode:
        raise ValueError("debugfs failed: " + result.stderr.decode(errors="replace").strip())
    return result.stdout


def check_fs(fs):
    subprocess.run([tool("e2fsck"), "-fn", fs], check=True, stdout=subprocess.DEVNULL)


def entries(fs, directory):
    result = {}
    for row in debugfs(fs, f"ls -p {directory}").splitlines():
        if row:
            _, inode, mode, uid, gid, name, size, _ = row.split(b"/")
            if int(inode):
                result[os.fsdecode(name)] = (int(mode, 8), int(uid), int(gid), int(size or 0))
    return result


def native_files(root, apps):
    names = entries(root, "/bin")
    selected = set(names) - {".", ".."}
    if not selected or (apps and set(apps) != selected):
        raise ValueError("select native /bin applications only with --app")
    files = {}
    for name in sorted(selected):
        if not re.fullmatch(r"[a-zA-Z0-9_-][a-zA-Z0-9_.-]*", name) or names[name][0] != 0o100755:
            raise ValueError(f"invalid native executable: {name!r}")
        path = f"/bin/{name}"
        data = debugfs(root, f"cat {path}")
        if not data.startswith(b"\x7fELF") or len(data) != names[name][3]:
            raise ValueError(f"invalid ELF payload: {path}")
        files[path] = (0o100755, data)
    if not apps:
        for path in ("/nanami/system-list", "/nanami/session-list"):
            files[path] = (0o100644, debugfs(root, f"cat {path}"))
    return files


def differences(fs, files):
    directories = entries(fs, "/")
    changed = {}
    for directory in sorted({str(Path(path).parent) for path in files}):
        if not stat.S_ISDIR(directories.get(directory[1:], (0,))[0]):
            raise ValueError(f"missing native directory or unexpected link: {directory}")
        existing = entries(fs, directory)
        for path, (mode, data) in files.items():
            if str(Path(path).parent) != directory:
                continue
            info = existing.get(Path(path).name)
            if info and not stat.S_ISREG(info[0]):
                raise ValueError(f"refusing to replace a non-regular file: {path}")
            # A missing payload removes only an explicitly retired native binary.
            if data is None:
                if info:
                    changed[path] = (mode, None, True)
                continue
            if info == (mode, 0, 0, len(data)) and debugfs(fs, f"cat {path}") == data:
                continue
            changed[path] = (mode, data, bool(info))
    return changed


def sparse_blocks(path):
    """Read nonzero blocks of a sparse metadata copy, never the whole Debian disk."""
    blocks = {}
    size = path.stat().st_size
    with path.open("rb", buffering=0) as stream:
        pos = 0
        while pos < size:
            end = size
            if hasattr(os, "SEEK_DATA"):
                try:
                    pos = stream.seek(pos, os.SEEK_DATA)
                    end = stream.seek(pos, os.SEEK_HOLE)
                except OSError as error:
                    if error.errno == errno.ENXIO:
                        break
                    if error.errno not in (errno.EINVAL, errno.ENOTSUP):
                        raise
                    end = size
            stream.seek(pos)
            while pos < end:
                chunk = stream.read(min(end - pos, 1024 * 1024))
                if not chunk or len(chunk) % BLOCK:
                    raise ValueError("incomplete metadata image")
                if chunk.count(0) != len(chunk):
                    for i in range(0, len(chunk), BLOCK):
                        data = chunk[i:i + BLOCK]
                        if data != ZERO:
                            blocks[pos + i] = data
                pos += len(chunk)
    return blocks


def root_changes(image, offset, size, changed, work):
    # Raw e2image copies directory blocks, block maps and other metadata but
    # omits regular file data. All debugfs writes go to this sparse scratch file.
    stage = work / "metadata.ext2"
    subprocess.run([tool("e2image"), "-r", "-o", str(offset), image, stage], check=True)
    if stage.stat().st_size != size:
        raise ValueError("unexpected metadata image size")
    before = sparse_blocks(stage)
    commands = []
    for i, (path, (mode, data, exists)) in enumerate(changed.items()):
        if exists:
            commands.append(f"rm {path}")
        if data is None:
            continue
        source = f"payload-{i}"
        (work / source).write_bytes(data)
        commands.extend([f"write {source} {path}", f"set_inode_field {path} mode 0{mode:o}",
                         f"set_inode_field {path} uid 0", f"set_inode_field {path} gid 0"])
    debugfs(stage, "\n".join(commands) + "\n", work)
    check_fs(stage)
    if differences(stage, {path: (mode, data) for path, (mode, data, _) in changed.items()}):
        raise ValueError("staged file verification failed")
    after = sparse_blocks(stage)
    dirty = {i for i in before.keys() | after.keys() if before.get(i) != after.get(i)}
    # Include even all-zero data or indirect blocks that were holes in the
    # metadata copy. The corresponding real blocks may contain old file data.
    for path, (_, data, _) in changed.items():
        if data is not None:
            dirty.update(int(n) * BLOCK for n in debugfs(stage, f"blocks {path}").split())
    if any(i < 0 or i + BLOCK > size for i in dirty):
        raise ValueError("update would exceed the ext2 partition")
    return {offset + i: after.get(i, ZERO) for i in dirty}


def esp_bounds(layout):
    stride = struct.unpack_from("<I", layout.header, 84)[0]
    for start in range(0, len(layout.entries), stride):
        if layout.entries[start:start + 16] == gpt.EFI_GUID:
            first, last = struct.unpack_from("<QQ", layout.entries, start + 32)
            return first * gpt.SECTOR, (last + 1) * gpt.SECTOR
    raise ValueError("missing ESP")


def efi_changes(disk, layout, boot):
    start, end = esp_bounds(layout)
    with boot.open("rb") as new:
        fresh = gpt.read_layout(new, boot.stat().st_size)
        if esp_bounds(fresh) != (start, end) or start % BLOCK or end % BLOCK:
            raise ValueError("EFI partition layout differs from this build")
        # Spencer creates the root, EFI, BOOT and kernel directories first.
        # Ignore FAT entry timestamps there so rebuilding identical binaries
        # leaves both the disk and the checksum untouched.
        bpb = gpt.read_at(new, start, 512)
        if bpb[82:90] != b"FAT32   " or bpb[510:512] != b"\x55\xaa":
            raise ValueError("expected a FAT32 EFI system partition")
        reserved = struct.unpack_from("<H", bpb, 14)[0]
        fat_size = struct.unpack_from("<I", bpb, 36)[0]
        directory = start + (reserved + bpb[16] * fat_size) * gpt.SECTOR
        limit = directory + 4 * bpb[13] * gpt.SECTOR
        changes = {}
        for pos in range(start, end, BLOCK):
            old = gpt.read_at(disk, pos, BLOCK)
            data = gpt.read_at(new, pos, BLOCK)
            if old == data:
                continue
            if directory < pos + BLOCK and pos < limit:
                normalized = bytearray(data)
                for i in range(max(0, directory - pos), min(BLOCK, limit - pos), 32):
                    if data[i] and data[i + 11] != 0x0f and data[i:i + 13] == old[i:i + 13]:
                        normalized[i + 13:i + 20] = old[i + 13:i + 20]
                        normalized[i + 22:i + 26] = old[i + 22:i + 26]
                if normalized == old:
                    continue
            changes[pos] = data
        return changes


# A durable rollback record is much smaller than a second copy of the disk.
# Publish only after the entire journal is on disk, before the first write.
HEADER = struct.Struct("<8sQQQQ")
RECORD = struct.Struct("<Q32s4096s")


def sync_directory(path):
    descriptor = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def identity(disk):
    info = os.fstat(disk.fileno())
    return info.st_dev, info.st_ino, info.st_size


def prepare_undo(disk, journal, changes):
    digest = hashlib.sha256()
    with tempfile.NamedTemporaryFile(dir=journal.parent) as tmp:
        header = HEADER.pack(b"Nanami01", *identity(disk), len(changes))
        tmp.write(header)
        digest.update(header)
        for pos, data in changes.items():
            record = RECORD.pack(pos, hashlib.sha256(data).digest(), gpt.read_at(disk, pos, BLOCK))
            tmp.write(record)
            digest.update(record)
        tmp.write(digest.digest())
        tmp.flush()
        os.fsync(tmp.fileno())
        os.link(tmp.name, journal)
    sync_directory(journal.parent)


def recover(disk, journal):
    if journal.is_symlink() or not journal.is_file():
        raise ValueError(f"invalid update journal: {journal}")
    with journal.open("rb") as stream:
        header = gpt.read_at(stream, 0, HEADER.size)
        magic, device, inode, size, count = HEADER.unpack(header)
        if (magic != b"Nanami01" or (device, inode, size) != identity(disk) or
                journal.stat().st_size != HEADER.size + count * RECORD.size + 32):
            raise ValueError(f"incomplete journal or disk changed: {journal}")
        digest = hashlib.sha256(header)
        undo = {}
        for _ in range(count):
            record = stream.read(RECORD.size)
            digest.update(record)
            pos, new_hash, original = RECORD.unpack(record)
            if pos % BLOCK or not 1024 * 1024 <= pos <= size - BLOCK:
                raise ValueError(f"invalid update address in {journal}")
            current = gpt.read_at(disk, pos, BLOCK)
            if current != original:
                if hashlib.sha256(current).digest() != new_hash:
                    raise ValueError(f"disk changed since interrupted update, keep {journal} for recovery")
                undo[pos] = original
        if digest.digest() != stream.read(32):
            raise ValueError(f"invalid update journal checksum: {journal}")
    for pos, data in undo.items():
        gpt.write_at(disk, pos, data)
    os.fsync(disk.fileno())
    journal.unlink()
    sync_directory(journal.parent)
    print(f"Rolled back the interrupted update ({len(undo)} blocks)", flush=True)


def compile_native(work, apps, manifest, environment):
    # This rootfs is just a transport for the current xtask payload. No Debian
    # tar, guest graphics recipe, user overlay or preexisting rootfs participates.
    root = work / "native.ext2"
    command = [environment.get("CARGO", "cargo"), "xtask", "apps" if apps else "build",
               "--skip-cpp", "--graphics", "--no-linux-bins", "--no-freebsd-bins",
               "--rootfs-block-size", str(BLOCK), "--size-mib", "64", "--rootfs", str(root)]
    for name in apps:
        command.extend(["--rootfs-app", name])
    if not apps:
        command.extend(["--output-image", str(work / "boot.img")])
    environment = environment.copy()
    for var in ("LINUX_ROOTFS_DIR", "LINUX_BIN_DIR", "FREEBSD_BIN_DIR"):
        environment.pop(var, None)
    if manifest["graphics"] == "intel-observer":
        environment["NANAMI_INTEL_TEST_OBSERVER"] = "1"
    if environment.get("CARGO_NET_OFFLINE") == "true":
        command.append("--offline")
    subprocess.run(command, cwd=REPO, env=environment, check=True)
    return native_files(root, apps)


def lock_image(image, disk):
    try:
        # QEMU uses byte-range locks. Linux also has a separate flock namespace.
        # On macOS a second lock conflicts with our own first one.
        fcntl.lockf(disk, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if sys.platform.startswith("linux"):
            fcntl.flock(disk, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except (BlockingIOError, PermissionError) as error:
        raise ValueError(f"disk in use, stop the VM before updating {image}") from error
    resolved = image.resolve()
    if sys.platform == "darwin":
        info = plistlib.loads(subprocess.check_output(["/usr/bin/hdiutil", "info", "-plist"]))
        if any(Path(entry["image-path"]).resolve() == resolved
               for entry in info.get("images", []) if entry.get("image-path")):
            raise ValueError(f"detach the mounted image before updating {image}")
    for path in Path("/sys/block").glob("loop*/loop/backing_file"):
        try:
            backing = path.read_text().rstrip("\n")
        except FileNotFoundError:
            continue
        if backing == str(resolved):
            raise ValueError(f"detach the loop device before updating {image}")


def apply_changes(disk, layout, journal, sums, plan, fs, files):
    prepare_undo(disk, journal, plan)
    try:
        for pos in sorted(plan):
            gpt.write_at(disk, pos, plan[pos])
        os.fsync(disk.fileno())
        if files:
            check_fs(fs)
            if differences(fs, files):
                raise ValueError("native file verification failed")
        if gpt.read_layout(disk, layout.capacity) != layout or any(
                gpt.read_at(disk, i, BLOCK) != data for i, data in plan.items()):
            raise ValueError("disk update verification failed")
        sums.unlink(missing_ok=True)
    except BaseException:
        recover(disk, journal)
        raise
    journal.unlink()
    sync_directory(journal.parent)


def update_disk(output, apps, checksum, environment):
    image = output / NAME
    journal = output / ".nanami-update.undo"
    sums = output / "SHA256SUMS"
    if output.is_symlink() or not stat.S_ISREG(image.lstat().st_mode) or "?" in str(image):
        raise ValueError("update requires a regular build.py disk image, never a device or symlink")
    manifest = json.loads((output / "manifest.json").read_text())
    if (not isinstance(manifest, dict) or manifest.get("suite") != "trixie"
            or manifest.get("architecture") != "amd64" or type(manifest.get("rootfs_size_mib")) is not int
            or manifest.get("graphics") not in ("auto", "intel-observer")):
        raise ValueError("expected a disk built with build.py disk")
    if sums.is_symlink() or (sums.exists() and (not sums.is_file() or sums.stat().st_size > 128
            or not re.fullmatch(rb"[0-9a-f]{64}  nanami-debian\.img\n", sums.read_bytes()))):
        raise ValueError(f"refusing to replace a custom checksum file: {sums}")
    with os.fdopen(os.open(image, os.O_RDWR | os.O_NOFOLLOW), "r+b", buffering=0) as disk:
        lock_image(image, disk)
        stamp = os.fstat(disk.fileno())
        if stamp.st_nlink != 1 or stamp.st_size != manifest.get("disk_size_bytes"):
            raise ValueError("disk is hard-linked or its size differs from manifest.json")
        if journal.exists() or journal.is_symlink():
            recover(disk, journal)
            stamp = os.fstat(disk.fileno())
        layout = gpt.read_layout(disk, stamp.st_size)
        offset, size = layout.root_first * gpt.SECTOR, layout.blocks * layout.block_size
        if (layout.block_size != BLOCK or offset % BLOCK or size != manifest.get("rootfs_size_mib", 0) * 1024**2
                or gpt.read_at(disk, offset + 1024 + 120, 16).rstrip(b"\0") != b"Nanami ext2"):
            raise ValueError("unexpected Nanami ext2 partition")
        fs = f"{image}?offset={offset}"
        for name in ("debugfs", "e2fsck", "e2image"):
            tool(name)
        with tempfile.TemporaryDirectory(prefix=".update-", dir=output) as tmp:
            work = Path(tmp)
            files = compile_native(work, apps, manifest, environment)
            # Retire the standalone service alongside its obsolete boot entry.
            # A targeted build must leave the rest of an older system bootable.
            if not apps:
                files.setdefault("/bin/posix-server", (0o100755, None))
            changed = differences(fs, files)
            plan = {} if apps else efi_changes(disk, layout, work / "boot.img")
            boot_blocks = len(plan)
            if changed:
                check_fs(fs)
                root = root_changes(image, offset, size, changed, work)
                plan.update((i, data) for i, data in root.items() if gpt.read_at(disk, i, BLOCK) != data)
            now = image.lstat()
            if (not os.path.samestat(now, stamp) or now.st_mtime_ns != stamp.st_mtime_ns
                    or now.st_ctime_ns != stamp.st_ctime_ns):
                raise ValueError("disk changed while building, refusing to update")
            if plan:
                apply_changes(disk, layout, journal, sums, plan, fs, files if changed else {})
                print(f"Updated {len(plan)} blocks ({boot_blocks} EFI), native files: {', '.join(changed) or 'none'}")
                if not checksum:
                    print("Skipped full disk hash. Use update --checksum to regenerate SHA256SUMS.")
            else:
                print("Nanami is up to date. No disk writes.")
            if checksum:
                disk.seek(0)
                digest = hashlib.file_digest(disk, "sha256").hexdigest()
                (work / sums.name).write_text(f"{digest}  {NAME}\n")
                (work / sums.name).replace(sums)
                print(f"SHA-256: {digest}")
    print(f"Image ready: {image}")
