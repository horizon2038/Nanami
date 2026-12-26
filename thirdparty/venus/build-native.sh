#!/usr/bin/env bash
# Build the client codec only. The guest OS supplies its own transport,
# libc intrinsics and handle storage. No host libvulkan is linked.
set -euo pipefail
here=$(realpath "$(dirname "$0")")
source_dir=${1:?Mesa 26.0.3 source directory}/src/virtio/venus-protocol
out=${2:?private build directory}
mkdir -p "$out/protocol"
fixture="$here/../../tests/graphics"
for shader in triangle.vert triangle.frag verify.comp; do
    name=${shader##*.}
    glslangValidator -V --vn "$name" -o "$out/$name.h" "$fixture/$shader"
done
grep -q 'venus-protocol git-307d2d0b' "$source_dir/vn_protocol_driver.h"
# Keep the upstream generated sizes, encoders and decoders verbatim.
# Exclude the submission wrappers tied to Mesa's Linux vn_ring.
for section in transport instance device queue fence semaphore buffer device_memory command_pool command_buffer \
    image image_view render_pass framebuffer descriptor_set_layout descriptor_pool descriptor_set \
    pipeline_layout pipeline shader_module; do
    awk '/^#include "vn_ring.h"/ {next}
         /^static inline void vn_submit_/ {print "#endif"; found=1; exit}
         {print}
         END {if (!found) exit 1}' "$source_dir/vn_protocol_driver_$section.h" \
        >"$out/protocol/vn_protocol_driver_$section.h"
done
"${CC:-clang}" -std=c11 -O2 -ffreestanding -fno-stack-protector -fno-strict-aliasing \
    -mno-red-zone -mno-sse -mno-sse2 -Wall -Wextra -Werror -DNDEBUG \
    -I"$here/native" -I"$fixture" -I"$out" -isystem "$out/protocol" -isystem "$source_dir" \
    -c "$here/native/client.c" -o "$out/client.o"
ar rcs "$out/libnanami_venus.a" "$out/client.o"
