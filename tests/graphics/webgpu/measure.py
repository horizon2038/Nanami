#!/usr/bin/env python3
"""Run the Linux Vulkan WebGPU fixture under a fixed CPU mask.

Collect one record per independent process. An optional second executable
allows interleaved measurements while changing the worker implementation.
Require observed i915 render work in the Intel process itself.
"""
import argparse
import json
import os
import pathlib
import re
import statistics
import subprocess
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2] / "alter-linux"))
from venus_engine import render_ns


def sample(binary, driver, icd, pci, cpus):
    command = ["taskset", "-c", ",".join(map(str, cpus)), str(binary), driver]
    environment = dict(os.environ, VK_DRIVER_FILES=str(icd))
    peaks = {}
    with subprocess.Popen(command, env=environment, text=True, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT) as proc:
        deadline = time.monotonic() + 30
        files = pathlib.Path("/proc") / str(proc.pid) / "fdinfo"
        while proc.poll() is None:
            if time.monotonic() >= deadline:
                proc.kill()
                raise RuntimeError(f"Timed out running {command}")
            for fd in files.glob("*"):
                try:
                    reading = render_ns(fd.read_text(), pci)
                except (FileNotFoundError, ProcessLookupError):
                    continue
                if reading:
                    client, ns = reading
                    peaks[client] = max(peaks.get(client, 0), ns)
            time.sleep(0.002)
        output = proc.communicate()[0]
    marker = "Intel open-source Mesa driver" if driver == "intel" else "llvmpipe"
    result = re.search(rf"^PASS wgpu {marker} frames=64 checked=4177920 ns=(\d+)$", output, re.M)
    if proc.returncode or not result or (sum(peaks.values()) > 0) != (driver == "intel"):
        raise RuntimeError(f"Missing device or pixel evidence for {command} {peaks}\n{output}")
    row = {"render_ns": int(result[1]), "i915_ns": sum(peaks.values())}
    profile = re.search(r"^\[wgpu.profile\] frames=64 (.*)$", output, re.M)
    if profile:
        for stage, ns in re.findall(r"(\w+)-ns=(\d+)", profile[1]):
            row[stage + "_ns"] = int(ns)
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=pathlib.Path)
    parser.add_argument("--reference", type=pathlib.Path)
    parser.add_argument("--driver", choices=("intel", "lvp"), required=True)
    parser.add_argument("--icd", type=pathlib.Path, required=True)
    parser.add_argument("--render-node", type=pathlib.Path)
    parser.add_argument("--cores", type=int, nargs="+", default=[1, 4])
    parser.add_argument("--runs", type=int, default=5)
    args = parser.parse_args()
    cpus = sorted(os.sched_getaffinity(0))
    if args.runs <= 0 or not all(0 < count <= len(cpus) for count in args.cores):
        parser.error("select a positive run count and an available CPU count")
    if args.driver == "intel" and not args.render_node:
        parser.error("Intel measurement requires --render-node")
    pci = None
    if args.render_node:
        node = args.render_node.resolve(strict=True)
        gpu = (pathlib.Path("/sys/class/drm") / node.name / "device").resolve(strict=True)
        if int((gpu / "vendor").read_text(), 0) != 0x8086:
            parser.error("expected an Intel render node")
        pci = gpu.name
    programs = {"current": args.binary.resolve(strict=True)}
    if args.reference:
        programs["reference"] = args.reference.resolve(strict=True)
    for count in args.cores:
        results = {name: [] for name in programs}
        for index in range(args.runs):
            order = list(programs) if index % 2 == 0 else list(reversed(programs))
            for name in order:
                row = sample(programs[name], args.driver, args.icd.resolve(strict=True), pci, cpus[:count])
                results[name].append(row)
        for name, rows in results.items():
            median = {key: statistics.median(r[key] for r in rows) for key in rows[0]}
            print(json.dumps(dict(driver=args.driver, pci=pci, cpus=cpus[:count], name=name,
                                  median=median, runs=rows)), flush=True)


if __name__ == "__main__":
    main()
