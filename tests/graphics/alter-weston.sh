#!/bin/sh
# Keep the Weston client separator away from xinit's own option parser.
set -eu
renderer=pixman
if [ "${NANAMI_XORG_DRI3:-0}" = 1 ]; then
    # Stock Venus Wayland WSI consumes linux-dmabuf. The Pixman
    # renderer exposes only wl_shm, used by the software WSI paths.
    renderer=gl
    export MESA_LOADER_DRIVER_OVERRIDE=zink GALLIUM_DRIVER=zink LIBGL_ALWAYS_SOFTWARE=1
fi
case "$2" in
    wayland) side=320; set -- /usr/bin/vkcube --wsi wayland --width "$side" --height "$side" --c 180 ;;
    wayland-vk) side=256; set -- /bin/vk-check "$1" wayland ;;
    *) exit 2 ;;
esac
log=$XDG_RUNTIME_DIR/weston.log
exec /usr/bin/weston --no-config --backend=x11 --renderer="$renderer" --shell=kiosk \
    --width="$side" --height="$side" --idle-time=0 --socket=wayland-0 --log="$log" -- "$@"
