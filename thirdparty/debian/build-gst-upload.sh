#!/bin/sh
# Build glupload against the same trixie release as the guest GL runtime.
# Keep Debian's fixes and resolve GStreamer libraries from the guest.
set -eu
src=$1
debian=$2
out=$3
mkdir "$out"
tar -xJf "$src" -C "$out" --no-same-owner --strip-components=1
tar -xJf "$debian" -C "$out" --no-same-owner
while read -r name; do
    patch -s --batch --fuzz=0 -d "$out" -p1 < "$out/debian/patches/$name"
done < "$out/debian/patches/series"
patch --batch --fuzz=0 -d "$out" -p1 <"$(dirname "$0")/gst-plugins-base-1.26.2-upload.patch"
export DEB_BUILD_MAINT_OPTIONS=hardening=+all
export CPPFLAGS="$(dpkg-buildflags --get CPPFLAGS)"
export CFLAGS="$(dpkg-buildflags --get CFLAGS)"
export LDFLAGS="$(dpkg-buildflags --get LDFLAGS)"
meson setup "$out/build" "$out" --prefix=/usr --wrap-mode=nodownload \
    --buildtype=plain -Dauto_features=disabled -Dgl=enabled -Dorc=enabled -Dx11=enabled -Ddrm=enabled \
    -Dgl-graphene=enabled -Dgl-jpeg=enabled -Dgl-png=enabled \
    -Dgl_winsys=x11,wayland,gbm -Dgl_platform=egl,glx -Dgl_api=opengl,gles2
ninja -C "$out/build" -j"${JOBS:-2}" ext/gl/libgstopengl.so
plugin="$out/build/ext/gl/libgstopengl.so"
chrpath -d "$plugin"
strip --strip-unneeded "$plugin"
if readelf -d "$plugin" | grep -Eq 'RPATH|RUNPATH'; then
    exit 1
fi
