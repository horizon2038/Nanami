#!/bin/sh
# Use the same Vulkan workload, shader inputs and pixel checker on the host.
set -eu
src=$(cd "$(dirname "$0")" && pwd)
native="$src/../../nanami/servers/core-services/intel-graphics-server/mesa/native"
out=${1:?pass build directory}
mkdir -p "$out"
for shader in triangle.vert triangle.frag verify.comp; do
    name=${shader##*.}
    glslangValidator -V --vn "$name" -o "$out/$name.h" "$src/$shader"
done
"${CC:-cc}" -std=c11 -O2 -Wall -Wextra -Werror -I"$native" -I"$out" \
    "$native/probe.c" "$src/driver-probe.c" -o "$out/driver-probe" -l:libvulkan.so.1
