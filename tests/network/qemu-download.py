#!/usr/bin/env python3
"""Measure a fixed 2-MiB Alter/Linux TCP download without TLS or filesystem I/O."""
import argparse
import json
import pathlib
import re
import shutil
import socketserver
import subprocess
import sys
import tempfile
import threading
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--image", type=pathlib.Path, required=True)
parser.add_argument("--output", type=pathlib.Path, required=True)
parser.add_argument("--smp", type=int, default=4)
parser.add_argument("--reorder", action="store_true", help="reorder one data segment per connection")
parser.add_argument("--repeat", type=int, default=1, choices=range(1, 6))
parser.add_argument("--keep-artifacts", action="store_true", help="retain packet captures and screenshots")
parser.add_argument("--program", default="nanami-net-download", help="guest probe basename")
args = parser.parse_args()
if re.fullmatch(r"[A-Za-z0-9_.-]+", args.program) is None:
    parser.error("--program must be a guest executable basename")
repo = pathlib.Path(__file__).resolve().parents[2]
records = []
errors = []
payload = bytes(range(256)) * 256


class Download(socketserver.StreamRequestHandler):
    def handle(self):
        self.connection.settimeout(300)
        try:
            if self.rfile.readline(128) != b"DOWNLOAD 2097152\n":
                raise ValueError("unexpected benchmark request")
            start = time.monotonic()
            for _ in range(32):
                self.connection.sendall(payload)
            submitted = time.monotonic() - start
            line = self.rfile.readline(256).decode("ascii").strip()
            match = re.fullmatch(r"mode=(\d+) bytes=(\d+) ns=(\d+) reads=(\d+) waits=(\d+)", line)
            if match is None:
                raise ValueError(f"missing guest completion report: {line!r}")
            mode, size, nanoseconds, reads, waits = map(int, match.groups())
            if mode not in (0, 1) or size != 2 * 1024 * 1024 or nanoseconds <= 0:
                raise ValueError(f"invalid guest completion: {line!r}")
            result = dict(mode=mode, bytes=size, ns=nanoseconds, reads=reads, waits=waits,
                          bytes_per_second=size * 1e9 / nanoseconds,
                          host_submission_seconds=submitted)
            records.append(result)
            print(json.dumps(result), flush=True)
        except Exception as error:
            errors.append(str(error))
            print(f"download server: {error}", file=sys.stderr, flush=True)


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True


with Server(("127.0.0.1", 18083), Download) as server:
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        result = subprocess.run([
            sys.executable, "-B", str(repo / "tests/alter-linux/qemu-smoke.py"),
            "--image", str(args.image.resolve()), "--smp", str(args.smp),
            "--internet", "--pcap", "--timeout", "300",
            *[item for _ in range(args.repeat) for item in ["--program", args.program]],
            *(["--reorder-download"] if args.reorder else []),
        ], cwd=repo, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        print(result.stdout, end="", flush=True)
    finally:
        server.shutdown()
        worker.join()
args.output.parent.mkdir(parents=True, exist_ok=True)
summary = dict(samples=records, errors=errors)
match = re.search(r"^Test logs: (.+)$", result.stdout, re.MULTILINE)
logs = None
if match is not None:
    candidate = pathlib.Path(match[1]).resolve()
    if candidate.parent == pathlib.Path(tempfile.gettempdir()).resolve() and candidate.name.startswith("nanami-alter-test-"):
        logs = candidate
        report = logs / "network-reorder.json"
        if report.exists():
            summary["reorder"] = json.loads(report.read_text())
args.output.write_text(json.dumps(summary, indent=2) + "\n")
if result.returncode != 0 or errors or sorted(row["mode"] for row in records) != sorted([0, 1] * args.repeat):
    raise SystemExit("TCP download benchmark failed; inspect guest and server logs")
if logs is not None and not args.keep_artifacts:
    shutil.copyfile(logs / "serial.log", args.output.with_suffix(".serial.log"))
    for name in ["serial.log", "qemu.log", "OVMF_VARS.fd", "screen.png", "network.pcap", "network-reorder.json"]:
        (logs / name).unlink(missing_ok=True)
    try:
        logs.rmdir()
    except OSError:
        print(f"Unrecognized artifacts retained: {logs}", file=sys.stderr)
