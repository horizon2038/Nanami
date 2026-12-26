#!/bin/sh
# Run the Vulkan client through Xfce autostart inside a real D-Bus session.
set -eu
export PATH=/bin:/usr/bin
if [ "${1:-}" = check ]; then
    rc=0
    /bin/vk-check venus-lvp xfce || rc=$?
    xfce4-session-logout --logout --fast
    exit "$rc"
fi
export HOME=/root USER=root LOGNAME=root LANG=C.UTF-8
export XDG_RUNTIME_DIR=/run/user/0 XDG_CURRENT_DESKTOP=XFCE XDG_MENU_PREFIX=xfce-
export DESKTOP_SESSION=xfce XDG_SESSION_TYPE=x11 GSETTINGS_BACKEND=keyfile
busybox chmod 700 "$XDG_RUNTIME_DIR"
dbus-uuidgen --ensure=/etc/machine-id
config=/etc/X11/xorg-nanami.conf
if [ "${NANAMI_XORG_DRI3:-0}" = 1 ]; then
    config=/etc/X11/xorg-nanami-dri3.conf
fi
exec /usr/bin/xinit /usr/bin/dbus-run-session /usr/bin/xfce4-session -- \
    /usr/lib/xorg/Xorg :0 -nolisten tcp -noreset -keeptty -dumbSched \
    -config "$config" -logfile /tmp/Xorg.0.log
