#!/usr/bin/env bash
# Stage the X11 backend and kiosk shell for the distribution vkcube client.
# Use libraries from the extracted distribution tree or the matching host.
set -euo pipefail
root=$(realpath "${1:?pass a stage-vkcube.sh tree}")
stage=$(realpath "${2:-/}")
src=$(dirname "$0")
test -x "$root/usr/bin/xinit"
test -x "$root/usr/bin/vkcube"
arch=usr/lib/x86_64-linux-gnu
lib=$stage/$arch
modules=("$lib/libweston-14/x11-backend.so" "$lib/libweston-14/gl-renderer.so"
         "$lib/weston/kiosk-shell.so")
install -D -m 644 "$stage/usr/share/weston/wayland.png" "$root/usr/share/weston/wayland.png"
for f in "$stage/usr/bin/weston" "${modules[@]}"; do
    install -D -m 755 "$f" "$root/${f#"$stage/"}"
done
# Never copy the absolute path of the extracted package tree into the guest.
# Existing guest libraries take precedence over host copies.
export LD_LIBRARY_PATH="$lib/weston:$lib:$root/$arch"
LC_ALL=C ldd "$stage/usr/bin/weston" "${modules[@]}" | awk '
    /=> not found/ { print > "/dev/stderr"; failed = 1 }
    /=> \// { print $3 }
    END { exit failed }
' | sort -u | while read -r path; do
    target=$root/$arch/${path##*/}
    if [[ $path == "$lib/weston/"* ]]; then
        target=$root/$arch/weston/${path##*/}
    fi
    if [[ ! -e $target ]]; then
        install -D -m 755 "$path" "$target"
    fi
done
cp "$src/alter-weston.sh" "$src/alter-xorg.sh" "$src/alter-virtgpu.sh" "$root/bin/"
