#!/bin/sh
# Build a self-contained shader fixture for native Linux and Alter/Linux.
set -eu
src=$(dirname "$0")
out=${1:?pass an output directory}
mkdir -p "$out"
for shader in triangle.vert triangle.frag verify.comp; do
    name=${shader##*.}
    glslangValidator -V --vn "$name" -o "$out/$name.h" "$src/$shader"
done
# libdrm's public headers include <drm.h> from its private include directory.
drm_cflags=$(pkg-config --cflags libdrm 2>/dev/null || true)
"${CC:-cc}" $drm_cflags -std=c11 -Wall -Wextra -Werror -O2 -I"$out" "$src/vulkan.c" "$src/kms.c" "$src/wsi.c" "$src/dri3.c" "$src/atomic.c" -l:libvulkan.so.1 -l:libgbm.so.1 -l:libxcb.so.1 -l:libxcb-dri3.so.0 -l:libxcb-present.so.0 -l:libxcb-sync.so.1 -l:libxshmfence.so.1 -l:libdrm.so.2 -o "$out/vk-check"
