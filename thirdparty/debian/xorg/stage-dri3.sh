#!/usr/bin/env bash
# Keep the packaged modesetting module and default configuration intact.
set -euo pipefail
root=${1:?pass the guest root with an Xorg configuration}
build=${2:?pass the build directory from thirdparty/debian/xorg/build.sh}
config=$root/etc/X11
if [ "$(grep -c 'Option "kmsdev"' "$config/xorg-nanami.conf")" != 1 ]; then
    echo "Expected one KMS device in xorg-nanami.conf" >&2
    exit 1
fi
modules=/usr/lib/nanami/dri3
dest=$root$modules/drivers/modesetting_drv.so
mkdir -p "$(dirname "$dest")"
cp "$build/hw/xfree86/drivers/modesetting/modesetting_drv.so" "$dest"
# Meson records library directories when using a local development sysroot.
dynamic=$(readelf -d "$dest")
if grep -E 'RPATH|RUNPATH' <<<"$dynamic" >/dev/null; then
    chrpath -d "$dest"
fi
{
    printf 'Section "Files"\n    ModulePath "%s"\n    ModulePath "/usr/lib/xorg/modules"\nEndSection\n\n' "$modules"
    sed '/Option "kmsdev"/a\    Option "NanamiRenderNode" "/dev/dri/renderD128"' "$config/xorg-nanami.conf"
} >"$config/xorg-nanami-dri3.conf"
