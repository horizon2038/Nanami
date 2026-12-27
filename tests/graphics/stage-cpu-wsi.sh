#!/usr/bin/env bash
# Preserve the system ICD for comparisons. Select this build explicitly.
set -euo pipefail
root=${1:?pass a stage-virtgpu.sh tree}
dir=${2:?pass a Mesa build tree}/src/virtio/vulkan
so=$dir/libvulkan_virtio.so
dest=$root/usr/lib/nanami/venus
mkdir -p "$dest"
cp -L "$so" "$dest/"
so=$dest/libvulkan_virtio.so
if readelf -d "$so" | grep -E 'RPATH|RUNPATH' >/dev/null; then
    chrpath -d "$so"
fi
python3 - "$dir/virtio_icd.x86_64.json" "$dest/icd.json" <<'PY'
import json
from pathlib import Path
import sys
manifest = json.loads(Path(sys.argv[1]).read_text())
manifest["ICD"]["library_path"] = "/usr/lib/nanami/venus/libvulkan_virtio.so"
Path(sys.argv[2]).write_text(json.dumps(manifest, indent=2) + "\n")
PY
bash "$(dirname "$0")/stage-dependencies.sh" "$root" "$so"
if [ -n "${3:-}" ]; then
    server=$3/server/virgl_render_server
    cp -L "$server" "$dest/"
    bash "$(dirname "$0")/stage-dependencies.sh" "$root" "$server"
fi
