#!/usr/bin/env python3
"""Compare Debian curl and real APT acquisition on a disposable QEMU snapshot.

Only host-loopback fixtures are requested. Certificate checks are disabled only
for the self-signed local fixture, never in the image's APT configuration.
"""
import argparse
import hashlib
import http.server
import json
import os
import pathlib
import select
import shutil
import ssl
import subprocess
import tempfile
import threading
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--image", type=pathlib.Path, required=True)
parser.add_argument("--output", type=pathlib.Path, required=True)
parser.add_argument("--timeout", type=float, default=300)
parser.add_argument("--keep-artifacts", action="store_true")
parser.add_argument("--desktop-load", action="store_true", help="run Xfce alongside the acquisition console")
args = parser.parse_args()
if not args.image.is_file() or args.timeout <= 0:
    parser.error("a regular image and positive timeout are required")
repo = pathlib.Path(__file__).resolve().parents[2]
logs = pathlib.Path(tempfile.mkdtemp(prefix="nanami-apt-network-"))
print(f"Test logs: {logs}", flush=True)
payload = bytes(range(256)) * 8192
digest = hashlib.sha256(payload).hexdigest()
records = []
completed = threading.Event()
expected = {"curl-http-null", "curl-tls-null", "curl-tls-file", "apt-http-file", "apt-tls-file"}
script = r'''set -euo pipefail
base=http://10.0.2.2:18083
tls=https://10.0.2.2:18084
target=/tmp/nanami-network-download.bin
report=/tmp/nanami-network-download.report
post() { curl -fsS --data-binary @"$report" "$base/report"; }
failed() {
    status=$?
    if [ "$status" -ne 0 ]; then
        printf 'failed status=%s\n' "$status" > "$report"
        if [ -f /tmp/nanami-network-apt.log ]; then cat /tmp/nanami-network-apt.log >> "$report"; fi
        post
    fi
}
trap failed EXIT
for label in curl-http-null curl-tls-null curl-tls-file; do
    url=$tls/payload
    output=/dev/null
    case $label in
        curl-http-null) url=$base/payload ;;
        curl-tls-file) output=$target ;;
    esac
    curl --http1.1 -kfsS -o "$output" -w "$label bytes=%{size_download} rate=%{speed_download} seconds=%{time_total}\n" "$url" > "$report"
    if [ "$output" = "$target" ]; then sha256sum "$target" >> "$report"; fi
    post
done
for label in apt-http-file apt-tls-file; do
    url=$base/payload
    if [ "$label" = apt-tls-file ]; then url=$tls/payload; fi
    rm -f "$target"
    start=$(date +%s%N)
    /usr/lib/apt/apt-helper -oAcquire::Retries=0 -oAcquire::https::Verify-Peer=false -oAcquire::https::Verify-Host=false download-file "$url" "$target" > /tmp/nanami-network-apt.log 2>&1
    finish=$(date +%s%N)
    printf '%s bytes=2097152 ns=%s\n' "$label" "$((finish-start))" > "$report"
    cat /tmp/nanami-network-apt.log >> "$report"
    sha256sum "$target" >> "$report"
    post
done
rm -f "$target" "$report" /tmp/nanami-network-apt.log
'''.encode()


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def finish(self):
        super().finish()
        if isinstance(self.connection, ssl.SSLSocket):
            try:
                self.connection.settimeout(5)
                self.connection.unwrap()
            except (OSError, ssl.SSLError):
                pass

    def do_GET(self):
        if self.path == "/script":
            body = script
        elif self.path == "/payload":
            body = payload
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True

    def do_POST(self):
        size = int(self.headers.get("Content-Length", "0"))
        if self.path != "/report" or not 0 < size <= 16384:
            self.send_error(400)
            return
        report = self.rfile.read(size).decode("utf-8", errors="replace")
        label = report.split()[0]
        if label not in expected | {"failed"} or any(row["label"] == label for row in records):
            self.send_error(400)
            return
        if label.endswith("file") and digest not in report:
            self.send_error(400, "downloaded bytes do not match fixture")
            return
        records.append(dict(label=label, report=report))
        print(report, end="", flush=True)
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True
        if label == "failed" or {row["label"] for row in records} == expected:
            completed.set()


class Server(http.server.ThreadingHTTPServer):
    daemon_threads = True

subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                "-subj", "/CN=10.0.2.2", "-keyout", str(logs / "key.pem"),
                "-out", str(logs / "cert.pem")], check=True, capture_output=True)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(logs / "cert.pem", logs / "key.pem")
servers = [Server(("127.0.0.1", 18083), Handler), Server(("127.0.0.1", 18084), Handler)]
servers[1].socket = context.wrap_socket(servers[1].socket, server_side=True)
workers = [threading.Thread(target=server.serve_forever, daemon=True) for server in servers]
for worker in workers:
    worker.start()
