#!/bin/bash
# Match xtask's release target and linker script. Prepare only the Alpha
# payload, with the same archive and Booter kept in both comparison arms.
set -euo pipefail
rev=$(git rev-parse --verify "$1^{commit}")
out=$(realpath "$2")
src="$out/src"
mkdir "$src"
git archive "$rev" | tar -xC "$src"
spencer=$(git rev-parse "$rev:spencer")
git -C spencer archive "$spencer" | tar -xC "$src/spencer"
nun=$(git -C spencer rev-parse "$spencer:Nun")
git -C spencer/Nun archive "$nun" | tar -xC "$src/spencer/Nun"
cd "$src"
export CARGO_TARGET_DIR="$src/out/alpha-target" CARGO_NET_OFFLINE=true SOURCE_DATE_EPOCH=1797512400 CARGO_BUILD_JOBS=5
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS NANAMI_EXEC_PROFILE NANAMI_BOOT_TRACE
target=alpha-x86_64-unknown-a9n
mkdir -p out/targets
python3 -B - "$target" <<'PY'
from pathlib import Path
import json,sys
spec = json.loads(Path('targets/x86_64-unknown-a9n.json').read_text())
spec['pre-link-args']['ld.lld'][1] = str(Path('targets/x86_64/alpha.ld').resolve(strict=True))
Path('out/targets',sys.argv[1]+'.json').write_text(json.dumps(spec,indent=2))
PY
cargo build --locked --manifest-path "$src/nanami/Cargo.toml" --bin alpha --features alpha-entry \
    --target "$src/out/targets/$target.json" -Z json-target-spec -Z build-std=core,alloc,compiler_builtins \
    -Z build-std-features=compiler-builtins-mem --release
cp "$CARGO_TARGET_DIR/$target/release/alpha" "$out/alpha.full"
llvm-strip --strip-all -o "$out/alpha" "$out/alpha.full"
