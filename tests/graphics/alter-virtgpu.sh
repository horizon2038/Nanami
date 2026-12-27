#!/bin/sh
# Launch the Linux client via its normal render node. No vtest socket.
set -eu
export PATH=/bin:/usr/bin HOME=/tmp XDG_RUNTIME_DIR=/tmp MESA_SHADER_CACHE_DISABLE=true
unset VN_DEBUG
icds=/usr/share/vulkan/icd.d
client=$icds/virtio_icd.json
target=venus-lvp
if [ "${1:-}" = service ]; then
    target=venus-intel
    shift
fi
# Stock Venus negotiates DRM swapchain images through DRI3. Keep
# direct Lavapipe and the separate CPU WSI build on the packaged DDX.
export NANAMI_XORG_DRI3=1
case "${1:-}" in
    notify-protocol|notify-futex|notify-server|notify-client|notify-server-protocol)
        private=/usr/lib/nanami/venus
        if [ "$1" != notify-server ] && [ "$1" != notify-server-protocol ]; then
            client=$private/icd.json
            test -r "$client"
        fi
        if [ "$1" != notify-client ]; then
            export RENDER_SERVER_EXEC_PATH=$private/virgl_render_server
            test -x "$RENDER_SERVER_EXEC_PATH"
        fi
        if [ "$1" != notify-protocol ] && [ "$1" != notify-server-protocol ]; then
            export NANAMI_VENUS_FUTEX=1
        else
            unset NANAMI_VENUS_FUTEX
        fi
        shift ;;
esac
if [ "${1:-}" = cpu-wsi ] || [ "${1:-}" = cpu-inline ]; then
    if [ "$1" = cpu-inline ]; then
        export VN_PERF=no_async_present
    fi
    shift
    unset NANAMI_XORG_DRI3
    client=/usr/lib/nanami/venus/icd.json
    test -r "$client"
    # This profile uses Xorg without DRI3 and Weston with Pixman. A
    # renderer can support SYNC_FD even when neither display accepts a
    # DMA-BUF. Select CPU presentation independently of the render device.
    export MESA_VK_WSI_DEBUG=sw
    echo "Using Nanami CPU WSI Venus ICD"
fi
if [ "${1:-}" = profile ]; then
    shift
    export NANAMI_VENUS_PROFILE=1
    case "${1:-}" in
        ''|webgpu|multi|recovery|timeline|transfer|record|timestamp|future|external|external-sync|external-fence|sync|blob|zink|zink-pbo|glx11|kms|atomic|gbm|swap|x11|xcb|xlib|wayland|wayland-vk|dri3|dri3-vk|dri3-cpu|xfce|info) ;;
        *[!0-9]*) exit 2 ;;
        *) export LP_NUM_THREADS="$1"; shift ;;
    esac
fi
case "${1:-}" in
    native) exec /bin/venus-server "$icds/lvp_icd.json" --native ;;
    info) set -- vulkaninfo --summary ;;
    sync) set -- sync-check venus ;;
    blob) set -- sync-check blob ;;
    multi|recovery|timeline|transfer|record|timestamp|future|external|external-sync|external-fence) set -- vk-check "$target" "$1" ;;
    native-webgpu)
        if [ "$target" = venus-intel ]; then
            export VK_DRIVER_FILES="$client"
            exec /bin/webgpu-worker --gpu-service
        fi
        export VK_DRIVER_FILES="$icds/lvp_icd.json"
        exec /bin/webgpu-worker ;;
    webgpu) set -- webgpu-check "$target" ;;
    webgpu-lvp)
        export VK_DRIVER_FILES="$icds/lvp_icd.json"
        exec /bin/webgpu-check lvp ;;
    zink|zink-pbo)
        export MESA_LOADER_DRIVER_OVERRIDE=zink GALLIUM_DRIVER=zink
        if [ "$target" = venus-intel ]; then
            unset LIBGL_ALWAYS_SOFTWARE
        else
            export LIBGL_ALWAYS_SOFTWARE=1
        fi
        if [ "$1" = zink-pbo ]; then
            set -- gl-check "$target" pipeline
        else
            set -- gl-check "$target"
        fi ;;
    xfce) set -- /bin/busybox sh /bin/alter-xfce.sh ;;
    x11|xcb|xlib|wayland|wayland-vk|dri3|dri3-vk|dri3-cpu|glx11) set -- /bin/busybox sh /bin/alter-xorg.sh "$target" "$1" ;;
    kms|atomic|gbm|swap|'') set -- vk-check "$target" "$@" ;;
    *) exit 2 ;;
esac
if [ "$target" = venus-intel ]; then
    export VK_DRIVER_FILES="$client" VK_ICD_FILENAMES="$client"
    exec "$@"
fi
exec /bin/venus-server "$icds/lvp_icd.json" "$client" "$@"
