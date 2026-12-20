#!/usr/bin/env python3
"""Build QEMU's -plugin argument from the matching unstripped A9N kernel."""
from pathlib import Path
import subprocess
import sys


def plugin_argument(plugin, kernel):
    symbols = subprocess.check_output(["nm", "-C", kernel], text=True).splitlines()
    targets = {
        "pf": "interrupt_handler_14",
        "kernel": "_syscall_handler",
        "ipc": "a9n::kernel::ipc_port::execute(",
        "fault": "a9n::kernel::ipc_port::operation_fault_call(",
        "space": "a9n::kernel::address_space::execute(",
    }
    args = [str(Path(plugin).resolve(strict=True))]
    for key, name in targets.items():
        hits = []
        for line in symbols:
            parts = line.split(maxsplit=2)
            if len(parts) != 3 or parts[1] not in ("t", "T"):
                continue
            symbol = parts[2].partition("(")[0] + "(" if name.endswith("(") else parts[2]
            if symbol == name:
                hits.append(parts[0])
        if len(hits) != 1:
            raise ValueError(f"expected one text symbol for {name!r}, found {hits}")
        args.append(f"{key}={hits[0]}")
    return ",".join(args)


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit("usage: vm-events.py vm-events.so kernel.elf")
    print(plugin_argument(*sys.argv[1:]))
