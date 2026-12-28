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

To check the Alter/Linux I/O and mapping counters, run the four syscall
fixtures with the diagnostic feature enabled.

```sh
cargo test --locked --release --manifest-path tests/native-performance/Cargo.toml \
  --features syscall-scope --test linux-drm --test linux-path-lookup \
  --test linux-deferred-mmap --test linux-readiness -- --test-threads=1
```

These tests use the production counters and a deterministic host clock.
They verify which operations are counted. For elapsed time and worker
placement use the [guest tests](alter-isolated-smp.md#reproduction).

Keep measurement logs, result tables, profiles and experiment histories local
under the ignored `out/` directory. Commit regression sources and harness
changes, not generated measurements. Existing local measurement reports are
ignored and are not required test inputs.

Use disposable snapshots for guest validation. Do not write to a user's image
or physical USB device. Run normal timing comparisons without profilers or
overlapping build/test/VM jobs; keep diagnostic and normal observations separate.

The optional stock-Surf fixture flag `--host-pixels` waits for independent
native-display pixel acknowledgements after each X11 paint. Its companion
`surf_native_pixels.py OWNED_PREPARED_IMAGE` runs a disposable USB-root QEMU
snapshot; the fixture binary and session hook must already be installed in the
owned image. Run from the repository root, with no existing image readers.
Review the native profile start/stop screenshots separately. XTest bypasses
native input delivery, and acknowledgement intervals include network and
screenshot overhead; neither measures hardware scanout or CPU utilization.

`--timing-split` separately records input injection, XSync, first matching
title, pixel-query work and socket waits. These are diagnostic wall intervals;
the title interval overlaps the queries/waits and must not be added to them.
Normal comparisons omit this flag. This mode retains the usual title/pixel
checks and does not measure native input delivery or hardware scanout.

During navigation, Surf's hovered URI can hide page-title changes. Keep bounded
paint polling until destination pixels allow pointer leave, then require the
exact page title as usual. Waiting only for a title event in that state adds an
observer-side delay even when the destination has already painted.

```sh
python3 -m unittest discover -s tests/native-performance -p test_host_display.py
cc -std=c11 -O2 -Wall -Wextra -Werror \
  tests/native-performance/surf-host-pixels-test.c -o out/surf-host-pixels-test
out/surf-host-pixels-test
cc -std=c11 -O2 -Wall -Wextra -Werror \
  tests/native-performance/surf-wait-policy-test.c -o out/surf-wait-policy-test
out/surf-wait-policy-test
```
