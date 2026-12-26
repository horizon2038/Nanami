#!/bin/sh
# Start the X server on Alter's session card. xinit may mask a client
# failure, so the test also requires a successful graphics client exit.
set -eu
export PATH=/bin:/usr/bin HOME=/tmp XDG_RUNTIME_DIR=/tmp MESA_SHADER_CACHE_DISABLE=true
export DISPLAY=:0
case "${1:-lvp}" in
    lvp) export VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json ;;
    venus-lvp) test -n "${VK_DRIVER_FILES:-}" ;;
    *) exit 2 ;;
esac
config=/etc/X11/xorg-nanami.conf
case "${NANAMI_XORG_DRI3:-0}:${2:-}" in
    *:dri3|*:dri3-vk|*:dri3-cpu|1:x11|1:xcb|1:xlib|1:glx11) config=/etc/X11/xorg-nanami-dri3.conf ;;
esac
if [ "${2:-}" = xcb ] || [ "${2:-}" = xlib ]; then
    set -- /usr/bin/vkcube --wsi "$2" --width 320 --height 320 --c 180
elif [ "${2:-}" = glx11 ]; then
    set -- /bin/busybox env MESA_LOADER_DRIVER_OVERRIDE=zink GALLIUM_DRIVER=zink \
        LIBGL_ALWAYS_SOFTWARE=1 /bin/gl-check "$1" x11
else
    set -- /bin/vk-check "${1:-lvp}" "${2:-x11}"
fi
exec /usr/bin/xinit "$@" -- /usr/lib/xorg/Xorg :0 -nolisten tcp -noreset -keeptty -dumbSched \
    -config "$config" -logfile /tmp/Xorg.0.log
