#!/usr/bin/env bash
# Compile only the DDX against a matching Xorg release. No host install.
set -euo pipefail
tarball=${1:?pass the xorg-server 21.1.16 or 21.1.22 orig.tar.gz}
out=${2:?pass a new output directory}
here=$(dirname "$0")
ddx=hw/xfree86/drivers/modesetting
digest=$(sha256sum <"$tarball")
case ${digest%% *} in
    59fa52b63f6f8747ee2c4716decb29ced249c4c574e2a18c96b7d3b1420f7fd9) version=21.1.16 ;;
    f8e4f677b313642d9e175b7c69a8aa5453b85636166407232e8b55870c700fa0) version=21.1.22 ;;
    *) echo "Unrecognized Xorg source SHA-256" >&2; exit 1 ;;
esac
echo "Verified Xorg $version"
mkdir -p "$out"
mkdir "$out/source"
tar -xzf "$tarball" -C "$out/source" --strip-components=1
patch --batch --fuzz=0 -d "$out/source" -p1 < "$here/xserver-21.1.22.patch"
cp "$here/nanami-dri3.c" "$here/nanami-present.h" "$out/source/$ddx/"
meson setup "$out/build" "$out/source" --wrap-mode=nodownload --buildtype=release \
    -Dxorg=true -Dglamor=false -Dglx=false -Dxnest=false -Dxvfb=false -Ddri3=true \
    -Ddrm=true -Dudev=false -Dudev_kms=false -Dsystemd_logind=false -Ddocs=false \
    -Ddevel-docs=false -Ddefault_font_path=built-ins -Dsecure-rpc=false
ninja -j "${JOBS:-3}" -C "$out/build" "$ddx/modesetting_drv.so"
