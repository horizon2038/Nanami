#!/bin/sh
# Run from a disposable Alter/Linux guest with BusyBox. The renderer and the
# client must load different ICDs. Require Mesa's Venus ID on the client.
set -eu
export PATH=/bin:/usr/bin
export HOME=/tmp XDG_RUNTIME_DIR=/tmp MESA_SHADER_CACHE_DISABLE=true
export VTEST_SOCKET_NAME="/tmp/vtest-$$"
export VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json
virgl_test_server --venus --no-virgl --no-loop-or-fork --socket-path "$VTEST_SOCKET_NAME" &
server=$!
cleanup() {
    kill "$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    busybox rm -f "$VTEST_SOCKET_NAME"
}
trap cleanup EXIT
tries=0
while [ ! -S "$VTEST_SOCKET_NAME" ]; do
    tries=$((tries + 1))
    if [ "$tries" -ge 100 ] || ! kill -0 "$server" 2>/dev/null; then
        echo "vtest socket unavailable" >&2
        exit 1
    fi
    busybox sleep 0.1
done
export VK_DRIVER_FILES=/usr/share/vulkan/icd.d/virtio_icd.json VN_DEBUG=vtest
if [ "${1:-}" = info ]; then
    vulkaninfo --summary
elif [ "${1:-}" = zink ]; then
    MESA_LOADER_DRIVER_OVERRIDE=zink GALLIUM_DRIVER=zink LIBGL_ALWAYS_SOFTWARE=1 gl-check venus-lvp
else
    vk-check venus-lvp "$@"
fi
