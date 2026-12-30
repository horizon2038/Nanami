#!/usr/bin/env bash
# Build only the Linux Venus ICD. No system-wide install or source edits.
set -euo pipefail
source_tar=${1:?pass Ubuntu mesa_26.0.3.orig.tar.xz}
out=${2:?pass a new output directory}
patch_file=$(dirname "$0")/mesa-26.0.3-cpu-wsi.patch
expected=ddb7443d328e89aa45b4b6b80f077bf937f099daeca8ba48cabe32aab769e134
printf '%s  %s\n' "$expected" "$source_tar" | sha256sum -c -
mkdir -p "$out"
mkdir "$out/source"
tar -xJf "$source_tar" --strip-components=1 -C "$out/source"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$patch_file"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/mesa-26.0.3-futex.patch"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/mesa-26.0.3-supervised-blobs.patch"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/mesa-26.0.3-blob-buffers.patch"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/mesa-26.0.3-feedback.patch"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/mesa-26.0.3-command-storage.patch"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/mesa-26.0.3-wait.patch"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/mesa-26.0.3-x11-shm.patch"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/mesa-26.0.3-x11-present.patch"
meson setup "$out/build" "$out/source" --wrap-mode=nodownload --buildtype=release \
    -Dplatforms="${NANAMI_VENUS_PLATFORMS:-x11}" -Dgallium-drivers= -Dvulkan-drivers=virtio -Dglx=disabled \
    -Degl=disabled -Dgbm=disabled -Dllvm=disabled -Dshared-glapi=disabled \
    -Dgles1=disabled -Dgles2=disabled -Dopengl=false -Dbuild-tests=false \
    -Dvideo-codecs= -Dvalgrind=disabled
ninja -C "$out/build" ${JOBS:+-j"$JOBS"} src/virtio/vulkan/libvulkan_virtio.so src/virtio/vulkan/virtio_icd.x86_64.json
