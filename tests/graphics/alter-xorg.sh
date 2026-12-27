#!/bin/sh
# Start the X server on Alter's session card. xinit may mask a client
# failure, so the test also requires a successful graphics client exit.
set -eu
export PATH=/bin:/usr/bin HOME=/tmp XDG_RUNTIME_DIR=/tmp MESA_SHADER_CACHE_DISABLE=true
export DISPLAY=:0
case "${1:-lvp}" in
    lvp) export VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json ;;
    venus-lvp|venus-intel) test -n "${VK_DRIVER_FILES:-}" ;;
    *) exit 2 ;;
esac
config=/etc/X11/xorg-nanami.conf
weston_log=
case "${NANAMI_XORG_DRI3:-0}:${2:-}" in
    *:dri3|*:dri3-vk|*:dri3-cpu|1:x11|1:xcb|1:xlib|1:wayland|1:wayland-vk|1:glx11) config=/etc/X11/xorg-nanami-dri3.conf ;;
esac
if [ "${2:-}" = xcb ] || [ "${2:-}" = xlib ]; then
    set -- /usr/bin/vkcube --wsi "$2" --width 320 --height 320 --c 180
elif [ "${2:-}" = wayland ] || [ "${2:-}" = wayland-vk ]; then
    export XDG_RUNTIME_DIR=/tmp/wayland
    weston_log=$XDG_RUNTIME_DIR/weston.log
    /bin/busybox mkdir -m 700 "$XDG_RUNTIME_DIR"
    set -- /bin/busybox sh /bin/alter-weston.sh "$1" "$2"
elif [ "${2:-}" = glx11 ]; then
    if [ "$1" = venus-intel ]; then
        unset LIBGL_ALWAYS_SOFTWARE
    else
        export LIBGL_ALWAYS_SOFTWARE=1
    fi
    set -- /bin/busybox env MESA_LOADER_DRIVER_OVERRIDE=zink GALLIUM_DRIVER=zink \
        /bin/gl-check "$1" x11
else
    if [ "${2:-x11}" = x11 ]; then export NANAMI_CHECK_X_CURSOR=1; fi
    set -- /bin/vk-check "${1:-lvp}" "${2:-x11}"
fi
set -- /usr/bin/xinit "$@" -- /usr/lib/xorg/Xorg :0 -nolisten tcp -noreset -keeptty -dumbSched \
    -config "$config" -logfile /tmp/Xorg.0.log
if [ -z "$weston_log" ]; then
    exec "$@"
fi
# xinit can mask the client's exit code. Check the renderer from its
# parent after the X session ends as well as checking process exits.
"$@" || {
    /bin/busybox cat "$weston_log"
    exit 1
}
if [ "${NANAMI_XORG_DRI3:-0}" = 1 ]; then
    /bin/busybox grep -E 'GL renderer:|GL version:|Using GL renderer' "$weston_log"
    /bin/busybox grep -qi 'GL renderer:.*zink.*Venus' "$weston_log"
else
    /bin/busybox grep -i 'Using pixman renderer' "$weston_log"
fi
