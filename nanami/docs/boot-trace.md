# Userland boot trace

Build with `NANAMI_BOOT_TRACE=1` to display Nanami startup progress on the
firmware framebuffer without requiring serial access:

```sh
NANAMI_BOOT_TRACE=1 cargo xtask build --skip-cpp --no-linux-bins \
  --linux-rootfs-dir thirdparty/tinycore/build-desktop/overlay \
  --rootfs thirdparty/tinycore/build-desktop/rootfs.img \
  --output-image thirdparty/tinycore/build-desktop/nanami-tinycore.img --offline
```

An existing rootfs is reused. Omitting the variable produces a normal build;
`cargo xtask run --image ...` runs the image as-is and does not rebuild it.

The trace starts immediately after Nanami configures its initial IPC buffer and
maps the framebuffer, before root capability-space construction or heap setup.
It follows the Booter into the independent Alpha address space, including
capability-space, allocator, heap, handoff and core-service startup messages.
Panics also appear while the trace owns the display. Numbered rows wrap, keeping
the latest progress visible without allocating a log buffer. Serial logging
keeps its existing verbosity.

Alpha construction checkpoints also cover ELF parsing, capability conversion,
physical reservations, temporary mapping, zeroing/copying, target mapping,
resource transfer and PCB configuration. A checkpoint describes the next
operation being attempted, not proof that it completed. In particular,
`Alpha Booter preparing independent Alpha` does not mean Alpha has started.
These verbose diagnostic writes can slow boot when tracing is enabled.

Only the upper 240 framebuffer rows are mapped. This diagnostic supports 32-bit
framebuffers, pixel or byte strides, and at most 1024 mapped 4-KiB pages (including
the physical offset). Unsupported geometry fails explicitly. The bootstrap
reserves a 256-KiB metadata pool from RAM and records the consumed extent before
launching Alpha. Device Generics are borrowed only until Alpha's allocator is
ready: both address-space mappings are removed before revoking the temporary
frames, and Alpha then maps canonical frames through its normal memory manager.
Unused Device prefixes remain available for later MMIO allocation.

The trace is disabled and unmapped before framebuffer information is handed to
a display driver, or before an overlapping MMIO mapping is granted. It does not
write into the framebuffer after driver takeover. It does not modify Kernel
mapping policy, the boot ABI, or Kernel/HAL code.

Kernel execution before Nanami enters userland is outside this trace's scope.
If no Nanami trace appears, the failure may still precede the initial userland
entry, IPC setup, or framebuffer mapping.