firmware = repo / "spencer/a9nloader-rs/tools"
shutil.copyfile(firmware / "OVMF_VARS.fd", logs / "OVMF_VARS.fd")
serial = logs / "serial.log"
command = [
    "qemu-system-x86_64", "-machine", "hpet=on,i8042=off", "-cpu", "max", "-smp", "4",
    "-m", "4G", "-display", "none", "-serial", f"file:{serial}", "-monitor", "stdio",
    "-netdev", "user,id=net0", "-device", "virtio-net-pci,netdev=net0,addr=5,disable-legacy=off,disable-modern=on",
    "-object", f"filter-dump,id=capture,netdev=net0,file={logs / 'network.pcap'}",
    "-fw_cfg", "name=opt/ovmf/X-PciMmio64Mb,string=0",
    "-device", "qemu-xhci,id=xhci,addr=6,msi=off,msix=off",
    "-device", "usb-kbd,bus=xhci.0,port=1", "-device", "usb-mouse,bus=xhci.0,port=2",
    "-drive", f"if=pflash,format=raw,readonly=on,file={firmware / 'OVMF_CODE.fd'}",
    "-drive", f"if=pflash,format=raw,file={logs / 'OVMF_VARS.fd'}",
    "-device", "ich9-ahci,id=ahci,addr=3",
    "-drive", f"if=none,id=disk,format=raw,snapshot=on,file={args.image.resolve()}",
    "-device", "ide-hd,drive=disk,bus=ahci.0,bootindex=1", "-no-reboot", "-no-shutdown",
]
(logs / "command.json").write_text(json.dumps(command, indent=2) + "\n")
success = False
process = None
try:
    with (logs / "qemu.log").open("w") as diagnostics:
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=diagnostics)

        def send(value=None):
            if value is not None:
                process.stdin.write(value.encode() + b"\n")
                process.stdin.flush()
            data = b""
            while b"(qemu)" not in data:
                if not select.select([process.stdout], [], [], 5)[0]:
                    raise RuntimeError("QEMU monitor timeout")
                chunk = os.read(process.stdout.fileno(), 4096)
                if not chunk:
                    raise RuntimeError("QEMU monitor closed")
                data += chunk

        def wait(predicate):
            deadline = time.monotonic() + args.timeout
            while time.monotonic() < deadline:
                if process.poll() is not None:
                    raise RuntimeError("QEMU exited")
                text = serial.read_text(errors="replace") if serial.exists() else ""
                if "PANIC" in text or "FATAL FAULT" in text:
                    raise RuntimeError("guest failed; inspect serial log")
                if predicate(text):
                    return
                time.sleep(0.2)
            raise RuntimeError("guest timeout; inspect screenshot and serial log")

        def type_command(value):
            keys = {" ": "spc", "/": "slash", "-": "minus", ".": "dot", "\n": "ret",
                    ":": "shift-semicolon", "|": "shift-backslash"}
            for character in value + "\n":
                key = keys.get(character, character)
                if character.isascii() and character.isupper():
                    key = "shift-" + character.lower()
                send(f"sendkey {key} 40")
                time.sleep(0.15)

        send()
        wait(lambda text: "font init end" in text and "initial render done" in text)
        time.sleep(2)
        if args.desktop_load:
            type_command("negoto create --bundle /alter/linux/debian-desktop desktop-load")
            type_command("negoto start desktop-load")
            time.sleep(20)
            # A separate Shell also gives the acquisition console its own
            # terminal; the desktop retains the terminal used at creation.
            for _ in range(25):
                send("mouse_move -100 -100")
                time.sleep(0.08)
            send("mouse_move 25 15")
            time.sleep(0.2)
            send("mouse_button 1")
            time.sleep(0.1)
            send("mouse_button 0")
            time.sleep(3)
        type_command("negoto run --bundle /alter/linux/debian netbench")
        time.sleep(5)
        type_command("curl -fsS http://10.0.2.2:18083/script | bash")
        wait(lambda _: completed.is_set())
        if any(row["label"] == "failed" for row in records):
            raise RuntimeError("Debian acquisition failed; inspect the posted APT log")
        success = True
        print("PASS Debian curl HTTP/HTTPS, file output and real APT acquisition", flush=True)
finally:
    if process is not None and process.poll() is None:
        try:
            send(f"screendump {logs / 'screen.png'} -f png")
            send("quit")
            process.wait(timeout=5)
        except (OSError, RuntimeError, subprocess.TimeoutExpired):
            process.kill()
            process.wait()
    for server, worker in zip(servers, workers):
        server.shutdown()
        server.server_close()
        worker.join()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(dict(success=success, bytes=len(payload), sha256=digest,
                                          samples=records, logs=str(logs)), indent=2) + "\n")
    if success and not args.keep_artifacts:
        shutil.copyfile(serial, args.output.with_suffix(".serial.log"))
        for name in ["OVMF_VARS.fd", "serial.log", "qemu.log", "screen.png", "network.pcap",
                     "command.json", "key.pem", "cert.pem"]:
            (logs / name).unlink(missing_ok=True)
        logs.rmdir()
