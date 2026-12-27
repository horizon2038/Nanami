#!/bin/sh
# Run the standard and synchronization validation checks separately from
# timing. Require evidence that the loader actually activated the layer.
set -eu
binary=${1:?pass the path to vk-check}
backend=${2:?select intel or lvp}
export VK_DRIVER_FILES=${3:?pass the absolute ICD JSON path}
case "$backend" in
    intel|lvp) ;;
    *) echo "expected intel or lvp" >&2; exit 2 ;;
esac
test -r "$VK_DRIVER_FILES"
unset VK_ICD_FILENAMES NANAMI_CHECK_ENGINE
export VK_INSTANCE_LAYERS=VK_LAYER_KHRONOS_validation
unset VK_LAYER_ENABLES
export VK_LAYER_VALIDATE_SYNC=1
export VK_LAYER_DEBUG_ACTION=VK_DBG_LAYER_ACTION_LOG_MSG
export VK_LAYER_LOG_FILENAME=stdout
export VK_LAYER_REPORT_FLAGS=info,warn,error
export VK_LOADER_DEBUG=layer
report=$(mktemp)
trap 'rm -f -- "$report"' EXIT
trap 'exit 1' INT TERM
check() {
    unset NANAMI_CHECK_ENGINE
    case "$backend/${1-}" in
        intel/external-map|intel/external-queue|lvp/*) ;;
        intel/*) export NANAMI_CHECK_ENGINE=local ;;
    esac
    if ! timeout -k 2 45 "$binary" "$backend" "$@" >"$report" 2>&1 ||
       ! grep -Eq 'Insert instance layer .*VK_LAYER_KHRONOS_validation' "$report" ||
       ! awk '/Current Enables:.*VK_VALIDATION_FEATURE_ENABLE_SYNCHRONIZATION_VALIDATION_EXT/ {found=1}
              /Current Validation Enabled:/ {block=1; next}
              block && /^[ \t]+- Synchronization[ \t]*$/ {found=1}
              !/^[ \t]+- / {block=0}
              END {exit !found}' "$report" ||
       grep -Eiq 'Validation (Error|Warning)|VUID-|SYNC-HAZARD|UNASSIGNED-|^ERROR|^WARNING' "$report"; then
        cat "$report" >&2
        echo "Validation failed for $backend ${1-offscreen}" >&2
        exit 1
    fi
    printf 'PASS %s %s with Vulkan validation\n' "$backend" "${1-offscreen}"
}
check
for mode in record timestamp timeline transfer future multi recovery; do
    check "$mode"
done
if [ "$backend" = intel ]; then
    for mode in external-map external external-sync external-queue external-fence; do
        check "$mode"
    done
fi
