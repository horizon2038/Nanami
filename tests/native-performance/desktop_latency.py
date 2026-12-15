#!/usr/bin/env python3
"""Compare complete Xfce Fastfetch and Surf latency captures, one directory per boot."""

import argparse
import json
from pathlib import Path
import re
from statistics import median


def fastfetch(text):
    lines = text.splitlines()
    if len(lines) != 9 or lines[-1] != "FF-PASS":
        raise ValueError("expected eight trials followed by FF-PASS without a syscall trace")
    samples = []
    for i, target in enumerate(["tty"] * 6 + ["redirect", "json"]):
        match = re.fullmatch(rf"trial={i} target={target} elapsed_ns=([1-9][0-9]*) status=0", lines[i])
        if not match:
            raise ValueError(f"invalid Fastfetch trial {i}")
        samples.append(int(match[1]))
    # The last command uses --stat and runs outside the timing comparison.
    return {"Fastfetch first": samples[:1], "Fastfetch repeat": samples[1:6],
            "Fastfetch file": samples[6:7]}


def surf(text):
    # Discovery and polling counts vary. Accept exactly one completed X11
    # latency sequence and reject diagnostics, failures and concatenated runs.
    lines = [line for line in text.splitlines() if not line.startswith("SURF-OBSERVATION ")]
    if len(lines) != 4 or lines[-1] != "SURF-INTERACTIVE-STATUS=0":
        raise ValueError("expected a complete unprofiled Surf latency run")
    paint = r"SURF-INTERACTIVE stage={} x11-pixels=pass elapsed-ns=(\d+)"
    first = re.fullmatch(paint.format("first-paint"), lines[0])
    start = re.fullmatch(r"SURF-STARTUP mapped-ns=(\d+) responsive-ns=(\d+) ping-roundtrip-ns=(\d+)", lines[1])
    nav = re.fullmatch(paint.format("navigation"), lines[2])
    if not first or not start or not nav:
        raise ValueError("missing startup or pixel confirmation")
    mapped, response, ping = map(int, start.groups())
    if not 0 < mapped <= response <= int(first[1]) or ping > response - mapped or not int(nav[1]):
        raise ValueError("inconsistent Surf times")
    return {"Surf mapped": [mapped], "Surf responsive": [response],
            "Surf first paint": [int(first[1])], "Surf navigation": [int(nav[1])]}


def capture(directory, accel):
    mode = directory / "mode.json"
    cache = None
    if mode.is_file():
        device = json.loads(mode.read_text())
        cache = device["cache"]
        if device["accel"]["enabled"] is not (accel == "kvm") or cache["no-flush"] is not False:
            raise ValueError("unexpected QEMU accelerator or disabled flush")
    if not (directory / "redirect").read_bytes():
        raise ValueError("empty Fastfetch output")
    modules = json.loads((directory / "json").read_text())
    if not isinstance(modules, list) or not modules:
        raise ValueError("empty Fastfetch module list")
    kinds = tuple(item["type"] for item in modules)
    timings = fastfetch((directory / "ff.log").read_text())
    timings.update(surf((directory / "browser").read_text()))
    return (kinds, cache), timings


def compare(before, after, accel):
    seen = set()
    expected = None
    groups = []
    for boots in (before, after):
        group = {}
        for path in boots:
            if str(path) in seen:
                raise ValueError(f"{path} used twice")
            seen.add(str(path))
            try:
                conditions, sample = capture(path, accel)
                if expected is not None and expected != conditions:
                    raise ValueError("different Fastfetch module list or disk cache settings")
                expected = conditions
            except (KeyError, OSError, TypeError, ValueError) as error:
                raise ValueError(f"{path} {error}") from error
            for key, values in sample.items():
                group.setdefault(key, []).extend(values)
        groups.append(group)
    return groups


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--accel", choices=("kvm", "tcg"), required=True)
    for name in ("--before", "--after"):
        parser.add_argument(name, type=lambda value: Path(value).resolve(), nargs="+", required=True)
    args = parser.parse_args()
    try:
        base, changed = compare(args.before, args.after, args.accel)
    except ValueError as error:
        parser.error(str(error))
    print(args.accel.upper(), "seconds, lower is faster")
    print("metric\tbefore n\tafter n\tbefore median\tafter median\tchange\tbefore max\tafter max")
    for label, original in base.items():
        new = changed[label]
        a, b = median(original), median(new)
        print(label, len(original), len(new), f"{a / 1e9:.3f}", f"{b / 1e9:.3f}",
              f"{b / a - 1:+.1%}", f"{max(original) / 1e9:.3f}", f"{max(new) / 1e9:.3f}", sep="\t")


if __name__ == "__main__":
    main()
