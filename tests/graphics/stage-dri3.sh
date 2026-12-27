#!/usr/bin/env bash
# Keep the packaged modesetting module and default configuration intact.
set -euo pipefail
root=${1:?pass a stage-xorg.sh tree}
build=${2:?pass the build directory from thirdparty/xorg/build.sh}
config=$root/etc/X11
modules=/usr/lib/nanami/dri3
dest=$root$modules/drivers/modesetting_drv.so
mkdir -p "$(dirname "$dest")"
cp "$build/hw/xfree86/drivers/modesetting/modesetting_drv.so" "$dest"
# Meson records library directories when using a local development sysroot.
if readelf -d "$dest" | grep -E 'RPATH|RUNPATH' >/dev/null; then
    chrpath -d "$dest"
fi
bash "$(dirname "$0")/stage-dependencies.sh" "$root" "$dest"
{
    printf 'Section "Files"\n    ModulePath "%s"\n    ModulePath "/usr/lib/xorg/modules"\nEndSection\n\n' "$modules"
    sed '/Option "kmsdev"/a\    Option "NanamiRenderNode" "/dev/dri/renderD128"' "$config/xorg-nanami.conf"
} >"$config/xorg-nanami-dri3.conf"
