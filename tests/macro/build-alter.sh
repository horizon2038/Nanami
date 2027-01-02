#!/bin/bash
# Use the normal xtask release flags for a controlled, single-service contrast.
set -euo pipefail
revision=$(git rev-parse --verify "$1^{commit}")
out=$(realpath "$2")
mkdir -p "$out/src"
git archive "$revision" | tar -xC "$out/src"
cd "$out/src/nanami/servers"
export CARGO_TARGET_DIR="$PWD/target" CARGO_NET_OFFLINE=true SOURCE_DATE_EPOCH=1797512400 CARGO_BUILD_JOBS=5
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS NANAMI_ALTER_PROFILE NANAMI_LINUX_UNSUPPORTED_TRACE NANAMI_UTD_IMAGE
args=(--manifest-path "$PWD/apps/alter/linux/Cargo.toml" --release --locked
    -Z build-std=core,alloc,compiler_builtins -Z build-std-features=compiler-builtins-mem)
cargo rustc "${args[@]}" --bin utd-receiver --features receiver-image --target x86_64-unknown-none -- \
    -C relocation-model=pic -C opt-level=z -C codegen-units=1 \
    -C link-arg=--no-pie -C link-arg=--oformat=binary \
    -C "link-arg=-T$PWD/apps/alter/linux/src/receiver.ld"
export NANAMI_UTD_IMAGE="$CARGO_TARGET_DIR/x86_64-unknown-none/release/utd-receiver"
export CARGO_ENCODED_RUSTFLAGS="-C"$'\037'"link-arg=-T$PWD/targets/x86_64/linker/nanami_user.ld"
cargo build "${args[@]}" --features embedded-receiver --target "$PWD/targets/x86_64/x86_64-unknown-a9n.json" \
    -Z json-target-spec
cp "$CARGO_TARGET_DIR/x86_64-unknown-a9n/release/alter-linux" "$out/alter-linux"
cp "$NANAMI_UTD_IMAGE" "$out/utd-receiver"
