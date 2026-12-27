#!/usr/bin/env bash
# Build a private Linux Venus render server and, optionally, QEMU's library.
set -euo pipefail
source_tar=${1:?pass the virglrenderer 1.2.0 or 1.3.0 orig.tar.bz2}
out=${2:?pass a new output directory}
shift 2
platforms='[]'
coherent=false
for option; do
    case $option in
        --qemu) platforms=egl ;;
        --coherent-dmabuf) coherent=true ;;
        *) echo "usage: $0 SOURCE OUTPUT [--qemu] [--coherent-dmabuf]" >&2; exit 2 ;;
    esac
done
digest=$(sha256sum <"$source_tar")
case ${digest%% *} in
    f4f52db11297b52b35c8c2d5bf5e21b7997b52f8bfad99ea2b1c155997cff4ad) version=1.2.0 ;;
    088040d130eaa0458a978fe7867fbfb1fcf1fdff52bf3b27a00658828bc4189f) version=1.3.0 ;;
    *) echo "Unrecognized virglrenderer source SHA-256" >&2; exit 1 ;;
esac
echo "Verified virglrenderer $version"
mkdir -p "$out"
mkdir "$out/source"
tar -xjf "$source_tar" --strip-components=1 -C "$out/source"
# 1.3 already accounts for glibc exposing C23 call_once.
if [[ $version == 1.2.0 ]]; then
    patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/virglrenderer-1.2.0-glibc.patch"
fi
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/virglrenderer-1.2.0-futex.patch"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/virglrenderer-1.2.0-fence.patch"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/virglrenderer-1.2.0-blob-buffers.patch"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/virglrenderer-1.2.0-blob-images.patch"
# Opt in only for displays that read linear DMA-BUFs on a unified-memory GPU.
if $coherent; then
    patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/virglrenderer-1.2.0-coherent-dmabuf.patch"
fi
meson setup "$out/build" "$out/source" --buildtype=release --prefix=/usr \
    --wrap-mode=nodownload -Dvenus=true -Dplatforms="$platforms" -Dtests=false \
    -Dvulkan-dload=true -Dvalgrind=false
ninja -C "$out/build" ${JOBS:+-j"$JOBS"} server/virgl_render_server
