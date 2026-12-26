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
"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -O2 -I"$out" "$src/vulkan.c" "$src/kms.c" "$src/wsi.c" -l:libvulkan.so.1 -l:libgbm.so.1 -l:libxcb.so.1 -o "$out/vk-check"
