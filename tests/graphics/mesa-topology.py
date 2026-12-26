#!/usr/bin/env python3
"""Compile the host compatibility test in a configured Mesa 26.0.3 Intel build."""
import json
import pathlib
import shlex
import subprocess
import sys

build = pathlib.Path(sys.argv[1]).resolve()
source = pathlib.Path(__file__).with_suffix(".c").resolve()
archives = ["src/intel/dev/libintel_dev.a", "src/util/libmesa_util.a",
            "src/util/blake3/libblake3.a", "src/c11/impl/libmesa_util_c11.a"]
subprocess.run(["ninja", *archives], cwd=build, check=True)
# Match the generated headers, compiler, defines and include paths in this
# exact configuration. Only use a trusted, locally generated build tree.
entry = next(item for item in json.loads((build / "compile_commands.json").read_text())
             if item["file"].endswith("/intel/dev/i915/intel_device_info.c"))
command = shlex.split(entry["command"])
compiler = command[:command.index("-MD")]
subprocess.run([*compiler, "-ffunction-sections", "-fdata-sections", str(source),
                "-o", "nanami-mesa-topology", "-Wl,--gc-sections", "-Wl,--start-group",
                *archives, "-Wl,--end-group", "-lm", "-ldl", "-pthread"], cwd=build, check=True)
