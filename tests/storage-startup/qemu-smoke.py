#!/usr/bin/env python3
"""USB startup/read-only recovery on a private disk; never opens the input writable."""
import argparse
import json
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--image", type=Path, required=True)
parser.add_argument("--fault", choices=("none", "write", "flush"), default="none")
parser.add_argument("--before", action="store_true")
parser.add_argument("--accel", choices=("tcg", "kvm"), default="tcg")
parser.add_argument("--periodic", action="store_true", help="require the fault before explicit sync")
parser.add_argument("--desktop", action="store_true", help="also exercise Tiny Core stale X lock/restart")
parser.add_argument("--logs", type=Path, required=True)
parser.add_argument("--probe", type=Path, help="Install this native probe only into the disposable disk")
parser.add_argument("--write-cache", choices=("on", "off"), default="on")
args = parser.parse_args()
assert args.image.is_file() and not args.image.is_symlink()
assert not args.before or args.fault != "none"
assert not args.periodic or (args.fault != "none" and not args.before)
assert args.fault != "flush" or args.write_cache == "on"
assert not args.desktop or args.fault == "none"
repo = Path(__file__).resolve().parents[2]
firmware = repo / "spencer/a9nloader-rs/tools"
logs = args.logs.resolve()
logs.mkdir(parents=True, exist_ok=True)
with tempfile.TemporaryDirectory(prefix="nanami-storage-startup-",
                                 dir="/private/tmp" if sys.platform == "darwin" else None) as temporary:
    work = Path(temporary)
    disk = work / "disk.img"
    if sys.platform == "darwin":
        subprocess.run(["cp", "-c", str(args.image.resolve()), str(disk)], check=True)
    else:
        shutil.copyfile(args.image, disk)
    if args.probe:
        assert args.probe.is_file()
        sys.path.insert(0, str(repo / "tests/negoto"))
        from scope_disk import root_partition
        offset, length = root_partition(disk)
        root = work / "root.ext2"
        with disk.open("rb") as source, root.open("xb") as target:
            source.seek(offset)
            remaining = length
            while remaining:
                data = source.read(min(remaining, 1024 * 1024))
                assert data
                target.write(data)
                remaining -= len(data)
        probe = work / "probe.elf"
        shutil.copyfile(args.probe, probe)
        debugfs = shutil.which("debugfs") or "/opt/homebrew/opt/e2fsprogs/sbin/debugfs"
        # The source disk is untouched. Replace a previous fixture, if present,
        # only in this disposable partition.
        subprocess.run([debugfs, "-w", "-R", "rm /bin/storage-startup-probe", str(root)],
                       check=True, capture_output=True)
        subprocess.run([debugfs, "-w", "-R", f"write {probe} /bin/storage-startup-probe", str(root)],
                       check=True, capture_output=True)
        subprocess.run([debugfs, "-w", "-R", "set_inode_field /bin/storage-startup-probe mode 0100755", str(root)],
                       check=True, capture_output=True)
        with disk.open("r+b") as target, root.open("rb") as source:
            target.seek(offset)
            shutil.copyfileobj(source, target, 1024 * 1024)
        root.unlink()
    shutil.copyfile(firmware / "OVMF_VARS.fd", work / "vars.fd")
    backing = str(disk)
    if args.fault != "none":
        event = {"write": "write_aio", "flush": "flush_to_disk"}[args.fault]
        configuration = work / "blkdebug.conf"
        configuration.write_text(f'[inject-error]\nevent = "{event}"\nerrno = "5"\nonce = "on"\n')
        backing = f"blkdebug:{configuration}:{disk}"
    serial = logs / "serial.log"
    qmp_path = work / "qmp.sock"
    command = ["qemu-system-x86_64", "-machine", "hpet=on,i8042=off",
        "-accel", args.accel, "-cpu", "host" if args.accel == "kvm" else "max",
        "-smp", "4", "-m", "4G", "-display", "none", "-serial", f"file:{serial}",
        "-qmp", f"unix:{qmp_path},server=on,wait=off",
        "-fw_cfg", "name=opt/ovmf/X-PciMmio64Mb,string=0",
        "-device", "qemu-xhci,id=xhci,addr=6,msi=off,msix=off",
        "-device", "usb-kbd,bus=xhci.0,port=1", "-device", "usb-mouse,bus=xhci.0,port=2",
        "-netdev", "user,id=net0,restrict=on",
        "-device", "virtio-net,netdev=net0,addr=5,disable-legacy=off,disable-modern=on",
        "-drive", f'if=pflash,format=raw,readonly=on,file={firmware / "OVMF_CODE.fd"}',
        "-drive", f'if=pflash,format=raw,file={work / "vars.fd"}',
        "-drive", f"if=none,id=disk,format=raw,cache=writeback,file={backing}",
        "-device", f"usb-storage,drive=disk,bus=xhci.0,port=3,bootindex=1,werror=report,write-cache={args.write_cache}",
        "--no-reboot", "--no-shutdown"]
    with (logs / "qemu.log").open("w") as diagnostics:
        process = subprocess.Popen(command, stdout=diagnostics, stderr=diagnostics)
        connection = None
        stream = None
        try:
            for _ in range(100):
                if qmp_path.exists():
                    break
                if process.poll() is not None:
                    raise RuntimeError("QEMU exited; inspect qemu.log")
                time.sleep(.1)
            connection = socket.socket(socket.AF_UNIX)
            connection.settimeout(10)
            connection.connect(str(qmp_path))
            stream = connection.makefile("rwb", buffering=0)
            json.loads(stream.readline())

            def qmp(name, arguments=None):
                message = {"execute": name}
                if arguments is not None:
                    message["arguments"] = arguments
                stream.write(json.dumps(message).encode() + b"\n")
                while True:
                    reply = json.loads(stream.readline())
                    if "error" in reply:
                        raise RuntimeError(reply)
                    if "return" in reply:
                        return reply["return"]

            def wait_for(predicate, timeout=120):
                deadline = time.monotonic() + timeout
                while time.monotonic() < deadline:
                    if process.poll() is not None:
                        raise RuntimeError("QEMU exited")
                    text = serial.read_text(errors="replace") if serial.exists() else ""
                    if "STORAGE-STARTUP-FAIL" in text or "NEGOTO-SMOKE-FAIL" in text:
                        raise RuntimeError("guest assertion failed; inspect serial.log")
                    if predicate(text):
                        return text
                    time.sleep(.2)
                raise RuntimeError("guest timed out; inspect serial.log and screen.png")

            def type_text(value):
                keys = {"-": "minus", "\n": "ret", " ": "spc", "/": "slash", ".": "dot"}
                for character in value:
                    qmp("send-key", {"keys": [{"type": "qcode", "data": keys.get(character, character)}],
                                     "hold-time": 40})
                    time.sleep(.2)

            qmp("qmp_capabilities")
            wait_for(lambda text: "[              honoka] online" in text
                     and ("input-ready" in text or "font init end" in text)
                     and "usb-server] input attached" in text)
            if not args.before:
                cache = "enabled" if args.write_cache == "on" else "disabled"
                wait_for(lambda text: f"root write-cache={cache}" in text)
            time.sleep(6)
            mode = ""
            if args.before:
                mode = " --before"
            elif args.periodic:
                mode = " --periodic"
            elif args.fault != "none":
                mode = " --fault"
            type_text("storage-startup-probe" + mode + "\n")
            marker = "STORAGE-BEFORE-PASS" if args.before else "STORAGE-STARTUP-PASS"
            text = wait_for(lambda text: marker in text)
            passed = next(line for line in text.splitlines() if marker in line)
            if args.periodic:
                assert "STORAGE-PERIODIC-PASS cached=512" in text
                operation = 1 if args.fault == "write" else 2
                assert f"operation={operation} " in passed, passed
                print("PASS periodic fault latched before sync and dirty bytes readable", flush=True)
            print(passed, flush=True)
            time.sleep(1)
            if not args.before:
                type_text("nanami-info storage\n")
                time.sleep(2)
                qmp("screendump", {"filename": str(logs / "storage.png"), "format": "png"})
            if args.desktop:
                type_text("/alter/linux/bin/negoto-smoke --xlock\n")
                wait_for(lambda text: "NEGOTO-XLOCK-PASS" in text, timeout=240)
                print("PASS Tiny Core stale X lock, forced restart, exclusive rootfs", flush=True)
                time.sleep(1)
            else:
                type_text("http-server\n")
                if args.before:
                    wait_for(lambda text: "http-server] content load failed: status=0x5" in text)
                    print("PASS previous VFS reproduces cat-readable/HTTP-status=5 after injected failure", flush=True)
                else:
                    wait_for(lambda text: "http-server] tcp listen port=80" in text)
                    print("PASS HTTP opened HTML/CSS and reached TCP listen", flush=True)
        finally:
            if stream is not None and process.poll() is None:
                try:
                    qmp("stop")
                    qmp("screendump", {"filename": str(logs / "screen.png"), "format": "png"})
                    qmp("quit")
                except (OSError, ValueError, RuntimeError):
                    pass
            if stream is not None:
                stream.close()
            if connection is not None:
                connection.close()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
    if args.fault == "none":
        sys.path.insert(0, str(repo / "tests/negoto"))
        from scope_disk import root_partition
        offset, length = root_partition(disk)
        root = work / "root.ext2"
        with disk.open("rb") as source, root.open("xb") as target:
            source.seek(offset)
            shutil.copyfileobj(source, target, 1024 * 1024)
        # The boot image ends with backup GPT sectors; expose only the ext2 partition.
        with root.open("r+b") as target:
            target.truncate(length)
        checker = shutil.which("e2fsck") or "/opt/homebrew/opt/e2fsprogs/sbin/e2fsck"
        checked = subprocess.run([checker, "-f", "-n", str(root)], capture_output=True, text=True)
        (logs / "fsck.txt").write_text(checked.stdout + checked.stderr)
        assert checked.returncode == 0, "post-session ext2 is inconsistent; inspect fsck.txt"
        print("PASS offline read-only e2fsck after mkdir/rename/rmdir/sync", flush=True)
print("Temporary disk/rootfs/firmware copies removed", flush=True)
