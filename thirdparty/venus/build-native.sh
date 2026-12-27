#!/usr/bin/env bash
# Build the client codec only. The guest OS supplies its own transport,
# libc intrinsics and handle storage. No host libvulkan is linked.
set -euo pipefail
here=$(realpath "$(dirname "$0")")
client="$here/../../nanami/servers/libs/nanami-venus/native"
source_dir=${1:?Mesa 26.0.3 source directory}/src/virtio/venus-protocol
out=${2:?private build directory}
mkdir -p "$out/protocol"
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
compile() {
    "${CC:-clang}" -std=c11 -O2 -ffreestanding -fno-stack-protector -fno-strict-aliasing \
        -mno-red-zone -mno-sse -mno-sse2 -Wall -Wextra -Werror -DNDEBUG \
        -I"$client" -I"$out" -isystem "$out/protocol" -isystem "$source_dir" \
        -c "$1" -o "$out/$2.o"
    ar rcs "$out/lib$3.a" "$out/$2.o"
}
glslangValidator -V -Os -g0 --vn blend_spv -o "$out/compose.h" "$client/compose.comp"
compile "$client/client.c" client nanami_venus
if [[ ${3:-} == --library-only ]]; then exit 0; fi

fixture="$here/../../tests/graphics"
# Exercise the release wire decoder on the build host. This does not
# require a Vulkan device, a loader or a Nanami runtime.
"${HOST_CC:-clang}" -std=c11 -O2 -Wall -Wextra -Werror -Wno-unused-function -DNDEBUG \
    -I"$client" -I"$out" -isystem "$out/protocol" -isystem "$source_dir" \
    "$fixture/native-device.c" -o "$out/native-device"
"$out/native-device"
for shader in triangle.vert triangle.frag verify.comp; do
    name=${shader##*.}
    glslangValidator -V --vn "$name" -o "$out/$name.h" "$fixture/$shader"
done
compile "$fixture/native-client.c" smoke nanami_venus_smoke
# This consumer must compile against the public headers without the
# generated encoders or the client's private include paths.
"${CC:-clang}" -std=c11 -O2 -ffreestanding -fno-stack-protector \
    -mno-red-zone -mno-sse -mno-sse2 -Wall -Wextra -Werror -I"$client" \
    -c "$fixture/native-present.c" -o "$out/present.o"
ar rcs "$out/libnanami_venus_smoke.a" "$out/present.o"
