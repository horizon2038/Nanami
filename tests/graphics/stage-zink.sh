#!/usr/bin/env bash
# Add Zink to the staged x86-64 GLVND / Mesa test root.
set -euo pipefail
root=${1:?pass a staged root}
check=${2:?pass gl-check}
lib=${3:-/usr/lib/x86_64-linux-gnu}
cp -L "$check" "$root/bin/gl-check"
files=("$lib/libEGL_mesa.so.0" "$lib/dri/zink_dri.so")
cp -L --parents "${files[@]}" /usr/share/glvnd/egl_vendor.d/50_mesa.json "$root"
bash "$(dirname "$0")/stage-dependencies.sh" "$root" "${files[@]}" "$check"
