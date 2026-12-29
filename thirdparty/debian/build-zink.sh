#!/bin/sh
# Build one GLVND vendor from the same pinned Mesa release as the Venus ICD.
set -eu
export LC_ALL=C
source_tar=${1:?pass the Mesa source archive}
out=${2:?pass a new output directory}
mkdir "$out"
mkdir "$out/source"
tar --no-same-owner -xJf "$source_tar" --strip-components=1 -C "$out/source"
patch --batch --fuzz=0 -d "$out/source" -p1 <"$(dirname "$0")/mesa-26.0.3-zink-upload.patch"

# GLVND names the GLX and EGL entry points. Also give their Gallium
# dependency a private SONAME so a distro update cannot replace it.
target="$out/source/src/gallium/targets/dri/meson.build"
sed -i "s/^  libgallium_name = 'gallium-@0@'.*/  libgallium_name = 'gallium_nanami'/" "$target"
grep -qx "  libgallium_name = 'gallium_nanami'" "$target"

meson setup "$out/build" "$out/source" --wrap-mode=nodownload --prefix=/usr \
    --libdir=lib/x86_64-linux-gnu --buildtype=release -Doptimization=2 -Db_ndebug=true \
    -Dplatforms=x11 -Dgallium-drivers=zink -Dvulkan-drivers= -Dglx=dri -Degl=enabled \
    -Dgbm=enabled -Dllvm=disabled -Dglvnd=enabled -Dglvnd-vendor-name=nanami \
    -Dgles1=enabled -Dgles2=enabled -Dopengl=true -Dgallium-va=disabled \
    -Dbuild-tests=false -Dvideo-codecs= -Dvalgrind=disabled
ninja -C "$out/build" -j"${JOBS:-3}"
# Strip build-tree RUNPATHs before packaging the private vendor and its GBM backend.
meson install -C "$out/build" --no-rebuild --destdir "$(realpath "$out")/stage" --tags runtime --strip
cd "$out/stage/usr/lib/x86_64-linux-gnu"
for lib in libGLX_nanami.so.0 libEGL_nanami.so.0 libgallium_nanami.so gbm/dri_gbm.so; do
    readelf -d "$lib" > "$lib.dynamic"
    grep -Fq "Library soname: [${lib##*/}]" "$lib.dynamic"
    if grep -Eq '\((RPATH|RUNPATH)\)' "$lib.dynamic"; then
        echo "Unexpected library search path in $lib" >&2
        exit 1
    fi
done
grep -Fq "Shared library: [libgallium_nanami.so]" gbm/dri_gbm.so.dynamic
