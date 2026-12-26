#!/usr/bin/env bash
# Build a private Linux Venus render server. Keep the system libvirglrenderer
# for the worker and the unmodified render server for compatibility tests.
set -euo pipefail
source_tar=${1:?pass virglrenderer_1.2.0.orig.tar.bz2}
out=${2:?pass a new output directory}
expected=f4f52db11297b52b35c8c2d5bf5e21b7997b52f8bfad99ea2b1c155997cff4ad
printf '%s  %s\n' "$expected" "$source_tar" | sha256sum -c -
mkdir -p "$out"
mkdir "$out/source"
tar -xjf "$source_tar" --strip-components=1 -C "$out/source"
# glibc can expose C23 call_once when _GNU_SOURCE is defined.
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/virglrenderer-1.2.0-glibc.patch"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/virglrenderer-1.2.0-futex.patch"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/virglrenderer-1.2.0-fence.patch"
meson setup "$out/build" "$out/source" --buildtype=release --prefix=/usr \
    --wrap-mode=nodownload -Dvenus=true -Dplatforms=[] -Dtests=false \
    -Dvulkan-dload=true -Dvalgrind=false
ninja -C "$out/build" server/virgl_render_server
