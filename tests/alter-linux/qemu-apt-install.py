#!/usr/bin/env python3
"""Run a first Debian APT install on a disposable QEMU disk snapshot.

The source image must be stopped and must not already contain the package.
Preserve complete guest output, not just APT's final list of failed packages.
"""
import argparse
import http.server
import os
import pathlib
import select
import shutil
import subprocess
import threading
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--image", type=pathlib.Path, required=True)
parser.add_argument("--output", type=pathlib.Path, required=True)
parser.add_argument("--timeout", type=float, default=1200)
parser.add_argument("--desktop", action="store_true")
parser.add_argument("--storage", choices=("ahci", "usb"), default="ahci")
args = parser.parse_args()
if not args.image.is_file() or args.timeout <= 0:
    parser.error("a regular image and positive timeout are required")
repo = pathlib.Path(__file__).resolve().parents[2]
args.output.mkdir(parents=True, exist_ok=False)
completed = threading.Event()
result = []
script = b'''set -u
report=/tmp/nanami-first-install.log
{
    date
    echo FIRST-INSTALL-BEGIN
    dpkg-query -W -f='${db:Status-Status}\\n' surf
    if [ -e /usr/bin/surf ]; then
        echo FIRST-INSTALL-NOT-FRESH
    else
        apt-get -o Acquire::Retries=0 update
        echo UPDATE-STATUS=$?
        DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=0 install -y --no-install-recommends surf
        status=$?
        echo INSTALL-STATUS=$status
        dpkg --audit
        dpkg-query -W -f='${Package} ${db:Status-Status}\\n' surf iso-codes libjavascriptcoregtk-4.1-0
        ls -l /usr/lib/x86_64-linux-gnu/libjavascriptcoregtk-4.1.so.0
        sync
        echo SYNC-STATUS=$?
    fi
    date
    echo FIRST-INSTALL-END
} > "$report" 2>&1
curl -fsS --data-binary @"$report" http://10.0.2.2:18085/report
'''


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path != "/script":
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Length", str(len(script)))
        self.end_headers()
        self.wfile.write(script)

    def do_POST(self):
        size = int(self.headers.get("Content-Length", "0"))
        if self.path != "/report" or not 0 < size <= 2 * 1024 * 1024:
            self.send_error(400)
            return
        report = self.rfile.read(size)
        (args.output / "install.log").write_bytes(report)
        expected = (b"UPDATE-STATUS=0", b"INSTALL-STATUS=0", b"SYNC-STATUS=0",
                    b"surf installed", b"iso-codes installed",
                    b"libjavascriptcoregtk-4.1-0 installed", b"FIRST-INSTALL-END")
        result.append(all(marker in report for marker in expected)
                      and b"FIRST-INSTALL-NOT-FRESH" not in report)
        print(report.decode(errors="replace"), flush=True)
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.end_headers()
        completed.set()


server = http.server.ThreadingHTTPServer(("127.0.0.1", 18085), Handler)
worker = threading.Thread(target=server.serve_forever, daemon=True)
worker.start()
firmware = repo / "spencer/a9nloader-rs/tools"
shutil.copyfile(firmware / "OVMF_VARS.fd", args.output / "OVMF_VARS.fd")
serial = args.output / "serial.log"
command = ["qemu-system-x86_64", "-machine", "hpet=on", "-cpu", "max", "-smp", "4", "-m", "4G",
    "-display", "none", "-serial", f"file:{serial}", "-monitor", "stdio",
    "-netdev", "user,id=net0",
    "-device", "virtio-net-pci,netdev=net0,addr=5,disable-legacy=off,disable-modern=on",
    "-drive", f"if=pflash,format=raw,readonly=on,file={firmware / 'OVMF_CODE.fd'}",
    "-drive", f"if=pflash,format=raw,file={args.output / 'OVMF_VARS.fd'}",
    "-drive", f"if=none,id=disk,format=raw,snapshot=on,file={args.image.resolve()}",
    "-no-reboot", "-no-shutdown"]
if args.storage == "usb":
    command += ["-device", "qemu-xhci,id=xhci,addr=6,msi=off,msix=off",
                "-device", "usb-storage,drive=disk,bus=xhci.0,port=3,bootindex=1"]
else:
    command += ["-device", "ich9-ahci,id=ahci,addr=3",
                "-device", "ide-hd,drive=disk,bus=ahci.0,bootindex=1"]
process = None
try:
    with (args.output / "qemu.log").open("w") as diagnostics:
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=diagnostics)

        def send(value=None):
            if value is not None:
                process.stdin.write(value.encode() + b"\n")
                process.stdin.flush()
            reply = b""
            while b"(qemu)" not in reply:
                if not select.select([process.stdout], [], [], 5)[0]:
                    raise RuntimeError("QEMU monitor timeout")
                data = os.read(process.stdout.fileno(), 65536)
                if not data:
                    raise RuntimeError("QEMU monitor closed")
                reply += data

        def wait(predicate, seconds):
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                if process.poll() is not None:
                    raise RuntimeError("QEMU exited")
                text = serial.read_text(errors="replace") if serial.exists() else ""
                if "[Nanami][ PANIC]" in text or "FATAL FAULT" in text:
                    raise RuntimeError("native fault; inspect serial.log")
                if predicate(text):
                    return
                time.sleep(0.25)
            raise RuntimeError("guest timeout; inspect serial.log and screen.png")

        def type_command(text):
            keys = {" ": "spc", "-": "minus", "/": "slash", ".": "dot", "\n": "ret",
                    ":": "shift-semicolon", "|": "shift-backslash"}
            for character in text + "\n":
                send(f"sendkey {keys.get(character, character)} 40")
                time.sleep(0.15)

        send()
        wait(lambda text: "initial render done" in text, 120)
        time.sleep(2)
        if args.desktop:
            type_command("negoto create --bundle /alter/linux/debian-desktop desktop-load")
            type_command("negoto start desktop-load")
            time.sleep(20)
            for _ in range(25):
                send("mouse_move -100 -100")
                time.sleep(0.08)
            send("mouse_move 25 15")
            send("mouse_button 1")
            time.sleep(0.1)
            send("mouse_button 0")
            time.sleep(3)
        type_command("negoto run --bundle /alter/linux/debian apt-probe")
        time.sleep(5)
        type_command("curl -fsS http://10.0.2.2:18085/script | bash")
        wait(lambda _: completed.is_set(), args.timeout)
        if not result or not result[0]:
            raise RuntimeError("first APT install failed; inspect install.log")
        print("PASS first APT install", flush=True)
finally:
    if process is not None and process.poll() is None:
        try:
            send(f"screendump {args.output / 'screen.png'} -f png")
            send("quit")
            process.wait(timeout=5)
        except (OSError, RuntimeError, subprocess.TimeoutExpired):
            process.kill()
            process.wait()
    server.shutdown()
    server.server_close()
    worker.join()
