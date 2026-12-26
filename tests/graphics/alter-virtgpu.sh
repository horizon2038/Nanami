#!/bin/sh
# Launch the Linux client via its normal render node. No vtest socket.
set -eu
export PATH=/bin:/usr/bin HOME=/tmp XDG_RUNTIME_DIR=/tmp MESA_SHADER_CACHE_DISABLE=true
unset VN_DEBUG
icds=/usr/share/vulkan/icd.d
case "${1:-}" in
    info) set -- vulkaninfo --summary ;;
    zink)
        export MESA_LOADER_DRIVER_OVERRIDE=zink GALLIUM_DRIVER=zink LIBGL_ALWAYS_SOFTWARE=1
        set -- gl-check venus-lvp ;;
    kms|'') set -- vk-check venus-lvp "$@" ;;
    *) exit 2 ;;
esac
exec /bin/venus-server "$icds/lvp_icd.json" "$icds/virtio_icd.json" "$@"
