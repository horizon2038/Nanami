#!/usr/bin/env bash
# Only for a fresh, disposable x86-64 desktop fixture with trusted packages.
set -euo pipefail
root=$(realpath "${1:?pass a disposable stage-xorg.sh tree}")
[[ $root != / && -f "$root/bin/vk-check" && -f "$root/bin/alter-xorg.sh" ]]
pkg=$(realpath "${2:?pass the extracted Xfce packages}")
pixbuf=$(realpath "${3:?pass libgdk_pixbuf-2.0.so.0 with built-in PNG support}")
here=$(dirname "$0")
lib=usr/lib/x86_64-linux-gnu
test -x "$pkg/usr/bin/xfce4-session"
test -x "$root/usr/lib/xorg/Xorg"
mkdir -p "$root"/{root,run/user/0,etc/fonts,etc/xdg/autostart,var/cache/fontconfig,usr/share/dbus-1/session.d}
cp -a "$pkg"/etc/xdg/. "$root/etc/xdg/"
cp -a "$here/../../thirdparty/debian/profile/etc/xdg/." "$root/etc/xdg/"
cp -a "$pkg"/usr/bin/. "$root/usr/bin/"
cp -a "$pkg/$lib/." "$root/$lib/"
for name in applications backgrounds dbus-1 desktop-directories icons pixmaps themes Thunar xfce4 xfwm4; do
    cp -a "$pkg/usr/share/$name" "$root/usr/share/"
done
cp -a --parents -t "$root" /usr/lib/locale/C.utf8 /usr/share/{fonts/truetype/dejavu,icons/Adwaita,icons/hicolor/index.theme,glib-2.0/schemas,dbus-1/session.conf,mime,gtk-3.0} \
    "/$lib/gdk-pixbuf-2.0" "/$lib/gconv"/{gconv-modules,gconv-modules.d,ISO8859-1.so} /usr/bin/{dbus-daemon,dbus-run-session,dbus-uuidgen,dbus-send}
cat >"$root/etc/fonts/fonts.conf" <<'XML'
<fontconfig>
  <dir>/usr/share/fonts</dir>
  <cachedir>/var/cache/fontconfig</cachedir>
</fontconfig>
XML
printf 'root:x:0:0:root:/root:/bin/sh\n' >"$root/etc/passwd"
printf 'root:x:0:\n' >"$root/etc/group"
printf '127.0.0.1 localhost nanami\n' >"$root/etc/hosts"
"${CC:-cc}" -O2 -std=c11 -Wall -Wextra -Werror "$here/wait-desktop.c" -o "$root/bin/wait-desktop"
cp "$here/alter-xfce.sh" "$root/bin/"
cat >"$root/etc/xdg/autostart/nanami-graphics.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Nanami graphics test
Exec=/bin/busybox sh /bin/alter-xfce.sh check
OnlyShowIn=XFCE;
DESKTOP
mapfile -t plugins < <(find "$pkg/$lib/xfce4" "/$lib/gdk-pixbuf-2.0" -name '*.so' -type f)
LD_LIBRARY_PATH="$pkg/$lib" LC_ALL=C ldd "$pixbuf" "$pkg"/usr/bin/{xfce4-session,xfce4-session-logout,xfwm4,xfdesktop,xfce4-panel,xfsettingsd,thunar,xfconf-query} \
    "$pkg/$lib"/xfce4/{xfconf/xfconfd,panel/migrate,panel/wrapper-2.0} "${plugins[@]}" \
    /usr/bin/{dbus-daemon,dbus-run-session,dbus-uuidgen,dbus-send} | awk '
    /=> not found/ { print > "/dev/stderr"; failed = 1 }
    /=> \// { print $3 }
    END { exit failed }
' | sort -u | while read -r path; do
    if [[ "$path" != "$pkg/"* ]]; then
        cp -L --parents "$path" "$root"
    fi
done
cp -L "$pixbuf" "$root/$lib/libgdk_pixbuf-2.0.so.0"
if readelf -d "$root/$lib/libgdk_pixbuf-2.0.so.0" | grep -E 'RPATH|RUNPATH' >/dev/null; then
    chrpath -d "$root/$lib/libgdk_pixbuf-2.0.so.0"
fi
