#!/usr/bin/env python3
"""Compare complete Xfce Fastfetch and Surf latency captures, one directory per boot."""

import argparse
import json
import math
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


def _browser_capture(text):
    # Discovery and polling counts vary. Accept exactly one completed X11
    # latency sequence and reject diagnostics, failures and concatenated runs.
    lines = [line for line in text.splitlines() if not line.startswith("SURF-OBSERVATION ")]
    workload = "local"
    ready = None
    if lines and lines[0] == "SURF-PAGE google-home-to-images-en":
        workload = lines.pop(0).split()[1]
        link = len(lines) == 5 and re.fullmatch(r"SURF-LINK ready-ns=(\d+)", lines.pop(2))
        if not link:
            raise ValueError("missing public link confirmation")
        ready = int(link[1])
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
    timings = {"Surf mapped": [mapped], "Surf responsive": [response],
               "Surf first paint": [int(first[1])], "Surf navigation": [int(nav[1])]}
    if ready is not None:
        if ready < int(first[1]):
            raise ValueError("link confirmed before first paint")
        timings["Surf link ready"] = [ready]
    return workload, timings


def surf(text):
    return _browser_capture(text)[1]


def _check_log(path, failures):
    # Older captures only kept the observer's stdout.
    if not path.exists():
        return
    with path.open(errors="replace") as stream:
        for line in stream:
            for marker in failures:
                if marker in line:
                    raise ValueError(f"{path.name} reports {marker}")


def gpu_profile(modules):
    """Return the device identities and module time from the separate --stat run."""
    gpu = [m for m in modules if m["type"] == "GPU"]
    if len(gpu) != 1 or "error" in gpu[0]:
        raise ValueError("expected one successful Fastfetch GPU module")
    devices = gpu[0].get("result")
    if not isinstance(devices, list) or not devices:
        raise ValueError("missing Fastfetch GPU devices")
    identity = []
    for device in devices:
        name = device.get("name") if isinstance(device, dict) else None
        if not isinstance(name, str) or not name.strip():
            raise ValueError("missing Fastfetch GPU name")
        identity.append((device.get("vendor"), name, device.get("platformApi")))
    ms = gpu[0].get("stat")
    if type(ms) not in (int, float) or not 0 < ms < math.inf:
        raise ValueError("invalid Fastfetch GPU module time")
    ns = round(ms * 1_000_000)
    if not ns:
        raise ValueError("Fastfetch GPU module time below one nanosecond")
    return tuple(identity), ns


def _capture(directory, accel, *, fastfetch_gpu=False):
    mode = directory / "mode.json"
    cache = None
    if accel == "both" or mode.is_file():
        device = json.loads(mode.read_text())
        cache = device["cache"]
        enabled = device["accel"]["enabled"]
        if accel == "both":
            accel = "kvm" if enabled else "tcg"
        if enabled is not (accel == "kvm") or cache["no-flush"] is not False:
            raise ValueError("unexpected QEMU accelerator or disabled flush")
    if not (directory / "redirect").read_bytes():
        raise ValueError("empty Fastfetch output")
    modules = json.loads((directory / "json").read_text())
    if not isinstance(modules, list) or not modules:
        raise ValueError("empty Fastfetch module list")
    kinds = tuple(item["type"] for item in modules)
    timings = fastfetch((directory / "ff.log").read_text())
    # A WebKit process or the guest itself can fail after both X11 paints.
    # Protection tests can deliberately fault a guest task on a healthy boot.
    _check_log(directory / "serial.log", ("===== FATAL FAULT HAS ",))
    _check_log(directory / "browser-err", (
        "web process terminated: crashed", "networkProcessCrashed()",
        "malloc():", "free():", "double free or corruption", "Segmentation fault",
        "g_atomic_rc_box_release_full: assertion 'real_box->magic == G_BOX_MAGIC' failed",
    ))
    workload, browser = _browser_capture((directory / "browser").read_text())
    timings.update(browser)
    conditions = (kinds, cache, workload)
    if fastfetch_gpu:
        identity, elapsed = gpu_profile(modules)
        conditions += (identity,)
        timings["Fastfetch GPU (--stat)"] = [elapsed]
    return accel, conditions, timings


def capture(directory, accel):
    _, conditions, timings = _capture(directory, accel)
    return conditions, timings


