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
# Wayland is opt-in so the existing X11/headless build needs no
# Wayland development tools. Generate protocol code in the build tree.
set --
if [ "${NANAMI_VK_WAYLAND:-0}" = 1 ]; then
    protocols=${WAYLAND_PROTOCOLS_DIR:-$(pkg-config --variable=pkgdatadir wayland-protocols)}
    xdg="$protocols/stable/xdg-shell/xdg-shell.xml"
    wayland-scanner client-header "$xdg" "$out/xdg-shell-client.h"
    wayland-scanner private-code "$xdg" "$out/xdg-shell.c"
    set -- -DNANAMI_VK_WAYLAND "$src/wayland.c" "$out/xdg-shell.c" -l:libwayland-client.so.0
fi
# libdrm's public headers include <drm.h> from its private include directory.
drm_cflags=$(pkg-config --cflags libdrm 2>/dev/null || true)
target="$out/vk-check"
if [ "${NANAMI_VK_HOST_LIBRARY:-0}" = 1 ]; then
    # Run the same check inside a short-lived Linux integration test.
    # Keep the standalone executable and the guest rootfs untouched.
    set -- "$@" -Dmain=nanami_vk_check -fPIC -shared
    target="$out/libvk-check.so"
fi
"${CC:-cc}" $drm_cflags -std=c11 -Wall -Wextra -Werror -O2 -pthread -I"$out" "$src/vulkan.c" "$src/kms.c" "$src/wsi.c" "$src/dri3.c" "$src/atomic.c" "$@" -l:libvulkan.so.1 -l:libgbm.so.1 -l:libxcb.so.1 -l:libxcb-dri3.so.0 -l:libxcb-present.so.0 -l:libxcb-sync.so.1 -l:libxshmfence.so.1 -l:libdrm.so.2 -o "$target"
