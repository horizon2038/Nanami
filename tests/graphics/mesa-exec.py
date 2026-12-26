#!/usr/bin/env python3
"""Instrument the inert Intel DRM test library from a trusted Mesa build tree."""
import json
from pathlib import Path
import shlex
import subprocess
import sys

build = Path(sys.argv[1]).resolve()
source = Path(__file__).with_suffix(".c").resolve()
library = "src/intel/tools/libintel_noop_drm_shim.so"
subprocess.run(["ninja", library], cwd=build, check=True)
entry = next(item for item in json.loads((build / "compile_commands.json").read_text())
             if item["file"].endswith("/intel/tools/intel_noop_drm_shim.c"))
cc = shlex.split(entry["command"])
# Use the very same headers, configuration, generated files and archives.
# Leave Mesa's original object and shared library intact.
obj = "nanami-mesa-exec.o"
subprocess.run([*cc[:cc.index("-MD")], "-c", str(source), "-o", obj], cwd=build, check=True)
commands = subprocess.check_output(["ninja", "-t", "commands", library], cwd=build, text=True)
link = shlex.split(commands.splitlines()[-1])
link[link.index(library)] = "nanami-mesa-exec.so"
link[link.index(library + ".p/intel_noop_drm_shim.c.o")] = obj
subprocess.run(link, cwd=build, check=True)
