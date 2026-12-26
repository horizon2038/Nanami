#!/usr/bin/env bash
# Use the distribution Vulkan-Tools application and its stock WSI paths.
set -euo pipefail
root=${1:?pass a stage-xorg.sh tree}
cube=${2:-/usr/bin/vkcube}
test -x "$root/usr/bin/xinit"
install -m 755 "$cube" "$root/usr/bin/vkcube"
bash "$(dirname "$0")/stage-dependencies.sh" "$root" "$cube"
cp "$(dirname "$0")/alter-xorg.sh" "$root/bin/"
