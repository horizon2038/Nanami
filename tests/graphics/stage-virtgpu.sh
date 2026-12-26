#!/usr/bin/env bash
set -euo pipefail
root=${1:?pass a stage-venus.sh tree}
worker=${2:?pass the venus-server binary}
test -x "$root/usr/libexec/virgl_render_server"
cp -L "$worker" "$root/bin/venus-server"
cp "$(dirname "$0")/alter-virtgpu.sh" "$root/bin/"
bash "$(dirname "$0")/stage-dependencies.sh" "$root" "$worker"
