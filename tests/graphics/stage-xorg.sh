#!/usr/bin/env bash
# Stage the same modesetting Xorg configuration as the Debian desktop.
set -euo pipefail
root=${1:?pass a graphics test root}
packages=${2:?pass a directory of extracted x86-64 Xorg packages}
here=$(dirname "$0")
test -x "$root/bin/busybox"
mkdir -p "$root"/{etc/X11,usr/share/X11,usr/lib/x86_64-linux-gnu,usr/bin,var/lib/xkb}
cp "$here/../../thirdparty/debian/profile/etc/X11/xorg-nanami.conf" "$root/etc/X11/"
cp "$here/alter-xorg.sh" "$root/bin/"
if [[ ! -e "$root/bin/sh" && ! -L "$root/bin/sh" ]]; then
    ln -s busybox "$root/bin/sh"
fi
cp -aL /usr/share/X11/xkb "$root/usr/share/X11/"
packages=$(realpath "$packages")
server="$packages/usr/lib/xorg"
modules=$server/modules
cp -aL "$server" "$root/usr/lib/"
cp -L "$packages"/usr/bin/{xinit,xkbcomp} "$root/usr/bin/"
# Resolve the private packages first and retain their guest-relative paths.
export LD_LIBRARY_PATH="$packages/usr/lib/x86_64-linux-gnu"
LC_ALL=C ldd "$server/Xorg" "$modules"/{drivers/modesetting_drv,input/evdev_drv,libshadow,libshadowfb}.so \
    "$packages"/usr/bin/{xinit,xkbcomp} | awk '
    /=> not found/ { print > "/dev/stderr"; failed = 1 }
    /=> \// { print $3 }
    END { exit failed }
' | sort -u | while read -r lib; do
    dest="$root${lib#"$packages"}"
    mkdir -p "$(dirname "$dest")"
    cp -L "$lib" "$dest"
done