def comparisons(before, after, accel, *, fastfetch_gpu=False):
    seen = set()
    expected = None
    modes = ("kvm", "tcg") if accel == "both" else (accel,)
    groups = {mode: [{}, {}] for mode in modes}
    for index, boots in enumerate((before, after)):
        for path in boots:
            path = path.resolve()
            if path in seen:
                raise ValueError(f"{path} used twice")
            seen.add(path)
            try:
                mode, conditions, sample = _capture(path, accel, fastfetch_gpu=fastfetch_gpu)
                if expected is not None and expected != conditions:
                    if fastfetch_gpu and expected[-1] != conditions[-1]:
                        raise ValueError("different Fastfetch GPU devices or APIs")
                    raise ValueError("different Fastfetch module list, disk cache settings or Surf workload")
                expected = conditions
            except (KeyError, OSError, OverflowError, TypeError, ValueError) as error:
                raise ValueError(f"{path} {error}") from error
            for key, values in sample.items():
                groups[mode][index].setdefault(key, []).extend(values)
        if accel == "both":
            for mode in modes:
                if len(groups[mode][index].get("Fastfetch first", [])) < 2:
                    side = "before" if index == 0 else "after"
                    raise ValueError(f"need at least two {mode} boots in --{side}")
    return groups


def compare(before, after, accel):
    groups = comparisons(before, after, accel)
    return groups if accel == "both" else groups[accel]


def print_timings(mode, base, changed):
    print(mode.upper(), "seconds, lower is faster")
    print("metric\tbefore n\tafter n\tbefore median\tafter median\tchange\tbefore max\tafter max")
    for label, original in base.items():
        new = changed[label]
        a, b = median(original), median(new)
        print(label, len(original), len(new), f"{a / 1e9:.3f}", f"{b / 1e9:.3f}",
              f"{b / a - 1:+.1%}", f"{max(original) / 1e9:.3f}", f"{max(new) / 1e9:.3f}", sep="\t")


def assessment(kvm_before, kvm_after, tcg_before, tcg_after):
    if kvm_after < kvm_before and tcg_after < tcg_before:
        return "both faster"
    if 100 * kvm_after <= 95 * kvm_before:
        return "KVM >=5% shorter, review TCG"
    return "no joint gain"


def print_joint(kvm, tcg):
    print("metric\tKVM elapsed change\tTCG elapsed change\tmedian comparison")
    for label in kvm[0]:
        a, b, c, d = (median(group[label]) for group in (*kvm, *tcg))
        print(label, f"{b / a - 1:+.2%}", f"{d / c - 1:+.2%}", assessment(a, b, c, d), sep="\t")


def surf_stages(samples):
    # Subtract timestamps from the same boot. A difference of medians can
    # pair observations from different boots, especially for a public URL.
    milestones = ["Surf mapped", "Surf responsive", "Surf first paint"]
    if "Surf link ready" in samples:
        milestones.append("Surf link ready")
    stages = {}
    for left, right in zip(milestones, milestones[1:]):
        label = left + " to " + right.removeprefix("Surf ")
        stages[label] = [end - start for start, end in zip(samples[left], samples[right], strict=True)]
    return stages


def print_surf_stages(before, after):
    print("Surf stage\tbefore median (s)\tafter median (s)")
    original, changed = map(surf_stages, (before, after))
    for label, elapsed in original.items():
        print(label, f"{median(elapsed) / 1e9:.3f}", f"{median(changed[label]) / 1e9:.3f}", sep="\t")
    for name, samples in (("before", before), ("after", after)):
        paints = samples["Surf first paint"]
        print(f"Surf first paint under 5 s, {name}\t{sum(t < 5_000_000_000 for t in paints)}/{len(paints)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--accel", choices=("kvm", "tcg", "both"), required=True)
    parser.add_argument("--surf-stages", action="store_true",
                        help="show per-boot intervals and count first paints below five seconds")
    parser.add_argument("--fastfetch-gpu", action="store_true",
                        help="compare GPU module times from separate --stat runs with matching devices")
    for name in ("--before", "--after"):
        parser.add_argument(name, type=Path, nargs="+", required=True)
    args = parser.parse_args()
    try:
        groups = comparisons(args.before, args.after, args.accel, fastfetch_gpu=args.fastfetch_gpu)
    except ValueError as error:
        parser.error(str(error))
    for mode, timings in groups.items():
        print_timings(mode, *timings)
        if args.surf_stages:
            print_surf_stages(*timings)
    if args.accel == "both":
        print_joint(**groups)


if __name__ == "__main__":
    main()
