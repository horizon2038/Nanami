# Native regression and performance harnesses

This package tests Nanami production code with host-side models for hardware,
IPC and storage. Architecture-specific cases run on supported host targets;
host tests alone do not validate physical hardware or Kernel behavior.

Run from the repository root using the pinned Rust toolchain:

```sh
cargo test --locked --manifest-path tests/native-performance/Cargo.toml \
  -- --test-threads=1
cargo test --locked --release --manifest-path tests/native-performance/Cargo.toml \
  -- --test-threads=1
```

Use `--test <name>` to select a target listed in [Cargo.toml](Cargo.toml).
Diagnostic features and ignored benchmarks must be enabled explicitly.
For the allocator's opt-in benchmark:

```sh
cargo test --locked --release --manifest-path tests/native-performance/Cargo.toml \
  --lib heap_benchmark -- --ignored --nocapture --test-threads=1
```

Keep measurement logs, result tables, profiles and experiment histories local
under the ignored `out/` directory. Commit regression sources and harness
changes, not generated measurements. Existing local measurement reports are
ignored and are not required test inputs.

Use disposable snapshots for guest validation. Do not write to a user's image
or physical USB device. Run normal timing comparisons without profilers or
overlapping build/test/VM jobs; keep diagnostic and normal observations separate.
