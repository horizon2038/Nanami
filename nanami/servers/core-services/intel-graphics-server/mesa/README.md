# Nanami's private Intel Vulkan drivers

This build provides Mesa ANV for Skylake, Kaby Lake (including Kaby
Lake-R) and Coffee Lake, and HasVK for Broadwell. Hardware support is
experimental. The [verification record](../../../../../docs/gpu-linux-kvm.md)
distinguishes execution on a Linux host via VirtIO, offline checks and
direct hardware operation.

## Build

Use `cargo xtask servers --arch x86_64 --graphics` from the repository
root. The [component recipe](recipe.toml) supplies the private drivers.
The [Debian disk](../../../../../thirdparty/debian/README.md#build-a-disk)
also enables this build and defaults to automatic interrupt selection.

### Manual driver development

For a separate development build, run from the repository root on Linux x86-64. The reference build uses
Meson 1.7, Ninja, Python 3 with Mako, PyYAML and packaging, pkg-config,
Clang/LLVM/LLD 19, LLVM development packages for the host with
libclc and the SPIR-V translator, Zig 0.14.1, GNU binutils, make and
glslangValidator. Put the LLVM tools, including llvm-objcopy and llvm-ar,
on PATH. The cross build uses Zig's libc++ sources. Host dependencies
also include Mesa's normal development headers for libdrm and Vulkan.
Use trusted release archives. The build verifies their SHA-256 digests
before unpacking and disables Meson wrap downloads.

```sh
src=$PWD/downloads
dir=$PWD/out/intel
JOBS=3 bash nanami/servers/core-services/intel-graphics-server/mesa/build-native.sh \
    "$src/mesa_26.0.3.orig.tar.xz" \
    "$src/virglrenderer_1.3.0.orig.tar.bz2" \
    "$src/libdrm_2.4.124.orig.tar.xz" \
    "$src/musl_1.2.5.orig.tar.gz" "$dir"
export NANAMI_INTEL_MESA="$dir/build/nanami"
export NANAMI_INTEL_RCS_PROBE=auto
export NANAMI_VENUS_NATIVE="$dir/client"
bash nanami/servers/libs/nanami-venus/native/build.sh "$dir/mesa" "$NANAMI_VENUS_NATIVE"
```

The reference tarballs come from the Ubuntu Mesa and Debian
virglrenderer, libdrm and musl source packages. The script builds
mesa_clc and vtn_bindgen2 for the host using the same Mesa source.
To reuse those two tools, set NANAMI_MESA_TOOLS to a matching Mesa
Meson build directory. Keep the output directory private and use a fresh
one when changing compiler versions. The script leaves system drivers,
ICD manifests and the input source archives alone.

With these variables exported, follow the
[Debian image instructions](../../../../../thirdparty/debian/README.md#intel-gpu-profiles).
The normal image continues to build without any of the three variables.
The `auto` policy tries MSI. It uses bounded polling when conventional
MSI is absent or when unmasking the common interrupt master could
route another function's events or conflict with the inherited display
power policy. Choose `msi` to require interrupt delivery and `1` to
test polling explicitly. An active master, an occupied GT0, a failed
configuration transaction or a lost MSI fails the interrupt probe.
The driver never replays a submission after a lost interrupt.
Both completion methods require the memory fence, context save,
engine idle and pixel verification for the resident GPU service.
Leave the compositor on its normal CPU path for initial device testing.

## Execution boundary

The output directory contains libnanami_anv.a and libnanami_hasvk.a.
Symbols are private to each archive, including Mesa globals, constructors,
the embedded Venus decoder and C runtime. The final object check rejects
dynamic dependencies, syscall instructions and thread-segment accesses.
Both archives link into intel-graphics-server. A PCI identity readback,
GT fuses and the reset inventory determine which ICD may start.

Mesa's Linux BO/exec/sync calls are replaced in private build copies by
the [Intel server interface](nanami_intel.h).
Each producer owns its handles, mapping
leases, sync objects and saved RCS image. The driver owns the PPGTT,
DMA budget and completion route. Device discovery, queue submission and
readback go through the same adapter as application workloads.
The server will accept Venus clients only after MI stores, context saves,
triangle pixels and compute output have all passed. A failed or uncertain
submission cannot trigger a software success result. External file
descriptors, foreign DMA-BUF import, placed mappings, protected buffers
and direct display access are excluded from this private ICD. Clients
use the virtual DRM and display services.

The private callback table in nanami_intel.h is version 3. Rebuild both
archives and the matching server together. The inventory includes the
GT timestamp frequency so Mesa and the command streamer agree on the
period of Vulkan timestamps. The resource callback resolves
a supervisor-authorized Venus resource to its page span, original memory
type and producer-local GEM handle. The renderer pins the complete BO
for DMA-BUF export. A CPU mapping requires coherent host-visible memory.
For device-only exports, the private ICD identifies the dedicated BO
directly. The server retains it without calling `vkMapMemory` or lending
CPU pages. The recipient binds the same pages into its own PPGTT.
Repeated imports in one producer reuse the handle. Removing the grant
prevents new imports while existing handles and mappings retain the pages.
No host fd or physical address crosses the Venus interface.

For the supervised Venus endpoint, Alter/Linux owns the SYNC_FD files.
Queue markers track the original submissions. The decoder consumes
exported binary payloads inside the private ICD, including a signal
still queued behind a timeline wait. Only an already satisfied temporary
binary payload can be imported after the guest has waited on its FD.
The ICD never opens a Linux descriptor. This does not enable opaque FD
or timeline semaphore export. See [the test log](../../../../../docs/gpu-linux-kvm.md).

For a queue wait on a future timeline point the private ICD uses Mesa's
deferred submission list. Each device drains it on submit and on a CPU
signal. A pending wait keeps its command buffers and fence in order.
The producer never blocks a second producer or starts a pthread to wait
on its own callback stream. The actual 64-bit counter stays in the
Intel server. A CPU wait with a zero timeout can test it without waiting.
An unresolved blocking CPU wait on this same stream is still unsupported.

## Host controls

These optional tests require the Linux graphics fixture dependencies
described in [tests/graphics](../../../../../tests/graphics/README.md). The
resident test spawns separate processes and intentionally withholds
execution. Successful pipeline compilation and rejection of unchanged
memory are the expected outcomes.

```sh
python3 -B nanami/servers/core-services/intel-graphics-server/venus/build.py \
    "$src/virglrenderer_1.3.0.orig.tar.bz2" "$dir/renderer"
sh tests/graphics/renderer.sh "$dir/client" "$dir/renderer" "$NANAMI_INTEL_MESA"
sh tests/graphics/build.sh "$dir/check"
NANAMI_VK_HOST_LIBRARY=1 sh tests/graphics/build.sh "$dir/check"
NANAMI_MESA_INTEL="$dir/build" NANAMI_TEST_NATIVE_ICD=1 NANAMI_TEST_VENUS=1 \
NANAMI_VK_CHECK="$dir/check/vk-check" \
cargo test --release --locked --manifest-path tests/native-performance/Cargo.toml \
    --test gpu-blt -- --ignored mesa_resident --test-threads=1 --nocapture
```

The renderer test interrupts four clients after binding and mapping
a staging buffer. It requests 42,840,132 and 1,920,000 bytes, the sizes
seen in the browser reports. Each size is exercised with both teardown
orders. One path detaches the live ring before unmapping the buffer.
The other closes the context with the device and mapping still live.
Both paths must invoke the release callback exactly once. The next
client reuses the same context and resource IDs.

These interruptions intentionally produce `destroying context ... with
a valid instance` and `destroying device with valid objects`. Those
messages report what the client left for the renderer to destroy.
The resident test checks that the simulated device has no live handles
or mappings after cleanup. The ordinary host check also verifies pixels
from the next client.

NANAMI_MESA_INTEL is the test's Meson tree. NANAMI_INTEL_MESA is the
server's archive directory one level below it. The resident test iterates
the complete PCI inventory in nanami-uapi. Direct results
require the [physical machine checks](../../../../../docs/gpu-bare-metal.md).
