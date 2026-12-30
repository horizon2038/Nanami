# GPU continuation on Linux KVM

Starting point is feature/gpu-acceleration at 98aff133. Keep
[gpu-acceleration.md](gpu-acceleration.md) for prior results and follow
[gpu-acceleration-draft.md](gpu-acceleration-draft.md). Preserve the
provided out/lvp.img (SHA-256 029e0b0475ce988a2d241613c27f6b33c586f45ad90007a854afc19c7088335a).
Use out/gpu-resume for disposable files. Only current and previous
test generations are retained. Keep dependencies and input data separate.

1. Reproduce same-sender IPC and native composition on Linux KVM.
2. Compare with native Linux Mesa hardware and CPU baselines. Trace
   bottlenecks before changing transport or scheduling.
3. Connect trusted resident Mesa allocations and submissions to the
   private Intel driver. Require actual retirement and pixel verification
   before claiming hardware support. Check regression and remaining
   platform coverage against sections 18 and 19.

## Boot diagnostics

Intel N150, Linux 6.12.116+deb13-amd64, QEMU 10.0.13, CPUs 0-3.
The original image timed out before Honoka at one vCPU. VirtIO GPU
MSI-X came up. VirtIO block reported unsupported. HMP read 0x400 at
BAR0+12 and 0x100821 sectors at BAR0+20. Both default and explicit
128-entry settings showed 1024 at the legacy queue size register.
A 1024-entry split ring needs 28678 bytes with used_event and
avail_event, exceeding the 16384-byte fixed reservation. Check this
against the guest after rebuilding. The first host Intel ANV test
identified 8086:46d4 (ADL-N), driver ID 6, and passed 64 frames.
This hardware is outside the initial Gen8–9.5 targets.

## Same-sender reproduction

Rebuilt the release boot components, retaining the supplied root partition
and its application binaries. The DMA layout now follows the negotiated
split ring size. Guest reported qsize=1024. Eight lifecycle tests passed.
Ran GPU-HANDOFF.md with taskset 0-3, 9 peers × 3 launches. Each number
is a median across peers of their 64-round-trip means in microseconds.
Each pair is 1 word / 64 words. CPU placement comes from Alpha spawn records.

| vCPUs | sender PID | CPU | same | split |
|---:|---:|---:|---:|---:|
| 1 | 34 | 0 | 2.386 / 3.194 | — |
| 1 | 44 | 0 | 2.834 / 3.899 | — |
| 1 | 54 | 0 | 2.266 / 2.967 | — |
| 4 | 34 | 2 | 3.821 / 3.052 | 11.168 / 9.293 |
| 4 | 44 | 3 | 3.783 / 2.984 | 11.9445 / 10.5125 |
| 4 | 54 | 1 | 4.069 / 3.305 | 10.4095 / 9.7245 |

Each 4-vCPU group had three local and six remote peers. The cross-CPU
cost persists. It is smaller here than the WSL2 observation (87.212 µs),
with CPU and QEMU version also changed. No basis to attribute the
difference solely to WSL2 or to change global placement.

Both native Vulkan tests reported CPU Lavapipe (13) for client and
Honoka, passed 4,177,920 checked pixels and 4 image commits, and
passed independent screen capture. Times are totals in ms.

| vCPUs | 64 frames | 64 properties | batched ×4 | copied planes | mapped planes | 4 presents |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 90.658 | 19.177 | 4.999 | 18.163 | 17.070 | 6.495 |
| 4 | 102.898 | 17.965 | 4.674 | 21.501 | 20.430 | 10.377 |

## Hardware virtualization plan

The host has an ADL-N GPU driven by Linux i915, outside the native
Intel backend range. Use the independent VirtIO-GPU Venus option in
section 4.4 to exercise host ANV from Nanami. Require explicit opt-in
on the QEMU side and verify the driver, rendered pixels and host
execution. This cannot validate the private Gen8/9 RCS path.

QEMU 10.0.13 with virtio-vga-gl, blob=on, venus=on, hostmem=256M
and egl-headless on renderD128 exposed three capsets. The driver found
a 256 MiB host-visible shared-memory capability, negotiated VIRGL,
RESOURCE_BLOB and CONTEXT_INIT, queried Venus and retained 2D scanout.
The booted Honoka still used the software renderer in this test.
The native codec was built from the pinned Mesa 26.0.3 protocol with
clang and glslangValidator. The renderer is selected separately.

Alpha device lease tests passed with the documented serial harness
(292 active private page cases, 3 opt-in skips, 5 runtime cases).
Parallel harness shared counters disagreed in five unrelated tests.
The first direct run on four CPUs reached the Venus ring and failed
at instance creation (stage 3, token 4, tail 224). At one CPU the
first shell command was lost. Retest with the compositor readiness
check and inspect the actual reply and retirement.

With dedicated timer notification slot 31, descriptor completion + ring
retirement progressed to the property benchmark (stage 11, token 19).
The Linux vtest control passed 64 frames over host Intel ANV on 46d4.

Stage 11 occurred on the first scalar Properties reply. The reply contained
8086:46d4 and API 1.3.305. Debian virglrenderer 1.1.0 caps the minor version
for the cached Properties result, but forwards Properties2 to the 1.4.305
ICD. Use the common supported version and validate both device identities
in the existing batched negotiation round trip.

After core/extended property reconciliation both one and four vCPUs
completed all 64 frames with driver 6, PCI 46d4, API 1.3.305 and
4,177,920 checked pixels. On four vCPUs, a QEMU descendant named
virgl-1-gpu_ren, fd 7, DRM client 78 (i915 0000:00:02.0), accumulated
85,852 to 35,309,508 ns of render engine time. Both guest runs
reported four Honoka image commits. HMP screendump returned 'no
surface' for EGL, so independent scanout verification was still open.

## Independent scanout

A local Unix-socket-only QEMU VNC display alongside egl-headless exposes
the 2D scanout. Request raw RGB via RFB 3.8 and run the same PPM triangle
test as for ordinary VirtIO. Both one and four vCPUs passed. Honoka used
Lavapipe in these runs, the native application used ANV via Venus.

| vCPUs | 64 frames (ms) | properties | batched ×4 | copied planes | mapped planes | 4 presents |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 101.925 | 5.219 | 1.364 | 25.240 | 27.148 | 138.962 |
| 4 | 115.295 | 44.660 | 5.643 | 32.739 | 30.172 | 85.651 |

Next step is to allow the authenticated consumer to import just the
coherent Vulkan staging allocation. Keep stream, reply and control data
private. Defer resource teardown while another client still owns a view.

## Concurrent application and Honoka sessions

Alpha now confirms absence of a lost grant via its canonical device-page
ledger. The app grants one peer access to the exact staging allocation.
The importer obtains the address directory directly from gpu-service.
Closing a producer defers the release of resources while imported.
Passed Alpha 293, runtime 6, GPU 34 and Honoka Vulkan 18 host tests.
First KVM runs with NANAMI_HONOKA_VULKAN_DRIVER=gpu-service and native
--gpu-vulkan showed two 8086:46d4 devices reporting Intel driver ID 6,
a verified screen triangle and 4 commits. One/four vCPUs respectively
took 112.240/110.303 ms for 64 verified frames, 87.449/81.753 ms
for four presents and produced 101/102 additional compositor tiles.
First two groups of 64 tiles averaged 2.113/2.141 ms (one vCPU)
and 2.092/2.170 ms (four) just in the compositor submit-wait span.
Need independent per-renderer execution evidence and an interval breakdown.

The first automated one-vCPU i915 samples showed 35,206,340 ns of render
progress in the new ANV child (DRM client 104) and 15,970,448 ns in the
resident Honoka child (client 102). The four-vCPU child gained 34,457,436 ns.
Combining screen tests exposed a harness issue. Exactly 200 pixels starting
at (200,200) differed from the initial reference, where the helper clicks
to restore shell focus. Also the second native program was typed while
no window had keyboard focus. Restore focus between native programs,
keeping the pointer on shell content outside both checked rectangles.
Keep the full reference comparison.

After restoring focus outside the fixture, all 43,008 layered pixels
matched before and after damage, including the unchanged border (one
vCPU). On SMP a net-server message interrupted the opening tag padding
of the Honoka identity log. Require the full service name and every
driver field, independent of leading serial padding.

## Renderer profiling

Enabled NANAMI_HONOKA_VULKAN_PROFILE=1 and NANAMI_VENUS_PROFILE=1.
The harness compares the PCI ID with the selected render node. It samples
only QEMU descendants with libvulkan_intel.so mapped, excluding QEMU's
EGL scanout. Require progress on a newly created i915 client for the
application and on the pre-existing one for Honoka. On four vCPUs, five
consecutive launches gained 33.76–35.07 ms each (clients 126–134).
Honoka gained 39.28 ms (client 124). Five launches exceeded the available
three free slots. Both CPU counts passed the 43,008-pixel layer test.
Before ring changes, each group of 64 steady-state Honoka batches used
64 control packets. Median four-vCPU wait after descriptor consumption
was 107.30 ms for 62.5 timer sleeps per group, versus 36.02 ms for
submission. Application groups had median 19.5 idle wakeups but sent
64 packets. Therefore wake only on IDLE for the direct path and try
shorter absolute alarms with exponential backoff. Preserve worker fences.
Baseline medians with profiling enabled are in milliseconds. CPU measures
QEMU only over the shell program including the independent capture interval.

| vCPUs | N | properties | ×4 | 64 frames | 4 presents | tile submit-wait | QEMU CPU |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 1 | 46.945 | 2.459 | 108.813 | 104.718 | 2.424 | 480 |
| 4 | 5 | 24.537 | 4.278 | 125.433 | 86.180 | 2.393 | 720 |

With idle-only vkNotifyRingMESA and absolute alarms starting at 50 µs,
both boots completed all five launches, each with per-client engine
progress, all pixel checks and four releases. Both also passed 43,008
layered pixels with four-layer fusion. With profiling enabled, application
groups needed median 4 / 3.5 control packets per 64 batches. Honoka
continued to wake an idle renderer most of the time. In particular the
one-vCPU tile samples were slower. Repeat without internal timestamps
and separate rendering throughput from interactive composition latency.

| vCPUs | N | properties | ×4 | 64 frames | 4 presents | tile submit-wait | QEMU CPU |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 5 | 10.727 | 1.648 | 52.891 | 100.891 | 2.776 | 480 |
| 4 | 5 | 11.589 | 1.732 | 59.625 | 87.524 | 2.295 | 610 |

## Private Intel Mesa connection

The available build host completed the pinned headless Mesa 26.0.3 ANV
and HasVK build. The existing synthetic PCI pipeline compiler and observer
tests passed (54 gpu-blt and 53 intel-graphics tests in release mode,
including the optional measurements). The Gen9 RCS probe now uses the
same Resident storage, CPU aliases, timeline objects and submission path
as the in-process driver. It retains the scoped dirty-range optimization
for the small driver-generated batch. Overlapping aliases keep a single
BO pinned, including across close, until their exact final unmap. A lost
VM refuses CPU access, reuse and late signals.

The additional mesa_resident_device integration test ran private Linux
ICDs linked with nanami/servers/core-services/intel-graphics-server/mesa/build.py. Synthetic inventory came
from Mesa's Intel test library. Mesa created, mapped, wrote and released
its buffers via the driver's private callbacks. All seven PCI IDs passed
the pipeline-only test with zero live handles and mappings at return.
In a separate process the test engine inspected the mapped first word of
the initialization batch (69040000 on 1616/1626, 69040300 on
1912/193b/5916/5917/3e92) and the draw (7a000004 on all seven).
Simulated retirement of initialization permits the draw to be produced.
Uncertain retirement of the draw propagated through vkQueueSubmit as
VK_ERROR_DEVICE_LOST in all seven cases. No opcodes executed in this
test. The Linux-hosted ICD still needs its discovery and runtime services
in a trusted native driver environment, and real target GPU validation.

Next, compare 1 and 4 vCPUs without internal profiling. Continue driver
error-path tests and investigate the Alter/Linux hardware route, keeping
actual render engine activity separate from the Intel host integration.

Without profiling on four vCPUs, Alpha's spawn record interleaved
character-by-character with virtio-blk diagnostics. The independent
driver-manager record retained the complete path and PID 10 matching
the device and the client accumulated 31,002,348 ns of i915 progress.
Accept either complete spawn record. Continue to check the exact PID.

The next SMP boot interleaved the first Honoka tile log with net-server.
The full second sample (64 tiles, 8544 pixels, alpha 224) and staging
report remained intact. The harness accepts either complete nonzero
sample, still requiring the profile counters to advance during the test.
Added three control queue tests (18 passed). Distinguish a valid rejection
on a consumed descriptor from transport-level Unsupported, which must
pin DMA and prevent further submissions pending reset.

## Target priority and independent inventory

The first native target is the i3-8100 with Debian applications under
Alter/Linux. [Intel's i3-8100 specification](https://www.intel.com/content/www/us/en/products/sku/126688/intel-core-i38100-processor-6m-cache-3-60-ghz/specifications.html)
lists UHD 630, devices 3e91 and 3e92. Keep detection based on PCI
identity, revision and hardware inventory. Both are in the existing
Coffee Lake GT1/2 handoff policy. Do not equate an accepted ID with
safe takeover of an unknown display, reset inventory or firmware state.

Removed dependency on the preloaded inventory library for the new
resident ICD test. The worker now gets the PCI address, ID, revision,
driver memory quota, actual context ID and fuse-derived topology from
the private VM. The Mesa instance enumerates just this device. A single
render queue is permitted. Disable Linux FD, placed memory and WSI
extensions. Refuse unsupported future CPU waits rather than inferring
completion. The first HasVK run hit a real GEM_WAIT ioctl returning
EBADF after initialization. This path now checks a live handle and
successful synchronous retirement against the resident VM. All eight
configurations including 3e91 passed both tests. A separate strace
of each compiler run recorded zero ioctls. These are still host builds
with modeled hardware inputs.

For the non-profiled KVM comparison, 1 vCPU passed 7 launches and 43,008
layer pixels. Median 64 frames 45.724 ms, 4 presents 83.287 ms, property
calls 4.682 ms / 1.487 ms batched. A 4-vCPU retry interleaved the shell
startup text through the middle of Honoka's UUID report. Preserve a
binary snapshot of the selected device for on-demand diagnostics via
Honoka's profile request. Keep all device checks.

Native integration work now takes precedence over virtual improvements.
Build a private freestanding Mesa backend, verify the complete device
path on a controlled host observer, then bring it up inside the native
Intel service. No A9N changes. The target host has no Gen8 or Gen9
hardware. An actual MI store, triangle, compute and application trace
are still required before reporting an accelerated Debian session on it.

## Freestanding Intel renderer and boot image

The private ANV and HasVK archives now use an isolated musl 1.2.5
runtime with the Nanami process allocator. The driver is the sole
execution thread of that runtime. TLS is local to the producer, leaving
A9N's IPC pointer in FS intact. The ELF check rejects host instructions
and dynamic dependencies. The Linux ICD test loads the same prelinked
objects, exercises pipeline creation and device loss, and additionally
reports successful retirement without executing any commands. All eight
PCI profiles reached the production readback checker, which rejected the
untouched 0x5a5a5a5a canary at pixel 0. The separate host driver-probe
workload passed all 65,536 pixels with the system ANV (8086:46d4, type 1)
and separately Lavapipe (10005:0000, type 4). Neither tests Coffee Lake
silicon. No extra tracing worker runs when u_trace is disabled.

The first pc99 image with ANV failed with First Alpha construction
InvalidArgument before the independent Alpha was launched. The archive
was 22 MiB, exceeding the userland launcher's 16 MiB policy. The launch
address window is 64 MiB with 16,384 shared logical 4 KiB frame slots.
Validate actual archive bounds and combined ELF, archive, configuration
pages before making any reservation. No A9N modifications.

After the change, all 18 Alpha launch tests passed, including a 22 MiB
archive and pre-reservation rejection of an overfull combined node.
KVM booted this image on one and four vCPUs. Three one-vCPU launches
and Honoka passed the independent Intel host engine and pixel checks.
The first two four-vCPU launches also passed, then one i915 fdinfo
counter dropped from 1,050,920 ns to 0 at context teardown. Do not
count this run. Track the maximum *measured* progress since the first
observation of each new process/client pair. Require positive deltas.
The earlier SMP interleaving of Vulkan UUIDs is addressed by preserving
the binary identity in the registration mailbox for profile queries.

### Repeated unprofiled KVM run with ANV bundled

VirtIO Venus to N150 i915, 5 independent launches per boot, medians in
ms. Both QEMU snapshots passed MSI-X, display transactions, identity,
engine progress, native triangles, composition and 43,008 independently
sampled layer pixels. Intel hardware in this table is driven by Linux.

| vCPUs | 64 frames | 4 presents | 64 property calls | grouped by 4 | blend | copy | mapped |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 47.059 | 86.344 | 4.678 | 1.538 | 40.549 | 12.459 | 11.502 |
| 4 | 53.710 | 87.685 | 4.360 | 1.587 | 37.403 | 19.611 | 14.488 |

Honoka completed 321/322 new tiles for 1/4 vCPUs and the resident
renderer gained 38.571/38.948 ms of host render time. Batching is
beneficial on both. Four CPUs did not improve this single-stream
render workload. A Debian bootstrap was running concurrently, so
repeat these measurements in isolation before estimating small deltas.

### Native negative control on real Nanami userland

An opt-in intel-icd-check ELF ran under A9N in both 1 and 4 vCPU KVM
guests. It uses the linked driver, nanami-runtime clock, TLSF allocator,
Alpha DMA, PPGTT, Mesa compiler and a negative-control engine that only
counts submissions. No hardware register was mapped or command executed.
Three submissions completed on each run. Both rejected pixel 0 with
VK_ERROR_VALIDATION_FAILED_EXT (-1000011001), expected 0xff00ff00,
actual 0x5a5a5a5a, zero pixels verified, and a drained VM. Guest elapsed
time 17.535/29.182 ms. One earlier run timed out waiting for a display
announcement split by a net-server diagnostic. Use the existing bounded
serial-record matcher for the full ready message plus initial completion.

The Debian trixie bootstrap with --with-graphics completed with 22,189
entries, 873,408,000 bytes and a stock virtio ICD manifest. The temporary
Debian container ran without host mounts or added capabilities. Pass
--skip=chroot/mount to mmdebstrap in that configuration.

### Debian desktop regression checks

Debian trixie on Alter/Linux booted to a working shell with 1 and 4
vCPUs. The first 4-vCPU desktop boot reached Xorg and xfce4-session,
then failed the mandatory ping check. virtio-net rejected the split
rings before net-server could connect. The old allocation reserved
16 KiB per ring even though legacy PCI fixes both sizes independently.

With the RX/TX rings page-aligned from their reported sizes, the network
suite passed 120 tests. Under QEMU/KVM with user networking, 1 and 4
vCPUs both passed the full Debian desktop test. This includes Xorg,
Xfwm, real pointer and key events, terminal input, Thunar, settings,
About, apt, worker and process cleanup. The --with-graphics package
selection was installed, and this baseline used **CPU framebuffer**
display. It does not demonstrate direct Intel rendering.

### Embedded Venus renderer

The trusted service builds the Venus decoder from virglrenderer 1.3.0
and the same pinned Mesa client codec. It consumes a bounded snapshot of
the command ring on a kick, publishes the real head, and keeps the idle
bit set so a concurrent publisher cannot miss a wakeup. The GPU queue
submission must complete its Vulkan fence before retirement. No polling
thread or Linux worker is required. The context owns its Vulkan objects,
and maps coherent local device memory with an explicit release callback
before FreeMemory, including implicit teardown. External fd imports and
exports remain unavailable on this adapter.

On the Linux host, tests/graphics/renderer.sh passed with the same client
and two independent ICD selections. Each verified 64 frames, 4,177,920
non-edge pixels, four complete presentation buffers, one map/release,
301 kicks, and 303 control submissions. First samples only, no speedup
claim. Host Intel 8086:46d4 driver 6 completed the frames in 44.039 ms,
and llvmpipe driver 13 in 67.318 ms. This exercises the embedded
renderer on Linux. The host Intel path uses Linux i915. Neither result
is evidence of an i3-8100 batch executing under Nanami.

The native build links the renderer directly to vk_icdGetInstanceProcAddr.
No loader, runtime Linux syscalls, thread-register access or shared-library
dependencies survived the ELF audit. The eight test inventories all
reached the expected first failed fill (stage 30) with zero GPU writes
through this path. On 3e91 the client identified CFL GT2, issued 103
controls and 101 kicks, released its map and drained the resident VM.
The decoder never receives an Intel command packet or a CPU pointer over
IPC. A successful negative test does not certify a physical engine.

### Shared endpoint and DMA loans

The common admission, control and import path passed the 4-vCPU VirtIO
Venus test with 43,008 independently captured pixels after refactoring.
The driver endpoint now borrows complete DMA extents on Intel. Alpha
counts peer references, refuses executable or transitive loans, matches
the owner and exact backing before unmap and verifies uniqueness before
BO reuse. Tests exercised a failed unmap and VA reuse with a different
reservation. Related host runs passed 293 private-page tests, 485 process
tests, 7 runtime tests, 34 GPU, 70 Honoka motion, 52 Intel and 18 VirtIO.

The new negative-control ELF was 19,110,536 bytes. Both 1- and 4-vCPU
boots rejected it at the separate 16 MiB memory-spawn check. The shell's
PATH search masked the first invalid-argument result by trying /usr/bin
and reporting stat status 3. An absolute path and a verified ext2 image
confirmed that the file itself was present. Use the paged ELF reader
for large native spawns, retaining the fixed Alpha scratch area.

The paged loader started both observer processes. The first 4-vCPU run
reached six PPGTT submissions and the expected stage 30 failure, but
the two PASS lines interleaved on the UART. The parent now checks its
child's exit status and reaps it before reporting the final result.

Re-run after child reaping and separate release cookies passed KVM
on one and four vCPUs. On both, the child reported vendor 8086, PCI
3e91, failed fill stage 30, no pixels verified and no rendered frames.
The parent observed six batches and required both a drained VM and an
idle server. This is process, IPC and DMA lifetime coverage on Nanami.
It uses synthetic fuses and deliberate non-execution of every batch.

### Linux transport work in progress

The new endpoint lifetime suite passed four tests including failed
partial import. An importer that never received a directory cannot be
expected to send RELEASE. Admission now retries a failed revocation
in that state without revoking a live, accepted import. The focused
suite passed 38 GPU, 70 Honoka, 52 Intel and 18 VirtIO tests (one
opt-in Intel test omitted). Planned Linux path keeps the guest VirtGPU
DRM ABI, calls GPU_SERVICE from Alter and holds each renderer resource
through the last GEM, dma-buf or guest mapping. Distinct supervised
loans allow only the supervisor's sealed children to share a blob.
The current CPU worker remains available by explicit registration.

The supervised loan changes passed 294 private-page, 486 process and
8 runtime host tests (8 opt-in cases excluded). The driver may enable
an explicit supervisor loan. The reaper can install an RW, non-executable
view in its sealed children. Native loans remain non-transitive. RAM
references are split only while unique. Device views share a provenance
token with their owner through fork, unmap and cap retirement. Tests
kept one guest page live after supervisor release and rejected reuse.
An additional resident BO test held the complete allocation across ICD
unmap/close, while rejecting subranges and stale pointers.

After the Alpha changes, KVM 1- and 4-vCPU native and Honoka workloads
still passed on VirtIO Venus with Intel driver 6. Each session verified
65,536 fill pixels and 4,177,920 triangle pixels. Five-window capture
matched 43,008 pixels in each configuration. No i3-8100 was present.

After adding the two multi-resource backends and ring-indexed queue
fences, the existing four-vCPU direct codec test passed again with
Intel driver 6 and the full five-window capture. This checks that the
new transport did not change native admission or display behavior.

The first Linux service run bound a 160-byte capset, spawned vk-check
with the venus-intel selector and reached client teardown. A zero-byte
CPU timeline fence requested an INFO_RING_IDX echo and stopped the queue.
QEMU 10.0.13 virtio_gpu_ctrl_response sets only FENCE and copies the
context and sequence. vkr_context_submit_fence retires index zero on
the CPU. Use ordinary fenced command consumption for this timeline.
Other indices require a context fence. A global-only reply with the
right sequence and context consumes the descriptor but cannot signal
the Vulkan queue. The failed run is excluded from the measurements.

The CPU timeline fix restored application and display teardown. With
the stock Mesa guest ICD and the independently rebuilt fixture, the
4-vCPU run passed the explicit venus-intel selector, 64 measured frames,
draw, compute and readback. A new Intel ICD process gained 27,682,720 ns
on its own i915 render engine. The first 1-vCPU launch lost the first
two keyboard scancodes while Honoka was initializing Vulkan. The capture
read “ter -d -g” and no Alter process launched. Exclude that boot and
start after the first confirmed compositor frame.

After the readiness change, the 1-vCPU offscreen application also passed
(27,712,880 ns i915). The first KMS runs produced the right triangle and
cursor but sampled only after rendering finished. The new host sampler
observes descendants every 25 ms independently of RFB and serial waits.
KMS passed again on 1 and 4 vCPUs. Both runs checked the triangle, cursor
alpha, position, restored background, application teardown and new
Honoka Vulkan tile and pixel counts. Separate new i915 clients gained
27,693,640 and 27,675,752 ns respectively. The Linux Zink fixture had
explicitly requested a CPU Vulkan device via LIBGL_ALWAYS_SOFTWARE.
Keep that setting only for software tests. A 4-vCPU rerun passed Zink
renderer identification, draw and pixel verification with 35,012,796 ns
of i915 activity in the new client. All these are QEMU virtio-vga-gl,
host Intel N150, KVM tests. These numbers are sampled engine deltas,
not application latencies or bare-metal i3-8100 measurements.

### Debian GPU bundles

Stock Mesa 25.0.7-2+deb13u1. The new Debian console and desktop GPU
profiles are opt-in via --with-graphics. The original bundles keep
their own graphics setting. The 1-vCPU console passed vk-check and
gl-check on distinct i915 clients, +27,686,308 and +34,756,748 ns.
The separate Alter image also passed Zink on one vCPU (+35,024,756 ns).
On both 4-vCPU Debian boots, Vulkan passed, then gl-check reported
Intel Zink 4.6, failed shared mmap (fd 5, offset 0x7000, size 0x40c4,
errno 5 on tid 33), and died accessing 0x8. The same application on
the standalone fixture did not exhibit this failure. Rebuild with
diagnostics before deciding whether the difference is multithreading,
a file cache, or the session and ownership path.

The 4-vCPU diagnostic run failed on the first of five GPU pages, alias
stage, target 0x10b1ca000, Alpha status IllegalOperation. No access
rights publication occurred. This rules out an ordinary file cache
mapping and the later protection step. Add destination-state diagnostics.

The failing address had no frame, device alias, lazy mapping, active
shared reservation, private alias or uncertain translation. Alpha still
owned RAM at this address after munmap. Sealed VM worker placement
already supports retiring an exact unmapped pool page and then proving
absence again. Apply that rule only to authorized supervised renderer
destinations. Keep readonly view admission and incomplete or active
allocations unchanged. Separate render endpoint tests passed four cases,
including failed publication, duplicate IDs, failed UNREF and dead peer
cleanup. The supervised Mesa 26.0.3 ICD built with X11 support. Its
optional VirtGPU GETPARAM NNBL v1 selects mapped blobs without advertising
unsupported external fds. Debian assembly passed 21 tests.

After reusing the acknowledged pool-retirement path, Debian 4-vCPU
console passed the stock ICD. New clients +27,667,796 ns (Vulkan),
+35,084,972 ns (Zink). Guest mean submit 25,493 ns, fence 802,037 ns,
GL draw and read 2,717,968 ns. The earlier 1-vCPU console measured
22,321 ns, 807,047 ns, 2,113,547 ns respectively. Single measurements,
different builds, no speedup claim. The host regression verifies live
page rejection, failed-free retention, then successful reuse exactly
once. 42 GPU, 47 BLT, 38 Linux DRM, 264 readiness, 87 Unix and 19
VirtIO tests passed (9 optional BLT tests excluded).

With the private Mesa client, a 4-vCPU console passed +27,724,996 ns
and +35,124,076 ns. The desktop test launched Xorg, Xfwm, panel,
Thunar, settings, About and terminal. Its X11 Vulkan client then
failed a single-page mapping at file offset 0x8000 during vkCreateFence.
No X11 success is claimed for this run. The test now notices a nonzero
graphics process exit without waiting for the terminal result file.

The Gen9 PCI dispatch and firmware reset inventory share one table. All
61 existing entries classify as 43 single and 18 dual video engine parts.
Ordinary images retain the original 11 Coffee Lake takeover IDs. Explicit
RCS images require idle and reset acknowledgements from every listed
engine, including the second video engine at 0x1c000 when applicable.
The 54 Intel host tests passed, including a full PCI ID walk and refused
GT reset on a busy or non-acknowledging VCS1 (one optional test excluded).
References for the layout are the Linux v6.12
[device table](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/i915_pci.c),
[engine definitions](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_engine_cs.c)
and [reset handshake](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_reset.c).
These tests do not establish hardware support for a particular PC.

The Xfce diagnostics reproduced mmap EIO at PID 274, render fd 3,
offset 0x8000, VA 0x100003000. Even after retiring a pool page,
Alpha still had **two** deferred one-page records here. No VM frame,
uncertain mapping, active device view, lazy or shared mapping remained.
The previous single-record case was insufficient for a repeatedly reused
mmap hole. Test multiple acknowledged unmaps and fail closed for any
remaining unconfirmed ownership.

After the repeated-retirement change, the host test passed three
independent pool records and also denied a mixed confirmed/unconfirmed
chain. Xfce SMP4 in KVM on ADL-N passed the XCB 3-image swapchain and
64 Vulkan draw/compute checks plus 64 Zink/OpenGL 4.6 frames. Independent
i915 clients gained 53,747,460 and 35,492,860 ns. This was a functional
test with a concurrent build. No desktop performance claim. Xorg/Xfwm,
apt reinstall, X11 input, XFCE applications and teardown all passed.
The guest uses the private 26.0.3 Venus ICD and Debian 25.0.7 Zink.
The Debian builder passed 22 tests, with a separate --with-graphics-checks
option for an interactive image without automated test autostart.

The isolated negative-control renderer serving Debian via Alter faulted at
PC 0 on its first use after a successful 160-byte capset. The --render test
branch bypassed the native ICD runtime setup performed inside the native
draw probe. Check both process entry paths explicitly. No execution or
success was inferred from a returned capset.

Explicit native runtime initialization fixed the null-PC failure. In the
next 4-vCPU control, vk-check aborted (signal 6) before submitting any
batch and resource 2 failed UNREF with status 4. Capture the guest
terminal regardless of exit code and record the no-execution IPC trace.

Xfce SMP1 passed the same checks and cleanup, i915 clients gained
55,362,476 ns (Vulkan) and 35,390,836 ns (Zink). This covers the
interactive X11 route including real Intel execution via VirtIO on the
ADL-N host on both CPU counts. The direct Intel test uses a separate
image without VirtIO Venus.

A trace showed 8086:3e91, two ANV batch submissions and no pixel
check, followed by SIGABRT. On exit, Alter forgot the last guest VM's
aliases before wait4 reaped it. This can prevent the renderer confirming
exclusive ownership at UNREF. Explicitly retire final render aliases
on exit (never after exec replacement or for a surviving VM user).
For the observer only, read the renderer fence directly, since GPU-written
feedback is deliberately absent. Retain normal fence checks elsewhere.

With final-VM alias retirement and the observer-only feedback setting,
the client reached pixel 0 and correctly rejected zero instead of
0xff00ff00. The first UNREF succeeded. Removing the live ring then
returned a protocol error despite detaching its stream. The upstream
decoder marks a context fatal on exit without DESTROY_RING. Acknowledge
a detached resource by its absence from the resource table while keeping
that fatal state for all future execution. Exercise this through an
intentional disconnect just after CREATE_RING.

SMP4 now passes the Debian private renderer negative control. vk-check
saw the observer's Coffee Lake GT2 identity, got 0 instead of 0xff00ff00,
exited 1 and left live Vulkan objects. The renderer tore down all ring
and device-memory resources and drained the VM after three observed batches.
The host disconnect regression passed with both downstream ICDs, followed
by 64 frames and 4,177,920 verified pixels each on Intel (42.251 ms) and
Lavapipe (69.939 ms). The former KVM test uses no GPU hardware whatsoever.

The same private no-execution test passed SMP1 with the same identity,
three batches and wrong first pixel. Reproduce with --image --with-tests
--with-graphics --venus-build PATH --intel-observer and the dedicated
tests/negoto/qemu-smoke.py --debian --intel-observer mode, never in a
production image. The ordinary native GPU service became the default
again for all other Debian builds.

## Preparing the interactive hardware trial

Use the ordinary image with --with-graphics --with-graphics-checks and
--venus-build, without --with-tests or an observer. The private status
query distinguishes local rendering, delegated rendering, loss and each
failed initialization stage. The first manual-image run confirmed the
forwarded status in the Nanami terminal and passed a separate native
4-vCPU 64-frame workload (32,543,836 ns i915 engine progress). Launching
the GPU-enabled Debian console stole its input focus when opening the
otherwise unused fb0. Pass Alter's render-only launch option through
Negoto for console profiles and retain the window in desktop profiles.

Gen9 RCS now initializes the cache tables used by ANV and requests power
according to the runtime slice/subslice/EU topology. Refuse invalid
fuses before resetting GT. Host suites covered 48 BLT/submission and
54 Intel display/identification tests. These do not exercise physical
Coffee Lake MMIO.

The Negoto profile and UAPI tests (10 + 5), launch/framebuffer/Negoto
checks (16) and Debian packaging (22) passed. The interactive shell then
received the typed command, but Vulkan enumeration returned -3. A
zero-width KMS guard blocked even DRM_VERSION for render nodes. Retain
the guard on the display node and the restricted render ioctl list.
The GPT and ext2 of the manual image passed sfdisk, sgdisk and e2fsck.

The corrected manual image (first trial SHA-256
b8fc6460bed32c3396cbf3e6233dd1a4487e5a9aeecf0032b094df7fa6d83e27)
passed GPT + read-only ext2 validation and a byte-for-byte check of the
embedded rootfs. It boots Xfce and console profiles on demand. No
auto-started test or no-write observer is in the image. The render-only
DRM regression also denies legacy KMS updates. All 39 linux-drm cases pass.

Use tests/negoto/qemu-smoke.py --debian --interactive-gpu --image IMAGE
--accel kvm --smp N --storage usb --virtio-venus /dev/dri/renderD128.
Repeat with --storage ahci. The runner sends real USB keyboard input,
requires both Debian checks before shell exit, two independent i915
client counters and a subsequent native GPU service workload.

| Storage | vCPUs | Client 1 render ns | Client 2 render ns |
| --- | ---: | ---: | ---: |
| AHCI | 4 | 27,680,120 | 34,904,064 |
| USB | 4 | 27,759,316 | 34,977,280 |
| USB | 1 | 27,796,808 | 34,836,204 |

The AHCI terminal image shows driver 22, 8086:46d4, Vulkan triangle +
compute 64 frames, Zink Vulkan 1.2 / OpenGL 4.6 Mesa 25.0.7 64 frames,
then driver 6 on the same ID, 64 frames, 4,177,920 verified pixels and
four presentations. libEGL reported two DRI2 screen warnings before
the successful Zink result. All three boots are KVM using Intel hardware
via VirtIO. No direct i3-8100 result is inferred. See
[実機試験の手順](gpu-bare-metal.md).

Next implement isolation for multiple resident producers. A single engine
may reuse the same private page-table tree between fully retired
submissions. Each incoming producer needs its own handles, mapping pins,
syncs, and hardware context save area. An ANV device sets up its pipeline
state once. Rebuilding an inhibited LRC for every batch cannot preserve
that state. Rebinding the address space also requires explicit TLB and
cache maintenance. Check the Gen9 register layout, indirect batch and
pre-invalidation sequence against
[i915 logical contexts](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_lrc.c),
[i915 render commands](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/gen8_engine_cs.c)
and [generation workarounds](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_workarounds.c).

The command model now covers 51 submission/BO and 54 platform tests.
All 13 private LRC slots (boot, four native, eight DRM) occupied and
recycling a slot restores the boot snapshot. Names, syncs, CPU mappings
and reference counts are private to each Venus producer. Quota,
uncertain-completion quarantine, ring and page-table builder remain
device-wide. The same mapped address space is emptied on retirement and
invalidated before the next job. Both static ICDs link into one 34 MiB
server. KVM no-execution control with the new console profile aborted
before a batch at both CPU counts. Enabling a line of diagnostic output
per control request permits SMP4 to reach two batches and reject the first
pixel, then drain after batch three. Turning off only the control log
reproduces SIGABRT on SMP4. Check VN_RING_IDLE_TIMEOUT_NS throttling
against a renderer that never polls a ring outside a notification.

With no per-command tracing, bypassing the one-millisecond throttle
only for idle supervised rings fixes the no-execution test in SMP4.
Both private ICDs now run in one observer binary. The 8086:3e91 case
selects Mesa ANV Gen9 and 8086:1616 selects HasVK Gen8. Both report
driver 22 through Debian's patched Venus, reach the expected 0 vs
0xff00ff00 mismatch and pass teardown. No MMIO or hardware rendering
occurred. Rebuild the guest ICD before testing a direct backend. Linux
workers without supervised blob grants keep the upstream rate limit.

The same negative control also passed on one vCPU for each ICD, with
all resources released after the third submission. The Kaby Lake
revision mapping follows [intel_step.c](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/intel_step.c).
A new interactive build used Venus SHA-256
`bde6682d80f0d77b5381b6c69ac3f15f3175ecf8f1a2a7705363717e6d24079c`
and included both Intel ICDs. The raw image with SHA-256
`2ea4b9234db24e1b10bdb12613577c9d46e152e40ad3dd56519b49421d2b8ca5`
passed GPT, offline ext2, raw partition comparison and an observer-free
rootfs check. Via USB emulation, 4 vCPUs recorded 28,040,168 and 35,119,916
i915 render ns in two host clients and 1 vCPU recorded 27,847,092 and
35,143,264 ns. Both reached the Nanami Vulkan pass after leaving Debian.
These are busy times on host ADL-N and do not measure direct RCS speed.

## Splitting render and scanout ownership

A missing display takeover must not exclude a supported RCS. The Alpha
registry refuses changing an existing service binding. This lets the Intel
provider own gpu-service and a separate firmware framebuffer adapter own
display_service. Preserve all live scanout mappings and verify all running
pipes through GT reset before exposing rendering. Gen8 uses one multi-thread
forcewake domain, distinct indirect context state and power gating, and no
Gen9 MOCS setup. See the Linux v6.12 references for
[PCI inventory](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/i915_pci.c),
[forcewake](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/intel_uncore.c),
[fuses](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_sseu.c)
and [reset](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_reset.c).

A fourth AHCI boot initially timed out before input delivery. Both
Honoka messages had interleaved with network output on the serial port.
RFB showed an empty prompt and the shell emitted input-ready. Accept
this marker for input delivery only. With the unchanged interactive
image, AHCI SMP4 passed both checks (28,024,256 and 35,333,324 ns)
and native Vulkan after the harness change.

A clean cross build from the four digests in
`nanami/servers/core-services/intel-graphics-server/mesa/build-native.sh` completed with 3 jobs.
The static archives independently built from Mesa 26.0.3 passed
the resident test on all eight identities including both Coffee Lakes.
The private renderer also linked in the x86_64 pc99 user image. The
new Broadwell inventory and guard against Gen9-only forcewake and GuC
registers passed in the 51+54 test groups. No silicon test yet.

Both driver builds passed again when building mesa_clc and vtn_bindgen2
from the verified Mesa tarball. The extra register models exercised the
Broadwell 20-page and Gen9 22-page RCS images, two and three cache line
indirect contexts respectively, descriptor coherence, and L3 credits.
On the separate renderer path, six identities with both a vacant and
full table protected the CPU aperture, live scanout and high GGTT
reservation. Failure to allocate restored the saved extent. Stopped
pipes, overlays without vacant PTEs and unresolved live ranges refused
takeover. 52 submission and 56 Intel model tests passed. No direct
hardware run is implied.

The full Debian smoke image after this change passed eight KVM boots.
The stock profiles passed console and Xfce on both vCPU counts. Each
GPU profile required per-process render engine progress. Xfce included
X11 keyboard and pointer input, apt, Thunar, settings, terminal and session
cleanup. The GPU profiles used the private patched Venus build.

| Profile | vCPUs | First host i915 client ns | Second client ns |
| --- | ---: | ---: | ---: |
| Debian GPU console | 1 | 28,030,340 | 34,982,116 |
| Debian GPU console | 4 | 27,731,808 | 34,918,624 |
| Debian GPU Xfce | 1 | 54,183,480 | 35,541,324 |
| Debian GPU Xfce | 4 | 54,065,596 | 35,224,020 |

## Alter/FreeBSD

Using [FreeBSD 14.4 amd64](https://download.freebsd.org/releases/amd64/14.4-RELEASE/),
base.txz matched the distribution MANIFEST, SHA-256
`769f60a6eea2938ad6b7943cfbcc17dfaf7d1f7ba59a32b869a00349302df853`.
Built the static KMS fixture with libdrm 2.4.131 and compiled Mesa
26.0.3 Venus with no window system, supervised blobs and no Linux futex
patch. FreeBSD libdrm consults devname_r, hw.dri.0.busid and PCIOCGETCONF
to find a paired card and render node. The guest has one isolated virtual
VirtGPU identity. It has no access to PCI configuration or physical BARs.

The first linked program exited in libthr with "Unable to read page sizes"
before main. Alter had passed Linux auxiliary tags for canary and page
information to FreeBSD. Split the tags, supply the initial stack bounds
and implement hw.pagesizes and default-private anonymous mappings. See
[FreeBSD ELF](https://github.com/freebsd/freebsd-src/blob/releng/14.4/sys/kern/imgact_elf.c)
and [libthr startup](https://github.com/freebsd/freebsd-src/blob/releng/14.4/lib/libthr/thread/thr_init.c).
The mixed 512-case stack comparison and error-path test passed. Initial
FreeBSD KVM run, 1 vCPU, passed Vulkan triangle and compute readback of
65,536 pixels. i915 fdinfo counted 473,772 render ns on a new client,
separate from Honoka. Several optional syscalls still returned ENOSYS.

The matching four-vCPU run counted 469,404 ns. The existing libdrm CPU
KMS test (including independent display capture) passed on both one and
four vCPUs. The first build of Venus passed no pointer to the FreeBSD
SYS_thr_self syscall and logged 47 indirect syscall failures. The static
build now obtains a thread ID with pthread_getthreadid_np.

## Interactive image with independent GT and scanout

The next USB trial used the paired Mesa drivers and the display-independent
GT path. SHA-256 was
`2facbdbeb8922d8b0e4fab4c86418245c34bb7e834b7c8b2bdd5cd308f42e40a`.
Checked both GPT tables, compared the root partition byte-for-byte, ran
read-only e2fsck, verified the four profiles and absence of the test observer
fixture, then booted the same image with QEMU USB mass storage. Native GPU
status, Vulkan verification, entering the Debian shell, Vulkan, Zink and exit
to the native shell passed with one and four vCPUs. Separate i915 clients
recorded 27,737,996 / 34,923,044 ns and 27,732,952 / 34,915,816 ns
respectively. This checks the user workflow on VirtIO only. The direct Intel
boot path, reset, RCS interrupts, display takeover and render-only handoff
still require test hardware.

## Gen9 reset audit

After rechecking [i915 GT and RCS workarounds](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_workarounds.c)
and the [revision tables](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/intel_step.c)
we found missing GT controls in addition to the context image programming.
Steer MCR to the first enabled slice and subslice. Set GA unit clock gating
while both render and media domains are still awake. Set preemption, GAM,
PBE hash, L3 flush, atomic, retry and eviction controls per platform,
keeping display registers untouched. The shared scanout path only supports
uncompressed linear surfaces. The 54 submission and 56 display/GT tests
passed including sparse fuses, B0/C0 and G0/H0 stepping transitions, and
unreadable registers. The fresh toolchain build passed the eight-device
resident producer test without a GPU again. The direct boot with these
controls remains unverified.

## FreeBSD OpenGL launch

Linking the same Mesa objects into the FreeBSD EGL/Zink probe produced a
27 MiB ELF. Its first boot failed in Alpha before process creation. The
suspended spawn with a fault handler still required an entire ELF to fit
in the 16 MiB copy scratch even when Alter had sealed the source. Reuse
the windowed layout reader for this case. Admission still requires the
existing immutable private snapshot, with no native IPC buffer.
The same image now reached libdrm and EGL and exited with status 1.
The trace showed EINVAL for FreeBSD F_DUPFD_CLOEXEC and fast monotonic
time plus ENOSYS for sched_yield. The guest was still using the Linux
command, clock ID and syscall mapping.

After the fcntl and clock correction, EGL still exited 1 with
"ZINK: failed to get total physical memory". [FreeBSD sysconf](https://github.com/freebsd/freebsd-src/blob/releng/14.4/lib/libc/gen/sysconf.c)
reads hw.availpages for _SC_PHYS_PAGES. Derive it from live Nanami RAM
accounting instead of returning a constant. The launch reader's initial
16 MiB prefix cache missed both symbol and string tables. The actual
27,714,984-byte FreeBSD ELF required 65,752 refills, 269,252,338 bytes and
131,428 frame lookups. The 34,643,880-byte Intel server required 120,059
refills, 491,716,488 bytes and 239,953 lookups. Both files were parsed
identically by the full-image and windowed readers.
After the memory fix Zink no longer reported missing RAM. The two
MAP_STACK calls made by libthr failed with EBADF before thread creation.
FreeBSD permits an anonymous stack under this flag alone. Translate
the mapping while preserving libthr's separate guard mprotect.

With MAP_STACK fixed, libthr requested thr_new twice and got ENOSYS.
Thread startup now uses the same Alpha shared-VM path as Linux, with
a distinct function entry, stack sentinel, TLS and long TID outputs.
See [FreeBSD thr_new](https://github.com/freebsd/freebsd-src/blob/releng/14.4/sys/kern/kern_thr.c)
and [wait operations](https://github.com/freebsd/freebsd-src/blob/releng/14.4/sys/kern/kern_umtx.c).

Keeping sparse pages near both ends of an ELF in the existing 16 MiB
scratch reduced FreeBSD GL metadata to 430 refills / 1,758,632 bytes /
430 frame lookups. The Intel server used 803 refills / 3,289,000 bytes /
803 lookups. This is page-copy work, not wall time. All the 24 ordinary
page-fill tests passed, including unaligned boundaries, partial final
pages, refill failures and scratch reuse. The actual files matched the
direct reader again. The 265 Linux readiness tests passed with the new
wait registration path.

The rebuilt FreeBSD libthr fixture passed on four vCPUs, including
a 2 ms wait timeout, three private TLS instances, condition signal and
broadcast, 384 mutex-protected increments, and join. Zink created both
workers and they exited by thr_exit. DRI screen creation still failed,
with no RAM or stack errors this time. A rebuild of the USB release
including the updated ELF reader and GT controls is staged.

The interactive disk with the Gen9 workaround updates and sparse ELF
reader passed GPT, filesystem, partition and SHA-256 verification.
SHA-256 was
`f061bbc64ab6df072324ffe9641a63770fcaf8826371bb3efec6f0ce8690b51a`.
USB boots on four and one vCPUs both reached the Debian terminal,
passed both application readbacks and returned to Nanami. Intel render
engine deltas on application-owned clients were 27.84 and 34.96 ms on
four vCPUs and 27.67 and 34.76 ms on one. This still exercises the
host-managed GPU, leaving the i3-8100 boot and direct GPU work open.

A diagnostic build of FreeBSD Zink located the EGL failure in
`zink_drm_create_screen`. Its DRM path requires
`VK_KHR_external_memory_fd`, which is unavailable on the supervised
interface. The Vulkan-only Kopper path supports offscreen surfaces
without exporting memory.

The Vulkan-only screen created the Zink workers and reached the first
condition wait. FreeBSD libthr uses two paths for condition variables.
Its kernel queue uses UMTX_OP_CV_WAIT, which initially returned ENOSYS
while the associated mutex remained locked. The new queue distinguishes
mutex, condition and address identities. It publishes c_has_waiters,
drops the owned mutex, and parks within a single trap. Signal, broadcast
and timeout clear the indicator for the last waiter. The deferred wake
path copies in batches of up to 128 addresses and pumps completions once
per batch. The single-vCPU diagnostic run then passed all 64 frames.
The guest reported OpenGL 4.6, Zink, Venus, Intel ADL-N, 1.514 s
initialization and a mean draw/readback time of 14.14 ms. The dedicated
i915 client gained 35,785,360 render ns while Honoka's separate client
gained 22,130,628. The prototype Mesa builds can be removed.

Four vCPUs also passed the FreeBSD OpenGL 4.6 readback, with 35,436,804
ns of independent i915 execution. The first runs used different logging
settings and cannot establish a speedup. The direct queue checks (bad
owner, last-waiter timeout, signal and broadcast) and the three-worker
libthr checks passed on one and four vCPUs. FreeBSD nanosleep and
clock_nanosleep now park on the common timer. The expanded test verified
elapsed time and retention of a written byte on MADV_DONTNEED, which is
a hint in FreeBSD. The same numeric Linux advice could discard the byte.
Both CPU configurations passed.

A clean build from the updated FreeBSD Mesa patch using two pinned source
archives passed the four-deep PBO fixture on both configurations, including
readback and a distinct Intel renderer. Two 64-frame passes per method
in the order immediate, PBO, persistent, persistent, PBO, immediate gave
the following ns/frame. Timings include the pipeline drain and checking.

| vCPUs | Immediate | Four PBOs | Persistent four-slot | Application i915 render ns |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 2948302, 1356825 | 910790, 476431 | 463905, 459524 | 168700324 |
| 4 | 4226651, 1714261 | 760160, 580913 | 579397, 536134 | 169120744 |

Pipelining helps here, while four vCPUs did not improve steady-state
readback. Both measurements use the N150 through VirtIO. There is no
exportable-memory extension in this FreeBSD application.

## Command engine startup order

A static audit found that RCS startup after successful display takeover
depended on BCS self-test, unlike the render-only path. The resident
driver now prepares its own render control pages and PAT first. An
optional BCS uses the same forcewake and PAT without another GT reset.
The register model checked an allocation failure in BCS with both vacant
and full GGTT, a missed BCS retirement followed by a BCS-only reset, and
a stuck reset that prevents either engine from being published. These
cases check boot sequencing only.

The RCS now logs the engine head/tail, context status pointer, completed
bit, breadcrumb and error registers before reset. The interrupt path
reports ownership, delivery and source checks separately. The register
model also covered loss of scanout allocation with untouched firmware
and successful render-only preparation, including a filled GGTT. Before
takeover, a missing aperture view or allocation can leave fb-server in
charge. The server will not attempt a second takeover after a partly
completed reset. 54 submission and 59 Intel display tests passed with
ten optional tests excluded.

The updated USB image passed GPT and ext2 checks and byte verification
of the root partition. SHA-256 was
`24ab731e8901ff2ed9b0f130ecddd3e0891d1491e54b6904c184019b7371055c`.
KVM booted this disk on four and one vCPUs, passed native checks and
Debian Vulkan and GL readback, and returned to the shell. Application
i915 render ns were 27887600 / 35323132 on four and 27674972 / 34760388
on one. No bare-metal validation is implied.

FreeBSD clean-source reproduction passed libthr, CPU KMS, static Venus
draw and compute, and the Zink test at one and four vCPUs. In that order,
Vulkan clients gained 472004 and 470288 ns, Zink 35168536 and 35019192 ns.
The CPU virtual KMS case used CPU pixels on a GPU-composited desktop.
See [build and run steps](../tests/graphics/README.md#freebsd-venus-and-zink-on-an-intel-host).

## Gen9 queue initialization and PCI coverage

The pinned Mesa ANV initialization batch for 3e91 and 3e92 contains
three MI_LOAD_REGISTER_IMM packets. The register and data pairs were
`7004/02120212`, `20d8/00100010` and `2580/00060002` in hexadecimal.
The last programs CS_CHICKEN1. The RCS ring starts a non-privileged
PPGTT batch. The earlier driver had omitted FORCE_TO_NONPRIV setup.
We now program and read back every RCS slot after GT reset, before
submitting work. The common Gen9 entries cover 2248, 2580, 7014 and
7304. The additional entry is L3SQCREG4 on SKL/KBL or the four
read-only invocation and depth counter words on CFL and its derivatives.
Vacant slots select RING_NOPID. A mismatch stops initialization.
Broadwell skips this Gen9 step. See the upstream
[workaround lists](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_workarounds.c)
and [engine registers](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_engine_regs.h).

The opt-in RCS inventory now has 18 Broadwell, 25 Skylake, 22 Kaby
Lake family and 39 Coffee Lake family IDs. It admits the two Amber Lake
variants according to their GT family, Whiskey Lake (including a dual
video engine on 3ea2) and 17 Comet Lake IDs. The set is the intersection
of the corresponding Linux v6.12
[PCI groups](https://github.com/torvalds/linux/blob/v6.12/include/drm/intel/i915_pciids.h)
and Mesa 26.0.3 `include/pci_ids/iris_pci_ids.h`. The ordinary display
selection stays at 61 IDs with the same 11 eligible for GT takeover.
In particular, Alder Lake-N is outside the native Intel policy.

Host regression passed 60 display/GT and 55 batch/memory tests with ten
optional integrations excluded. Separately, the resident ICD test ran
the real private ANV or HasVK, including the Venus negative case, for
**all 104 IDs**. It walks the PPGTT to inspect the first batch, verifies
the Gen9 CS_CHICKEN1 packet, checks that rejecting the draw propagates
device loss, and rejects retirement with no GPU writes. Synthetic PCI
identity and fuse words exercise the driver selection and memory model.
Actual MMIO, RCS execution, interrupts, pixel results and screen handoff
on these PCs still require physical tests.

## WebGPU through the GPU service

Both Alter/Linux and the native Nanami client ran the WebGPU fixture on
the N150 through VirtIO Venus. The guest worker registers its private
command queue separately from the graphics session's render provider.
The compositor keeps a different i915 client from the application. A
64-frame run requires 4,177,920 checked pixels, GPU compute results and
the final green triangle in the native window. The independent Linux
fixture reported i915 render time deltas of 47.047 and 46.942 ms for one
and four vCPUs. Direct guest Lavapipe also passed on both. Reproduction
is in the [WebGPU tests](../tests/graphics/README.md#webgpu-from-a-native-nanami-client).

The table uses five new processes per cell, 256×256 BGRA, alternating
background, triangle, compute XOR and blocking readback per frame. Time
is in milliseconds for all 64 draws. Native Linux ran `webgpu-check`
with `taskset` on CPU 0 or 0–3, selecting the Intel or lvp ICD and
sampling i915 fdinfo at 2 ms intervals. Nanami used `--native-runs 5`
and the same GPU-composited Honoka desktop even for a CPU worker.
The latter runs include native queue and shared output copy in the
timed region. The sample of i915 activity covers the observed client
lifetime, including the extra visual draw on Nanami. CPU rows have no
application GPU-time claim.

| Client | CPUs | Renderer | Median | Min–max | Median i915 |
|---|---:|---|---:|---:|---:|
| Native Linux | 1 | Lavapipe | 43.88 | 39.94–87.09 | — |
| Native Linux | 1 | ANV | 85.65 | 75.53–89.35 | 44.60 |
| Native Linux | 4 | Lavapipe | 41.32 | 36.99–41.84 | — |
| Native Linux | 4 | ANV | 88.89 | 85.84–91.82 | 45.34 |
| Nanami | 1 | Lavapipe | 96.62 | 91.22–129.87 | — |
| Nanami | 1 | Venus to ANV | 108.03 | 105.06–139.32 | 47.61 |
| Nanami | 4 | Lavapipe | 135.00 | 116.19–148.78 | — |
| Nanami | 4 | Venus to ANV | 122.33 | 114.41–141.92 | 47.60 |

The serial fixture cannot overlap frames. More vCPUs raised its median
latency, with nearly identical engine activity. The four-vCPU ranges
overlap. Median QEMU process CPU time for the whole native application
phase (including startup, result validation and presentation) was
640/1330 ms for GPU and 470/880 ms for CPU at one/four vCPUs. QEMU
process accounting excludes the external renderer children. An earlier
three-run functional check during a parallel host build had a 558.52 ms
outlier with 47.87 ms of i915 work. The table uses separate runs without
parallel builds. These figures do not measure Nanami driving Coffee Lake
directly and do not isolate one transport bottleneck.

## Independent pointer plane

The display endpoint advertises HARDWARE_CURSOR only when a separate
plane is usable. The primary owner can request a pinned 64×64 ARGB
image. The hotspot defaults to the top left. With CURSOR_HOTSPOT the
third argument of TEST_CURSOR and SET_CURSOR can specify a pixel within
the image as `x | (y << 32)`. TEST_CURSOR checks ownership, format,
hotspot and position without touching the device. SET_CURSOR activates
the plane and latches the hotspot until retirement.
MOVE_CURSOR carries just the handle and packed coordinates. DESTROY
must retire it before releasing the allocation. A failed activation
cannot authorize a move or free uncertain DMA. A cursor cannot be
imported as a primary image. Framebuffer-only clients keep the CPU
cursor.

With CURSOR_REUSE, Honoka keeps one 16 KiB cursor buffer when switching
between Xorg shapes and the native arrow. PREPARE_CURSOR_UPDATE checks
the proposed position and hotspot and requires the current owner and
active cursor ID. It waits for VirtIO cursorq completion or for the Intel
plane to disable and latch across a frame boundary. Honoka can then
rewrite the pixels and send SET_CURSOR on the same ID. A failed disable
blocks both movement and rewriting until retirement succeeds.
Providers without this feature keep the destroy and create sequence.

The position always names the pixel under the pointer. VirtIO supplies
the hotspot in UPDATE_CURSOR and keeps MOVE_CURSOR unchanged. Intel
subtracts the hotspot before arming CURPOS. Each axis has its own sign
bit and magnitude so the image can extend above or left of the screen.
See the [i915 register definitions](https://raw.githubusercontent.com/torvalds/linux/master/drivers/gpu/drm/i915/display/intel_cursor_regs.h)
and [coordinate calculation](https://raw.githubusercontent.com/torvalds/linux/master/drivers/gpu/drm/i915/display/intel_cursor.c).
The Intel tests exercise all three pipe addresses in the register model.

The VirtIO display uses a fenced transfer on controlq and distinct
descriptor pairs on cursorq. Moves retire asynchronously. Queue pressure,
initial upload and hide can park the submitting thread. The cursor queue
uses existing queue DMA and has no interrupt shared with controlq. See
the [VirtIO GPU commands](https://github.com/oasis-tcs/virtio-spec/blob/master/device-types/gpu/description.tex)
and [QEMU cursor implementation](https://github.com/qemu/qemu/blob/v10.0.0/hw/display/virtio-gpu.c).

The compositor test turned 64 motions into one position IPC and no
primary presentations, and cancelled a round trip to the same position.
The queue tests ran 65,537 moves across index wrap, exercised out-of-order
completion and left primary presentation working after a malformed
cursor completion. 45 GPU, 71 Honoka, 60 Intel and 21 VirtIO GPU host
tests passed. One external Intel integration was excluded here.

KVM `--expect-display-cursor` passed at 1 and 4 vCPUs on VirtIO 2D
with and without MSI-X and on virtio-vga-gl with Intel Venus. The test
reads QEMU's separate VNC AlphaCursor rectangle, verifies arrow coverage
and premultiplication, and checks the device trace for movement from
(1440,540) to (1398,557) without replacing the resource. This verifies
the virtual plane independently of hardware 3D. Both standard VGA and
the declined VirtIO IOMMU configuration passed the framebuffer and
Linux syscall smoke tests at 1 and 4 vCPUs. The first fallback run used
a missing glibc-true fixture and an SMP log split the startup messages.
The rerun used the installed linux-syscall-smoke. The harness now checks
the startup PID from Alpha and/or driver-manager, rejecting mismatches
and duplicates, and requires cache initialization before publication.

The Gen9 provider inspects the active pipe before offering the same
interface. It needs an unused cursor, a separate allocation of at least
32 display data buffer blocks, level 0 and consistent inherited watermarks.
It leaves the allocation, bandwidth and link programming intact. The
64×64 ARGB plane follows the primary gamma and CSC selections. Image
activation and retirement check both a frame boundary and CUR_SURFLIVE.
A stalled live address pins the allocation. Motion needs no image upload
or frame wait. The screen stays usable with a software pointer if the
preconditions fail. Register and resource references are Linux v6.12
[cursor programming](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/display/intel_cursor.c),
[registers](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/display/intel_cursor_regs.h),
[watermarks](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/display/skl_watermark.c)
and [display limits](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/display/intel_display_device.c).

The updated 62 Intel and 55 BLT tests passed, including the register model
for all three pipes, 14 invalid states and failed live address retirement.
Ten optional cases were excluded. The USB image with Gen9 queue and cursor
changes has SHA-256
`6d91358c5b77dd4b2c53f5bf217b49f9064095fa08cac1a5d28213dc92ba9ffd`.
GPT and ext2 checks passed. USB KVM boot, native graphics, interactive
Debian Vulkan and Zink and the return to Nanami passed on 1 and 4 vCPUs.
The separate i915 clients accumulated 27.93 / 34.79 ms and 27.82 / 35.17 ms
respectively. These runs exercise VirtIO. Coffee Lake scanout, cursor
and native GT execution remain unverified.

### Interactive Debian with GPU composition

A separate USB build with `NANAMI_HONOKA_VULKAN_DRIVER=gpu-service` passed
`--debian --interactive-gpu --virtio-venus /dev/dri/renderD128 --expect-honoka-vulkan`
in KVM. SHA-256 was
`dc2c0715696651488464111b071a27a0cd557cb2dc593789d9c15080e38a1af7`.
The sampler takes a baseline with Honoka running, requires two new i915
clients during Debian, rechecks the resident client and its tile counters,
then starts a fresh sampler for the native Vulkan test. Each row has four
distinct Intel DRM clients. Times below are accumulated render engine ms.
These functional runs overlapped other tests and are not latency benchmarks.

| vCPUs | Honoka | tiles | composed pixels | Debian Vulkan | Debian Zink | native after exit |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 15.13 | 218 | 3,513,720 | 27.90 | 34.79 | 33.86 |
| 4 | 16.23 | 220 | 3,599,872 | 27.74 | 34.93 | 33.87 |

CPU and asynchronous GPU composition now queue a failed cursor setup on
the live damage list and repaint immediately. A failed primary commit
does not acquire the plane. Host regression passed 45 GPU, 72 Honoka,
62 Intel and 21 VirtIO GPU cases. The initial profiling worker wrote to
the terminal after shutdown, which left no timing breakdown on serial.
Its 20 functional WebGPU passes are excluded from timing comparisons.

### Intel render allocation pressure

The host `gpu-blt` test `render_target_resize_budget` uses three BGRA
attachments, a 256-byte pitch alignment and the 128 MiB resident budget.
It requests 1920×1080 down to 1280×720 in 80×45 steps and then reverses.
With exact-size reuse, every independent VM (one and four worker runs)
completed only six of 17 sizes. After 20 grants the allocator had retained
131,428,352 bytes for a peak live set of 24,883,200 bytes. The model uses
the driver's real handle and buffer code with host memory behind simulated
DMA grants. No GPU commands are executed in this allocation test.

The new allocator indexes idle extents by size and address. It checks
exclusive ownership with Alpha once before splitting a whole grant. This
prepares per-page references without a new mapping. A missing acknowledgement
quarantines the grant. Free neighbours can join only within that original
grant, with contiguous virtual and physical addresses. No alias can recycle
an open or unretired region. Both worker counts finished all 17 steps with
three grants and 24,883,200 retained bytes per VM. CPU accounting of host
allocator operations excludes the cost of Alpha RPC and bookkeeping.
The Alpha suite passed 487 tests (five optional tests skipped), including
split refusal under alias, simultaneous supervised and private subrange
loans, incorrect revocation and independent exclusivity checks.

The same test also starts at 1280×720, grows to 1920×1080 and returns.
With splitting alone each VM finished just seven steps, retaining
127,619,072 bytes across 23 grants. At 1840×1035 the idle ranges belonged
to separate grants, so joining neighbours could not satisfy the request.
On a miss, if the largest idle range covers at least three quarters of
the requested size, the pool can now take the entire power-of-two block
that Alpha already searches for. This applies only if the rounded grant
fits in one sixteenth of the budget and leaves at least half the budget
unreserved. Splitting the new grant requires the same acknowledgement
from Alpha. The unused tail immediately becomes available for reuse.

All five VMs in the one- and four-worker runs completed all 17 steps
with six grants, 36,225,024 retained bytes and 24,883,200 peak live bytes.
Starting at full HD still required only three grants. The Debian
[Vulkan pressure test](gpu-surf.md#persistent-memory-pressure) exercises
the growing case through the guest ICD and the Intel observer.

### Per-producer Intel address spaces

Select the live producer by the private ownership token before binding
the batch. The logical ring bank keeps one sparse PPGTT for each occupied
slot. The first use of a new slot allocates only a root and copies the
device-wide cache policy. Context restore starts with the trusted boot
snapshot and patches PDP0 with the selected PML4, following
[intel_lrc_reg.h](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_lrc_reg.h).
Switching an existing pair exchanges pointers. A dead slot with any
remaining leaf mapping cannot be reassigned. The queue still retires
one RCS submission before issuing another.

All 13 owners had distinct roots in the register model. A separate test
kept the same GPU VA mapped to two distinct physical pages for 128
switches with no new grants. The live owner's root survived a failed
attempt to reuse an orphaned mapping. The 104-ID Mesa check also passed
after splitting the allocation pool. Its observer does not run RCS.

### Refresh measurement on the inherited display

The Intel driver takes two paired samples around the existing 40 ms
stopped-pipe check. PIPE_FRMTMSTMP captures the display microsecond
counter at the start of vblank. Reading PIPE_FRMCOUNT on both sides of
the sample rejects an intervening frame transition. Divide the counter
delta in frames by the difference in latched timestamps to obtain the
observed rate, including wrap. Check both timestamps against the live
counter and retain zero for missing or inconsistent data. See
[i915 vblank timing](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/display/intel_vblank.c.html)
and the [Gen9 register definitions](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/i915_reg.h).
The register tests cover all three pipes, timestamp and frame wrap
and missing timestamps with no extra sleep. 63 Intel and 58 BLT tests
passed, with 11 optional cases skipped. This measures the inherited rate.
It does not change the link timing or establish physical refresh accuracy.

### WebGPU readback experiment

The profiling build times encoding, submission, mapping and polling,
callback, unmapping and completion. The map and poll stage dominated
the initial 64-frame serial run. The integrated Vulkan adapter exposed
MAPPABLE_PRIMARY_BUFFERS. With unified memory the worker can bind the
readback buffer itself as writable storage. This removes one 256 KiB
copy per draw, 16 MiB for 64 draws, and one buffer per target. The copy
to the separate shared native result remains. Discrete adapters keep
device-local compute storage. All render-only draws go straight from
the texture to the readback buffer. With both the profiling and regular
builds, staged and direct outputs matched across compute on/off/on on
host ANV and Lavapipe. Render-only odd-width rows passed on Lavapipe.

Linux results from [measure.py](../tests/graphics/webgpu/measure.py) use
nine independent processes per variant with alternating order. Every
hardware run required an i915 render counter in that process. The native
Nanami probe used five launches per cell with counters from an independent
renderer process. All functional checks passed. Entries show staged →
direct medians in ms. Linux times end on entering the application callback.
Native times include the result copy and the completion handshake up to
the return to the caller. The GPU column is accumulated i915 work.

| Environment | CPUs | Device | 64 draws | Map and poll | i915 |
| --- | ---: | --- | ---: | ---: | ---: |
| Linux | 1 | Lavapipe | 40.38 → 38.92 | 34.03 → 32.02 | — |
| Linux | 4 | Lavapipe | 41.50 → 36.38 | 39.13 → 34.30 | — |
| Linux | 1 | ANV | 86.43 → 62.68 | 66.16 → 46.88 | 45.31 → 29.03 |
| Linux | 4 | ANV | 92.85 → 64.97 | 66.21 → 47.66 | 46.02 → 29.15 |
| Nanami | 1 | Lavapipe | 104.36 → 99.82 | 84.58 → 81.30 | — |
| Nanami | 4 | Lavapipe | 134.60 → 132.08 | 107.18 → 102.25 | — |
| Nanami | 1 | Venus to ANV | 120.34 → 84.62 | 94.86 → 61.14 | 47.64 → 31.10 |
| Nanami | 4 | Venus to ANV | 132.36 → 111.69 | 95.22 → 73.62 | 47.63 → 31.17 |

The GPU-work reduction was reproducible across placement. Profiling KVM
runs overlapped some host compilations. One single-vCPU GPU run in each
variant took 342.93 and 345.37 ms respectively. Ranges for the two
four-vCPU GPU sets were 124.00–146.42 and 96.46–125.20 ms. A single
client waiting for readback at every draw does not measure application
throughput under parallel load. Completion ioctl time can include
descheduling after waking the other side and overlaps its work.

The final check used unprofiled builds and five launches per cell, with
no parallel compilations. Every launch validated 4,177,920 pixels over 64
draws and displayed the result through Honoka. Times are in ms. The
engine column counts only the separate application renderer. Honoka
also ran on ANV for the Lavapipe control.

| Nanami renderer | vCPU | Median | Range | Median i915 | Median process CPU |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lavapipe | 1 | 90.62 | 88.87–95.72 | — | 480 |
| Lavapipe | 4 | 116.48 | 110.23–120.42 | — | 830 |
| Venus to ANV | 1 | 73.96 | 71.51–76.89 | 31.08 | 600 |
| Venus to ANV | 4 | 91.88 | 88.48–102.48 | 31.16 | 1210 |

Compared with the earlier unprofiled run the GPU application medians
dropped by 31.5% and 24.9% respectively. Repeated resize tests passed
all 17 sizes on one worker and on four parallel workers. Each retained
24,883,200 bytes in three grants. The no-execution run with the resident
Mesa drivers passed for all 104 PCI identities after the per-client
address space and allocator changes.

## Opt-in refresh selection on a single Gen9 Core display

Enable the provider with `NANAMI_INTEL_MODESET=1` and request a refresh
in millihertz with `NANAMI_HONOKA_REFRESH_MILLIHZ` at build time. Both
are unset in the interactive Debian image. After its first direct flip
Honoka can request an alternative before enabling the cursor. Clients
see active mode zero and only compatible alternatives. The server checks
the owner, the spare and its layout before the test and commit. The
display receives the full repaired spare. Other clients and virtual KMS
cannot program the Intel link.

This implements a same-dot-clock subset of the [Skylake display
PRM](https://kiwitree.net/~lina/intel-gfx-docs/prm/skl/intel-gfx-prm-osrc-skl-vol12-display.pdf)
HDMI/DVI sequence on pp. 114–116. It decodes the locked WRPLL, as in
[i915 intel_dpll_mgr.c](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/display/intel_dpll_mgr.c),
and preserves the power requests, PLL mapping, voltage, color depth,
polarity, plane geometry and memory bandwidth envelope. Only progressive
digital 2D EDID detailed timings without borders qualify. Exclude active
packets, audio, scaling, scrambling, HDCP, power saving, DP/eDP and
concurrent outputs. Reread EDID over the firmware-selected DDC pin on
commit. Disable the primary and transcoder before disconnecting the port,
reprogram the six timing registers while off, then verify the physical
scanout address and measured frame period after enabling. If the restore
sequence fails too, quarantine both buffers and stop admitting flips.

Host tests exercise both directions of 60/50 Hz changes for 18
pipe/port/protocol combinations, stale state, ambiguous timings, each
posting-read failure, frame stalls, wrong measured rate, and Honoka
damage repair after rejection and success. The 46 GPU, 73 Honoka,
68 Intel and 21 VirtIO cases passed. These tests model MMIO and IPC.
Neither electrical output nor direct GT execution on Coffee Lake has
been verified. A timing change can temporarily blank the monitor.

With the provider and 50,000 mHz request compiled in, the existing KVM
boot cases passed on one and four vCPUs. These included VirtIO Venus,
2D with and without MSI-X, unsupported ACCESS_PLATFORM with fallback,
and standard VGA framebuffer. No virtual display offers these Intel
timings. Alter/Linux WebGPU passed on ANV (30.66 and 30.66 ms of client
engine time) and on explicit Lavapipe with GPU composition independent.

## Intel queue diagnostics and GGTT search

On a timed-out renderer or an unretired BCS probe, set STOP_RING and
wait for both stop and idle before requesting a per-engine reset. See
[i915 execlists_reset_prepare](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_execlists_submission.c#L2983-L2999)
and [intel_engine_stop_cs](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_engine_cs.c#L1626-L1688).
A missing acknowledgement, inaccessible MI_MODE or occupied reset
controller stops recovery. No fallback full GT reset is attempted.
The diagnostic query `ACTIVITY` reports device-wide posted batches,
verified retirements and confirmed interrupt completions. The single
queue owner updates these counters without a lock or per-job IPC. A
lost interrupt can coincide with a retired job. Neither counter
substitutes for a driver's verified draw and readback. Rendering
through a forwarder offers no local batch count.

Run the ignored release test `ggtt_allocation_latency` in
`tests/native-performance` with `--test intel-graphics`. Each sample
allocates another 4 KiB scanout buffer, keeping earlier ones alive.
These are medians in microseconds from three 101-operation trials
using the production allocator, memory-backed PTEs and model DMA/IPC.
Initialization, the one-time search and teardown are excluded. Other
functional KVM runs were active. Do not infer real PCI latency.

| 8 MiB table | Before | After |
| --- | --- | --- |
| First 32 MiB occupied | 27.05, 26.88, 29.58 | 9.09, 5.26, 5.83 |
| Filled, high GGTT arena reclaimed | 721.60, 844.41, 837.54 | 2.59, 1.96, 2.21 |

Bound search to the owned interval and remember the next page at
bind/unbind. Wraparound includes runs straddling the hint. Still check
protected ranges and present bits during search and again at bind.
The exhaustive small-window test varies all occupancy patterns, sizes
and in/out-of-range hints. 69 Intel and 58 BLT tests passed.

## Linux service linear resources

The service passed Vulkan KMS, Zink (ordinary and PBO), timeline,
concurrent contexts and recovery on both one and four vCPUs. The legacy
`sync-check` failed on both. Its first non-blob RESOURCE_CREATE was
restricted to the external worker's linear and exchange ABIs. Service
mode now requests its own attached zero-ID blob for the host store and
retains a distinct, supervisor-owned GEM allocation. Transfer boxes
copy directly between the two, splitting at scattered host pages and
respecting independent offsets and row pitch. Pending data transfers
and submitted BO lists pin their leases across GEM_CLOSE until
completion. The CPU performs these copies. The 267 Linux readiness
tests include byte comparisons across page boundaries and a close
while waiting on an unsignaled DMA reservation.

The first service implementation passed host transfer tests but the
one-vCPU guest failed on the 512 KiB GEM mmap with EACCES. Alpha SHARE
looks up exact allocation spans and memfd aliases individual pages.
Use the memfd batch factory for independent RAM pages, split copies at
both boundaries and release the exact owners after the last fence.

With independent page owners, the same Linux service `sync-check`
completed on KVM at both 1 and 4 vCPUs. Both the parent and child
exited 0. The smoke harness reported 811 and 1,761 ms wall time for
the whole program including launch (400 and 750 ms QEMU CPU). These
single runs while recompiling the interactive image only demonstrate
correctness. The transfer, KMS flip, sync file and timeline checks do
not require a shader. Honoka independently used Intel driver 6 with
23,006,984 and 22,442,056 ns of i915 engine activity. The Linux readiness
suite passed 267/267 again. Release host tests passed 58+69 and the
resident ANV/HasVK negative control emitted commands on all 104 IDs
with no test accepting a successful draw.

## Engine retirement and display edge cases

BCS submission now records whether ELSP was actually posted. On timeout
both startup and runtime take the same bounded STOP_RING, idle and
engine-only reset path. A reset cannot prove completed pixel writes.
Mark the engine failed, retain its DMA and fail the operation. During
initialization an unconfirmed retirement still blocks RCS startup.
A pixel mismatch after confirmed retirement needs no second reset.
Tests cover missing context completion, missing breadcrumb, idle before
reset, a hung non-idle engine and the two reset pulses isolated to BCS.

The optional display selector also rejects an ambiguous return mode
(two detailed timings with different sync offsets but equal rates).
A vblank edge during timestamp capture gets one more bounded MMIO
sample. Two consecutive races invalidate the period. With these changes
the host Intel tests passed 58+70. Real hardware reset and display
transitions remain untested.

Interactive image 7c7bf4755d63cd9ec3e05a6b78f49c416718a75cf1c5aaeebc6fe2b6b1bbc90e
includes the per-client PPGTT, DMA allocator changes, queue counters,
GGTT search and Linux linear resource fix. It predates the runtime BCS
timeout and second vblank sample changes above. GPT, read-only ext2
checks, payload inspection, byte comparisons, checksum and USB-attached
QEMU all passed. In 1/4 vCPU order the two Debian clients accounted for
27.84+35.47 / 27.68+34.88 ms i915 render time and the subsequent native
client 34.91 / 34.38 ms. These are device busy intervals on an N150
through VirtIO, independent of wall time. No native Coffee Lake run yet.

## Broad regression checks

Building all native tests exposed outdated test dependencies on the
device interrupt module, graphics-aware path lookup and Honoka staging.
Extracted the unchanged storage selection RPCs into their own module so
the USB harness tests those exact functions independently of the APIC
receiver. A primary presentation failure during initial cursor setup now
queues a one-time full repaint with a composited pointer. Test both
post-present repairs after restoring the live damage queue.
The initial complete run passed 4,382 tests and failed one newly added
cursor test because the two cases shared the fixture's request sequence.
The isolated Honoka rerun passed both cases and all 20 tests in its suite.

## Render-context sharing through PRIME

The render server advertises SHARED_BLOBS separately from the Venus
capset. The VirtIO provider has a device-wide resource table. An ATTACH
names two contexts belonging to the same supervisor and a nonzero
memory blob created SHAREABLE by the origin. The destination pays its
own resident and resource quotas. Only the origin owns the BAR mapping,
memory grant and device UNREF. Attachment publication precedes provider
I/O, so a lost reply blocks source destruction until DETACH is confirmed.
Dead contexts drop outgoing references first, including cycles. Only
the display driver sends the VirtIO attachment commands. No fd, VA or
physical address is passed between client contexts in this RPC.

A Linux process must provide a writable DMA-BUF for the exact allocation,
via its own fd table or SCM_RIGHTS. No prefix, subrange, ordinary memfd
or two-store linear transfer buffer is accepted. The file, both GEM
descriptions and DMA reservations keep one memory identity. A BO list
pins its destination attachment across input waits and GEM_CLOSE.
Weak references let a reopened handle reuse a still-pending attachment.
NNBL selects supervised mappings and NNSB gates dma-buf import in the
patched Mesa 26.0.3 guest driver. The embedded Intel ICD does not accept
external Linux fds. A provider without attachment support keeps PRIME
import and external memory disabled. The host suites passed 50 GPU and
35 Linux VirtGPU tests, including failed attach and detach, reversed
owner shutdown order, cycles, quota, rights, subranges and stale files.

## Full desktop regression before sharing

The interactive source rebuilt with the desktop smoke suite passed
7 of 8 combinations. Both GPU consoles, four-vCPU GPU Xfce and all
four non-Venus cases passed. The single-vCPU Venus Xfce failure
occurred in the desktop probe at allocation phase "grow" before
Vulkan. The test compared free blocks of the whole ext2 filesystem
for equality before and after re-reserving the same range, across
writes to a progress log and concurrent Xfce startup. This condition
cannot establish per-file idempotence. The revised probe measures
st_blocks on that exact open inode, requires space for all 16 KiB,
checks stability on KEEP_SIZE and normal extension, and retains
statfs geometry, size, cursor position, existing bytes, zeroes and
memfd checks. A free-space drift is logged separately.

A repeat of the 1-vCPU Xfce case with the revised allocation probe
passed. Inode accounting and all data checks succeeded. The free-space
race did not recur on that run, so the original failure stage is known
but its exact failing subexpression is unproven. Vulkan and Zink took
54.94 and 35.23 ms of host i915 engine time. The corresponding 4-vCPU
checks took 54.19 and 35.42 ms with the original test. A second full
host run passed 4,388 tests across 189 binaries, with 48 opt-in tests
excluded and no failures.

The service PRIME test then passed both stock Mesa and the NNSB guest
ICD on QEMU 10.0.13. Two independent processes exchanged an fd via
SCM_RIGHTS, alternated vkCmdFillBuffer writes with an external queue
family transfer, verified each result and both exited zero. Distinct
i915 render intervals for the stock ICD were 7.06+7.05 ms at 1 vCPU
and 7.05+7.02 ms at 4. The private ICD took 7.04+7.06 / 6.93+6.92 ms.
No conclusion about throughput follows from these short busy intervals.

## Context timeline qualification

The sync-fd and external fence extensions on stock Mesa both failed
on QEMU 10 with 1 and 4 vCPUs. The first saw a global-only response
and the second stalled controlq, requiring DMA retention. QEMU
[10.0](https://github.com/qemu/qemu/blob/v10.0.0/hw/display/virtio-gpu-virgl.c)
dispatches a global virgl_renderer_create_fence. Its Venus renderer
advertises multiple timelines independently of this transport. Debian
trixie-backports QEMU 11.1.4 was extracted locally after verification
against the signed Release file and SHA-256 package index. Its GL
module imports virgl_renderer_context_create_fence, consistent with
[11.1 dispatch](https://github.com/qemu/qemu/blob/v11.1.0/hw/display/virtio-gpu-virgl.c).
An initial test still failed because the guest required INFO_RING_IDX
in the response. The [VirtIO GPU control header](https://github.com/oasis-tcs/virtio-spec/blob/master/device-types/gpu/description.tex)
only requires a matching sequence and FENCE bit. [Linux](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/virtio/virtgpu_vq.c)
also uses the sequence to look up a fence.

Only on a transport configured for context fences, build with
NANAMI_VIRTIO_CONTEXT_FENCES=1. Also require negotiated CONTEXT_INIT
and the Venus multiple-timelines bit. Accept a sequence-only ring
response with the same context and descriptor. Never accept a mismatched
ring, context or sequence. Keep the conservative default because a
global-only implementation can return the same response bytes.

With timeline dispatch enabled on QEMU 11.1.4 the two-client
external and external-sync probes passed on 1 and 4 vCPUs with
both the unmodified guest ICD and the supervised Mesa 26 ICD.
All four external-fence runs failed. That test submits a write
behind a CPU-controlled timeline point and requires a pending
sync_file to reach the peer *before* the guest releases the gate.
Waiting for that fence in the same controlq call that handled
EXECBUFFER blocked both the signal and unrelated display commands.
The resulting timeout took down scanout. This is distinct from
the older host transport's lack of context dispatch.

### Pending fence completion and counterexample

Reserve descriptor pair zero for synchronous operations including
display. With negotiated timelines, up to 31 other pairs hold independent
nonzero-ring submissions. Their DMA packets grow as needed. Complete
by descriptor, context and unique sequence, even in the middle of a
synchronous display wait. A conflicting response poisons the queue.
An unqualified nonzero fence fails before publication. Ring zero remains
the CPU timeline. DEFER returns a private bit and POLL consumes all
retired bits for the owner in one IPC. A pending fence pins both the
renderer and the referenced BOs past GEM_CLOSE. On uncertain teardown
the server retains the context until it sees retirement. Alter uses its
existing timer, starting at 1 ms with exponential backoff capped at
16 ms. There is no timer or IPC when the set is empty. There is no
per-fence thread. The host suite covers descriptor exhaustion, reverse
order, failure attribution, signal after close, no early reuse and
cross-supervisor denial.

After this change the display stayed up with Debian's stock render
server even on failure. With syscall and QEMU traces enabled, the
recipient read a pending sync_file, replied and parked on poll. Further
display fences completed. The nonzero-ring SUBMIT_3D fence never did.
The standalone Linux Intel test also timed out after 16 s. Mesa
[vk_common_GetFenceFdKHR](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.0.3/src/vulkan/runtime/vk_fence.c)
can wait for submission on a threaded queue. In the unmodified server,
vkResetFenceResourceMESA exports the pending fence before the CPU
signal later in the same Venus ring can run.

For the controlled comparison, build the pinned virglrenderer 1.2.0
from [Debian's archive](https://snapshot.debian.org/package/virglrenderer/1.2.0-1/)
with tests/graphics/virglrenderer/build.sh. In a separate build remove
only virglrenderer-1.2.0-fence.patch. With this change absent the
1-vCPU stock guest timed out with no response to fence 0x2aa even
while display responses advanced through 0x2f3. With the existing
[asynchronous reset patch](gpu-venus.md#exporting-pending-vulkan-fences)
and ordinary protocol kicks, both clients passed. These are separate
host server builds. No distribution package or kernel was changed.

With the patched host server on QEMU 11.1.4 the full 12-run matrix
passed. For each of 1 and 4 vCPUs, stock guest Mesa and private Mesa
26.0.3 each passed external, external-sync and external-fence. Each
run required shared resource attach and final detach in the QEMU trace,
two new Intel i915 clients with engine progress, the Vulkan readbacks
and independent Honoka GPU progress. In external-fence each peer must
observe all 16 of its imported descriptors pending before signaling.
The CPU-controlled gate prevents the check from passing by chance.

| vCPUs | Guest ICD | Pending points | Median ms | Range ms |
|---:|---|---:|---:|---:|
| 1 | Distribution | 32 | 19.20 | 17.22–21.61 |
| 1 | Supervised | 32 | 17.65 | 12.41–22.16 |
| 4 | Distribution | 32 | 19.88 | 16.89–21.94 |
| 4 | Supervised | 32 | 20.04 | 17.01–29.20 |

These are single-boot samples with NANAMI_RENDER_DIAG=1 and syscall
tracing off. Subtract the guest monotonic tick snapshot on DEFER from
the snapshot on successful POLL. Both use a 1 GHz clock. The interval
includes guest scheduling, cross-process fd transfer, acknowledgement,
the CPU signal and timer granularity. It is not a direct GPU timer.
With full syscall tracing enabled the first row's median rose to
74.10 ms. The two processes exchange ownership serially. This test
does not demonstrate a multi-core speedup.

## Private Intel memory sharing on Debian

The direct Intel build now resolves a Venus import through a versioned
private Mesa callback. The Linux supervisor authenticates PRIME file
references. The GPU service checks the owner of both contexts, the
export flag, the resource limit and the byte budget before granting
an attachment. Device-wide resource numbers are never recycled within
the service. Only the exporting context and explicit recipients can
resolve one. An imported handle refers to the original BO, with a
producer-local address space and a reference counted pin. Revocation
removes the lookup independently of existing references. CPU mapping
leases, the grant and existing handles all have to drain before reuse.
The driver checks the original memory type and exact page span, and
never accepts a client-supplied DMA address. Streams cannot be shared.

The host tests check isolation, a foreign device, size and type rejection,
repeated import, aliasing of PPGTT entries, revocation, release and
scrubbing. The five optional Linux Mesa tests passed after rebuilding
the private host libraries. Both embedded ICDs passed the resident
negative controls across the 104 PCI identities. The ordinary host
renderer control also passed on ADL-N and on Lavapipe, each with 64
frames, 4,177,920 verified pixels and four presents.

Boot the Debian test image built with `--intel-observer` and the
supervised guest ICD as described in [the image guide](../thirdparty/debian/README.md).
On KVM with 1 and 4 vCPUs each, 3e91 (ANV) and 1616 (HasVK) both
passed the two-process `external-map` check. Two Debian processes
mapped a 256 KiB allocation, exchanged changes in both directions
through the same pages and checked the contents again after the
exporter freed the allocation. The observer required an ATTACH,
an actual Mesa import and an empty VM. The subsequent Vulkan triangle
and compute command streams reached the driver. Pixel zero was 0
instead of 0xff00ff00 in all four trials. Each observer drained
seven batches in total. The test intentionally omits GPU execution
and disables the guest fence feedback write for that reason. It
establishes CPU coherence and the negative control only. Direct GPU
execution, cache visibility to the GT and cross-process GPU
synchronization remain unverified on physical hardware.

The next trial extended the observer to Zink. With only fence feedback
disabled, Zink on 3e91 (one vCPU) selected the intended device and
terminated with SIGABRT before pixel inspection. Zink also uses timeline
semaphores. With semaphore feedback disabled for this one negative
control as well, it instead reported `Frame 0 unexpected pixel 0 = 0`
and exited with status 1. Both feedback paths normally use GPU writes.
The ordinary image and positive tests keep both enabled.
All four combinations of 3e91 and 1616 at 1 and 4 vCPUs passed the
combined memory, Vulkan and Zink controls. Each drained eleven batches
with no execution. The observer checks an empty VM and advancing batch
count after each step.

## Initial 3D state on Gen8 and Gen9

Inspection of [Linux v6.12 initial context capture](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_gt.c)
and [render state setup](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_renderstate.c)
identified a gap between the MI write test and the hardware state
captured for subsequent producers. MI stores alone do not program the
3D pipeline. The new private boot sequence primes the context with a
single vertex in a triangle list. It sets up URB, shader and fixed
function state and issues no complete primitive. A separate GGTT page
contains the batch and all its state. It is constructed from generation
and placement, never guest input. Only the first trusted job executes
that page, after context workarounds and before the MI probe. Every
application batch still starts in PPGTT mode. The saved context, ring
and bootstrap storage remain inaccessible in application page tables.

The reference check relocates all four addresses from Intel's MIT-licensed
[Gen8](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/gen8_renderstate.c)
and [Gen9](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/gen9_renderstate.c)
sequences and compares all 1,024 dwords, including padding. Both
generations matched at all three bank placements, including a bank
ending at 4 GiB. The mock engine separately checks the one-time GGTT
start, PPGTT-only subsequent jobs and the ownership boundaries. The
private extent grew by one 4 KiB page. One test still expected the old
extent and failed until it included this page and derived the number of
context images from the protocol limits. The two Intel test targets
then passed 59 and 70 tests. The freestanding server built successfully.
No test here executes the new state on a physical GT.

```sh
NANAMI_I915_GT=/path/to/linux-6.12/drivers/gpu/drm/i915/gt \
cargo test --locked --manifest-path tests/native-performance/Cargo.toml \
    --test gpu-blt -- --ignored intel_initial_state_matches
```

## Interactive image with shared buffer checks

Published `out/nanami-debian-intel.img` with SHA-256
`d622f2f0920c033a2cae4f24d57622211fddb50b8d667cb2f2d6f31d85a9e002`.
It includes the private Intel ICDs, 3D initialization, PRIME memory
sharing, CPU composition and the [manual check command](gpu-bare-metal.md).
The observer and CI probes are absent. GPT verification, read-only
ext2 checking, a full byte comparison of the root partition against
the source filesystem and final digest verification passed.

Both 1 and 4 vCPUs passed the interactive USB boot on KVM on the N150.
The shell command ran 64 measured Vulkan and 64 Zink frames, recorded
the results, exited on success and returned to Nanami. A separate run
at each CPU count added `--sharing`. The host sampled increasing i915
render time on four independent clients, including the two writers.
The native Vulkan check then succeeded on a fresh client in all four
runs. These were functional runs through VirtIO with the host Intel
driver. The physical i3-8100 still needs to boot the image.

All 23 Debian assembly tests passed, including preserving each failure
code through the report pipeline. The Linux clock fixture now checks
coalesced GPU deadlines, an early notification, and retaining an
independent mmap deadline. A full host rerun after the GGTT fixture
update passed 4,395 tests across 189 targets, with 49 opt-in tests.

## Interrupts for exported fences

The render service exchanges a private WATCH request only for negotiated
context fences. A driver can reserve one of eight event bits, copy the
authenticated supervisor's notification and associate the bit with
that context. Neither clients nor the Venus ICD choose capabilities or
event bits. NNSB exposes only writable sharing and context fences. The
optional transport bit stays local. A subscription belongs to the
context until destruction. Lack of a subscription retains timer polling.

The VirtIO service unmasks the control queue only with work outstanding.
It rechecks the used index after arming, handles out-of-order completions
even inside synchronous requests, and coalesces validated completions per
listener. An IRQ, stale event or coalesced badge never proves that a
specific fence completed. Alter requests the retired and error masks
for the affected contexts and then releases memory and wakes waiters.
Armed contexts retain a 16 ms recovery deadline, unaffected by unrelated
or spurious wakes. The regular synchronous queue still works with no IRQ.
This concerns VirtIO only. Direct Intel RCS uses its own completion path.

### Controlled comparison

Built the timing image with `NANAMI_VIRTIO_CONTEXT_FENCES=1` and
`NANAMI_RENDER_DIAG=timings`. Ran the two-process external-fence
workload on a single shared host using the backports QEMU 11.1.4
executable, the patched 1.2.0 render server, CPU WSI, Honoka Vulkan and
host Intel ANV. Each cell covers three cold boots and 32 exported
points per boot. Counts are totals. Times are medians of per-boot
statistics in ms. Latency starts with deferred submission and includes
the interprocess handshake, GPU wait and confirmed retirement.

| transport | vCPUs | queries | events | median | p95 | program wall | QEMU CPU |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| timer | 1 | 381 | 0 | 16.914 | 17.931 | 1128.94 | 680 |
| event | 1 | 96 | 96 | 10.235 | 10.763 | 912.47 | 560 |
| timer | 4 | 376 | 0 | 16.397 | 18.008 | 1253.59 | 1210 |
| event | 4 | 96 | 96 | 10.275 | 10.878 | 1018.06 | 1060 |

All 12 boots passed the pixel and engine checks. QEMU CPU excludes
separate renderer processes. The median end RSS was 770 and 776 MiB
on the timer path and 770 and 778 MiB on the event path. This is a
serialized dependency chain. It measures response time and CPU usage,
not parallel graphics throughput. The binary QEMU display module does
not enable asynchronous fence callbacks. Its fallback fence poll is
rearmed after 10 ms. That host behavior needs a separate comparison.

The 500 tests across gpu, linux-clocks, linux-readiness, network,
virtio-lifecycle and virtio-gpu passed. Coverage includes a foreign
WATCH, an invalid badge, an early completion, a missed edge, completion
during a display request and the guest feature mask.

## Desktop negative control and persistent mappings

The observer CI image now supports the [full desktop path](../thirdparty/debian/README.md#intel-gpu-profiles).
Keep no-execution tests separate from the interactive image. Xfce opens
a terminal, then the test passes a DMA-BUF between processes, creates an
XCB Vulkan swapchain and runs Zink on X11. Without execution the Vulkan
compute check must reject index 0. The first pixel after the vertical
flip of the Zink window is on the unscored triangle edge. Require
failure at index 1. Neither an arbitrary nonzero exit nor a successful
pixel check passes.

The initial 3e91 ANV runs on 1 and 4 vCPUs observed 12 batches and both
pixel failures before a clean teardown. On HasVK 1616 with 4 vCPUs the
same graphics checks ran but the command delivered to the terminal
spelled the second script path incorrectly. The shell exited 2. The
screenshot showed duplicate and missing characters while QEMU was
being compiled on the host. The case failed. The terminal command now
selects two required, validated arguments. The shell script invokes the
same graphics, optional churn and interactive package tests. The host
compares the echoed modes and status through an independent VFS read.
A typo, missing stage or mismatched profile still fails.

### CPU cost of a live driver mapping

The original Mesa layout benchmark measures the cost of editing page
tables. Unlike a persistently mapped Mesa BO, it has no CPU alias to
flush during the job. Add the ignored release test below. It exercises
the production pool, share, bind, retire and unshare operations. Each
worker has a private address space backed by host memory. Touch one byte
at each end of the job and verify the result. No GPU or DMA transfer
occurs. The full mapping needs cache maintenance even when its actual
dirty range is unknown.

```sh
for trial in 1 2 3 4 5; do
    for mode in detected baseline; do
        unset NANAMI_CACHE_BASELINE
        if test "$mode" = baseline; then export NANAMI_CACHE_BASELINE=1; fi
        cargo test --release --locked --manifest-path tests/native-performance/Cargo.toml \
            --test gpu-blt -- --ignored resident_alias_latency --nocapture --test-threads=1
    done
done
unset NANAMI_CACHE_BASELINE
```

Sampled on the N150 without parallel QEMU tests or other builds, 384
samples per worker per trial at 64 KiB and 32 at 4 MiB. Medians of five
interleaved trials in microseconds, aggregate pairs/s over all workers.

| persistent BO | workers | CLFLUSH p50 / p95 | CLFLUSHOPT p50 / p95 | pairs/s before / after |
| --- | ---: | --- | --- | --- |
| 64 KiB | 1 | 46.88 / 53.00 | 5.29 / 6.06 | 20,735 / 175,998 |
| 64 KiB | 4 | 59.81 / 60.50 | 12.58 / 14.06 | 62,930 / 302,762 |
| 4 MiB | 1 | 2999.96 / 3443.07 | 295.20 / 329.87 | 325 / 3,313 |
| 4 MiB | 4 | 3804.39 / 4630.05 | 736.63 / 1018.58 | 996 / 5,177 |

The [Intel optimization manual](https://cdrdv2-public.intel.com/671488/248966-Software-Optimization-Manual-V1-048.pdf#page=313)
describes CLFLUSHOPT. Test CPUID leaf 7, subleaf 0, EBX bit 23 once
at server startup. Use CLFLUSH when absent. Retain every cache line and
the MFENCE before ownership changes. The [instruction reference](https://www.felixcloutier.com/x86/clflushopt.html)
specifies ordering with older writes to the same line and with fences.
The 4 MiB unshared case improved from 20.84 to 3.05 µs at one worker and
from 23.47 to 7.55 µs at four. The 64 KiB unshared case moved from
0.542 to 0.396 µs and 0.613 to 0.645 µs respectively. Recheck this
small difference separately. These measurements do not validate cache
coherency on the target graphics device.

### Host callback comparison

To isolate the 10 ms delay, rebuilt QEMU from the same signed Debian
backports source (11.1.4+ds-1~bpo13+2) with KVM, OpenGL, GBM, pixman,
slirp and libvirglrenderer 1.2.0 with EGL and Venus. Linked a second
control executable from identical objects except the display object.
In that control only, select the old branch of the three
`VIRGL_CHECK_VERSION(1, 1, 2)` conditions in
[virtio-gpu-virgl.c](https://github.com/qemu/qemu/blob/v11.1.0/hw/display/virtio-gpu-virgl.c).
Use the same patched render server, GPU, guest image and CPU WSI in
both cases, with Nanami event notifications enabled throughout. The
backports binary cannot switch this branch simply by changing a
runtime library. This is a host experiment, with no QEMU changes
required in Nanami.

| QEMU completion | vCPUs | median ms | p95 ms | program wall ms | QEMU CPU ms | end RSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| poll | 1 | 10.044 | 10.733 | 942.25 | 580 | 771.55 |
| callbacks | 1 | 0.991 | 1.864 | 626.38 | 490 | 771.45 |
| poll | 4 | 10.321 | 10.954 | 1048.39 | 1060 | 779.58 |
| callbacks | 4 | 1.176 | 2.224 | 759.16 | 1060 | 783.06 |

Three boots and 96 points per row. All 12 boots passed, including both
Intel clients and the independent Honoka client. Each row needed
exactly 96 wakes and 96 queries. The latency reduction is attributable
to the host callback path. Four-vCPU QEMU CPU time did not improve.
No inference about physical MSI delivery follows from these numbers.

### Local startup diagnostics

An Intel service which reaches publication but fails before accepting
clients can now answer STARTUP_FAILURE without loading a client, allocating
resources or disclosing BARs, page tables, GPU addresses or application
data. The existing STATUS and ACTIVITY packets are unchanged. Only
request the optional step after a startup failure. This also avoids
contacting old, disabled, forwarded, live or subsequently lost renderers
for the new information. The local Vulkan failure form reports the
trusted probe phase, signed result and matching pixel count. See the
[screen labels](gpu-bare-metal.md#失敗した場合). Early discovery failures
before service registration still require a serial log.

182 tests passed across gpu, gpu-blt and intel-graphics. These cover
actual wire decoding and screen formatting with simulated replies, and
MMIO sequencing with the device model. A new failure-step assertion
caught a test which labelled pipe B as frozen yet advanced its counter
on every sleep. Independent pipe liveness now exercises the intended
refusal. Check missing slice inventory before GT reset separately from
zero enabled subslices after reset. Both the Intel service and
nanami-info built for the freestanding target. No change to A9N.

### Rechecking small CPU spans

With 13 interleaved repetitions alternating order, the 384-sample
64 KiB unshared case was 0.612 vs 0.620 µs on four workers. Increase
that case to 16,384 samples per worker to reduce sub-millisecond
scheduling effects. The 13 longer trials gave 0.613 vs 0.505 µs
(p95 1.049 vs 0.945) and 5,725,613 vs 5,732,488 pairs/s. On one
worker the medians were 0.512 vs 0.380 µs. Keep a single runtime CPU
feature decision with no size threshold. The 4 MiB resident case still
improved from 3.021 to 0.312 ms with one worker and 3.801 to 0.546 ms
with four. The same command above now uses the longer sample count
for the unshared 64 KiB case.

## Waiting on a future timeline point

The Vulkan [timeline semaphore example](https://docs.vulkan.org/samples/latest/samples/extensions/timeline_semaphore/README.html)
uses host submission before the corresponding signal. The new
`vk-check intel future` starts at 2³³. The calling thread must be able
to check an unready fence, observe a zero-timeout wait expire and then
[signal](https://docs.vulkan.org/refpages/latest/refpages/source/vkSignalSemaphore.html)
the next point. It checks the exact counter and every draw and compute
result. Native Linux on the N150 returned 8589934657 after 65 points
and 64 measured frames, driver 6 with 26,305,032 ns of i915 render time.
The separate Lavapipe run used driver 13 and passed the same test.

The private ICD on the host failed the test before reaching the draw
on 1602, 1616, 3e91 and 3e92. The first three returned -8 from the
fence wait and the last returned -4. Mesa's assisted timeline mode
tries to create a submit thread on demand. The resident interface
allows entry only on the producer's current callback stream. Waiting
on another thread cannot release this dependency.

The two private Mesa runtime objects now select deferred submission
and test all syncs for readiness without sleeping. Mesa rechecks its
per-device queues on submission and host signal. It retains the native
point values and consumes binary waits using the same rule as immediate
submission. Link verification compares the exact set of adapted sources
for each ICD. Unresolved blocking CPU waits within one stream are still
unsupported. No new IPC, periodic polling or lock across devices.

Host-linked and freestanding ICDs each passed 104 identities through
the resident test. In the new negative case exactly one initialization
batch preceded the pending marker. A second draw batch followed release.
The inspector performs no GPU writes, so pixel 0 had to be 0 instead of
0xff00ff00 and the client had to fail. The Debian command gained
`--timeline` independently of `--sharing` and `--x11`. Its 23 assembly
tests include propagating errors through the log pipeline.

The previous Debian observer image completed all eight KVM boots after
the terminal input changes. Both 3e91 and 1616 passed the negative
controls in the console and under Xfce with 1 and 4 vCPUs. An initial
run emitted literal placeholders for the terminal status. Passing both
values explicitly to the runtime formatting macro fixed the serial
test without weakening the host comparison. This image predates the
deferred queue and the new console timeline test.

The new console negative control went through Debian, the Venus guest,
the private renderer, ANV or HasVK and the no-execution endpoint at
1 and 4 vCPUs. All four boots reported the pending fence, reached
the expected pixel mismatch and drained eleven batches in total. During
the desktop rerun on 1616 with 4 vCPUs Xorg output interleaved with the
first PRIME marker, character by character. The guest passed its checks
but the host could not parse the marker. Count verified VM drains at
the observer and report that count and actual imports after the last
producer closes. Require at least one import, exactly three drains and
the original mapping, device, compute, Zink and exit checks. No changes
to kernel logging or global serialization.

## Render completion and wakeup

The [Gen8 and Gen9 completion sequence](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/gen8_engine_cs.c#L667-L684)
separates a stalled cache flush from the GGTT status write due to a
Kaby Lake concurrent blit issue. The original Nanami command combined
both. The private ring now flushes render, depth and data caches and
invalidates translations before a separate stalled post-sync write.
Only after that may it raise the user interrupt. This adds six dwords
without an extra submit. The test initially still read the first packet
as a write and rejected its null destination. It now decodes the second
packet and verifies its destination and value for both completion modes.

For Gen9, implement the documented
[WaRsForcewakeAddDelayForAck](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/intel_uncore.c#L204-L243).
Only a missing primary ACK after 50 sleeps can trigger the masked bit
15 request. Never overwrite a foreign request. Allow one timer tick
for delivery, clear our bit even on timer failure, and check the real
primary state. An unresponsive domain originally waited for a second
full timeout and failed the existing startup bound. Stop after a single
unacknowledged pulse. Only responsive domains can retry, at most ten
times. Broadwell uses
[WaRsForcewakeWaitTC0](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/intel_uncore.c#L364-L391)
with at most five sleeps after ACK. See the
[register definitions](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_gt_regs.h#L1501-L1528).

The two Intel host targets passed 59 and 74 tests. The four new tests
exercise each lost edge on each Gen9 domain, a nonresponsive primary,
foreign bit preservation, timer failure and delayed or missing C0 on
Broadwell. The independent render state comparison and freestanding
build also passed. These tests cannot establish physical wake timing
or the outcome of concurrent render and copy on an actual GT.

The final observer summary with actual counts passed all eight Debian
boots on KVM at 1 and 4 vCPUs. All cases retained import, complete
release and negative pixel checks. This run used the deferred ICD and
predates external synchronization for the direct endpoint. The
standalone Venus renderer test on Linux then submitted two sets of
32 real queue fences before taking the completion masks. Intel ANV on
46d4 and Lavapipe each retired exactly 64, rejected the 33rd occupied
slot and verified 4,177,920 pixels in the client. The cross build
must use the renderer's own Venus protocol headers for private payload
types. Using a host Vulkan include directory failed on the musl target.

## Intel queue fences at the Alter/Linux boundary

Each direct Venus producer can reserve 32 one-shot tickets for queue
markers. A normal submission that releases an older marker checks its
status in the same call. At most one notification is outstanding per
listener context. POLL returns a success and an error mask. Alter owns
the sync_file objects, the deadlines and the waiters. The ICD receives
no guest descriptors. A close can abandon a deferred queue dependency
only on a synchronous producer with no posted hardware work. An uncertain
device state keeps its pins. VirtIO still requires hardware retirement.

The private decoder accepts SYNC_FD copy transfers and rejects opaque
handles. On export it consumes the source payload and leaves the queue
marker intact, even for a signal queued behind a timeline wait. Temporary
binary imports require the guest-side wait to have completed. See the
[Vulkan synchronization rules](https://docs.vulkan.org/spec/latest/chapters/synchronization.html),
[fence export](https://docs.vulkan.org/refpages/latest/refpages/source/vkGetFenceFdKHR.html)
and [semaphore export](https://docs.vulkan.org/refpages/latest/refpages/source/vkGetSemaphoreFdKHR.html).

The Debian observer console passed at 1 and 4 vCPUs for both ANV and
HasVK. Each boot recorded 16 deferred requests in `external-queue`.
Each of the two processes exported four pending fences and imported
four binary semaphores. The recipient verified a pending sync_file and
a zero-timeout Vulkan wait before releasing the sender, then checked
poll and Vulkan completion. All four boots reported 67 batches without
execution, one import and three releases. Unchanged pixels failed the
draw check as required. The private host and freestanding controls again
accepted all 104 PCI IDs through submission and rejected missing pixels.
These runs verify synchronization and ownership without GPU execution.

On stock Linux ANV on 46d4 the same `external-queue` workload timed out
after both DMA-BUF mappings. strace showed the sender waiting in
DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT and the peer waiting in recvmsg, before
the gate could open. Do not count this comparison as a successful run.

## USB image with timeline and synchronization diagnostics

The 2,215,657,984-byte interactive image produced here has SHA-256
`041b7bc013a4f82bcebf9b16228978ce1fb002e99a4ac98a09c5e1d33b13b821`.
The hardware trial [instructions](gpu-bare-metal.md) describe the
installed profiles. The image uses CPU composition by default. It
includes the Intel startup diagnostics, Broadwell and Gen9 wake handling,
the Kaby Lake render flush changes, and the guest SYNC_FD checks.
Neither the observer nor its automatic test launcher is installed.
GPT validation, read-only e2fsck and the partition comparison passed.

KVM virtual USB boots at one and four vCPUs each completed an interactive
run of the default checks and another of `--timeline --sharing`, exited
Debian and passed the native GPU check. The latter runs reported 65
timeline points, bidirectional 262,144-byte GPU writes and at least five
active host render clients during Debian. These are hardware results via
VirtIO on 46d4. The QEMU 10 profile used here has no context fence support
and did not run `--sync`. Direct render and display on 3e91/3e92 remain
unverified. Two new supervisor tests also passed for owner separation,
teardown, and malformed or failed fence masks (55 GPU, 59 BLT and 74
Intel host tests, excluding optional fixtures).

## Client exit behind a CPU dependency

On four vCPUs, extending the Debian observer with an extra pending export
reproduced a stuck sync_file. The child exited with status 73 after the
parent had verified the fence was pending. The receiver timed out after
10 seconds. The log contained 633 POLL calls for the run. Alter's timeline
kept the renderer alive, while the terminal CLOSE that could cancel
unsubmitted work required the last renderer reference to disappear.

The final DRM description now marks the producer as done. With the new
DRAIN_UNPOSTED capability its next pending POLL becomes DRAIN. This seals
submission, retains exported mappings until UNREF and CLOSE, and permits
a provider to report errors for work that never reached the device.
No extra message is needed at idle. VirtIO still waits for posted DMA.
The first rerun showed one DRAIN, a failure mask of 1, then CLOSE.
It also exposed an unnecessary vkDeviceWaitIdle returning -8 on implicit
destruction. The private ICD now discards its deferred list using Mesa's
submission cleanup before destroying any referenced objects. Already
issued work is retired synchronously by the RCS provider.

The original fixture checked POLLIN on failure. [Linux 6.12
sync_file_poll](https://github.com/torvalds/linux/blob/v6.12/drivers/dma-buf/sync_file.c#L178-L191)
reports POLLIN when signalled. Alter's existing ABI instead exposes a
failed fence as POLLERR so Mesa's libsync `sync_wait` cannot mistake it
for a successful write. Keep that behavior and also verify the negative
status through SYNC_IOC_FILE_INFO. This distinction is specific to the
failure test. The four host tests for final polling, owner separation,
grant retention and failure masks passed among 190 GPU and Intel tests.

The rebuilt observer passed all four Debian consoles. Each produced 17
deferred exports, one terminal DRAIN and one expected EIO. The number
of regular polls was 18 for both one-vCPU runs and 18/19 at four vCPUs
(ANV/HasVK). Both queues were cleaned up, the parent remained usable,
and the observer still rejected missing GPU writes. Each boot reported
67 batches, one import and three releases. Host tests of the supervisor,
DRM, timer, readiness, notifications and VirtIO paths passed 547 cases.

## X11 presentation with explicit sync

The four-vCPU ANV observer then failed the Xfce regression *before*
pixel verification. The Xorg server in this profile has no DRI3.
Exposing SYNC_FD on the direct provider made the Venus guest select
native presentation when it saw PRIME and semaphore import together.
These capabilities only apply to transfers among authorized supervised
contexts. They do not establish that the window server can import a
swapchain. Image 041b7bc013a4 predates the correction. Use its console
profile only when testing the direct Intel path.

For the NNBL interface, select mapped presentation independently of
external synchronization. Use the selected WSI path to handle acquire,
retain ordinary external memory and semaphore operations and leave the
other DRM providers' choices intact. A mapped presentation still needs
Vulkan rendering and readback. Account for the CPU window transfer
separately. The three guest patches applied without fuzz to the pinned
Mesa 26.0.3 sources.

## Selecting Intel completion at boot

The interrupt master combines GT, display, PCH and power events. A zero
master at handoff says nothing about an unmasked source that can become
pending later. The driver now checks the other enabled sources once,
before enabling MSI, and skips the B/C pipe registers when their display
well is off. It does not write the foreign masks or force a well on.
Gen9 checks the inherited DC5/6 policy because deep display sleep also
gates GT interrupts. See [Intel SKL PRM volume 12, pp. 139–140](https://kiwitree.net/~lina/intel-gfx-docs/prm/skl/intel-gfx-prm-osrc-skl-vol12-display.pdf#page=139),
[i915 interrupt groups](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/i915_irq.c#L709-L724),
[display interrupt access](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/display/intel_display_irq.c#L1495-L1514),
[power domains](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/display/intel_display_power_map.c#L306-L344)
and [registers](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/i915_reg.h#L2467-L2502).

Use `NANAMI_INTEL_RCS_PROBE=auto` for the hardware trial. Without
conventional MSI or with a conflicting secondary source, it selects
the existing bounded polling path before the first batch. The explicit
`msi` policy still requires delivery and `1` selects polling. Neither
automatic selection nor strict MSI retries a configuration error, an
active interrupt master, an occupied GT0 or a failed submission.
Interrupt setup and delivery faults remain visible in the activity
report. This check runs at boot only. The PCI, GT and display counters
still require confirmation on physical hardware.

The freestanding server built with `auto`. The host tests passed 57
GPU, 62 BLT/RCS and 74 Intel cases. The three new cases cover ten
interrupt groups, masking and powered-off pipes, Gen8 versus Gen9
power policy, missing MSI, ambiguous delivery and no duplicate post.

## Supervised X11 retest

After separating presentation from semaphore capabilities, the same
eight KVM jobs passed. At both one and four vCPUs, ANV and HasVK
reached Vulkan pixel 0 and Zink pixel 1 on Xorg. Both probes rejected
the unchanged pixels as required. Xfwm, Thunar, the terminal, keyboard,
pointer and logout passed. Each desktop released its VM after 11
unexecuted batches, one import and three grant releases. Each console
released it after 67 unexecuted batches, one import and three releases
with exactly one DRAIN and 18–19 POLL requests including the abandoned
queue test. These tests exercise the Nanami Intel driver up to the
hardware boundary and provide no evidence of GPU execution.

## USB image with supervised X11 and automatic IRQ selection

This [i3-8100 trial](gpu-bare-metal.md) image was superseded
after discovering a black Zink window. Its SHA-256 was
`c89e11d5d41b35754eedc712cc98ccd44feb0087fb29f2641c5964de79a2c282`
(2,215,657,984 bytes). It includes the three corrections above, the
manual desktop and console profiles, and CPU Honoka composition.
The Intel startup policy is `auto`. Test-only no-execution and
desktop autostart binaries are absent. Both GPT checks, read-only
ext2 verification and comparison against the embedded root partition
passed. The checked disk and its sidecar were replaced after four
successful snapshot boots with QEMU 10, KVM, virtual USB and Intel
46d4 via Venus.

| vCPUs | Debian Vulkan / GL engine ms | With `--timeline --sharing` extra client engine ms | Native after the extended check, ms |
|---|---|---|---|
| 1 | 27.72 / 34.74 | 27.80 / 6.94 / 6.99 | 34.17 |
| 4 | 27.70 / 34.87 | 27.87 / 6.93 / 6.93 | 34.20 |

The first pair is from the default invocation. Additional clients are
the timeline probe and the two shared-buffer writers in a separate
boot. Columns are per-client i915 busy time. Each shell returned to
Nanami and passed a new native draw and compute check. Direct Intel
execution, including the choice of interrupt mode, is unverified.

On the four-vCPU snapshot, the manual profile also started the full
1280×720 Xfce desktop. Ctrl+Alt+T launched a terminal. The report from
`nanami-gpu-check --x11` passed Vulkan XCB and GL through Zink, 64
frames each. The two i915 render clients accumulated 55.63 and 35.52 ms.
One screenshot after the final swap showed a black Zink window, so
offscreen readback and a successful swap are insufficient for visible
presentation. The session closed with status 0. Honoka clears focus
on window removal. Select the Nanami shell before entering the next
command. An initial attempt without this click did not reach the shell.

The first VNC automation saw an idle black X root before Xfce
started. Its screenshot had 62 sampled RGB values, the Nanami shell
145 and the Xfce desktop 3090. The terminal shortcut arrived too early.
Use a settled desktop frame with a richer palette than the shell for
input timing on the stock image. Neither palette nor elapsed time is
a presentation pass. Two new tests cover translated triangles, either
raster edge, missing rows, black frames and corrupt pixels on both sides
of the edge. The Negoto observation suite also exposed three stale test
fixtures missing the capture or engine argument. All 22 observation
tests passed after updating them.

## Checking Xfce scanout independently

With the revised input timing, both one and four vCPUs reached the
terminal and logged out through the shell's success branch. Each run
produced a complete Vulkan triangle at 256×256 on the virtual display.
Neither produced a valid Zink triangle. This reproduces the black
window on c89e11d5 at both core counts and rules out a single unlucky
screenshot. The desktop control samples every 200 ms in addition to
capture and processing time during the five-second hold. In both
cases the guest GL pixel test passed before swapping.

An instrumented Zink run then issued XGetImage after the five-second
hold. 65,280 of 65,280 tested pixels were black. This places the error
before the Honoka compositor. The earlier GL readback passed.
Debian's [Mesa 25.0.7 sources](https://deb.debian.org/debian/pool/main/m/mesa/mesa_25.0.7-2+deb13u1.dsc)
show that `dri2_x11_check_multibuffers` refuses the standard Zink
loader without multibuffers. After that failure, `eglInitialize`
clears Options.Zink and retries with ForceSoftware. GALLIUM_DRIVER
still selects the Zink renderer. The X11 profile uses an unaccelerated
modesetting DDX with no explicit modifier support. Test
[Mesa's LIBGL_KOPPER_DRI2 setting](https://docs.mesa3d.org/envvars.html#envvar-LIBGL_KOPPER_DRI2)
only in the graphics desktop targeting this DDX. Keep the same device,
renderer, client and screen probes for the comparison.

Both the one- and four-vCPU deployments with Kopper entered
the X11 Vulkan path but failed a 262,144-byte blob with flags=1 and
status=0x5 followed by failure of the next submit. The Vulkan display
triangle was visible in each. Inspect the BAR mapping response and
lease operation separately before changing allocation or cache policy.

Resource 17 reproduced this at 262,144 bytes. The BAR window retained
cache attribute 16, while the new blob required attribute 0. Classifying
allocations by size and nonzero blob ID alone was insufficient.
[MAP_BLOB returns a cache class](https://github.com/torvalds/linux/blob/v6.12/include/uapi/linux/virtio_gpu.h#L413-L430)
only after placement. virglrenderer 1.3.0 vkr_device_memory.c maps
different Vulkan memory types to coherent cached and write-combined
resources, even with the same mapping flags. Never lend the wrong
mapping or change a live CPU alias's cache policy.

## Cache-aware VirtIO placement

The transport now separates resource creation and attachment from
placement. Each size and usage class indexes free MMIO mappings by
the cache bits confirmed at MAP_BLOB. The most recent reply is a hint.
Zero is a valid cache attribute, distinct from an unallocated window.
Matching requests perform one MAP and no extra device command. If
the returned class differs, wait for UNMAP before giving back the old
reservation. Map the same resource at a matching or new offset and
verify the response again before lending any pages. An absent unmap
acknowledgment leaves the original reservation in the context ledger.
A second conflict fails without looping. Session close still revokes
loans, unmaps, detaches and destroys the host object before reuse.

All 29 host VirtIO tests passed. Four additions cover the same 256 KiB
conflict, reuse of the last confirmed class in a single MAP, 128
alternations under a full aperture, missing acknowledgment, failure
with no suitable space, a changed device response and overflow.

The corrected four-vCPU run then passed `nanami-gpu-check --x11`
including the new XGetImage and XCB GetImage checks, screen verification
and native rendering after logout. Both triangles were found at
(596,367) without specifying a location to the detector. Their i915
clients accumulated 54.75 and 71.42 ms, with 34.13 ms for the new
native client. Before the fix, Zink consumed 35.52 ms but produced
a black window. The two measurements differ in the work performed
and cannot be used to infer a performance regression.

## Interactive USB with verified Xfce scanout

The [i3-8100 trial](gpu-bare-metal.md) disk `out/nanami-debian-intel.img`
has SHA-256 `cf7e2a5f4c16ba5fba4def15bd247e28c170963b219dab097a8455cf7aa4b56f`
(2,215,657,984 bytes). The builder used the manual Debian profiles,
Intel `auto` completion, CPU composition and the supervised Venus ICD.
No observer or automated login is installed. The disk passed GPT and
ext2 checks, a byte comparison of the root partition and a digest check
after replacement. It supersedes the c89e image.

Six KVM snapshot boots used virtual USB and the standard QEMU 10
host renderer on the N150. The table shows i915 engine time in ms
per client. Each row passed a separate native test after logout.

| vCPUs | Session | Vulkan | Zink | Future | Shared writers | Native |
|---|---|---|---|---|---|---|
| 1 | console | 27.68 | 34.75 | | | 34.18 |
| 4 | console | 27.69 | 34.84 | | | 34.41 |
| 1 | console with timeline and sharing | 27.72 | 34.77 | 27.73 | 6.98 / 6.95 | 33.91 |
| 4 | console with timeline and sharing | 27.72 | 34.91 | 28.13 | 7.01 / 6.99 | 33.67 |
| 1 | Xfce 1280×720 | 54.69 | 71.52 | | | 34.16 |
| 4 | Xfce 1280×720 | 54.75 | 71.42 | | | 34.13 |

The two Xfce boots required both independent X window readbacks
and the two triangles appearing in sequence on the final Honoka
scanout. The tests establish hardware rendering through the host
Intel Vulkan driver. Firmware takeover, BCS, RCS, interrupts,
memory coherency and desktop rendering directly on the i3-8100's
UHD 630 still require a physical boot.

## Submission grouping on the Linux reference

`vk-check <backend> timeline` sends one 256 KiB copy per submission
with one CPU completion wait per one or four commands. `transfer`
keeps depth four and one timeline point per copy, varying the number
of submit records per API call. A pass measures 16 MiB per direction.
It excludes preparation, warming up and comparison. Every group is
checked in full, including warmup. Distinct buffers, a host signal
over 2^40−1 and the final counter are checked on each backend.
Timings include submission and completion. The separate submit samples
in `transfer` exclude CPU preparation of the VkSubmitInfo arrays.
These are synchronized buffer-copy rates, independent of physical
memory placement.

Run each mode three times in the order 1,4,4,1 within each process
(6 samples per condition). Linux 6.12, N150, CPU sets 0 and 0–3 by
taskset, explicit Intel or Lavapipe ICD. Intel required ANV ID 6,
8086:46d4 and observed i915 engine increases on each of 12 processes.
The software control required llvmpipe ID 13.

| Driver / CPUs | Depth 1 up/down MiB/s | Depth 4 up/down MiB/s | Depth 4 total ms, individual / grouped calls | Of which host submit ms |
|---|---|---|---|---|
| ANV 1 | 486 / 512 | 658 / 706 | 47.45 / 47.24 | 4.08 / 3.92 |
| ANV 4 | 499 / 476 | 690 / 696 | 46.55 / 46.61 | 3.63 / 3.44 |
| Lavapipe 1 | 9376 / 9404 | 7679 / 8006 | 4.11 / 4.15 | 3.53 / 3.00 |
| Lavapipe 4 | 7074 / 8342 | 7119 / 8072 | 4.02 / 4.40 | 0.10 / 0.11 |

Columns are medians per condition. Rates come from `timeline` and
the last two columns from `transfer`. Fewer completion waits improved
these ANV copies. Grouping repeated submit records alone gave little
end-to-end change. The coherent CPU copy on Lavapipe has a different
memory path. These figures do not estimate UHD 630 performance.

## Interactive test input handoff

On the four-vCPU QEMU 11 context-fence console, both peers passed
16 pending fence imports each. The host automation began typing
`alter` while the last command was returning, leaving only `ter`
for the native shell. Queue markers were counted as active i915
clients before the last two writers completed. The elapsed delay
could not establish safe handoff. Keep the engine check and also
observe the shell's status and prompt by their blinking cursor,
using the first successful `nanami-info` invocation as a reference.
The first replay differed in five pixels on scanline zero of the
exit status. The previous line's "g" reaches the next row in the
12-pixel Hack font (all 96 cached glyphs end at or before 13).
Exclude that first scanline and the blinking cell. The remainder
of both lines matched. Unit tests check scrolling, a changed clock,
different exit status and changed geometry.

The handoff succeeded on all four new QEMU 11 / virglrenderer 1.2
event builds with virtual USB, first the 4- and 1-vCPU interactive
`--sync` consoles, then Xfce at both widths. Both Xfce checks verified
each application's readback and the Honoka scanout. The 1/4-vCPU
Xfce i915 clients recorded 50.20/50.19 ms for Vulkan and 67.58/68.56 ms
for Zink. Console semaphores used 6.87 and 6.77 ms on one CPU, 6.91
and 6.86 ms on four. Pending fences used 6.15 and 6.25 ms on one,
6.75 and 6.75 ms on four. A new native client after each session
recorded 33.28–34.14 ms. These runs used a separate context-fence
build, with the same manual desktop checks as the released disk.

## Measuring the direct render queue

For a locally managed GPU, expose a new optional Venus v1 read-only
query `QUEUE_TIMING` (11). Record the local clock before the first
ELSP write, then again when CSB save, fence and idle agree. Include
MSI delivery, scheduling, polling and any timed wait. Count a delayed
job once if retirement needed one or more additional timer sleeps.
Exclude failed retirements. The count is independent of the IRQ
delivery check. A missing or regressing local clock disables timing.
The new reader operation never discovers or falls back to RPC. There
is one extra local clock read per timed RCS job and none for BCS.
The cumulative sum and counts are per device and saturate together.
`nanami-info display --gpu` reports the mean only on a local device
with samples. No timing is inferred from a VirtIO or CPU backend.

The native clock, GPU, BLT and Intel suites passed 23, 58, 63 and
74 tests respectively (14 opt-in hardware or Mesa tests omitted).
Tests cover a timer rollback, 100 delayed CSB reads, MSI loss, an
unretired batch and optional diagnostic decoding. Those are model
tests only. The clock query and all hardware timings still await a
physical boot. The cf7e image predates this new query.

## Transfer waits in Alter/Linux

The same test on Nanami uses KVM, QEMU 11 with context fences and
virglrenderer 1.2 on the Intel N150. Each row covers two independent
boots, one per mode. Each cell shows the medians of the two samples
per condition in the 1,4,4,1 sequence in milliseconds. Both directions
combined cover 32 MiB. All 16 boots passed the data and counter checks.
Read back the printed points, times and PCI identity on the console.
The application used Venus ID 22 via the stock or supervised guest ICD
with host ANV and a separate i915 client (165.36–166.71 ms engine time
for the full test). Both CPU controls reported llvmpipe and CPU type,
ID 13 directly or ID 22 via Venus. Honoka used its own ANV client in
every boot, excluded from the application measurement.

| Application / vCPUs | Timeline depth 1 / 4 | Fixed depth 4 individual / grouped | Of which client submit |
|---|---|---|---|
| Stock Intel 1 | 103.34 / 51.64 | 51.55 / 52.92 | 0.91 / 0.90 |
| Stock Intel 4 | 100.39 / 54.62 | 71.99 / 72.58 | 1.46 / 2.11 |
| Supervised Intel 1 | 104.14 / 51.22 | 51.23 / 51.52 | 0.89 / 0.87 |
| Supervised Intel 4 | 97.90 / 53.92 | 70.57 / 78.13 | 1.90 / 1.35 |
| Direct Lavapipe 1 | 24.31 / 12.69 | 13.04 / 13.54 | 1.22 / 1.26 |
| Direct Lavapipe 4 | 21.08 / 20.44 | 25.80 / 19.24 | 3.48 / 1.94 |
| Venus Lavapipe 1 | 45.51 / 19.84 | 17.71 / 17.62 | 0.73 / 0.78 |
| Venus Lavapipe 4 | 18.81 / 13.44 | 13.16 / 14.89 | 0.95 / 1.00 |

Within each Intel run the larger number of copies between waits
helped. Client API time was under 3% in the fixed-depth Intel runs.
The variation between four-vCPU boots limits cross-boot comparisons.
Preserve the guest submission semantics. These measurements give no
reason to group already asynchronous client calls in the server.

## External semaphore round-trip investigation

Re-reading the earlier Debian console output for the context-fence
USB test, the round trips of each pair of processes were asymmetric
between primitives. At 4 vCPUs the two semaphore peers took 100.65
and 100.83 ms per round trip, compared with 7.71 and 7.84 ms for
the fence peers. At 1 vCPU the corresponding times were 48.07 and
87.23 ms vs 6.49 and 6.72 ms. All semaphore FDs had become ready by
receipt. All 16 fences in each direction were pending on receipt.
The i915 values above are engine time. Add an opt-in client interval
profile for the host-side waits inside each transaction.

The smaller Alter/Linux fixture, with N150 KVM, QEMU 11, virglrenderer
1.2, the supervised guest ICD and GPU composition, passed six profiled
boots. Each row gives the mean reported by the two peers in one boot.
Elapsed milliseconds include any time waiting for the other process.
For a fence the publish interval includes submit, transfer, a receiver
acknowledgement and the CPU signal. Semaphore publication includes just
the export call. The control explicitly waits for queue idle before
sending a one-byte marker and has no descriptor export.

| vCPUs, primitive | Round trip A / B | Receive A / B | Publish A / B | Driver completion median / p95 |
|---|---|---|---|---|
| 1, semaphore | 7.97 / 11.12 | 2.40 / 5.64 | 1.09 / 0.98 | 0.67 / 0.88 |
| 4, semaphore | 14.57 / 14.62 | 7.34 / 7.31 | 1.11 / 1.39 | 0.72 / 1.97 |
| 1, fence | 5.11 / 5.48 | 3.59 / 4.09 | 0.50 / 0.50 | 1.03 / 2.63 |
| 4, fence | 4.60 / 4.85 | 3.38 / 3.56 | 0.51 / 0.54 | 1.04 / 1.72 |
| 1, control | 8.01 / 11.06 | 2.65 / 2.18 | n/a | n/a |
| 4, control | 12.45 / 12.49 | 6.30 / 6.00 | n/a | n/a |

Each of the four SYNC_FD runs had 32 notifications and 32 driver
queries for 32 completions. Every round verified both sets of 65,536
words. Neither the semaphore export nor the driver's completion
interval explains the Debian readings by itself. Extend the opt-in
profile with command recording, CPU comparison and memory type.

## Early boot graphics diagnostics

An optional third word in the existing display report lets the
selected display process leave a failure code with driver-manager.
ServiceRequest zeroes missing arguments. A legacy decline and normal
render-only startup leave no error. The manager checks caller and
phase, preserves single-writer ownership and publishes the reason
only after accepting the framebuffer replacement. The manager itself
can report a failed driver spawn. The only new request is a read-only
query at 0xd00b. No additional IPC occurs for successful native probes.
On GPU service failure, `nanami-info display --gpu` can show the stage
and PCI vendor and device IDs. The local renderer also reports stages
of the same ownership transfer through its optional startup query.
This adds no writes to hardware and no reattempt after a partial reset.

The hardware model verified the no-write refusals, firmware-busy
detection and missing reset acknowledgement, including the second
video engine on larger parts. Tests exercise malformed and unauthorized
reports, replay, framebuffer failure and retry, old two-word reports,
driver spawn failure, absence of a hardware claim and all 14 phase
encodings. The display, GPU, BLT, Intel graphics, Intel peripheral,
native clock and VirtIO suites passed 9, 58, 63, 74, 27, 23 and 29
tests. Fourteen opt-in checks were excluded from those counts.

### Broadwell arbitration

The indirect context batch restores arbitration on return. Keeping
arbitration enabled for the following GPGPU work on Gen8 conflicted
with the [Broadwell batch rule](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/gen8_engine_cs.c#L536-L569).
The [i915 scheduler](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_execlists_submission.c)
enables preemption only after Gen8. On Broadwell, the ring now disables
arbitration through the batch and breadcrumb and re-enables it while
finishing, including for polled submissions. Gen9 Core keeps the old
command stream. The tests check the order for restored contexts as well
as the first submission. The separate initial state comparison matched
both generations again. No test here covers physical preemption.

### External buffer control without client instrumentation

Twelve further KVM boots without client profiling passed. Each
cell is A / B mean round trip in ms across 16 iterations. The same
supervised service, host and driver event counters were used. Each
row is three separate boots. Each SYNC_FD run had 32 queries and
32 notifications, with 0/16 pending on receipt for semaphores and
16/16 for fences. A fence can be delivered before completion even
when the issuing queue has a CPU-signalled dependency.

| vCPUs, guest Mesa | Semaphore | Fence | Queue-idle control |
|---|---|---|---|
| 1 stock | 8.25 / 11.82 | 4.85 / 5.09 | 8.23 / 11.64 |
| 1 supervised | 7.76 / 11.55 | 4.04 / 4.30 | 11.90 / 11.93 |
| 4 stock | 14.16 / 14.21 | 5.55 / 5.86 | 13.23 / 13.26 |
| 4 supervised | 13.46 / 13.50 | 4.47 / 4.72 | 12.24 / 12.28 |

The small fixture reproduced the ordering with both ICDs. The size of
the delay on the Debian image still needed a separate measurement.

### Debian USB with split record time

On the unpublished 4b54 context-fence build the partition checks,
interactive Debian sessions, service-backed pixel tests and follow-up
native GPU client passed four USB boots. Whole-client timing at 1/4
vCPUs for the visible semaphore peer averaged 86.43/110.01 ms. Of
that, recording the write command took 40.93/51.99 ms. Export took
0.89/1.11 ms. The next fence pair averaged 5.68 and 5.78 ms at one
vCPU and 8.08 and 8.27 ms at four. All visible CPU comparisons were
under 0.1 ms. A separate boot with only the queue idle control took
44.26 and 84.58 ms on one and 106.19 and 106.27 ms on four. The first
peer spent its long interval recording reads (39.47/52.63 ms). The
other spent it on writes (40.68/45.80 ms). The first recorded
operation differs by role. Extend the profile to split begin, fill,
barrier and end for both, identify the slowest round, and print both
peers together at the end of the report. A C build initially caught
an interval variable shadowing the Vulkan result checker. Renaming
the variable fixed compilation before any of these measurements.

### Cold first command recording

The four new boots of 7167 used the same supervised ICD (0cde) with a
separate time for each Vulkan call. Each pair has one endpoint starting
with a read and one with a write. No warmup is excluded here. All four
peers in each run used separate verified ANV clients. The native client
after returning to the shell passed in each boot.

| Storage, vCPUs | Slowest read / write record ms | Semaphore round trip A / B ms | Following fence round trip A / B ms |
|---|---|---|---|
| USB 1 | 707.0 / 639.7 | 52.40 / 91.73 | 4.78 / 4.98 |
| USB 4 | 823.1 / 836.0 | 109.55 / 109.66 | 8.70 / 8.90 |
| AHCI 1 | 649.5 / 643.9 | 45.53 / 85.47 | 4.89 / 5.13 |
| AHCI 4 | 747.9 / 749.6 | 100.96 / 101.06 | 7.48 / 7.59 |

For every peer in the first pair the worst record was round zero of
its first operation, dominated by vkBeginCommandBuffer. In the pinned
guest Mesa implementation, a command stream's first 16 KiB reservation
can trigger allocation of the 8 MiB command pool. USB and AHCI both
have a delay. Compare smaller pools in the same disk build before
altering production policy.

### Command pool size experiment

Replacing only the guest Venus library on a copy of the 7167 disk,
with the same source except for changing the initial CS pool size from
8 MiB to 64 KiB, produced library 2fc4 and trial disk e1a1. The partition
and library checks and all four console boots passed. Semaphore and
fence timings in ms per 16-round mean follow. The maximum covers
both read and write recording for both peers in the first pair.

| Disk, vCPUs | Maximum record ms | Semaphore A / B | Fence A / B |
|---|---|---|---|
| USB 1 | 9.93 | 8.42 / 8.88 | 8.12 / 8.32 |
| USB 4 | 12.61 | 11.53 / 11.62 | 10.67 / 10.95 |
| AHCI 1 | 9.98 | 6.13 / 6.61 | 6.60 / 6.72 |
| AHCI 4 | 9.24 | 9.30 / 9.38 | 12.07 / 12.15 |

More frequent allocations reduced the advantage in the second pair.
Do not set an unconditional small pool size. Small Venus records are
copied into the ring directly. Evaluate encoding them in host process
memory, deferring the first shared allocation to indirect records.

The read-only ACPI and PCI tests cover the remapping-unit selection
and rejection of unsupported firmware states. Including the earlier
GPU suites, 325 host tests passed plus the initial state comparison.
The firmware wiring and display decline still need a boot check.

## Firmware DMA state and display diagnostics

The PCI server resolves a display BDF against ACPI DMAR, then reads
the matching remapping unit. See [Intel VT-d revision 4.1](https://cdrdv2-public.intel.com/774206/vt-directed-io-spec%20.pdf),
sections 8.3 and 11.4. An explicit endpoint or PCI sub-hierarchy takes
precedence over INCLUDE_PCI_ALL. A present table with no DRHD for the
selected segment is invalid. A missing table or explicitly scoped
units that leave the display out yield NotReported. Only enumerated
addresses are accepted. The client never supplies a register address.
The PCI server caches mappings and rereads status on each query.

The driver checks GSTS.TES and, where CAP.PLMR or CAP.PHMR is present,
PMEN before mapping the GPU. Active translation, protection, a PMEN
transition, malformed scope or unavailable registers prevent takeover.
GSTS.IRES separately disallows direct MSI. Auto can poll, required
MSI fails. No remapping state is changed. No VT-d mapping manager is
implemented. This guard covers the Intel graphics driver only.

The targeted host suite passed 326 tests and a reference comparison of
the Intel context state. With `--intel-dmar`, QEMU 10.0.13 creates a
Q35 machine with intel-iommu and interrupt remapping off. The first
VirtIO disk run found the empty onboard AHCI controller first and timed
out. The PCI disk profiles now instantiate only their requested controller.
The USB profile keeps onboard AHCI. Initial screenshots came from stale
tools in the reused small test root. After copying and comparing both
fresh executables the 1 and 4 vCPU USB runs showed all three remapping
flags false, `Display candidate 1af4:1050`, and a stop at device transport
setup when ACCESS_PLATFORM was intentionally offered. Both passed
framebuffer transactions and linux-syscall-smoke. This exercises ACPI,
the PCI query, fallback and the display failure report. The emulated
controller cannot validate physical GT access.

The VirtIO boot profile repeated those 1 and 4 vCPU results. The
i440fx standard VGA control at both CPU counts reported no remapping
unit and unavailable Vulkan, without a spurious failed display
candidate. Commands after a normal small-root build include

```sh
python3 tests/alter-linux/qemu-smoke.py --image "$image" --accel kvm \
    --smp 4 --network --storage usb --intel-dmar --gpu virtio \
    --virtio-gpu-iommu --expect-framebuffer --expect-display-transactions \
    --native-info --program linux-syscall-smoke --key-interval 0.11 --timeout 75
```

## Recording and resetting command buffers

The new `vk-check <backend> record` fills a marker before updating a
different region, destroys the input contents after recording and
checks every GPU output word after a memory barrier and queue idle.
Two command buffers cover both buffer and pool resets, including
reusing a previously large buffer for a small record. Payload sizes
are not encoded command lengths. The tables show microseconds from
BeginCommandBuffer through EndCommandBuffer / remaining time through
QueueWaitIdle, including clearing the input and submitting the work.

Native Linux medians from three separate launches per CPU mask on the
N150 follow. The six ANV clients had positive per-process i915 render
time deltas. Lavapipe is a CPU comparison.

| Driver and CPUs | First 4 B | Next 4 B | 8 KiB | 256 KiB |
| --- | ---: | ---: | ---: | ---: |
| ANV 1 | 2963 / 1083 | 41 / 391 | 17 / 271 | 308 / 763 |
| ANV 4 | 2852 / 1097 | 44 / 301 | 19 / 300 | 298 / 693 |
| Lavapipe 1 | 13 / 97 | 1 / 31 | 2 / 33 | 28 / 164 |
| Lavapipe 4 | 13 / 83 | 2 / 25 | 2 / 25 | 32 / 167 |

A supervised Mesa client can record a small command stream in its
own storage. The direct limit comes from the primary ring (8 KiB here).
Ring submission already copies the encoded bytes and retains no shmem
for that case. On the first overflow the encoder moves the written
prefix into pooled shmem before appending the new command, preserving
the original on allocation failure. The shared pool still starts at
8 MiB for this comparison. One QEMU 11 / KVM / VirtIO run per case,
with the same small Alter/Linux root and Intel Honoka composition,
produced the following measurements in microseconds. The checker and
Honoka had separate positive i915 engine deltas in all four runs.

| Storage and vCPUs | First 4 B | Next 4 B | 8 KiB | 256 KiB |
| --- | ---: | ---: | ---: | ---: |
| Original 1 | 53278 / 3588 | 42 / 458 | 43 / 436 | 336 / 1229 |
| Original 4 | 70837 / 7584 | 39 / 796 | 48 / 3646 | 317 / 1274 |
| Direct 1 | 97 / 3130 | 25 / 437 | 54609 / 797 | 452 / 1168 |
| Direct 4 | 49 / 5988 | 30 / 976 | 82205 / 984 | 459 / 2076 |

The first indirect command still pays for the large shared allocation.
No total latency improvement for large streams follows from the first
small record alone. A VirtIO loan currently issues a separate IPC to
Alpha per 4 KiB page on setup and revoke. A physical Intel DMA loan
already uses an extent. Isolate creation, mapping, unmapping and
closing before changing the VirtIO path.

### Debian profile with private direct storage

Only the Venus ICD changed in the same unpublished profiling image.
SHA-256 of the direct-storage ICD was
`bc3e1c6a13d8b1b804409208bf7d237939829822b60bb20b3ae4471a9b4a7885`.
The four interactive boots of the Debian guest completed both
two-process exchanges and the native test after logout. Host ANV
progress was verified by process. Each mean uses 16 iterations,
including cold setup, and the slowest read/write values are the
maxima across all four clients.

| Storage, vCPUs | Slowest read / write record ms | Semaphore round trip A / B ms | Following fence round trip A / B ms |
|---|---|---|---|
| USB 1 | 0.449 / 0.269 | 5.37 / 5.48 | 5.05 / 5.15 |
| USB 4 | 0.909 / 0.764 | 6.91 / 6.98 | 7.58 / 7.67 |
| AHCI 1 | 1.699 / 0.389 | 8.38 / 8.45 | 5.31 / 5.50 |
| AHCI 4 | 0.477 / 0.964 | 4.95 / 5.04 | 7.94 / 8.16 |

Only one boot per combination. The first exchange no longer needs
a shared command pool. The later fence pair varies in either
direction. This serial dependency chain cannot demonstrate parallel
render throughput. These numbers apply to QEMU 11 with context fences
and Linux i915 on the N150. Direct Coffee Lake execution remains unmeasured.

### Breaking down HOST3D storage

`--venus-service --venus-drm blob --venus-cpu-wsi` ran on the
small-root KVM image with one IPC per 4 KiB device page. Medians of
three complete cycles in ms. Every page marker was checked. The
application submits no 3D commands in this test.

| KiB | vCPUs | Create | Map | Unmap | Close |
|---:|---:|---:|---:|---:|---:|
|4|1|1.092|0.124|0.053|9.703|
|64|1|2.389|0.558|0.166|8.342|
|256|1|3.160|1.286|0.228|6.128|
|1024|1|5.540|3.173|0.409|2.024|
|8192|1|36.978|22.404|2.788|9.874|
|4|4|2.120|0.167|0.122|9.598|
|64|4|3.021|0.559|0.169|7.707|
|256|4|4.997|1.679|0.289|4.309|
|1024|4|8.902|3.319|0.415|4.287|
|8192|4|54.508|23.524|2.965|23.500|

Added 512 indirect 8 KiB updates to `record`, each with a distinct
pattern, idle wait and full verification. Mean record / finish / worst
record time in microseconds. Linux results use the median of three
launches per CPU mask, KVM a single launch. On KVM the first large
pool rolls over during this loop, which exposes the allocation stall.

| Driver and CPUs | Record | Finish | Worst record |
|---|---:|---:|---:|
| Linux ANV 1 |9.28|253.72|42.28|
| Linux ANV 4 |9.84|248.03|55.76|
| Linux Lavapipe 1 |1.29|22.75|3.82|
| Linux Lavapipe 4 |1.30|21.03|3.32|
| Alter/Linux direct storage, 8 MiB pool 1 |152.26|444.73|54255.52|
| Alter/Linux direct storage, 8 MiB pool 4 |239.31|485.69|98723.74|

### Initial allocation for indirect streams

Use one primary ring (128 KiB) as the initial power-of-two pool for
supervised command streams. Larger requests grow to fit. Keep the
original reply pool and other transports. The guest ICD SHA-256 was
`1e7cddf03838db8b28388e6fca59b6c06d3ff5f6e2229355b8f15746b771069b`.
The 1 and 4 vCPU Alter/Linux runs used the previous image with only
the ICD replaced. All commands and word checks completed with
application and Honoka engine progress. Microseconds follow.

| vCPUs | First 4 B | First 8 KiB | 64 KiB | 256 KiB | 512 mean record | Mean finish | Worst record |
|---:|---:|---:|---:|---:|---:|---:|---:|
|1|39|1857|2027|3199|27.43|523.25|223.47|
|4|41|5092|35845|6305|28.73|449.56|427.27|

The sustained loop now reuses retired, size-matched storage with much
shorter allocation stalls. The individual 4 vCPU 64 KiB outlier was
still substantial. Finishing after each submit includes scheduling
and waiting for the queue. The single vCPU mean finish rose in this
sample, so measure the total independently before attributing a
throughput change to recording.

### Bounded device page loans

The VirtIO GPU server now negotiates an optional page-run protocol
once per Venus context. Older Alpha services still use single pages.
A run covers at most 17 pages, the existing mapping-share batch
bound. Alpha still decides the address of each new mapping. It
finishes a grant early before a discontinuity and revokes in reverse
order. On partial failure the reply includes the completed prefix
for grant or suffix for revoke. An unknown grant stays pinned until
the owner confirms no alias remains. No retry through a different
protocol is permitted after a failed operation. The Intel server's
DMA extent interface and the A9N Kernel are unchanged.

Tests of the real Alpha admission path and runtime loan bookkeeping
passed 16 and 13 cases respectively. These include address holes,
a live descendant, a partial operation, malformed responses, an
interrupted call and read-only compatibility negotiation.

The 1 vCPU sync program passed, but changing the local host wrapper
while Bash was reading it produced a parsing error after the program
exited. Repeat it with the wrapper fixed. A later 4 vCPU reference
boot lost the first part of the command. The screen showed a suffix
starting at `b-size`. The previous readiness predicate could spell
`input-ready` from the earlier start message and unrelated boot records.
Limit the interleaved search to the compositor handoff while allowing
an intact shell event at any time. Three regressions passed. Replaying
35 retained logs recognized every initialized shell and none of the
truncated prefixes before a complete event. Do not include the failed
attempt in timing samples.

## Broadwell context power request

Follow [intel_sseu_make_rpcs](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/gt/intel_sseu.c.html#656)
and the [context initializer](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_lrc.c#L1550).
The previous inventory correctly decoded enabled slices but sent an
explicit slice-count request on multi-slice Broadwell. The Gen8
R_PWR_CLK_STATE context word now stays zero. Gen9 Core retains its
fused slice count and EU policy. Tests cover three synthetic slice masks
for all 104 admitted identifiers and check the context word fetched
by the modeled streamer. The targeted suites passed 327 host tests
and the initial context reference. These checks do not establish GT
execution. The Debian check command now accepts `--record`, with
error propagation through the report pipeline. Debian, Negoto and
Alter/Linux Python suites passed 23, 52 and 10 tests with one skip.

### Paired HOST3D lease runs

Use the small Alter/Linux fixture, KVM, VirtIO storage, QEMU 11.1.4,
virglrenderer 1.2 and `--venus-drm blob --venus-service --venus-cpu-wsi`.
The previous build used single-page grants, the new build negotiated
runs. The ICD on disk changed concurrently. The benchmark opens the DRM
node directly and does not load that ICD. Both builds used the same
graphics service for Honoka. This measures memory operations with a
checked marker on every page. It does not submit GPU work.

Three boots per configuration, three cycles per boot. Each column is
the median over nine samples in milliseconds, including a separate
median of the four-interval sum. This sum excludes the marker loop.

|vCPUs|KiB|Create single → runs|Map single → runs|Unmap single → runs|Close single → runs|Sum single → runs|
|---:|---:|---:|---:|---:|---:|---:|
|1|4|1.598 → 1.660|0.117 → 0.127|0.056 → 0.087|9.698 → 9.746|11.411 → 11.478|
|1|64|2.466 → 2.466|0.542 → 0.537|0.166 → 0.158|8.342 → 8.422|11.456 → 11.373|
|1|256|4.017 → 3.656|1.538 → 1.613|0.245 → 0.256|6.128 → 4.940|11.254 → 10.772|
|1|1024|5.540 → 4.661|3.173 → 3.265|0.409 → 0.390|2.146 → 1.590|11.951 → 10.114|
|1|8192|36.978 → 32.182|22.962 → 22.723|2.788 → 2.733|9.874 → 5.680|73.395 → 63.272|
|4|4|1.657 → 1.434|0.142 → 0.126|0.109 → 0.101|9.692 → 9.678|12.017 → 11.527|
|4|64|3.021 → 2.718|0.571 → 0.571|0.170 → 0.171|7.819 → 8.130|11.462 → 11.604|
|4|256|4.997 → 3.733|1.528 → 1.455|0.268 → 0.244|4.309 → 5.491|10.918 → 10.975|
|4|1024|8.902 → 10.211|3.309 → 4.259|0.444 → 0.514|5.098 → 11.863|22.355 → 27.141|
|4|8192|54.294 → 38.958|23.524 → 24.911|2.891 → 2.947|23.500 → 7.217|105.003 → 76.863|

The 8 MiB sum decreased by 14% and 27% respectively. The 4 vCPU,
1 MiB median increased by 21%. In that row close alone took 3.7–19.5 ms
with single pages and 2.5–16.2 ms with runs. There was also a 4 vCPU
mapping cost increase. Trace the host command phases independently
before attributing the difference to run handling.

The 1 and 4 vCPU sync checks passed on repetition. Recording checks
using runs plus the 128 KiB command pool passed on both. Each had
i915 engine progress and checked words. First 4 B, first 8 KiB,
sustained mean recording, sustained mean finish and worst recording
in microseconds were 38.95, 1764.6, 25.66, 467.4, 63.64 on 1 vCPU
and 40.03, 2101.22, 31.27, 696.71, 238 on 4 vCPUs.

## Debian USB with recording and firmware diagnostics

The 2,215,657,984 byte interactive image `out/nanami-debian-intel.img`
has SHA-256 `793910e902cc1e1bc72d38d55c5c0d822bac5d5892dc41b20d365cb7044ff45d`.
The Debian archive hash is `1a9888d0adc4f3232affea9e8f410b6e6738f16107b7886eb7b1f67be63e836c`
and the supervised Venus ICD hash is
`1e7cddf03838db8b28388e6fca59b6c06d3ff5f6e2229355b8f15746b771069b`.
Includes startup diagnostics, `NANAMI_INTEL_RCS_PROBE=auto`, the Broadwell
power request correction, bounded VirtIO page runs and command storage
changes. CPU desktop composition. This image precedes the per-producer
timestamp work.

FAT, GPT, ext2 and the published SHA passed. Eight snapshot boots using
`tests/negoto/qemu-smoke.py --interactive-gpu --storage usb --accel kvm
--virtio-venus /dev/dri/renderD128` on the N150, QEMU 10.0.13.
For each of 1 and 4 vCPUs the `--debian-desktop` Xfce run found
both triangles on screen. The other three `--debian` runs used
the default test, `--interactive-sharing --interactive-timeline`
and `--interactive-record`.
All runs passed the pixel and compute checks, with separate positive
i915 engine deltas in Debian and the native client after logout.

| vCPUs | First 4 B | First 8 KiB | 64 KiB | 256 KiB | 512 mean record | Mean finish | Worst record |
|---:|---:|---:|---:|---:|---:|---:|---:|
|1|32.51|11010.17|11670.15|21563.62|29.525|642.994|311.98|
|4|33.02|18888.85|23487.88|52160.82|42.201|802.340|2999.62|

Microseconds per operation from one USB boot per CPU configuration.
Readback checked on all 512 sustained operations. This is VirtIO
forwarding to Linux ANV. Direct execution on UHD 630 still needs a
[physical trial](gpu-bare-metal.md).

### HOST3D unmap trace

For one additional boot per CPU count with runs enabled, used QEMU
11.1.4 with `-msg timestamp=on`, tracing `virtio_gpu_cmd_res_*blob`,
`virtio_gpu_cmd_ctx_res_*`, `virtio_gpu_cmd_suspended` and
`virtio_gpu_cmd_res_unref`. Correlate trace IDs in issue order to
the 15 guest cycles. For every operation the host issued a subregion
unmap, suspended command 0x209, then resumed it with mapping state 2.
The [QEMU unmap path](https://gitlab.com/qemu-project/qemu/-/blob/master/hw/display/virtio-gpu-virgl.c)
defers completion to the memory region finalizer and main loop.

For the three 1 MiB operations on 4 vCPUs the guest close interval was
24.545, 2.393 and 12.120 ms. The host unmap interval accounted for
10.596, 0.999 and 10.369 ms of those. On 1 vCPU the guest close took
1.615, 11.314 and 11.931 ms with 0.576, 10.326 and 10.811 ms inside
host unmap. All 4 KiB samples spent at least 8.269 ms there. This
explains much of the bimodal distribution on both CPU counts. The
slowest 4 vCPU sample also spent 13.190 ms outside unmap through
UNREF, so the subregion wait does not explain all variability. Do
not recycle an offset until UNMAP succeeds or let a lease outlive
revocation. Both this delay and the guest device-page protocol are
specific to VirtIO. The native Intel endpoint uses DMA leases.

## Per-client GPU engine accounting

The private Intel inventory now carries the actual timestamp frequency
to both Mesa drivers. Rebuild the two archives with callback ABI 3.
Broadwell uses 12.5 MHz. Gen9 Core selects the shifted 24 MHz crystal
or the separate divider and fraction from the microsecond clock
override. The two sources do not share a shift. See
[i915 clock discovery](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/gt/intel_gt_clock_utils.c.html#87).

Each Intel producer owns a context save slot. On confirmed context
completion, fence and idle, invalidate the saved CTX_TIMESTAMP line
and accumulate the positive signed modular difference. This follows
[Linux context runtime](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/gt/intel_lrc.c.html#1942).
Count stationary and backward readings as completed with no timed
sample. A new slot starts at the trusted boot snapshot's timestamp.
A restored owner keeps its own previous value. Convert accumulated
ticks on query. No extra timer IPC or register store packet per batch.

The native command requests usage while its producer is still open.
On a verified device, the reported PCI identity must match the
Vulkan device and this specific producer must have retired work.
The DRM supervisor negotiates the optional per-context query. Only
that context's owner can access it. A staging grant does not share
the counters. On Linux, expose driver and client ID through
`/proc/self/fdinfo`, with `drm-engine-render` in ns only on a local
hardware provider. The ID belongs to the open file description.
A read rechecks the caller's own live descriptor. No local engine
time is fabricated for virtual hardware or a software worker.
See [DRM usage fields](https://www.kernel.org/doc/html/latest/gpu/drm-usage-stats.html).

The updated host tests exercised authorization, inactive contexts,
clock sources and rollover, recycled slots, short reads, different
file tables, closed descriptors and invalid replies. The resident
ICDs passed the no-execution test. Direct GT time is still unverified.
KVM on QEMU 11.1.4 with context events passed native readback and
the sync program on 1 and 4 vCPUs. Independent native and Honoka
host engine deltas during the Vulkan tests were 30.47 / 15.74 ms on
1 vCPU and 30.60 / 15.75 ms on 4.

### Reference measurements on Linux

On the N150, set `VK_DRIVER_FILES=/usr/share/vulkan/icd.d/intel_icd.json`
and `NANAMI_CHECK_ENGINE=local`. Run `vk-check intel` and, with
`MESA_LOADER_DRIVER_OVERRIDE=zink GALLIUM_DRIVER=zink EGL_PLATFORM=surfaceless`,
`gl-check intel`. Medians of three launches with taskset masks 0 and
0-3. Exclude warmup, match the same i915 DRM client before and after
64 checked frames and deduplicate dup aliases. Engine totals are for
64 frames. Vulkan fence waits and GL draw/read times are per frame.

| CPUs | Vulkan engine ms | Submit µs | Fence µs | Zink engine ms | GL draw/read µs |
|---:|---:|---:|---:|---:|---:|
|1|26.889|28.03|617.26|32.312|1077.58|
|4|26.535|29.39|607.37|32.157|937.78|

All twelve checks passed, plus a repeat of each after stricter numeric
parsing. With Lavapipe selected explicitly, both local checks rejected
the CPU backend. The Zink software control requires
`LIBGL_ALWAYS_SOFTWARE=1` for EGL to initialize on this host.
Do not add engine and elapsed times, which overlap.

The first 4 vCPU Debian negative test stopped when the harness treated
the Vulkan program's nonzero status as a graphics service failure.
Use a dedicated status 79 only for a stable matching client without
any local time field. Require it exactly once in that test, with
a separate positive Vulkan and GL run and host progress for all three
clients. Other failures and an unexpected success remain errors.

On the unpublished pre-status build (8f59f177), the separate positive
`--interactive-fdinfo` Xfce boot at 4 vCPUs found both triangles on
scanout, passed the app reads of their DRM client IDs and the check for
absent guest engine time, and returned to native Vulkan. Host i915
times were 55.57, 70.66 and 33.62 ms for the three clients. Discard
the incomplete candidate before rebuilding with the specific exit
status.

## Debian USB with local engine validation

The validated interactive build of `out/nanami-debian-intel.img`
(2,215,657,984 bytes, SHA-256
`0453da1bb21cb7c4907926de8c5ea9c43ac7567c170e0761e42c7f9f5419a062`)
supersedes the [preceding image](#debian-usb-with-recording-and-firmware-diagnostics).
It uses the same archive and supervised Venus ICD, and adds per-producer
context time, matching private ICD inventory, Linux fdinfo and
`nanami-gpu-check --local`. See [the boot guide](gpu-bare-metal.md).
This build predates the separate Vulkan timestamp queries.

Checked the filesystems, partition table and final SHA. Eight QEMU
10.0.13 KVM snapshot boots with virtual USB storage and host i915
on the N150 passed. On both 1 and 4 vCPUs the interactive Debian
console and Xfce profiles passed `--interactive-fdinfo`. Both console
boots first verified exit 79 for `--local` and then passed
`--forwarded` with independent host progress. Both desktop boots
found both triangles on scanout. Separate boots per CPU count passed
`--interactive-sharing --interactive-timeline` and
`--interactive-record` including 512 updates. Every boot also
passed a native Vulkan check after Debian exited. Do not use
these boots for a speed comparison as the host also built QEMU
during this series. Direct i3-8100 execution remains unverified.

## Device timestamp validation

Use [the offscreen clock test](../tests/graphics/README.md#device-timestamps-and-local-engine-time)
to measure the interval on the Vulkan queue separately from host submission
and fence time. Reset two queries every frame. Copy results and availability
along with pixels. Reject invalid bit counts, missing writes, zero and
ambiguous intervals. See [Vulkan queue family limits](https://docs.vulkan.org/refpages/latest/refpages/source/VkQueueFamilyProperties.html)
and [vkCmdWriteTimestamp](https://docs.vulkan.org/refpages/latest/refpages/source/vkCmdWriteTimestamp.html).

| Platform | CPUs | Queue interval µs | Wall submit µs | Wall fence µs | i915 client µs / frame |
|---|---:|---:|---:|---:|---:|
|Linux host ANV|1|331.539|27.898|696.586|431.957|
|Linux host ANV|4|331.835|38.193|691.021|433.991|
|Linux host Lavapipe|1|413.551|7.851|428.696|—|
|Linux host Lavapipe|4|402.536|1.967|466.162|—|
|Alter/Linux Venus to host ANV|1|330.681|26.710|844.742|—|
|Alter/Linux Venus to host ANV|4|330.833|32.072|863.650|—|

Host rows use taskset 0 or 0-3. Medians of three 64-frame means.
i915 client time here spans only measured frames. Guest rows use one
64-frame run per vCPU count with QEMU 11.1.4, the 1.2 renderer,
`--venus-drm timestamp --venus-service --venus-cpu-wsi` and Honoka
Vulkan. The client engine checks cover the whole guest program so
they are excluded from the last column. Separate Honoka and guest
counters both advanced. The Intel query clock had 36 bits and reported
52.0833 ns per tick. Lavapipe had 64 bits and 1 ns per tick. It also
passed every query and pixel check, which illustrates why timestamps
alone cannot establish hardware rendering. Wall and device times can
overlap. The N150 results do not measure a Gen9 command streamer.

## Fixed-address host memory experiment

Rebuild QEMU 11.1.4 against virglrenderer 1.3.0 with the matching
render server and compare with the 1.2.0 build described in the
[host trace](#host3d-unmap-trace). Use the same guest image
`6687e345dc0d3d4d745ff0a244d70d701699024697f32bdf5d042e9974b690b9`
on the N150. At both vCPU counts a separate trace with 1.3 shows 15
detach / unref pairs. Neither the dynamic subregion event nor suspended
commands appear. The [fixed mapping path](https://github.com/qemu/qemu/blob/v11.1.0/hw/display/virtio-gpu-virgl.c)
can return before creating a memory subregion. There was no change
to guest lifetime rules.

For untraced runs alternate the order each round. Three boots per
version and vCPU count, three samples per size in each boot, all
12 boots passed. Each pair gives the 1.2 and 1.3 medians in ms.
The full cycle is computed before taking the median.

| vCPUs | KiB | Create | Map | Unmap | Close | Full cycle |
|---:|---:|---:|---:|---:|---:|---:|
|1|4|1.842 / 0.315|0.116 / 0.064|0.085 / 0.047|9.509 / 0.193|11.203 / 0.679|
|1|64|2.404 / 0.506|0.532 / 0.246|0.162 / 0.081|8.412 / 0.245|11.379 / 1.156|
|1|256|3.674 / 1.432|1.563 / 0.890|0.232 / 0.151|5.457 / 0.345|10.812 / 2.820|
|1|1024|5.588 / 4.136|3.159 / 2.889|0.426 / 0.392|1.815 / 0.832|13.073 / 8.121|
|1|8192|31.771 / 31.549|23.085 / 22.653|2.762 / 2.757|5.289 / 4.885|63.393 / 63.015|
|4|4|1.333 / 0.581|0.101 / 0.090|0.094 / 0.082|9.787 / 0.411|11.195 / 1.153|
|4|64|2.873 / 0.576|0.542 / 0.264|0.166 / 0.080|7.869 / 0.290|11.548 / 1.351|
|4|256|3.919 / 1.510|1.477 / 0.881|0.252 / 0.152|5.529 / 0.461|11.056 / 3.054|
|4|1024|6.886 / 4.804|3.882 / 3.389|0.447 / 0.443|1.772 / 1.137|17.814 / 9.805|
|4|8192|37.163 / 34.992|25.056 / 23.480|3.060 / 2.991|16.988 / 6.049|80.118 / 68.685|

The improvement is largest on small buffers. At 8 MiB the creation
and CPU mapping work dominate. This is a comparison of host stacks.
Other code changed between virglrenderer releases. Native RCS execution
does not use the VirtIO window.

### Intel cache benchmark pilot

A first comparison reusing the earlier 32-sample 4 MiB alias test
found a shorter interval for shared-LLC bindings. Thirty-two iterations
no longer span a full scheduler interval. Increase the timed sample
count equally for both policies before drawing conclusions.

### Software timestamp control in Nanami

KVM with standard VGA, no host render node, `--venus-drm timestamp
--venus-cpu-wsi` on the same guest image. Both boots used llvmpipe
LLVM 21.1.8 via the guest Venus worker, type 4, vendor 0x10005.
Both reported 64 valid bits, a 1 ns period and 64 checked frames.
For 1 / 4 vCPUs the device intervals were 648.618 / 1297.203 µs,
submit 24.697 / 35.059 µs and fence wait 1021.945 / 2165.291 µs.
This is one functional run per setting with overlapping host test
builds. Use an isolated repeat for performance conclusions.

## Shared LLC on Core render VMs

Intel's [i915 platform inventory](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/i915_pci.c)
gives the Broadwell, Skylake, Kaby Lake and Coffee Lake Core platforms a
shared LLC. The [coherency rules](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gem/i915_gem_object_types.h#L430-L476)
distinguish GT access from display fetch. Only a render VM using
the verified private WB/LLC mapping can omit the two whole-buffer CPU
cache sweeps. Every sibling inherits that VM policy. No change to
zeroing on allocation, scanout, BCS, GGTT control memory, context
saves, CPU publication of PTE writes, final memory barriers,
PIPE_CONTROL, TLB invalidation, breadcrumb or idle checks. The stream
pool and host observers have no implicit coherency privilege.

The seven real MI probes now write CPU values to the two words the GPU
will update, and different CPU guards immediately adjacent to each one.
Require both changed words, both surviving guards and an untouched
interior on every iteration. A failure stops startup before handing the
queue to Mesa. The host model verifies the preconditions for both
cache lines and rejects both a lost CPU write and an incomplete store.
Page walks with each platform and a sibling check that only the intended
data flushes disappear. 65 gpu-blt and 76 intel-graphics release tests
passed, with 14 opt-in tests excluded from this count.

Repeat the [persistent mapping benchmark](#cpu-cost-of-a-live-driver-mapping)
with normal CPUID selection throughout. Alternate
`NANAMI_CACHE_RENDER_LLC=1` and the variable unset, reversing order
every second trial, CPU mask 0-3. This switch applies only to the
benchmark. Six launches per policy on the N150 with no KVM or build
during sampling. Per-worker 16,384 iterations for 64 KiB and 2,048
for 4 MiB, same workload for both. Median of the six per-run statistics.
Latencies are µs per bind and retirement pair. Rates are aggregate
pairs/s for the listed number of workers.

| KiB | Workers | Live CPU alias | Explicit p50 / p95 | Shared LLC p50 / p95 | Explicit rate | Shared LLC rate |
|---:|---:|---|---:|---:|---:|---:|
|64|1|yes|5.231 / 6.370|0.382 / 0.544|184191|2199617|
|64|4|yes|8.613 / 8.979|0.775 / 1.222|440350|4437021|
|4096|1|yes|295.184 / 342.555|3.658 / 4.510|3282|267877|
|4096|4|yes|545.392 / 557.674|6.478 / 7.239|7088|577929|
|64|1|no|0.381 / 0.764|0.386 / 0.713|2227880|2240157|
|64|4|no|0.449 / 0.867|0.503 / 0.949|6886514|5972667|
|4096|1|no|3.061 / 3.645|3.724 / 4.758|301006|260021|
|4096|4|no|6.163 / 6.537|6.726 / 7.764|564762|502129|

This measures CPU work on host memory, including real page table
cache instructions. The unmapped control uses no whole-BO flush on
either path and was slower on three of the four throughput comparisons.
The large improvement concerns the persistent CPU aliases used by
Mesa. It does not establish physical coherency or an end-to-end speedup.
The 0453da1b USB image predates the shared LLC change.

### Lost queue and physical memory diagnostics

An uncertain RCS retirement poisons the device. The Intel service now
rejects further submissions, opens and imports, and wakes blocked
supervisors on that transition even if a native producer caused it.
A wake requests a poll. It cannot mark a DMA operation retired.
On failed poll Alter reports EIO to its waiters. Revoke peer views
without re-entering the ICD on a lost VM. Keep uncertain backing and
ticket ownership quarantined. The notification watchdog remains for a
missing listener or failed signal. The host test covers two waiting
supervisors, an idle supervisor, a pending close, two tickets on one
context, partial retirement and a failed fence. It checks wake dispatch
and accounting, without claiming hardware reset or IRQ delivery.

An optional startup diagnostic reports a one-based memory test batch
and four comparisons. Only booleans for the boundary writes, CPU
neighbors and interior are exposed. Query the new `BUFFER_MEMORY`
operation using `nanami-info display --gpu`. The result contains
device-wide live, peak, reserved and budgeted render BO pages, shown
in KiB. Reserved includes idle and quarantined extents. A split is
charged against the original allocation. A live grant follows its last
pin across handle close or PRIME import. No extra per-job IPC or global
lock. A startup failure uses the final snapshot before dropping the
queue. The counters exclude PPGTTs, GGTT control storage, scanout,
stream resources and private CPU allocations. The test driver checks
zero live pages and a nonzero peak before accepting a clean shutdown.

### Query failure on the private Intel ICDs

Rebuilt `libvk-check.so` with `NANAMI_VK_HOST_LIBRARY=1`. The
`mesa_resident_device` release test invoked each of the 104 supported
PCI identities with the matching native ANV or HasVK archive, including
3e91 and 3e92. The new queue timestamp case reached the draw batch,
then rejected zero availability and zero elapsed ticks on warmup with
status 1 and no PASS. Its reported timestamp period agreed with the
modeled GT frequency to within one part in ten million. The separate
unexecuted draw, timeline wait, device-lost and compile-only controls
also passed. No real Intel instructions executed in those processes.

### Fence export on virglrenderer 1.3

QEMU 11.1.4 with the 1.3.0 shared library and original 1.3.0 render
server reproduced `external memory failure in sync_file wakeup`
followed by a socket EOF on both 1 and 4 vCPUs with the timestamp
test image above. Plain two-way GPU writes to a shared memory object,
timestamps, recording and the syncobj test had passed. Rebuild only
the 1.3.0 render server with the same [asynchronous fence reset change](../tests/graphics/virglrenderer/virglrenderer-1.2.0-fence.patch)
used [for 1.2](#context-timeline-qualification). With the same QEMU
executable and client ICD the previously blocked test passed on both
CPU counts. Both peers observed all 16 of their imported fences pending
and read back the expected contents. External semaphore exchange,
ordinary external memory, wait-before-signal and Honoka also passed
with positive host i915 engine time for the Vulkan workloads. The
unmodified host server is still incompatible with this gated test.

[build-render-server.sh](../tests/graphics/virglrenderer/build.sh)
now accepts both pinned tarballs. The 1.3 SHA-256 is
`088040d130eaa0458a978fe7867fbfb1fcf1fdff52bf3b27a00658828bc4189f`.
Both source builds passed with `JOBS=2`. The script rejected an
unrecognized archive before extraction. This headless build includes
the optional futex support for the guest worker. The controlled host
comparison above used EGL and only the fence patch.

The complete EGL 1.3 retest passed 14/14 boots. For each CPU count
(1 and 4), the programs were external-fence, external-sync, future,
external, record, timestamp and sync. Each run checked Honoka's
reported ANV identity and a positive i915 render delta on the host.

### Intel plane flip waits

On a separate run before this change 189 native test executables
reported 4,443 passes, no failures, 50 ignored. The Debian negative
observer then stopped at its register model on the new Gen9 CTC_MODE
read. The test fixture now reports the crystal clock divided by two and
identifies any unmodelled read. It cannot execute GPU commands.

A previous [physical UHD 630 profile](gpu.md) indicated 57,293 µs in
transfer plus vblank. To isolate timer traffic, run
`cargo test --release --manifest-path tests/native-performance/Cargo.toml --test intel-graphics display_flip_wakeups -- --nocapture`.
The register model advances SURFLIVE only at a simulated vblank in
periodic mode. It checks every live surface and frame number and
crosses the 32-bit microsecond wrap. The same driver ran for 240 evenly
spaced start phases per rate, changing the pipe between modes.

| Period (µs) | Old timer waits | New timer waits | Total sleep requested (ms) in both |
|---:|---:|---:|---:|
| 20000 | 2520 | 449 | 2520 |
| 16683 | 2131 | 466 | 2131 |
| 16667 | 2131 | 466 | 2131 |
| 8333 | 1127 | 451 | 1127 |
| 6944 | 957 | 446 | 957 |

Each avoided sleep saves one timer IPC, a notification wait and one
SURFLIVE read. The first estimate costs one stable timestamp sample
when the measured rate is known. These counts exclude dispatch costs,
interrupt jitter and coarse timer rounding. They measure driver
requests, not physical frame latency. Check the three display counters
again on the target with `nanami-info display --profile start` and
`nanami-info display --profile stop`.

### Packaged headless server check

The separately built headless 1.3.0 server from the repository script
also passed external-fence at SMP 1 and 4 with the QEMU 11 setup above.
The two importing clients gained 4.64 and 3.33 ms of render time on
SMP 1 and 4.97 and 4.97 ms on SMP 4. Honoka gained 24.27 and 24.54 ms
respectively. These counters are Linux i915 on the host.

### Pre-reset queue evidence

`nanami-info display --gpu` requests `QUEUE_STALL` only on an
unconfirmed retirement. A stopped provider serves the snapshot retained
before reset. It includes the stop reason, count of completed timer
sleeps and independent observations of a matching fence, context save,
engine idle, address fault, engine error and unreadable state. The GT
fault register is shared and sticky, so a positive value does not
identify the originating command. A final read may catch a late fence.
It does not retire the batch or free any mapping. An unavailable query
from an older provider leaves the original status available.

The release tests for `gpu`, `gpu-blt` and `intel-graphics` passed
206 checks with 14 opt-in tests ignored. They include 7 independent
queue failures with registers cleared after reset, a malformed cursor,
a failed sleep, stale or missing timestamps, the 200 ms request bound
on display flips, optional status on older providers and malformed
snapshot replies. Both private driver and guest observer linked.
Physical engine recovery and MSI delivery remain unverified.

### Debian observer memory check

With the Gen9 clock model fixed, eight KVM boots passed the intentional
no-execution test at SMP 1 and 4. The checker requires both renderer
failures, a shared mapping, a nonzero import count and three producer
releases. The console also checked the future wait and cancellation
paths. The VM reached zero live pages on every boot. The independent
host log check requires a positive peak, peak ≤ reserved ≤ budget.
The 128 MiB budget corresponds to 32,768 pages.

| Console or desktop | Private ICD | Observed batches | Peak pages | Reserved pages |
|---|---|---:|---:|---:|
| Debian | ANV | 67 | 3085 | 3626 |
| Xfce | ANV | 11 | 3492 | 3626 |
| Debian | HasVK | 67 | 2603 | 3174 |
| Xfce | HasVK | 11 | 3010 | 3174 |

The counts matched between CPU configurations. This covers allocations
and command generation with the real guest C and Rust code. The observer
does not run commands on a GPU, and the expected output is a rejected
image. The manual USB variant omits the observer.

## Debian USB with device timestamps and reset diagnostics

The manual build of `out/nanami-debian-intel.img` (2,215,657,984 bytes,
SHA-256 `28b848aa0ee63b8e62f3e537c9cae342537e04fb19dce511e1552062094b9bcb`)
adds device timestamp checks, pre-reset evidence, pool occupancy, the
cache coherency probe and the first display sleep estimate. It supersedes
the [previous image](#debian-usb-with-local-engine-validation). It predates
the separate queuing and confirmation of primary plane updates. Build from
the [manual profile](../thirdparty/debian/README.md#intel-gpu-profiles)
with the same archive and Venus ICD as before. The USB filesystem is for
interactive use. No observer is installed.

Partition table, root filesystem and partition contents passed before
boot. Eight QEMU 10.0.13 KVM USB snapshot boots on the N150 passed.
At both SMP 1 and 4 the console and Xfce profiles ran
`--interactive-fdinfo --interactive-timestamp`. The console also
required the local time check to reject the forwarded device with
status 79. Both desktop runs confirmed a Vulkan and Zink triangle on
Honoka scanout. Two more boots per CPU count exercised
`--interactive-sharing --interactive-timeline` and
`--interactive-record`. All boots checked host i915 render progress and
native Vulkan after leaving Debian. Only the forwarded GPU path was
tested. No direct i3-8100 result is implied. Concurrent compilation
excludes this group from latency comparisons.

## Queuing a direct primary plane update

With display and RCS in the same Intel process, any sleep while
servicing SCANOUT holds up independent RPCs to both endpoints. For
a provider with a verified local renderer and measured display rate,
advertise QUEUED_SCANOUT. QUEUE_SCANOUT returns a reservation and
an optional delay, with both primary buffers still pinned. The original
implementation parked Honoka on a dedicated notification. Honoka now
serves input and window requests until its shared timer reaches the
flip deadline. WAIT_SCANOUT and POLL_SCANOUT recheck the caller,
image and exact reservation. Only SURFLIVE can advance the presentation
and release points. The ordinary synchronous path remains available.

After the first full repaint that has to wait, Honoka tries to import
one more linear scanout image at the next acknowledgement. The Intel
provider cannot validate a new image during a pending flip. Failure
leaves the two original images in use and avoids repeated allocation
attempts. At a 7,680-byte stride, the extra 1080p image holds 8,294,400
bytes of pixels. Ordinary sparse desktop updates do not request it.

With the extra image, Honoka can compose one full replacement while
the front and queued image remain pinned. It arms the flip timer
before starting that work. If composition finishes first, the image
waits until the previous latch is acknowledged. If the latch comes
first, Honoka rotates the two display images without changing the
worker's destination. Later partial repaints wait for the front they
need for repairs. There is still at most one pending driver request.

Use `nanami-info display --profile start` and `--profile stop` to
count compositions started and completed during a previous flip.
The `honoka-motion` test with nine full repaints starts and finishes
seven in that interval and compares the visible pixels to a reference
after each simulated latch. The counts measure overlap with an
outstanding acknowledgement. Physical refreshes and observed flips
come from the Intel display counters.

Before and after splitting the transaction, the release-mode
`direct_scanout_service_time_before_an_independent_request` register
test alternated two imported images. A different client requested
GET_INFO immediately after the primary request. At periods 20000,
16667, 8333 and 6944 µs, summed simulated timer delays before servicing
that client were 2520, 2131, 1127 and 957 ms over 240 flips. Queuing
moved these waits out of the service, with the same total advancement
of the model clock and zero private driver sleeps. These results
exclude IPC, MMIO and timer dispatch overhead. The queued path adds
one client RPC per flip. Physical latency still needs measurement.

When both ends support `QUEUED_SCANOUT_US`, Honoka selects
`QUEUE_SCANOUT_US` before posting the update and rounds the microsecond
hint up once to the next timer tick. The original operation still
returns whole milliseconds rounded up. The driver charges both variants
the same timeout budget. A zero hint, a stale alarm or an early timer
wakeup cannot release either buffer. Honoka waits for the exact latch
reply and never resubmits the update to switch protocols.

For a pollable display, a missed edge returns a 1 ms retry hint to
Honoka. The Intel register test
`polling_a_late_latch_leaves_the_display_service_available_and_both_images_pinned`
withholds the live plane update at the predicted 16,667 µs edge. After
each pending reply another client requests GPU information. The model
requires zero sleeps in the provider and rejects writes to both images.
It covers both a successful later latch and a timeout with no release.
The timer and the register reads in this test are simulated.

The service time test starts requests at 240 phases distributed
across each display period. With a 16,667 µs period the legacy hints
totaled 2,131,000 µs and the precise hints totaled 2,008,493 µs.
The difference averages 510 µs per flip of rounding after the expected
edge. Both queued cases served the independent request without sleeping.
This test advances a simulated clock and reports scheduling delays.
It does not measure physical display throughput.

### Offscreen RPC harness

The first SMP 4 VirtIO 2D pilot printed two `display.bench` records and
then timed out. The screenshot placed a solitary `n` before the second
child's exit, followed by `anami-info` and a failed launch. Exclude
the incomplete sample. Serial output precedes return to the shell.
Both Negoto and Alter/Linux harnesses now use the same prompt
observer for interactive handoffs. It learns the status and blinking
shell cursor from the live screen. The three Python suites ran 88
checks with one conditional skip.

In six KVM boots (QEMU 10.0.13), each `--display-bench 7` row is
the median of seven means, each from 16 calls. Times are in ns.

| vCPUs | Output | GET_INFO | 1 ms bound wait | 1 ms private wait |
| ---: | --- | ---: | ---: | ---: |
| 1 | Firmware | 7270 | 1577018 | 1493129 |
| 1 | VirtIO 2D | 8705 | 1615645 | 1481856 |
| 1 | VirtIO GL (host Intel) | 8263 | 2755474 | 1516701 |
| 4 | Firmware | 19382 | 1736236 | 1517351 |
| 4 | VirtIO 2D | 19458 | 1691441 | 1539871 |
| 4 | VirtIO GL (host Intel) | 38530 | 2475674 | 1503410 |

All 42 runs used the local clock. The live parser originally accepted
a partial last number in the second SMP 4 GL run (15034 ns). The
raw line ended in 1503410 ns. Recomputed **all** results from complete
serial lines and added a split-at-every-byte regression. Even the
slowest seven-run median for a plain query is below 40 µs, compared
with roughly 1.5 ms per private timer wait. GET_INFO is a proxy for
the round trip only. These provider and timer tests do not exercise
Intel SURFLIVE or measure input-to-photon latency.

## CTA monitor modes on the inherited Intel display

Some HDMI monitors report only one detailed timing and use a CTA
Video Data Block for the other rates. The parser now reads CTA
revision 3+ short video descriptors after the detailed timings. It
keeps the old ordinals, distinguishes the native bit from the base
preferred flag, deduplicates equivalent signals and rejects a data
collection if any block overruns the DTD boundary. It ignores 420-only,
interlaced, double-clocked and extended VICs. The first extension
fits in the existing 256-byte interface. A larger advertised extension
count continues to set the truncation flag.

For VICs 1 through 127 we compared the clock, both polarities, both
active dimensions, sync edges and totals derived from Debian
libdisplay-info 0.2.0-2 (`di_cta_video_format_from_vic`) with
[DRM v6.12](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/drm_edid.c).
All 98 progressive non-double-clocked codes match, giving 64 distinct
timings. They include monitors capable of higher clocks than our
GPU. The driver still requires the inherited PLL and exact active
registers and now checks the [Gen9 Core TMDS source limit](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/display/intel_hdmi.c#L1786-L1806)
of 300 MHz. Selection remains opt-in. This change does not train a
link, change pixel clocks, read additional extensions or synthesize
alternate fractional rates.

The display suites passed 312 tests (16 opt-in). New cases cover all
256 descriptor bytes, malformed blocks, duplicate detailed/short
advertisements, 65 distinct modes at once and a register-model
1080p60 → 50 → 60 round trip with **only** a Video Data Block.
The Intel server and Honoka cross builds passed. DDC, picture
stability and restore on a physical panel are unverified.

## Monitor diagnostics and the GMBUS ownership regression

`nanami-info display --monitor [connector [first]]` uses the existing
display capability. The caller can request 10 cached timings per page,
separately from the current measured rate and the driver's selectable
alternatives. The bounded output never dumps the monitor serial number.
No hardware is programmed. The nominal rate arithmetic is shared with
the Gen9 link validator and checks zero and overflow.

The live EDID check before a modeset could fail because reading
[GMBUS2.INUSE](https://cdrdv2-public.intel.com/332093/pentium-celeron-n-series-datasheet-vol-2.pdf#page=397)
observes and sets a software semaphore. The bit is still defined in
[the i915 register map](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/display/intel_gmbus_regs.h#L57-L66).
The old register fixture had modeled it as a passive flag. After
modeling test-and-set, 3 of 5 GMBUS tests failed, including the
second-probe prerequisite. Release the acquired bit by writing just
that bit after restoring a quiescent engine. A readback of GMBUS2
would acquire it again. Leave an existing owner alone. An active
foreign transfer with an unclaimed bit must get the bit back without
any pin or command changes. An owned transfer with unconfirmed STOP
keeps its reservation. Invalid snapshots or lost clock-gate writes
stop before issuing commands.

A selected pin now retains its PCH policy through modeset. The
[Gen9 DDC mappings](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/display/intel_hdmi.c#L2817-L2835)
and [VBT overrides](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/display/intel_bios.c#L2189-L2275)
cover the existing Sunrise/Kaby and Cannon/Comet Point families and
Gen9 Core with Tiger Point PCH. The latter uses GMBUS pins 2, 9 and 10
for DDI B, C and D. Only SPT and CNP require the
[clock gating workaround](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/display/intel_gmbus.c#L624-L636).
GPU generation eligibility is unchanged. The new tests cover all low
seven ID bits for the ten PCH families, each override byte on B/C/D,
repeated EDID reads, NAK, failed programming and a stuck transfer.
Release display suites passed 319 tests, 16 opt-in. Cross builds
passed. Physical GMBUS access remains unverified.

## Bus mastering at the firmware handoff

The physical display path used to rewrite PCI command bits before GT
takeover. Enabling DMA in that order could restart an engine we did
not yet own. Both direct paths now retain an existing grant, enable a
missing grant only after retirement, preserve unrelated bits, and
check readback. Loss of memory decode, unreadable command/GGC or
aliased aperture and register ranges prevent use. A failed enable
releases render wake requests before either queue is prepared. Tests
check the exact ordering of DMA enable against the reset sequence and
failure of the PCI command write on both paths. The combined release
suites passed 321 tests. No kernel or firmware configuration change.

The first CI Debian rebuild with monitor enumeration completed before
the GMBUS and PCI corrections. Discard that unbooted candidate and
rebuild from the same archive for boot testing. The published manual
USB checksum still passed.

## Queued display and Intel handoff regression results

The complete native-performance host run at this point (189 test
executables, single test thread) passed 4463 tests, with zero failures
and 50 opt-in tests omitted. Three Python suites ran 89 tests with
one conditional skip. Debugging and CI builds share the host. Do not
use these KVM runs for performance comparisons.

The small KVM image with queued scanout and display RPC measurement
predates the CTA/GMBUS changes. At 1 and 4 vCPUs QEMU 11.1.4 with
the fixed host mapping and 1.3 pending-fence changes passed these
additional boots, using separate Linux i915 clients on the N150.

| Test set | Boots | Checks |
| --- | ---: | --- |
| Linux and Honoka | 8 | device timestamp, pending SYNC_FD, future point, resources with three peers and five-window damage |
| FreeBSD | 10 | Vulkan, Zink, four-slot PBO, threading and KMS |
| WebGPU and native Vulkan | 10 | Linux and native clients on Intel and separate Lavapipe workers, native Vulkan on Intel |
| Display compatibility | 4 | cursor without MSI-X, firmware framebuffer fallback with inaccessible VirtIO DMA |

The subsequent CI Debian image includes the GMBUS and PCI corrections
and monitor query. The manual bandwidth switch came later. With
`NANAMI_INTEL_MODESET=1`, `NANAMI_RENDER_DIAG=1`, the supervised
guest ICD, QEMU 10.0.13 and KVM, all eight console and Xfce boots
passed (Intel VirtIO forwarding and CPU profiles, SMP 1 and 4).
The accelerated desktop runs checked Vulkan and Zink readback and
separate Linux host render-client activity. Both desktops checked
Xorg, Xfwm, keyboard, pointer, application launches and cleanup.
The test includes no direct Intel display or render hardware.

## Checked transfers and per-client accounting

The Debian checks now include `--transfer`. It runs the timeline and
submit grouping cases in fresh Vulkan clients. For single-client
measurements `--local` requires increasing engine time on the same DRM
client across the work. It covers record, timestamp, both buffer tests
and the separate future-signal case in addition to Vulkan and Zink.
Multi-process sharing tests do their own data and fence checks. CPU
Lavapipe passed the two transfer cases and failed local qualification
in each of the four added cases. In the resident negative control,
all 104 PCI IDs reached real ANV/HasVK batches without executing them,
then failed data verification when no GPU wrote the first result.

A separate **Linux host control** used the N150 i915 render node and
ANV with CPU affinity 0 or 0–3. Each of the four workloads passed three
times per mask including the engine deltas (24 runs). Each direction
below is the median of six samples of 16 MiB per setting. The interval
includes submission and completion waits. Every byte was compared,
with data generation, warmup and comparison outside the timing.

| Test | Copies per wait | Submits per API call | CPU 0 up/down MiB/s | CPUs 0–3 up/down MiB/s |
| --- | ---: | ---: | ---: | ---: |
| timeline | 1 | 1 | 446.9 / 440.6 | 430.3 / 425.5 |
| timeline | 4 | 1 | 661.5 / 665.3 | 632.1 / 635.6 |
| transfer | 4 | 1 | 663.3 / 657.0 | 635.8 / 642.9 |
| transfer | 4 | 4 | 642.8 / 647.2 | 620.8 / 627.2 |

In this one-producer test allowing four pending copies improved
throughput. Grouping four submit records per API call at the same
depth did not. All 48 rates agreed with the recorded elapsed times.
Integrated memory can share physical RAM. These rates measure Vulkan
copies and synchronization on Linux, with no Nanami driver or PCIe
bandwidth inference.

## Private Intel page table reuse

The draw submitted by Mesa 26.0.3 for 3e91 and 3e92 uses 13 BOs and
1,143 pages. Two isolated runs account for 768 of those pages. The
first change retained their PTE bytes behind a **non-present** page
directory entry after retirement. Each producer still has a private
root. Every bind checks grants, objects, VM ranges, alignment, conflicts
and physical extent again. An identical physical run can reconnect the
link, a different backing is rewritten, and a changed span or recycle
into another branch clears the old entries first. In the first version,
shared leaves, small runs and BCS kept ordinary PTE updates. A newly
connected mapping is ordered by the edit barrier and the RCS TLB
invalidation. Uncertain retirement never makes a VM reusable.

The first paired CPU measurements after separating render role from
cache policy used six alternating before/after pairs on the N150.
With the new directory handling alone the 3e91 draw layout fell from
5,288 to 3,282 ns (one worker) and 8,004 to 5,028 ns (four workers).
A synthetic single 4 KiB bind varied from 388 to 410 ns and 441 to
516 ns respectively. An earlier six-pair pilot had shown no material
change for this size. This variation and the repeated searches of
already populated directories motivated a second change to the warm
bind path.

### Avoid repeated directory walks

An already complete sorted span of leaves pins its ancestors. The
second change reuses the slice from conflict validation, with no
additional walk for allocation. Missing pages still follow the full
bottom-up prepare and top-down population path. For a single leaf the
lower bound and an equality check suffice. The threshold of 128 pages
keeps shorter runs on the ordinary path. At 128 pages the alternating
physical backing case cost 573 vs 574 ns on one worker, while reuse of
the same physical range improved from 562 to 372 ns. At 512 pages the
corresponding figures are 1,633 to 1,128 ns and 1,594 to 406 ns. The
single-page cost was 376 to 357 ns with one worker and 473 to 452 ns
with four, with some variation in tail latency (896 to 918 ns p95 at
four).

Final ten alternating pairs, baseline to both changes. Numbers are
medians of per-run p50 and p95 in ns. Independent CPU workers used
private VMs and the actual x86 cache operations on host pages. Each
replayed 2,048 checked bind/retire pairs per layout. PCI IDs here
select **Mesa object layouts**, not installed or emulated GPUs.

| Mesa PCI ID | 1 worker p50 | 1 worker p95 | 4 workers p50 | 4 workers p95 |
| --- | ---: | ---: | ---: | ---: |
| 1616 | 3488 → 2650 | 4018 → 3246 | 5326 → 3924 | 5913 → 4504 |
| 1626 | 3685 → 2668 | 4227 → 3247 | 6132 → 5026 | 6761 → 5660 |
| 1912 | 5275 → 2846 | 5834 → 3456 | 8310 → 5165 | 9170 → 5735 |
| 193b | 5254 → 2716 | 5817 → 3326 | 8128 → 5167 | 9051 → 5796 |
| 5916 | 5324 → 2752 | 5926 → 3374 | 8016 → 4340 | 8732 → 4986 |
| 5917 | 5328 → 2876 | 5742 → 3518 | 7980 → 4238 | 8884 → 4852 |
| 3e91 | 5314 → 2683 | 5867 → 3278 | 8230 → 4994 | 9112 → 5544 |
| 3e92 | 5322 → 2626 | 5648 → 3335 | 7999 → 4999 | 8852 → 5635 |

3e91 aggregate pairs/s went from 186,865 to 343,314 (one worker)
and 418,338 to 753,808 (four). Four independent producers reached
2.20× the single-worker rate. This does not model scheduling on the
single RCS or predict frame throughput. Reproduce with the release
gpu-blt tests `softpin_tests::render_binding_latency` and
`softpin_tests::mesa_execbuffer_layouts`, `NANAMI_CACHE_RENDER_LLC=1`,
`--ignored --nocapture --test-threads=1`, CPUs 0–3. The second test
also uses the pinned Mesa tools and noop shim to obtain the layouts.

Six independent page-walk tests cover physical and extent changes,
multi-level recycle, rollback, partial removal, neighboring mappings,
sibling VMs, rejected mappings and 2,048 deterministic edits across a
leaf boundary. They check absence of every retired translation and
the actual directory writes. Combined release suites passed 327
tests. The Linux initial state comparison and the resident ICD
negative checks were rerun with the final implementation. Hardware
cache behavior on Gen8/9 and TLB retirement remain to be measured.

### Adjacent WebKit buffers

The Coffee Lake fault report includes 17 consecutive user BOs at
`0x540000000`, with 64 KiB alignment and sizes from 1,032 to 2,700 KiB.
Several span shared leaves. The first run of at least 128 pages
installed in an empty render leaf now stays eligible for reuse when
a disjoint neighbor arrives. Retirement and rollback remove BOs in
reverse installation order after bind has validated all addresses.
The batch still comes from the last entry supplied by the caller.

A neighbor's PTEs are cleared before its space can be reused.
A partial removal of the first run discards the cached span. Only an
exact removal with no other live slots can replace the parent entry
with the read-only scratch mapping. Rebinding at a different offset,
changing the backing and recycling the page keep the checks above.

The `packed_binding_latency` release test uses the same host settings
as `render_binding_latency`. Each worker repeatedly binds and retires
the 17 BOs in its own simulated VM. On the N150, medians of eight
alternating before and after pairs gave the following times in µs.

| Workers | Input order | Before p50 | After p50 | Before p95 | After p95 |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | Ascending | 20.45 | 16.24 | 22.26 | 17.39 |
| 1 | Descending | 20.35 | 16.16 | 22.27 | 17.51 |
| 4 | Ascending | 36.01 | 28.18 | 38.48 | 29.99 |
| 4 | Descending | 37.39 | 28.14 | 39.59 | 29.72 |

Four alternating control pairs on a single 4 KiB BO with changing
backing went from 367 to 354 ns with one worker and 500 to 512 ns
with four. This test measures CPU page table edits. It cannot establish
UHD 630 execution time, fault recovery or playback cadence.

Between validation and mapping, the Core render path now checks
each shared leaf for the longest run of at least 128 pages. For
example, when a 48-page suffix is followed by 464 pages of the next
BO, the second BO is installed first. Reversing only the affected
chains keeps this pass linear, with no additional allocation.
Reverse retirement clears the suffix before detaching the large run.
The caller's list and choice of batch do not change.

In the same 17-BO layout, 6,724 of 8,019 PTEs are eligible for
reuse across identical submissions, up from 3,678 in ascending VA
order. Eight new alternating pairs compared the two orders on
the same host, in µs.

| Workers | Input order | Ascending VA p50 | Longest run p50 | Ascending VA p95 | Longest run p95 |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | Ascending | 16.07 | 7.85 | 17.17 | 8.58 |
| 1 | Descending | 16.05 | 7.87 | 17.77 | 8.50 |
| 4 | Ascending | 27.83 | 10.29 | 29.52 | 11.38 |
| 4 | Descending | 27.91 | 10.51 | 29.78 | 11.41 |

A single BO skips the two sorts and the new pass. With a 4 KiB BO
and changing backing, the median went from 354 to 356 ns for one
worker and 560 to 430 ns for four. These are CPU bind and retire
costs in independent VMs. The test does not run the GPU.

### Two buffer spans in one render leaf

A retired leaf can retain one additional disjoint span of at least 32 pages
alongside its first long run. During reverse retirement, removing that span
switches the parent to the VM's private scratch table. Only an exact removal
of the first span with no other live slots in the same edit retains both.
The software occupancy still protects the directory slot from reuse.

The first bind of at least 128 pages can move or change its backing.
If it remains disjoint from the retired neighbor, the parent still points
at scratch until the edit checks that neighbor. Each span needs an exact
match of physical page number, virtual start and page count to reuse its
entries. A replacement writes the entire new span and clears only old
pages outside it, even when it crosses both retired spans.

The `replacement_render_run` tests walk the resulting page tables and
bound the bytes passed to cache maintenance. Replacing 320 pages beside
an unchanged 160-page neighbor requires at most 2,568 bytes, including
one directory entry. A replacement covering the middle of both retired
spans requires at most 4,104 bytes across the 512-page leaf and its link.
If the edit finishes early, including on error, it clears the unclaimed
neighbor before restoring the link. Recycling the table clears both
detached runs. All changes precede the existing edit barrier and the next
descriptor submission. None of this permits reuse after uncertain DMA
retirement.

Eight alternating pairs of `packed_binding_latency` on the N150 compared
one retained span with two on the same 17-BO WebKit layout. No browser
VM ran during the test. Values are medians across runs in µs.

| Workers | Input order | One span p50 | Two spans p50 | One span p95 | Two spans p95 |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | Ascending | 7.80 | 4.63 | 8.39 | 4.86 |
| 1 | Descending | 7.89 | 4.73 | 8.66 | 5.08 |
| 4 | Ascending | 10.51 | 5.33 | 11.43 | 5.60 |
| 4 | Descending | 10.57 | 5.49 | 11.52 | 5.70 |

A single BO has no second span to reuse. In four alternating control
pairs with changing backing, the 4 KiB median rose from 355 to 363 ns
for one worker and from 427.5 to 428.5 ns for four. At 2 MiB it fell
from 1,149.5 to 1,135.5 ns and from 1,609 to 1,456 ns respectively.
The four workers edit independent page tables on CPUs 0–3. These
figures cover CPU binding and retirement only.

#### Render page directory writeback

Restoring an idle render VM or retiring it in reverse order can touch
eight neighboring directory entries on one 64-byte line. Each store
still happens immediately. Within one exclusive edit the server writes
back the pending line when moving to another line, before recycling
page tables, or at the final visibility barrier. No state survives
the edit. In `neighboring_render_links_flush_each_parent_line_once_per_edit`
an 11-entry span crosses a 1 GiB boundary. Rebinding and retiring
the 22 MiB span take four directory writebacks instead of 22. The
test also checks a rejected duplicate, both barriers, and translations
for all 5,632 pages while mapped and after retirement.

The ignored `leaf_tests::render_directory_benchmark` release test in
`gpu-blt` measures CPU time for the same mapping and unmapping after
populating all levels. Each process reports the median of 101 groups
of 64 pairs. With `--ignored --nocapture --test-threads=1` on an N150,
16 alternating pairs of processes gave these medians in nanoseconds
per map and unmap. A separate VM was starting up on the host. All 16
comparisons at each size were faster with grouped writebacks.

| 4 KiB pages | Per entry (ns) | Per line (ns) |
| ---: | ---: | ---: |
| 2,025 (1920×1080×4) | 1,315 | 479 |
| 10,460 | 5,688 | 1,621 |
| 13,696 | 7,131.5 | 2,088.5 |
| 16,384 | 8,526.5 | 2,399.5 |

The test uses the real x86 cache instructions on private page tables.
It submits no GPU work and does not measure scanout or video playback.

### Debian and queue setup checks

The complete host run after the warm bind change passed 4,469 tests
across 189 binaries with 51 opt-in cases excluded. The 104-ID resident
negative control, Linux initial state comparison, transfer arithmetic
and Python suites (24, 54 with one skip, and 11) were checked separately.
The rebuilt observer used the render VM policy. Debian console and Xfce
both rejected execution-free ANV and HasVK at 1 and 4 vCPUs, eight
boots. Each VM ended with zero live render pages. Peak allocations
ranged from 2,603 to 3,492 pages. Xorg, Xfwm, input, launches and
teardown also passed. These boots use an isolated test image.

The subsequent queue review found that even after checking every GGTT
entry, a dropped status page register write could have let an engine
post against an unconfirmed address. No physical failure was observed.
Before either BCS or RCS can post its first descriptor, check the
global status page address, initial status cursor, execution list
enable and parser state. Unwind just the new GGTT run if a check
fails before posting. The single-element list requires a matching
complete, active-to-idle record. The hardware may set arbitrary other
bits on idle-to-active. The render model now emits both records per
submission, wraps through six slots, and tests invalid transitions.
The corresponding register and switch definitions are in Intel's
[Kaby Lake register reference part 1](https://cdrdv2.intel.com/v1/dl/getContent/723921)
(HWS_PGA and GFX_MODE), [part 2](https://cdrdv2.intel.com/v1/dl/getContent/723924)
(MI_MODE) and [Command Stream Programming](https://cdrdv2-public.intel.com/685887/intel-gfx-prm-osrc-skl-vol06-command-stream-programming.pdf)
(pp. 20–22). Nine new optional startup tags distinguish the stages
before ELSP without exporting addresses. Failure to allocate context
memory now reports that stage in place of generic queue setup. Updating
the corresponding host assertion restored the six release suites
(331 passed). Physical readback and DMA remain unverified.

## Debian USB with checked transfers and setup diagnostics

The interactive image with SHA-256
`2c926f131380610aeec5dbf47baa2fdc0489ccc6b0305e5508cf208e39994188`
(2,215,657,984 bytes) supersedes
[the timestamp build](#debian-usb-with-device-timestamps-and-reset-diagnostics).
Same archive and supervised guest ICD. Build the manual graphics
profile with `NANAMI_INTEL_RCS_PROBE=auto`, `NANAMI_INTEL_MODESET=1`
and no automatic refresh change or Vulkan compositor request. This
enables inspection of compatible modes. It includes the queue and DMA
guards, pre-post diagnostics, private VM improvements, queued display
interface and `--transfer`. No GLX enable in this revision.

Both partition tables, the ext2 consistency check, partition comparison
and four-profile manifest passed. Eight QEMU 10.0.13 KVM USB boots
passed on 1 and 4 vCPUs. At each CPU count the timestamp console and
desktop, sharing with future waits, and command recording with both
transfer tests returned to a working native GPU application. Each
desktop verified separate Vulkan and EGL windows on scanout. The
monitor query on VirtIO reported the display capabilities without
claiming access to the host's connector. Both console transfer tests
required six new i915 clients with positive deltas, including local
qualification rejection (status 79). The first single-vCPU transfer
run was externally terminated after the Debian checks. Discarded
that result and repeated the entire boot successfully. No timing
comparison for this group due to concurrent work.

### GLX experiment

Debian ships GLX utilities, but the original Xorg configuration disabled
the module. A Linux Xvfb control exposed a useful counterexample.
On the N150, `glxinfo -B` named Zink on Intel and the offscreen run
verified all pixels, yet GLX swapping failed with GLXBadCurrentWindow.
EGL also failed to create a swapchain, and the X11 reader found all
65,280 checked pixels black. Xvfb provided GLX and Present without
DRI3. For this separate Linux control, explicitly selecting CPU
presentation with `MESA_VK_WSI_DEBUG=sw` gave correct GLX and EGL
window pixels and per-client i915 deltas of 61,126,364 and 60,275,592 ns.
The CPU Lavapipe control passed GLX, EGL, offscreen and PBO checks.
Supervised Venus already selects mapped presentation independently
of the Vulkan device in the guest ICD.

In a disposable four-vCPU snapshot with the GLX disable removed,
Debian's unmodified glxinfo reported Mesa 25.0.7 OpenGL 4.6 on
Zink/Venus/Intel. Stock glxgears and vkcube presented changing windows
with separate host ANV client deltas of 318,978,400 and 134,602,000 ns.
The first gears sample was black. Four subsequent samples contained
red, green and blue gears and differed in thousands of pixels.
glxgears ran under a 16 second timeout, vkcube used 100 frames.
These observations prompted the separate GLX check below. They are
evidence for the application path via VirtIO, with CPU presentation.

## GLX on the Debian GPU desktop

The common Xorg configuration continues to use the modesetting DDX.
The desktop selects one of two module directories. The ordinary profile
disables GLX, while the GPU desktop loads it. Both keep CPU scanout
copies. In the latter profile `nanami-gpu-check --glx` opens separate
Vulkan, Zink/EGL and Zink/GLX windows. The GLX check selects a compatible
FBConfig and X visual, uses an explicit core context and swaps buffers.
Each application checks colors both before presentation and by
reading the X11 drawable. The host then verifies the triangle on the
display separately and waits for its removal.

In a clean four-vCPU USB snapshot of the de967195 build,
`glxinfo -B` and `vulkaninfo --summary` gave the same terminal contents
as in the GLX experiment above. No Xorg edits were made. A second
run of the two stock applications gave 389,749,464 and 152,179,300 ns
of host i915 render time, respectively, over their sampled lifetimes.
Five samples per application showed motion in the visible content,
followed by disappearance. These values cover different workloads
and durations. They are neither per-frame times nor throughput
comparisons. They do not establish direct GT execution by Nanami.

### USB image with GLX and stock Debian applications

The unmodified manual image `out/nanami-debian-intel.img` contains
2,215,657,984 bytes. SHA-256 is
`de967195e3d63c315d93533d1c062306546e6c64e790c0ab63d88b3009c70346`.
It supersedes 2c926f13. Both GPT copies, ext2, private guest ICD and
driver markers passed validation before boot. Use
[the Japanese trial procedure](gpu-bare-metal.md) for a physical system.

QEMU 10.0.13, KVM, USB storage, virtio-vga-gl, N150 host i915 and the
standard renderer. All five profiles passed at 1 and 4 vCPUs. Each
returned to Nanami for a separate native Vulkan run.

| Interactive profile | Evidence |
|---|---|
| Console with fdinfo and timestamps | Expected exit 79 on the local counter test, forwarded readback and device timestamps |
| Desktop with GLX, fdinfo and timestamps | Three separate triangles on scanout and four active Intel clients |
| Console with sharing and timeline | Checked DMA-BUF and 65 CPU gate signals |
| Console with fdinfo, recording and transfers | Command reset and readback, depth and grouped submission checks |
| Desktop with GLX and stock apps | Three triangles, changing gears and cube, independent clients and successful exit checks |

Use `--debian-desktop --interactive-gpu --interactive-apps --interactive-glx`
with the [USB test options](../thirdparty/debian/README.md#intel-gpu-profiles).
The two stock programs must move over three samples with increasing
time on a common new client, then close. The whole-client i915 samples
below include startup and teardown. These boots exercise correctness.
Some ran concurrently with the console tests.

| vCPUs | glxgears (16 s) render ns | vkcube (180 frames) render ns |
|---:|---:|---:|
| 1 | 407,738,084 | 262,224,456 |
| 4 | 384,519,460 | 276,852,264 |

### Engine time for both sharing peers

The follow-up fixture samples both processes around shared GPU writes.
On native Linux, normal transfers and SYNC_FD semaphore transfers
gave positive i915 deltas for both peers pinned to CPU 0. The
pending-fence case timed out at 28 seconds. A separate six-second
trace reproduced the block. One peer waited in recvmsg and the
other process had two DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT calls in
progress. Mesa's [Vulkan fence implementation](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.0.3/src/vulkan/runtime/vk_fence.c)
waits for the kernel submission when exporting a sync file with a
threaded queue. The test withheld the timeline signal until the peer
received the descriptor. This comparison case has no successful GPU
measurement. It is independent of Nanami's pending-fence implementation.

### Validation and desktop startup findings

The first new CI desktop with ANV stopped before the interactive test.
Xorg loaded GLX and opened the render node during its own startup.
A complete release with two batches and no PRIME attachment failed the
old assumption that the first renderer would import shared memory.
The desktop observer now verifies early clients drain completely, then
counts PRIME, Vulkan, EGL and GLX beginning with the import. The
console continues to require an import in its very first release.
The boot harness also detects an observer failure before waiting for
an Xfce terminal that depends on the service.

For the Linux control a host-set Vulkan event admitted the command
to the kernel while preserving pending-fence verification. The peer
checks ioctl status, poll and a Vulkan zero-timeout wait before
acknowledging. A separate thread releases the event on acknowledgment
or timeout. Timeout fails the test. The Venus path still requires
export before a CPU timeline signal. The first six one- and four-CPU
runs passed readback and attribution. However, Khronos validation
1.4.309.0 with synchronization checks then reported
[VUID 09634](https://docs.vulkan.org/refpages/latest/refpages/source/vkCmdPipelineBarrier.html)
on the ownership acquires in all three GPU-write modes. It also
reported a repeated image read-to-write and buffer write-to-write
hazard in the future timeline check. Treat earlier results from
these fixtures, including de967195, as observations only pending
the corrected tests. No validation errors appeared in the CPU map,
queue-only, recording, timestamp or grouped transfer cases.

The incoming queue-family acquire now targets device commands
and is followed by a separate barrier making the data visible to
the host. For the future wait test the host does wait for the
previous fence. The command stream now also expresses the order
between the prior copy and the following attachment transition,
and between both buffer writers and the next copy. The first attempt
using only a pre-pass barrier still gave a warning about the implicit
image transition. An explicit external-to-subpass dependency removed
that last report.

[The validation runner](../tests/graphics/validate-linux.sh) passed
13 native i915 cases and eight CPU Lavapipe cases each on CPUs 0
and 0–3 with the Debian validation layer 1.4.309.0-1 and Mesa
25.0.7. This includes multiprocess rendering, process termination
and recovery, timestamps, recording, transfers and future waits on
both paths. The five external-memory cases are Intel-only. These
are 42 functional validation runs. Validation was disabled for the
timing measurements. No Debian package was installed on the host.

### Shared memory comparison cost

After correcting the barriers, the Linux N150 reference was run without
KVM contention. Each data point is a median across five process
pairs after one warmup pair, each pair doing 16 round trips with 256
KiB in each direction. CPU set order alternates. Use the slower of
the two reported means. Engine counters are from the same clients.

| CPUs | Protocol | Round trip ms | Exporter engine ms | Importer engine ms |
|---|---|---:|---:|---:|
| 0 | Queue idle | 13.462 | 6.362 | 6.364 |
| 0 | SYNC_FD semaphore | 13.488 | 6.053 | 6.050 |
| 0 | SYNC_FD fence with host event | 13.555 | 6.205 | 6.207 |
| 0–3 | Queue idle | 14.073 | 6.376 | 6.364 |
| 0–3 | SYNC_FD semaphore | 13.962 | 6.050 | 6.040 |
| 0–3 | SYNC_FD fence with host event | 14.615 | 6.212 | 6.208 |

Engine columns are totals over each process lifetime between the
samples. In a separate profile each peer spent 5.82 to 6.61 ms per
round comparing 65,536 words one at a time. Preferring a coherent
cached memory type switched flags from 0x7 to 0xf but still cost
about 6 ms. The external mapping can differ from a private allocation.
[ANV's mmap mode selection](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.0.3/src/intel/vulkan/anv_allocator.c)
has a separate policy for external BOs. This was a memory readback
cost in the application, not a Vulkan queue timing measurement.

The block comparison uses a 1 KiB repeating reference pattern and
libc memcmp. It checks every byte, examines the last partial block,
and reports the precise failing word on mismatch. The same five
pairs gave 4.766 / 4.629 / 4.766 ms on CPU 0 and 5.962 / 6.090 /
6.094 ms on CPUs 0–3, ordered as in the preceding table. Per-peer
comparison was about 1.46 ms on CPU 0. Engine totals remained around
6.0 to 6.4 ms. This is a faster qualification test. The hardware
was the Linux i915 device. No direct Intel result follows from it.

### Resident desktop clients during negative controls

The next isolated ANV boot passed PRIME and all three pixel rejections
but timed out reaping the observer. The renderer trace showed contexts
1 and 2 open for the desktop lifetime. The PRIME peers 3 and 4 drained,
as did the separate Vulkan, EGL and GLX contexts 5 through 7. Waiting
for device-wide idleness while Xorg was still running could not succeed.
The test now follows actual handles, grouping the ends of the first
authenticated attachment and distinguishing each subsequent closure.
It checks global idleness, zero live pages and observer exit after
desktop shutdown. None of these handle numbers are part of the test.

Waiting for the container leader to stop still left the observer
running. The desktop keyboard round trip succeeded and all three
probes produced the expected mismatches, then the native wait for
pid 22 timed out. Alter/Linux closes descendant files while deleting
the context (ALTER_REQUEST_DELETE_CONTEXT). The test now waits for
that deletion before reaping the observer. The idle and page checks
remain mandatory.

An independent 1-vCPU run with the host validation layer inserted in
two instances reported per-client Intel render deltas of 32,546,540 ns
(native Venus) and 15,704,988 ns (Honoka). Both tests passed, including
five windows and partial damage. No validation errors appeared in
QEMU stderr. This samples host Vulkan under VirtIO.

### Focus when starting the Debian probes

The next 4-vCPU ANV desktop completed all three negative controls and
the input challenge. Its 21 intercepted batches left 0 pages live
(6,098 peak, 6,232 reserved), with one import and four closed groups.
On one vCPU, after the six application classes and the interactive
shell appeared, the screenshot showed About on top of the terminal.
It displayed a UHD 630 name despite no hardware execution. Clicking the
centre of the desktop after the pointer challenge selected About and
the terminal command did not run. The test client now locates the
terminal in the managed client list, asks Xfwm to switch tasks via
[EWMH section 3.8](https://specifications.freedesktop.org/wm-spec/latest/ar01s03.html)
and waits for the terminal's window ID in the active window property.
Applications still launch concurrently. The pointer challenge and
shell input both use the emulated USB devices.

The host checks passed 24 Debian Python cases, 56 Negoto cases
(one skipped) and 11 Alter/Linux cases. Linux synchronization
validation passed 13 Intel and 8 Lavapipe cases each at affinities
0 and 0-3. The three CPU or queue-only controls rejected explicit
engine checks. An isolated C harness also exercised the real
verify_fill with 1, 7, 255, 256, 257, 514, 65,536 and 65,543 words.
All intact reads passed. All 39 single-word mutations, including both
sides of block boundaries and the final short block, reported the
exact failing word.

That boot then expired without a terminal GPU log (status 0x3).
A repeat of the 42 Linux Vulkan checks required a positive
synchronization-validation startup diagnostic as well as layer
insertion. All passed with the stronger criterion.

In the first active-window trial all six clients launched and the
probe exited with status 6. The one-element property read succeeded
only if no more bytes remained. [Xfwm 4.20's property writer](https://github.com/xfce-mirror/xfwm4/blob/xfwm4-4.20.0/src/netwm.c#L1344-L1361)
appends a timestamp after the active window ID. Read exactly the
first window and compare it, allowing the extra data. The guest
now diagnoses an explicit apps-failed stage on the next periodic
report.

### Vulkan validation across renderer processes

Collecting the validation output in a common pipe for all renderer
processes found VUID-vkBindBufferMemory-memory-02726 once each for
native Vulkan and Honoka on 1 vCPU. The QEMU stderr and final
pixels alone missed the errors. Both layer instances positively
reported synchronization validation. The Intel i915 deltas were
30,678,232 and 15,337,556 ns. The Venus renderer adds a DMA-BUF export
to host-visible allocations, while the staging buffer did not declare
any compatible external handle types. See
[vkBindBufferMemory](https://docs.vulkan.org/refpages/latest/refpages/source/vkBindBufferMemory.html)
and [VkBufferCreateInfo](https://docs.vulkan.org/refpages/latest/refpages/source/VkBufferCreateInfo.html).

### Staging buffers and host validation

The native client now queries the actual transfer destination, storage
and indirect usage together. On renderers supporting the DMA-BUF
protocol extension it batches the second handle query in the existing
device inspection. It declares both handles only if they are mutually
compatible, and uses the properties of the selected path for dedicated
allocation. No host fd or pointer enters the application ABI. The
host-side codec test covers plain memory, one handle, asymmetric masks,
two compatible handles, import and dedicated-only properties.

The renderer harness with synchronization validation passed 64 frames,
4,177,920 checked pixels and four presents on both Lavapipe and Intel
ADL-N (41,041,063 ns of render time for the latter). On the previous
1-vCPU QEMU configuration the new client passed both synchronization
validation instances. Render deltas were 32,522,724 ns for the native
client and 15,522,832 ns for Honoka. The five-window and partial-damage
checks passed. The layer logs are now kept in validation.log alongside
qemu.log by the optional --validate-venus flag on both smoke runners.

The 4-vCPU repeat stopped before starting the native client. The
Vulkan worker had printed its device info concurrently with both
Honoka startup lines. The serial stream still contained the ordered
initial-render completion and independent shell handshake. Honoka now
prints the accepted renderer snapshot at registration, on the same
thread that announces compositor readiness. The harness recognized
the captured log using the bounded completion after render start and
the separate input handshake. Device ID, UUID, driver and engine
checks continue to require the complete fields. The Python suites
passed 24, 56 (one skip) and 17 tests respectively, including
multiple validation writers and a guest exiting successfully despite
an earlier layer error.

With the renderer report at registration, both the 1- and 4-vCPU
boots completed native Vulkan, five windows, partial damage, MSI-X,
transactions and the two host validation instances. Per-client Intel
render deltas were 32,726,876 and 15,254,252 ns on one vCPU
(native and Honoka), 32,387,264 and 15,523,508 ns on four.

The corrected desktop trial passed the regular USB pointer and
terminal challenges on all four no-execution boots. For each of ANV
(Coffee Lake) and HasVK (Broadwell), at 1 and 4 vCPUs, Vulkan, EGL
and GLX rejected unchanged pixels. Each boot observed 21 batches,
one import and four release groups. Live pages returned to zero.
Peak / reserved pages were 6,098 / 6,232 for ANV and 5,420 / 5,584
for HasVK. These memory statistics describe private driver allocations
with execution disabled.

Both console observer profiles also passed on one and four vCPUs.
Each intercepted 67 batches, including a pending fence before the
CPU signal. One import and three release groups, 0 live pages.
Peak / reserved were 3,085 / 3,626 pages for ANV and 2,603 / 3,174
for HasVK.

### Implicit exports in the Mesa Venus guest

The first Alter/Linux timestamp boot with host validation failed
on three [VkBindBufferMemoryInfo memory 02726](https://docs.vulkan.org/refpages/latest/refpages/source/VkBindBufferMemoryInfo.html)
errors. It returned success in the guest, with 29,665,480 ns of Intel
render time. The upstream Mesa client only translated explicit external
buffers, while the host renderer can export any host-visible allocation.
Both application and compositor validation logs were recovered.

The Linux and FreeBSD builds share a patch for supervised memory. The
driver determines the blob handle from renderer properties once per
physical device, independently of guest rights to share a buffer.
Creation and the maintenance4 requirements query get the same translated
pNext chain. The lookup for ordinary buffers continues to use the
per-device cache. Explicit external handles use the driver mapping,
and the usage2 override is preserved when rebuilding a chain.
The patched Linux ICD built from the verified 26.0.3 source.
The incoming FreeBSD baseline includes the same tests as the earlier
FreeBSD release with the GLX fixture changes compiled.

The unaccelerated, standard Debian profiles completed their two
console and two Xfce boots with real USB input at 1 and 4 vCPUs.
Both desktops completed the package and network checks, including
Thunar, settings, About and terminal input after activation.

With the updated Linux client, QEMU 11.1.4 and the pending-fence
virglrenderer 1.3.0 build, four KVM boots completed with synchronization
validation enabled in all nine Vulkan instances. The common options were
`--venus-service --venus-cpu-wsi --expect-honoka-vulkan --expect-honoka-driver intel --network --validate-venus`.

| `--venus-drm` case | vCPUs | Linux i915 client render time delta (ns) |
| --- | ---: | ---: |
| timestamp | 1 | 27,340,508 |
| timestamp | 4 | 30,516,096 |
| external-fence | 4 | 6,166,108 and 6,276,192 |
| future | 1 | 26,259,116 |

These are hardware activity checks. Validation adds overhead and these
deltas do not measure throughput. The six host release test suites passed
331 checks and skipped 17 opt-in cases. The additional Intel initial-state
test matched relocated i915 Gen8 and Gen9 reference pages.

The Debian `--intel-observer` test image deliberately selects the isolated
`intel-icd-test` service at compile time. Trying the normal GPU profile
on that image returned ENODEV at NANAMI_BIND_GPU both with and without
the validation layer. Build the production service tests separately by
omitting `--intel-observer`. A public image also omits `--with-tests`.

The rebuilt FreeBSD client passed all six Vulkan, Zink and pipelined
PBO boots, each with two instances under synchronization validation
(the application and Honoka). Host i915 render time increases for
the application in nanoseconds were 470,288 and 469,040 for Vulkan,
35,873,916 and 36,062,728 for Zink, and 171,759,588 and 172,606,876
for Zink with PBO, in 1 and 4 vCPU order. Alter/Linux offscreen Zink at
one vCPU also passed with both instances checked. All use the QEMU 11
setup above. Virglrenderer handles the exports on these routes.

In the separate Debian observer tests ANV and HasVK each passed both
profiles on both CPU counts. Console collected 67 batches, one import
and three releases. Xfce collected 21 batches, one import and four
releases. The observer executed zero GPU commands in all eight boots.
The production Debian console in QEMU 10.0.13 completed the 1 and 4
vCPU checks with three host validation reports each and positive Intel
DRM engine time for all six clients.

### Queue submission during X11 presentation

The production Debian four-vCPU Xfce guest passed the functional
checks, but host validation failed with 20 reports of
[VUID-vkQueueSubmit2-synchronization2-03866](https://docs.vulkan.org/refpages/latest/refpages/source/vkQueueSubmit2.html).
Mesa WSI internally uses Submit2 for presentation. The guest ICD selected
it on a Vulkan 1.3 host even when the application had not enabled the
feature on its logical device. The CPU WSI patch now gates that choice
on the device features and retains the existing Venus Submit2-to-Submit
conversion for internal presentation work.

The repeat changed just the guest Linux ICD in the tested images and
verified the installed bytes and ext2 consistency. The four-vCPU Xfce
run retained all six validation reports, the application checks and
the i915 counters. All 20 errors disappeared. The previous passing
desktop and failing validation are both important when reproducing this
case. An application returning zero is insufficient to validate the
submission path.

### GGTT fragmentation on a boot display

The previous boot allocator placed the two front and back surfaces
first. In a register-model test the first available extent was exactly
the size of the entire RCS save area and ring, and a second fit the
display alone. Taking the first extent for display made RCS fail at
`AddressSpace`, before the first ELSP post. On Gen9 the fixed queue
size for the present client limits is 290 pages (13 contexts of 22
pages plus four shared pages). This is a host reproduction, with no
evidence that an i3-8100 firmware actually uses this layout.

A linked resident driver now plans both spans in one forward walk
of the allowed GGTT range before writing a PTE. At each step either
the current extent fits both, or the largest earlier extent has to
fit the second allocation. PTE 0, protected scanout and cursors and
the firmware reservation at the top remain excluded. The hint passed
to RCS selects the planned extent. Binding checks the PTEs again.
When no pair fits, the existing bounded firmware arena must fit both,
with the full idle/reset handshake before replacement. Without room,
the existing render-only path can still use the framebuffer adapter.
A display-only build retains its original first-fit search.

The original failing case now places the RCS in the first hole.
The exhaustive test compared 25,600 size and fragmentation combinations
against enumerating all possible pairs, rejecting duplicate PTE reads
in the planner. A table with room for scanout alone passed both the
busy-engine refusal with unchanged PTEs and the idle-engine reclaim
with one GT takeover. All 96 enabled Intel display tests passed. The
other five GPU-related host suites passed 238 cases and the separate
Intel initial state comparison remained exact.

### Regression after the Submit2 correction

All four normal Debian profiles passed on QEMU 10.0.13 with KVM and
host i915. The 1 and 4 vCPU Xfce runs each checked six validation
instances. The two console boots checked three each. All 18 were
active and clean. The console recorded about 27.8, 34.9 and 27.7 ms
of host render time in each configuration. These are activity checks
with the layer enabled. The 1 and 4 vCPU FreeBSD thread and KMS
runs also passed on the mixed system with the previously validated
FreeBSD client unchanged.

The Linux ICD-only A/B test was repeated on the isolated Debian observer
for both private Intel drivers and both CPU counts. All eight boots
passed with the previous no-execution counts and cleanup. The observer still returned the
expected wrong pixels. These runs provide no GPU rendering result.

### USB image with GGTT planning and validated presentation

The manual x86-64 Debian image `out/nanami-debian-intel.img` built
before the v0.12.0 version bump is 2,215,657,984 bytes, SHA-256
`d8eecb0e2ee4e722bdd89d47bebde2d43748ed927adfea48bbe8ac4e8f44aade`.
It includes the GGTT planner and the synchronization fixes above.
The standard GitHub release images omit the custom Debian filesystem
and the external Mesa libraries. See the [physical boot guide](gpu-bare-metal.md).

On the same QEMU 10.0.13 KVM host, the USB image passed five boots
at each of 1 and 4 vCPUs. The console fdinfo and timestamp run, the
sharing and timeline run and the Xfce GLX run checked 5, 9 and 7
host Vulkan validation instances respectively, 42 clean instances
in total. The recording and transfer run and the stock Xfce applications
ran without that layer. Both stock runs detected changes in glxgears
and vkcube pixels and measured separate host i915 clients. All ten
runs returned to the Nanami shell and checked native Vulkan again.
These runs use VirtIO Venus. Direct submission on an i3-8100 is pending.

The same USB image also passed four KVM boots with standard VGA and
no virtual GPU, using `--interactive-framebuffer` with `--debian` or
`--debian-desktop` and 1 or 4 vCPUs. Honoka selected the firmware
framebuffer. The explicit GPU profile exited with status 1. The test
then launched the ordinary Debian profile, used the shell or Xfce
and returned to Nanami. The display fallback is automatic. Switching
from a GPU-only profile to a normal profile requires a separate command.
These four boots verify application compatibility without GPU acceleration.

## Standard render-node discovery before v0.12.0

The first integration at `a2da44ce` still launched an extra Linux
process which opened card0 as master, issued a private bind ioctl and
held its file description while the application ran. The Nanami service
was already known to Alter. Making its lifetime depend on the guest
launcher kept a normal render-only client from discovering the device
before the launcher ran. The release tag was held for this correction.

Use the graphics permission already assigned to the process tree.
Query the registry and the live Venus capset on DRM render-node or
sysfs discovery. Store successful capabilities once per supervisor.
Neither a display-only VirtIO device nor an unavailable service should
publish a functioning render node. A failed first probe can be retried.
The caller has no way to specify a service port or to supply its own
capset through the normal device path.

The first successful render open creates the session queue without
taking DRM master or creating a window. Further opens in the same
tree get distinct file descriptions and contexts. A later KMS open
can attach the window to the same session. Releasing a display fd does
not invalidate a render fd. On the last session exit, release the
provider. A replacement in the same slot cannot revive a stale file.
An explicitly registered worker retains its control-file lifetime.
Closing it cannot silently redirect clients to the native provider.

The Debian graphics profiles directly execute the same init as the
ordinary profiles. They select Mesa through standard loader variables.
The desktop uses its existing KMS configuration if no render node is
present. The FreeBSD programs also start at libdrm or EGL discovery.
Recheck the separate Linux and FreeBSD userlands, Xfce, the CPU worker,
and both 1 and 4 vCPUs before tagging. This changes no A9N interface.

### Source ownership and isolation checks

The normal client path is now Linux or FreeBSD libdrm → Alter VirtGPU
→ the Nanami GPU service → a Venus renderer. The
[Alter implementation](../nanami/servers/apps/alter/shared/src/personality/linux/virtgpu.rs)
also owns renderer lifetime and per-open state. The native codec lives
with [nanami-venus](../nanami/servers/libs/nanami-venus/native). The
[Intel Mesa integration](../nanami/servers/core-services/intel-graphics-server/mesa)
and [Linux workers](../nanami/servers/apps/alter/linux/workers) live with
their users. The third-party directories contain build recipes, package
profiles and patches to upstream projects. Regenerate older development
root filesystems that still launch `nanami-gpu`. Its private bind ioctl
is gone.

The moved native codec built byte-for-byte identically with the same
inputs. Rebuild both Intel archives with the pinned Mesa generators.
The no-execution check completed command generation and cleanup on 104
distinct PCI IDs, including 3e91 and 3e92. Each of the ANV and HasVK
observer images in the Debian console rejected unchanged pixels with
one and four vCPUs. Final live page count was zero in all four controls.
The observer emulates command completion and cannot qualify hardware.

On host Linux, the same direct Vulkan test verified 65,536 pixels each
on Intel 8086:46d4 and on the CPU driver. The renderer test checked
64 fences, 4,177,920 pixels and four presentations per driver. Keep
these direct host checks separate from the KVM runs and from Intel
execution under Nanami.

The first interactive test found QEMU HMP rejecting the capital D in
`renderD128`. Typing the real path in Debian verified the character
device and a sysfs read of `226:128`. The USB key harness now uses
Shift for uppercase letters and fails on rejected keys. Discard the
original absence check and rerun both positive and negative cases.
A dropped D could make the negative check pass on a working GPU.

### Desktop test readiness

The earlier v0.12.0 candidate
`2f0979222534341d524ea683faa760350f3f16b9e0e6a89482c504e08ee5f3b8`
passed ten GPU boots and four VGA controls. It still had a guest
launcher, so the VGA controls required a second, ordinary profile.
It was superseded before publication.

In the automated ANV observer Xfce control the screenshot showed
`h /usr/local/bin/nanami-debian-tools` and status 127. The shell had
lost the first character. The probe used to publish its ready file
before exec of the interactive shell. Publish it from the first bash
prompt and still verify the active Xfwm client and the terminal
command's exit status. This affects only the test rootfs.

### Distribution Mesa through Alter

Test the same Debian 13 rootfs with graphics and tests enabled and
without `--venus-build`. Both profiles execute `/bin/sh /init` directly.
The Vulkan loader uses Debian's `virtio_icd.json`. Enable
`--validate-venus` and check all host renderer processes. Neither
guest pixels, clean shutdown nor i915 activity alone can qualify
the binding calls.

For 1 and 4 vCPUs, the Debian package passed the draw, compute, Zink
and wait-before-signal checks on the distribution host renderer, yet
the validation layer found 14 instances of
[VUID 02726](https://docs.vulkan.org/refpages/latest/refpages/source/VkBindBufferMemoryInfo.html)
on each boot. Virglrenderer can add a DMA-BUF export when allocating
host-visible memory for a blob. With ordinary guest buffers the host
creation parameters did not declare that handle type.

Repeat on the same virglrenderer 1.2.0 source with the existing fence
and notification changes. Adding the
[buffer patch](../tests/graphics/virglrenderer/virglrenderer-1.2.0-blob-buffers.patch)
changes the result from 14 errors to zero on both boots. Three active
synchronization-validation instances were required at each CPU count.
The server shares the allocation handle selection with creation and
the maintenance4 query. For ordinary buffers it checks support against
the [actual flags and usage](https://docs.vulkan.org/refpages/latest/refpages/source/VkPhysicalDeviceExternalBufferInfo.html).
Explicit external requests keep their handle types. This is a change
to the optional Linux host renderer. Alter has no need to decode a
client's Vulkan stream to fix it. The native Intel renderer uses a
separate managed allocation path. See the
[build instructions](gpu-venus.md#distribution-mesa-with-virtio-venus).

### Debian USB after removing the bind ioctl

The manual x86-64 image with SHA-256
`9ed3d22e460ef6aa9ed26896b4c4901453fd447b7b08fb4c337f8ffa0aab9b32`
uses the rebuilt Intel archives, a private Venus ICD and the distribution
Xorg. It has no GPU launcher or observer. See the
[bare-metal instructions](gpu-bare-metal.md). This local artifact and
the small CI release images have different root filesystems.

Run each row at 1 and 4 vCPUs. For the first five, QEMU provides VirtIO
Venus backed by Intel 8086:46d4. Require positive i915 render engine
deltas per client and repeat the native Vulkan check after Debian exits
(4,177,920 verified pixels). The Vulkan validation column counts active
synchronization-validation instances per boot. A dash means that this
run did not check validation output.

| Interactive workload | Result at both CPU counts | Validation |
| --- | --- | ---: |
| Debian console, render-node discovery and timestamps | pass | 5 |
| Console, external sharing and timeline | pass | 9 |
| Console, command recording and transfer | pass | — |
| Xfce, Vulkan, Zink EGL and GLX, timestamps | all three triangles on the Honoka screen | 7 |
| Xfce, Debian glxgears and vkcube, then the three triangles | motion and GPU work per application | — |
| Same GPU console profile on standard VGA | no render node, dpkg and exit | — |
| Same GPU desktop profile on standard VGA | no render node, dpkg and logout | — |

The VGA rows use Broadwell-v4 at 1 vCPU and Skylake-Client-v4 at 4.
Neither is an Intel graphics device test. The ten accelerated boots
and four framebuffer boots returned to the Nanami shell. On Xfce the
test samples engine counters after desktop startup to exclude work
by the X server. Neither a firmware image nor a successful fallback
establishes that the bare-metal Intel path works.

The separate automated Xfce image ran apt, Thunar, settings, About,
an interactive terminal, keyboard and pointer input and cleanup at
both CPU counts. Its GPU run measured three application clients each.
The ANV and HasVK no-execution controls also ran both desktops. The
client must reject unchanged pixels in Vulkan, EGL and GLX, and the
last service close must release all pages. All four controls passed.

### Separating sharing from CPU access

For distribution Mesa on the desktop, the stock Xorg modesetting
driver with AccelMethod none reported no DRI3 and failed XCB
presentation. Rebuild the existing linear DRI3 module from the Xorg
21.1.16 source in Debian trixie. On both CPU counts Xorg initialized
DRI3 and Present. The GPU server then rejected the first 4 KiB
SHAREABLE-only allocation (flags 2) during Xfce startup. The old
render service required MAPPABLE on every blob. This also explains
why the private ICD and the package's offscreen tests could succeed
without exercising this case.

The same distribution console tests with the host buffer patch also
passed on virglrenderer 1.3.0 with three validation instances per CPU
count. On the private ICD image all eight regular and GPU boots of the
automated console and desktop profiles passed. The desktop tests
used six validation instances and the console three per GPU boot.

### Software controls for the direct-open change

On VirtIO 2D with no Venus device, the Linux Lavapipe worker passed
KMS scanout, Zink, Linux WebGPU and native WebGPU at 1 and 4 vCPUs.
With a GPU-service build of Honoka the 1-vCPU native Vulkan harness
stopped at the compositor's rejected service request (status 0x4)
before testing the client. Keep this failure visible. Running a build
that actually selects the Lavapipe ICD for Honoka passed native Vulkan
with five windows and 43,008 checked pixels and native WebGPU at both
CPU counts. The compositor reported CPU type 4, vendor 0x10005.
These are CPU controls only.

Device-only storage now retains the full resource and attachment
accounting but publishes no CPU mapping. This let xfce4-about open
its initial sharing allocation. On 1 and 4 vCPUs the packaged ICD
then returned VK_ERROR_INITIALIZATION_FAILED creating an X11
swapchain. An instrumented 1.3.0 host renderer identified the 256 KiB
export with flags 2, memory type 0, properties 0x1 (device local).
The adjacent 256 KiB readback allocation had flags 1 and properties
0xf. The software KMS screen needs a coherent, CPU-visible linear
pixmap. Never map device-only memory to make that import succeed.

With CPU-visible coherent candidates for explicit DMA-BUF resources,
the host saw three 256 KiB exports with flags 3 and memory properties
0x7. The client reached a nonzero ring submission. The default
transport rejected that submission as unsupported on both QEMU 10
and QEMU 11. For the latter the device supports context fences, but
the image did not enable the feature. See the
[context timeline qualification](#context-timeline-qualification)
for the reason to keep the conservative default.

### Mixed client regressions

With the guest launcher removed, the rebuilt mixed filesystem passed
14 boots each at 1 and 4 vCPUs on QEMU 10.0.13 and Intel 8086:46d4
with the patched 1.2.0 host renderer. Linux covered device discovery,
Vulkan, Zink, two clients, recovery, external memory and KMS.
FreeBSD covered Vulkan, Zink, PBO readback, threads and KMS. The
last two boots exercised WebGPU from Linux and a native client.
All 28 boots checked virtual display transactions, Honoka's Vulkan
device and real i915 engine activity for the compositor. The info,
thread and FreeBSD KMS probes do not qualify application rendering.

### Debian DRI3 and validation controls

The Xorg 21.1.16 modesetting module with linear imports is an
optional external build. Supply its directory to the Debian builder
with `--xorg-build`. With the trixie Mesa 25.0.7 packages, QEMU 11.1.4,
`NANAMI_VIRTIO_CONTEXT_FENCES=1` in the image build, a coherent DMA-BUF
renderer and a single vCPU, Vulkan, EGL and GLX each matched 65,280
pixels. Xfce input and exit also passed. The 8-byte semaphore feedback
hazard below prevents counting this as a clean synchronization run.
Keep the packaged Xorg configuration for the framebuffer profile.

Validation was repeated with two independent host layers. All of the
following counts exclude the validation layer's own startup messages.

* A direct Intel Vulkan reproducer re-signaled a binary semaphore 12
  times, exporting a SYNC_FD before each reuse. Layer 1.4.309 reported
  ten VUID 00067 errors with a queue-idle wait before the export and
  zero without it. Layer 1.4.363 reported zero for both. A successful
  [SYNC_FD export](https://docs.vulkan.org/refpages/latest/refpages/source/vkGetSemaphoreFdKHR.html)
  transfers a copy and consumes the signal. Neither test used Nanami.
* Layer 1.4.363 found nine write-after-write hazards in the distribution
  DRI3 run. Direct Intel Vulkan reproduced them with twelve consecutive
  submissions copying eight bytes into the same slot. The global
  barrier released memory writes and the buffer barrier specified only
  the destination transfer write. Adding memory writes to the source
  access mask of the buffer barrier changed ten reports to zero.
  Both versions used the same ALL_COMMANDS to TRANSFER stages. The
  [private Mesa patch](../nanami/servers/apps/alter/shared/mesa/mesa-26.0.3-feedback.patch)
  scopes both sides of the dependency to the slot on Linux and FreeBSD.
  No queue-idle wait or per-frame IPC was added. Layer 1.4.309 reported
  zero on both variants.
* Mixing QEMU's 1.1.0 libvirglrenderer with a 1.2.0 or 1.3.0 render
  server advertised a device extension that the capset could not encode.
  Tracing vkCreateDevice confirmed the attachment feedback loop dynamic
  state extension name was present but the feature structure was missing.
  The resulting Zink VUID 08862 disappeared with a matching 1.2.0 pair.
  The single-vCPU FreeBSD Zink and PBO tests then passed 1.4.363.
  The Linux Zink run still showed the eight-byte hazard above.

### USB verification after device-only blob support

The next USB image had SHA-256
`216c71a3623a629fb3f0cf986a2cb774bafb660b66ebbfd78475b91382f1cde8`.
On QEMU 10.0.13 with the system 1.1.0 renderer and validation layer
1.4.309, both 1 and 4 vCPUs passed the console fdinfo and timestamp
checks, sharing and timeline, command recording and transfers, and Xfce
GLX (5, 8, 6 and 7 validation instances per boot, respectively).
Both framebuffer profiles passed without a render node at each CPU
count. The two extra application runs showed motion, separate i915
engine deltas for glxgears and vkcube, and all three Xfce triangle
scanouts. Strict validation failed on unused Zink color outputs and
VUID 02728 for a preinitialized linear texture. Declaring the external
handle on that image would violate [VUID 01443](https://docs.vulkan.org/refpages/latest/refpages/source/VkImageCreateInfo.html).
Keep the guest's initial layout intact. The image export path is limited
to UNDEFINED initial layouts and compatible external memory types.

### Host fence control and trixie comparison

The extra host validation run with layer 1.4.363 exposed a misuse of
host events in the Linux Intel comparison. A standalone Vulkan test
submitted a wait for an unsignaled event and then called vkSetEvent.
Both the original wait and its synchronization2 variant failed the
[current event requirements](https://docs.vulkan.org/refpages/latest/refpages/source/vkSetEvent.html).
Moving the original Venus timeline wait unmodified to Linux stalled
the SYNC_FD export. ANV could not submit it until the signal arrived.

The [Linux control](../tests/graphics/external-fence.h) now lets the
reader check an OPAQUE_FD fence and advance a shared timeline. The
subsequent SYNC_FD is checked separately and its pending state is
measured. The Venus checks continue to require a pending SYNC_FD
before signaling. With both layers 1.4.309 and 1.4.363 all 13 Linux
Intel and 8 Lavapipe modes passed `tests/graphics/validate-linux.sh`.
The running glxgears program also emitted the unused color output
warnings on ordinary Linux with Xvfb, Intel ANV and Zink. That control
used `LIBGL_KOPPER_DRI2=true MESA_VK_WSI_DEBUG=sw` for X11 presentation.
It also reported a write-after-read on an acquired image. The standalone
program is outside the 13 mode count.

Restricting linear texture support on the host would cause trixie's
vkcube to stage a buffer into an optimal image. The
[application source](https://github.com/KhronosGroup/Vulkan-Tools/blob/v1.4.304/cube/cube.c#L1695-L1718)
still assumes PREINITIALIZED there. Validation reported VUID 12478.
This experiment was discarded. The renderer keeps the device format
features intact.

A separate comparison changed just the distribution desktop's OCI
environment by adding `VN_PERF=no_semaphore_feedback`. On QEMU 11.1.4,
with the 1.3.0 renderer and library, layer 1.4.363, trixie's Xorg 21.1.16
linear module, and context fences enabled, both CPU counts passed six
validation instances, Xfce including apt, keyboard, mouse and cleanup,
and three X11 comparisons of 65,280 pixels each. This isolates the
feedback path in the packaged ICD. The distribution profile has no
such override.

In an earlier 4-vCPU run the Xfwm active client was already the
terminal but the typed command lost its initial `sh`. The shell then
tried to execute a non-executable script. The disposable desktop test
now checks a short command over the PTY before entering the real one.
Only that acknowledgement may be retried.

## One Debian disk and component builds

The initial split disk recipes duplicated the same Debian environment
for different PCI devices. The replacement builds a single console and
Xfce disk. The driver manager probes the machine, the Intel service
owns its private ANV, HasVK and Venus renderer, and the native Vulkan
library owns its client. Alter advertises the standard VirtGPU render
node only when the session has a renderer. Without that node, /init
clears the Mesa overrides and the virtual KMS session can use the
framebuffer. A failed command on a ready GPU still fails the check.

Two clean build failures were invisible with a warm toolchain. The
standalone client needed Vulkan headers, now taken from its own Mesa
archive. Zig 0.14.1 also invokes ld.lld to build crt1.o when its cache is
empty. Selecting the link by the probe output gave the same four C++
and compiler runtime archives on both cold and warm runs. The
standalone amd64 Docker builds of the client and the Debian payload
succeeded, as did an offline cross link of Alter.

The previous interactive candidate `c5310e4e…f0ee` passed 12 USB
console, Xfce and framebuffer tests at one and four vCPUs. The two
additional stock application runs still failed strict validation on
the vkcube preinitialized texture described above. A separate disk
built with trixie's distribution ICD from 52e77c6a ran on the Intel
host through stock QEMU. With the matching 1.3.0 host renderer and
validation 1.4.363, that ICD produced three 8-byte semaphore
write-after-write reports per boot. The common disk uses the patched
Mesa client on both Intel and VirtIO.

Validation 1.4.363 rejected a stride decoration on the dynamically
indexed local vertex positions in the WGSL test (VUID 10684). The
same shader failed on Lavapipe outside the VM. Both the WebGPU worker
and the client now compute the vertex positions with select. The
native and Linux checks passed with validation at both CPU counts on
the Intel host, including the 4,177,920 pixel comparison. This
addresses the shipped sample and does not establish that arbitrary
WGSL will avoid that compiler issue.

Two independently prepared Linux amd64 container runs produced the
same SHA-256 digests for both native client archives, the guest ICD
and manifest, and the two guest checks. The fresh guest executables
also passed all 13 Intel and eight Lavapipe Vulkan validation modes
directly on Linux with layer 1.4.363. Both Zink runs checked 64 frames.
The default EGL driver selected Intel OpenGL and was correctly rejected.
Using the Debian session's Zink overrides and, for the CPU run only,
LIBGL_ALWAYS_SOFTWARE=1 selected the expected distinct renderers.

### Choosing Honoka composition at startup

The graphics build queries the GPU service before writing a launch
buffer or spawning a Vulkan worker. Only Verified and Forwarded answer
that they accept render clients. Forwarded alone cannot establish
hardware use. A missing service or a display-only reply keeps CPU
composition. On a local startup failure the state is still available
to nanami-info. An explicit CPU composition build can use
`NANAMI_HONOKA_VULKAN_DRIVER=cpu`.

An isolated KVM trial replaced Honoka in the mixed test image. With
standard VGA it exposed an error on both CPU counts. The framebuffer
registered the GPU alias for 2D work, but rejected the status query
with 0x1. The common display provider now handles read-only status
and rejects all submit and open requests. A declined Intel display
probe remains visible through the device manager. Repacking the
isolated test with GNU cpio lost the leading ./ in ./nanami/boot-list.
The repeat used the project's newc writer and the unchanged kernel.
Standard VGA and display-only VirtIO reached shell input-ready at
both CPU counts with no Vulkan worker or startup failure.

With a real Venus provider, layer 1.4.363 accepted two instances at each
CPU count. Five windows and 43,008 pixels of partial damage passed.
Honoka composed 97 tiles / 2,231,256 pixels and 98 tiles / 2,293,200
pixels respectively. Separate i915 clients measured 15.45 / 15.31 ms
for Honoka and 34.94 / 34.87 ms for the native application at 1 / 4
vCPUs. These are engine activity checks under build load, excluded
from latency figures.

On the previous USB disk with SHA-256
`9ed3d22e460ef6aa9ed26896b4c4901453fd447b7b08fb4c337f8ffa0aab9b32`,
the new interactive software test passed with standard VGA on one
vCPU and display-only VirtIO on four. Each checked for the absence
of a render node, verified the Debian architecture and ran Vulkan
and Zink pixel checks on Lavapipe. These runs contribute no hardware
coverage. The new disk still needs a repeat with the ordinary bundle
names and automatic composition.

Local regression tests after the service and dependency changes passed
4,565 Rust tests (81 host tools and 4,484 native logic) with 51 ignored.
Python discovery passed 365 with two skipped across the six suites
in tests/macro, tests/native-performance, thirdparty/tinycore,
thirdparty/debian, tests/negoto and tests/alter-linux. The five desktop
tests also passed separately and are counted only once.

### Cold and warm builds

The first Linux amd64 Docker build used a separate cache and produced
a comparison disk with SHA-256
`52fe6aa4dc4107d537306316ac7af883a41dce22326e9796327e12045214a4a7`.
It included the service builds and automatic Debian profiles. Its
Honoka executable still used CPU composition. The same USB disk
passed the interactive Vulkan device, fdinfo, timestamp, Zink and
native return test at 1 and 4 vCPUs. Both runs used an Intel host
and passed five synchronization-validation instances. On two VGA
boots it also passed the Lavapipe and Zink checks without renderD128.
All four boots used the ordinary Debian bundle name.

The second build of all three recipes used new containers and fresh
artifact directories. All eight outputs matched byte for byte. The
short SHA-256 values below identify the Linux builds and do not
replace the full checksums used by the cache.

| Component | Output and SHA-256 prefix |
| --- | --- |
| Intel server | ANV `4d3c6ec23ec3`, HasVK `b2f983433e69` |
| Native Venus client | library `9656817a5f4b`, smoke library `c11f4a715611` |
| Debian | ICD `01f2b600a984`, JSON `a0a7a4ad3b12`, vk-check `0c2132c0bdfc`, gl-check `e579331e0ce3` |

Both builds reused the Debian bootstrap archive and the pinned
upstream tarballs. Only the generated libraries and programs were
compared. A complete disk can contain different partition identifiers,
timestamps and installed guest package versions.

### Interactive disk at 3b779ba5

The default `./thirdparty/debian/build.py disk` command on Linux
x86_64 produced SHA-256
`f21bd28af863d1442a2db07b74788e3bd12fd3f81de30bf90e7886f33cea4324`.
The firmware partition passed fsck.fat and contained BOOTX64.EFI,
the x86_64 bootstrap and all three display providers. GPT verification
and read-only e2fsck passed. The root partition contained the compiled
Alter and Honoka binaries, including the automatic compositor, and
the expected checksums for vk-check, gl-check and the private ICD.
The old bundle names had identical OCI settings. There was no observer,
test autostart or import of shared-linux. A separate `disk --offline
--with-tests --output <new-directory>` build passed the same inspections
with the negoto test program present.

For the following 16 USB boots use QEMU 10.0.13, KVM, a snapshot
of the same image and the ordinary bundle names. For the hardware
rows use the matching 1.3.0 versions of the host renderer and library
from [the host test build](gpu-venus.md#distribution-mesa-with-virtio-venus),
ANV on Linux i915 8086:46d4 and synchronization validation 1.4.363.
For example, with the host renderer and library paths set, run the
console check at four vCPUs with the following options.

```sh
python3 -B tests/negoto/qemu-smoke.py --debian --default-bundles \
    --image out/debian/nanami-debian.img --smp 4 --accel kvm --storage usb \
    --virtio-venus /dev/dri/renderD128 --validate-venus --expect-honoka-vulkan \
    --interactive-gpu --interactive-fdinfo --interactive-timestamp --timeout 270
```

| Interactive hardware case | Validation instances per boot | Debian clients per boot | Honoka pixels at 1 / 4 vCPUs |
| --- | ---: | ---: | ---: |
| Console, local rejection, forwarded fdinfo, timestamps | 6 | 4 | 5,364,208 / 5,433,272 |
| Xfce, Vulkan, Zink EGL and GLX, timestamps | 8 | 4 | 7,729,472 / 7,236,056 |
| External mapping and sharing, timeline | 9 | 5 | 5,485,248 / 5,657,552 |
| Recording, command pool reset and transfers | 7 | 5 | 5,986,496 / 6,158,800 |

All eight boots passed. The 36 foreground clients include the two
negative controls. Those returned status 79 because the forwarded
DRM file correctly had no local engine time. Honoka and the native
client launched after Debian exited contributed 16 further clients.
All 52 distinct PID and DRM client pairs had positive host i915
render-engine deltas. All 60 validation instances passed. The Xfce
check found each of the three triangles on Honoka's final scanout.
The pixel counts above measure compositor activity during each test.
They are not a throughput comparison.

For the other eight boots replace the renderer and interactive GPU
options with `--interactive-framebuffer vga` or
`--interactive-framebuffer virtio`. Add `--interactive-software` on
the console. Use `--debian-desktop` for Xfce. The 1-vCPU runs used
`--cpu Broadwell-v4` and the 4-vCPU runs used `--cpu Skylake-Client-v4`.
All eight booted without renderD128, a Vulkan compositor or a bound
Venus service. Both displays passed the Lavapipe and Zink checks from
the console, and the Xfce terminal, logout and return checks. The
CPU models do not emulate Intel graphics. The SHA-256 of the input
disk remained unchanged. All direct GPU and display checks on the
physical i3-8100 remain outstanding.

### Host builds and automated Debian checks

[The build on main at 3b779ba5](https://github.com/horizon2038/Nanami/actions/runs/52076314536)
passed the host tests and both standard image builds. The Linux x86_64
job also ran `./thirdparty/debian/build.py disk --builder docker`
from an empty graphics cache. That build step took 10 min 13 s.
An Apple Silicon runner reused only the target library cache and
trixie amd64 archive from Linux, ran the Debian recipe tests and
the same command, checked SHA256SUMS and verified the x86-64 ELF
architecture of Alter and the Intel server. The macOS job took
7 min 44 s including setup. This tests cross compilation and image
assembly. A cold Docker Desktop build on macOS and booting that
runner's output remain untested. [Both host builds passed again at
341764a4](https://github.com/horizon2038/Nanami/actions/runs/52079499743).

For the automatic negoto checks the local `--with-tests` image had
SHA-256 `5bdf073552387aedc57fd8d557b02bb709c6de61829b51c200bae6f0e30b2908`.
Console and desktop passed at one and four vCPUs. The tests exercised
synchronization, worker startup, inotify, pidfd, APT, Thunar, settings,
the About window, terminal, input and shutdown. The console accounted
for four and the desktop for seven host validation instances per boot.
An interrupted one-vCPU desktop runner exited with status 143. The
counts include only the complete repeat and the other three boots.

### X11 and Wayland presentation controls

A separate test disk carries the graphics fixtures, including nested
Weston. On disk `dde4d23977d60a4bb133bfdfe4290619f7e4de2e3c045e23b906e6808105138c`
the first CPU run passed Linux Venus and Zink, native and Linux
WebGPU, GBM and DRI3 with one and four vCPUs. Both X11 presentation
runs failed because the test starts Xorg without DRI3 while the
renderer supports SYNC_FD. Both Wayland launches failed with an
X11-only test binary. The test launcher now requests Mesa software
presentation for the explicit CPU WSI profile. This does not select a
Vulkan render device. The default Debian launcher is unchanged.

Rebuild the optional [Wayland test components](gpu-venus.md)
with `NANAMI_VENUS_PLATFORMS=x11,wayland` for the ICD and
`NANAMI_VK_WAYLAND=1` for vk-check. With this fixture (disk SHA-256
`3d46ccf2312317d5024ee24afea6f1cca135e8028b60dac5c84215dddb69dcae`)
all ten software runs passed. These covered X11 and Wayland
presentation, GBM, DRI3 and Zink on both vCPU counts.

With the same fixture, the private Venus ICD and a forwarded Intel
renderer, X11, Wayland and a headless swapchain passed on both CPU
counts. All six boots recorded separate i915 clients and positive
engine time for Alter/Linux (50.46 to 54.59 ms) and Honoka (22.21 to
25.29 ms). All 12 host validation instances passed. X11 and Wayland
showed the triangle in Honoka's scanout, and X11 also passed cursor
image, position and hotspot checks. The application rendered on ANV
and used the CPU for window presentation. These measurements include
initialization and are not per-frame times.

### Stock Xfce applications

Add `--interactive-glx --interactive-apps` to the interactive GPU check
for `--debian-desktop` without the console options. The checks require
visible changes in the two application windows, measured i915 activity
for both applications, Vulkan, EGL and GLX triangles on the compositor
output, and a successful return to the native renderer.

The two additional validation boots with the matched 1.3.0 host stack
and layer 1.4.363 **failed strict validation**. They are outside the
16-boot count above. Both completed the functional steps. At both
one and four vCPUs the layer reported ten
`Undefined-Value-ShaderOutputNotConsumed-DynamicRendering` warnings
and one `VUID-VkBindImageMemoryInfo-memory-02728` error. The warning
also occurs with [Zink on ordinary Linux](#host-fence-control-and-trixie-comparison).
The error occurs when the renderer binds a host-exportable allocation
to a linear texture created with PREINITIALIZED in trixie's vkcube.
[Declaring that image external](#usb-verification-after-device-only-blob-support)
would itself be invalid. No layout rewrite, warning filter or exception
to the validation test is applied.

Two further boots used Debian's unmodified libvirglrenderer and
render server 1.1.0-2 with QEMU 10.0.13 and without the validation
layer. Both passed the entire functional test. This comparison says
nothing about absence of validation errors. The following i915
render-engine deltas in milliseconds were measured for the distinct
application clients during the motion checks. They are activity
evidence only. Other KVM tests could be active at the same time.

| Host | vCPUs | glxgears | vkcube | Result |
| --- | ---: | ---: | ---: | --- |
| 1.3.0 test renderer with validation | 1 | 24.08 | 28.23 | Motion passed, validation failed |
| 1.3.0 test renderer with validation | 4 | 11.54 | 14.46 | Motion passed, validation failed |
| Debian 1.1.0-2 | 1 | 18.09 | 26.93 | Functional pass |
| Debian 1.1.0-2 | 4 | 13.94 | 16.86 | Functional pass |

### Release regression coverage

The local release build ran 81 host tool and protocol tests and
4,484 native service tests with 51 ignored. Python discovery across
Alter/Linux, Debian, Negoto, Tiny Core, macro and native performance
ran 367 tests, including two skips. The separate five desktop checks
are included in the Alter/Linux count. None of these suites failed.
The test launcher change at `341764a4` was checked again with the
19 Alter/Linux, 35 Debian and 57 Negoto cases (one skip).

For the mixed disk with the Wayland probe use
[the graphics checks](../tests/graphics/README.md),
`tests/alter-linux/qemu-smoke.py`, KVM, VirtIO storage, networking,
`--gpu virtio --virtio-venus /dev/dri/renderD128 --expect-virtio-msix
--expect-display-transactions --expect-honoka-vulkan
--expect-honoka-driver intel --validate-venus` and the paired 1.3.0
host renderer and library. The client tests use the same QEMU 10.0.13
and Vulkan validation layer 1.4.363 as the interactive disk.

* For Linux use `--venus-service --venus-drm` with `info`, `vulkan`,
  `zink`, `multi`, `recovery`, `external` and `vulkan --vulkan-kms`.
  Add `--venus-cpu-wsi` for Zink.
* For FreeBSD use `--freebsd-venus` with `vulkan`, `zink` or
  `zink-pbo`, then `--freebsd-threads` and `--freebsd-kms` separately.
* For WebGPU use `--venus-service --venus-drm webgpu` for the Linux
  client and `--native-webgpu --expect-native-driver intel` for
  the native client.

| Group | Boots at 1 + 4 vCPUs | Validation instances | Application i915 clients | Honoka i915 clients |
| --- | ---: | ---: | ---: | ---: |
| Alter/Linux | 7 + 7 | 36 | 20 | 14 |
| Alter/FreeBSD | 5 + 5 | 16 | 6 | 10 |
| WebGPU | 2 + 2 | 8 | 4 | 4 |

All 28 boots passed with 60 validated host instances. The counts
exclude the six separate presentation runs. The 58 distinct renderer
PID and DRM client pairs all recorded positive engine deltas. Linux
device enumeration, FreeBSD thread startup and FreeBSD KMS contribute
no application GPU claims. PRIME required two concurrent attachments
to one resource and release by both processes. The recovery test
checked the surviving client and a new client after a termination.

### Rejecting the no-execution Intel renderer

The [separate Debian observer procedure](../thirdparty/debian/README.md#intel-gpu-profiles)
used the ANV, HasVK and native Venus archives, guest ICD and trixie
rootfs from the common Docker cache. The manual guest checks were
built on Linux amd64 with the Vulkan, EGL and X11 headers. Test disk
SHA-256 `ff98eba68d6b071664e30bf562fd23f62e700e48e985db0423d1a3f3858a26ea`.
This disk selects an isolated endpoint which observes commands but
never executes them on hardware.

All eight negative controls passed at one and four vCPUs. The two
CPU configurations produced the same memory and release counts.
The budget was 32,768 pages. All eight boots ended at zero live
render pages. Reserved pages include buffers retained for reuse.

| Driver | Profile | Peak pages | Reserved pages | Observed batches | Producers released |
| --- | --- | ---: | ---: | ---: | ---: |
| ANV Gen9 | Console | 3,085 | 3,626 | 67 | 3 |
| HasVK Gen8 | Console | 2,603 | 3,174 | 67 | 3 |
| ANV Gen9 | Xfce | 6,098 | 6,232 | 21 | 4 |
| HasVK Gen8 | Xfce | 5,420 | 5,584 | 21 | 4 |

Each boot verified a cross-process DMA-BUF mapping and rejected
the rendered pixels. The console checked a pending fence before a
host signal and an abandoned fence reporting EIO. The desktop also
checked the two Zink paths, focus, keyboard, mouse and logout. These
tests provide no evidence of GPU command execution or physical scanout.

### Display fallback and pointer checks

Another ten boots of the mixed disk used QEMU 10.0.13 at one and
four vCPUs. With standard VGA or VirtIO-GPU requesting unsupported
IOMMU operation, require framebuffer transactions, a positive
framebuffer fallback check and `linux-syscall-smoke`. Both modes
passed at both CPU counts. With VirtIO 2D, VirtIO 2D without MSI-X
and VirtIO Venus, check cursor pixels and move the pointer from
(1440, 540) to (1398, 557). All six checks passed. Only the two
Venus boots included a hardware compositor. They each showed Honoka
i915 activity and passed one synchronization validation instance.
These tests exercise the virtual pointer plane. They do not verify
the physical Intel display controller.

### Rebuilding without access to Docker

After building the observer and context-fence fixtures, run the
following on a Linux x86_64 host with the populated Docker cache.
Set `DOCKER_HOST` to a missing Unix socket and set
`NANAMI_INTEL_TEST_OBSERVER=1` in the parent environment to check
that a normal build remains independent of the test configuration.

```sh
./thirdparty/debian/build.py disk --offline --builder docker --output out/debian-2
```

The disk at `341764a4` had SHA-256
`765b0446d054e7a3ef1daa785409efc9f18f929fc28df74dd11ea45b861580b9`.
Its `manifest.json` matched the original interactive disk. The complete
ext2 partition was byte-identical with SHA-256
`d07e312ff1c07c01390eefa5bfff7a9cae5da287ec49f7396b23018348263fec`.
Both ESPs passed filesystem checks and all three files matched.
Comparing the two images located all 60 changed bytes in 12 FAT32
directory records, at offsets 13–15 and 22–23 within each record.
Those fields contain creation and modification times. This comparison
used the same trixie archive and component cache on the same machine.

Four more USB snapshot boots from this rebuild passed. At each
CPU count the interactive fdinfo and timestamp test observed six i915
clients with separate IDs and positive deltas and passed six host
validation instances. The VirtIO 2D control had no render node and
passed the software Vulkan and Zink checks on Lavapipe. The input
digest remained unchanged.

### Optional context fences

For this test rebuild the mixed fixture with
`NANAMI_VIRTIO_CONTEXT_FENCES=1`. Its SHA-256 was
`c7642b4627070915d9d536731a2ca6a52256e8186cd259f4235e80f483f65e51`.
Use Debian's QEMU 11.1.4 and the paired virglrenderer 1.3.0
[host build with pending fence support](gpu-venus.md#exporting-pending-vulkan-fences).
Keep the same Linux service options and layer 1.4.363 as above.
Pass `--venus-cpu-wsi` to select the private ICD and run each case
at one and four vCPUs.

All 18 boots passed and reported `sharing=true timelines=true`.
There were 36 successful validation instances. The two external cases
each required two clients with positive i915 render-engine deltas and
release of both references to one shared host resource. The table
gives the client engine times in milliseconds. Each compositor also
had its own client with a positive delta. No application GPU work is
attributed to syncobj or CPU blob management.

| `--venus-drm` | 1 vCPU | 4 vCPUs |
| --- | ---: | ---: |
| future | 27.737 | 28.144 |
| external-sync | 6.853 and 6.437 | 6.917 and 6.946 |
| external-fence | 6.307 and 6.487 | 6.602 and 6.820 |
| sync | — | — |
| blob | — | — |
| transfer | 166.855 | 168.309 |
| timeline | 167.492 | 168.367 |
| record | 63.752 | 65.119 |
| timestamp | 29.824 | 26.949 |

These checks qualify the opt-in context-fence configuration only.
On the ordinary Debian disk and QEMU 10.0.13 the host context
timeline feature is disabled. Vulkan timeline semaphores and
exporting pending sync files are separate operations.

#### Ring notifications and context completion

The opt-in transport uses the process notification port for the
control queue's MSI-X vector. The supervisor can wake the same loop
for an unfenced Venus ring update without a synchronous service call.
A control command waiting for a used descriptor can consume both badges.
It acknowledges the interrupt, checks the used index and defers other
work until the wait returns, including on a timeout. The service loop
acknowledges a combined interrupt before running ring work that may
itself need the next interrupt. A timer or ring wake by itself never
retires a fence. On a transport failure, listeners with outstanding
requests get one prompt to poll for the error. DMA ownership lasts
until an acknowledged reset. The default transport retains its
private IRQ port.

A local check on the N150 used four KVM vCPUs, 4 GiB of RAM, QEMU
11.1.4, virglrenderer 1.3.0, the queued X11 CPU blit and Chromium
156 with ANGLE and Vulkan. Both boots advertised `timelines=true`.
For a 30 s full-screen YouTube replay at 1920 × 1080 and normal
speed (video `OLxY0HDakRk`), Chromium reported 517 dropped frames
out of 1800 with synchronous ring updates and 167 out of 1800 with
notifications. In the last 15 s, reading the changing frame numbers
from the host scanout yielded 42.7 and 55.0 distinct frames/s.
These are individual runs, with CPU AV1 decoding, below 60 frames/s.
They do not measure the physical Coffee Lake display path.

### Venus sleep intervals during video playback

A separate N150 run used the same browser, video and VM size with
`sharing=true timelines=false`. The GPU process used Venus 26.0.3
through ANGLE and the video decoder was dav1d. One warmup replay was
excluded. The next 16 replays alternated between four settings for the
early sleeps in `vn_relax_unbounded`. Each kept the initial yield and
all watchdog checks. The settings changed on a 33 s monotonic clock
boundary and each replay stayed within one interval. In table order
(numbered 0–3) the measured sequence was `2032310302101321`.

| Fence sleep (µs) | Ring sleep (µs) | Visible frames/s ± sample SD | Chromium drops / 1800 | Gaps over 50 ms |
| ---: | ---: | ---: | ---: | ---: |
| 800 | 800 | 57.24 ± 0.22 | 57.5 | 4.50 |
| 150 | 800 | 57.42 ± 0.91 | 52.0 | 4.75 |
| 1600 | 800 | 57.20 ± 0.46 | 59.25 | 3.00 |
| 800 | 150 | 56.51 ± 0.84 | 71.75 | 6.00 |

Each row averages four runs. A host listener sampled the displayed
number at each QEMU DMA-BUF update. It counted changes, checked for
a consistent 1–60 sequence over 30 cycles, and divided by elapsed
replay time including startup. Gaps are between changes of number.
The observer compared every 120th mapped sample with a GL readback
and found 263 matches in 263 checks. Chromium reported no buffering
events in these 16 replays. Reducing a fixed sleep did not reliably
improve both cadence and long gaps. These measurements describe the
virtual scanout before the deferred syscall reply optimization.

### Performance on the release fixtures

Use the mixed disk with the Wayland probe and the default context
fence setting, an Intel N150 (4 cores, one thread per core),
Linux 6.12.116+deb13-amd64, i915 at 0000:00:02.0 (8086:46d4) and
KVM with QEMU 10.0.13. The functional boots and local builds had
finished. Run one VM at a time with the host CPU set 0–3, without
validation layers. These results describe this virtual machine and
its host. The physical i3-8100 needs its own measurements.

Run the following with `image` set to the mixed test disk.

```sh
for n in 1 4; do
    placement=same
    if [ "$n" = 4 ]; then placement=mixed; fi
    taskset -c 0-3 python3 -B tests/alter-linux/qemu-smoke.py \
        --image "$image" --smp "$n" --accel kvm --storage virtio --gpu virtio \
        --expect-virtio-msix --expect-display-transactions --gpu-resources \
        --gpu-resource-runs 3 --gpu-channel-peers 9 --host-resources --kvm-stats \
        --expect-channel-placement "$placement" --key-interval .09 --timeout 100
done
```

For [system memory resources](../nanami/servers/apps/nanami-info/src/resource_bench.rs)
each execution averages 16 samples after a warmup. Allocation and
mapping use a 256 KiB buffer. Report the median of the three averages
in microseconds. Wake includes the notification wait and querying
the completed timeline value.

| vCPUs | Open | Allocate | Map | Export and import | Signal | Wake and query |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 48.249 | 91.814 | 73.095 | 50.893 | 52.133 | 49.514 |
| 4 | 81.348 | 165.646 | 120.443 | 99.790 | 82.110 | 84.304 |

For the channel, each sender opens nine successive peers. Each
peer supplies a 64-round-trip mean for one word and for 64 words.
Group by observed guest CPU placement, take a median for each
sender and then the median across senders. Four vCPUs gave three
local and six remote peers per sender. No single-core run had a
remote peer. Figures in microseconds are one word / 64 words.

| vCPUs | QEMU thread placement | Same guest CPU | Different guest CPUs | KVM exits | Halt exits |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | CPU set 0–3 | 2.217 / 2.915 | — | 13,204 | 360 |
| 4 | CPU set 0–3 | 3.940 / 3.017 | 10.603 / 9.327 | 33,708 | 10,873 |
| 1 | vCPU fixed to 0 | 2.214 / 2.926 | — | 13,280 | 361 |
| 4 | vCPUs fixed to 0,1,2,3 | 4.039 / 3.002 | 11.220 / 9.090 | 33,818 | 10,872 |

The repeat added `--pin-vcpus 0` or `--pin-vcpus 0,1,2,3` and
`--display-bench 3`. Host records verified the vCPU thread affinity.
The KVM counters cover the three complete resource commands including
process creation and teardown, excluding the earlier display benchmark.
Moving each vCPU to a separate fixed core did not consistently reduce
the cross-CPU cost. At four vCPUs a 64-word round trip took about the
same time as one word. This supports batching independent requests,
without forcing unrelated tasks to run on the same CPU.

#### Native Vulkan and CPU rendering

Use the same VM and CPU set with the following flags in place of
the resource test. Run the hardware case with the matched renderer
and library from the 1.3.0 build, selecting Intel on the host.

```text
--native-vulkan --native-runs 5 --profile-composition --honoka-layers \
    --host-resources --key-interval .10 --timeout 125 \
    --virtio-venus /dev/dri/renderD128 --expect-native-driver intel \
    --expect-honoka-vulkan --expect-honoka-driver intel
```

For the CPU control keep the first two lines, drop the trailing
continuation and use `--expect-native-driver lavapipe`. This runs
the guest Lavapipe worker with CPU composition on VirtIO 2D. Each of
the 20 launches verified the fill pattern, 64 frames containing
4,177,920 checked pixels, two images and four presentations.
All ten Intel launches had positive i915 deltas on separate clients
(30.07–33.94 ms each) and ANV driver ID 6. The software tests reported
llvmpipe, device type 4 and driver ID 13. All four boots also checked
43,008 pixels before and after partial damage to five windows.

The table shows median elapsed milliseconds over five launches.
The frame column includes its minimum and maximum. The two query
columns both time 64 physical device property queries. The submit
column includes waiting for a 64 KiB pattern fill.

| Renderer | vCPUs | Single queries | Batches of four | Submit and wait | 64 frames (range) | Four presents |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Intel via VirtIO | 1 | 3.264 | 0.834 | 1.913 | 49.719 (43.602–54.281) | 81.786 |
| Intel via VirtIO | 4 | 5.174 | 1.738 | 1.715 | 54.199 (44.366–57.396) | 85.691 |
| Guest Lavapipe | 1 | 23.311 | 6.111 | 0.889 | 95.230 (89.807–102.059) | 7.186 |
| Guest Lavapipe | 4 | 23.190 | 5.332 | 0.747 | 105.987 (95.134–120.829) | 7.022 |

Batching four queries cut the Intel median by 74% at one vCPU and
66% at four. The offscreen Intel work finished in about half the
time of the guest CPU renderer. The single-client workload did not
scale with vCPU count. Its run ranges overlap between CPU counts.
Presentation took longer in the accelerated configuration, which
also changed the display transport.

The harness also records the QEMU process during each launch. These
samples include the window hold and independent display check. They
exclude the CPU and memory of separate host render server processes.
CPU percentage uses one logical processor as 100%. Each timing or
percentage is a median over the five launch windows. Peak is the
highest observed process high-water mark for that VM.

| Renderer | vCPUs | QEMU CPU ms | CPU % | End RSS MiB | Peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Intel via VirtIO | 1 | 450 | 19.69 | 731.10 | 739.42 |
| Intel via VirtIO | 4 | 620 | 28.42 | 742.12 | 750.10 |
| Guest Lavapipe | 1 | 560 | 26.07 | 975.96 | 1,033.96 |
| Guest Lavapipe | 4 | 1,050 | 48.89 | 979.96 | 1,037.96 |

#### Linux reference with the same Debian client binaries

Take vk-check and gl-check from the Debian recipe's output directory.
The Linux host had Mesa 25.0.7-2+deb13u1. Follow the
[direct driver procedure](#reference-measurements-on-linux) with
`taskset -c 0` and `taskset -c 0,1,2,3`. Use the explicitly selected
Lavapipe ICD without the local engine requirement for the CPU
control. Discard one warmup launch and take the median of the next
five per combination. Each program checks 64 frames. Each Intel
launch also required an increase on its own i915 client. Engine
time is the total over measured frames. Submit, fence and Zink
draw/read are means per frame within a launch.

| Backend | CPU count | Vulkan submit µs | Fence µs | Vulkan engine ms | Zink draw/read µs | Zink engine ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| ANV | 1 | 22.222 | 606.783 | 26.827 | 1,096.564 | 32.355 |
| ANV | 4 | 17.346 | 544.434 | 25.919 | 1,211.588 | 32.483 |
| Lavapipe | 1 | 0.597 | 424.567 | — | 712.313 | — |
| Lavapipe | 4 | 1.763 | 342.128 | — | 609.873 | — |

The tiny synchronous readback can finish earlier on the CPU. The
native Nanami table measures a different application and includes
the Venus transport. Subtracting the Linux engine time from its
wall time would not isolate transport overhead.

#### Isolating the compositor and the display path

The profiling interval types the same shell command after the
graphics client exits. The Honoka profiler reports elapsed time in
composition and in the subsequent transfer and display wait. Each
row is one interval, with means in milliseconds per observed frame.
Use the display benchmark's virtual vblank check before interpreting
the latter. Neither QEMU display reports a physical vblank counter.

For the control build, set `NANAMI_HONOKA_VULKAN_DRIVER=cpu` and
replace only the Honoka executable in the mixed fixture (control
SHA-256 `e7cc2941d18f8eb91ec1d03a5255acd34c3a6339f15639651128e44122e300bb`).
Keep Intel ANV and the same VirtIO Venus display. Run one native
application before profiling, omit the two Honoka Vulkan requirements
and check the absence of a Vulkan worker. Both runs showed positive
application engine time (34.21 and 34.24 ms) and verified all five
windows including partial damage.

| Display | Honoka | vCPUs | Samples | Composition ms | Transfer and wait ms |
| --- | --- | ---: | ---: | ---: | ---: |
| VirtIO 3D | Vulkan | 1 | 104 | 2.607 | 22.796 |
| VirtIO 3D | Vulkan | 4 | 105 | 2.393 | 22.545 |
| VirtIO 3D | CPU | 1 | 106 | 0.223 | 22.993 |
| VirtIO 3D | CPU | 4 | 105 | 0.193 | 22.883 |
| VirtIO 2D | CPU | 1 | 106 | 0.195 | 0.712 |
| VirtIO 2D | CPU | 4 | 106 | 0.228 | 0.732 |

CPU composition cost less for small terminal updates. Switching
compositors on the 3D display left the transfer and wait stage near
23 ms. The 3D harness uses virtio-vga-gl, EGL headless and a local VNC
connection for screen inspection. The 2D runs used plain virtio-vga.
The comparison does not distinguish costs inside QEMU and its host
graphics stack. It gives no basis for a fixed CPU or Vulkan threshold
for a physical Intel display.

#### Two simultaneous clients

Use the mixed fixture with the Intel driver and host renderer from
the native test. Pass `--venus-service --venus-drm multi --network`,
keep the Honoka requirements and turn off validation for timing.
Keep QEMU and its children on host CPUs 0–3. Boot one VM at a time,
in the order 1, 4, 4, 1, 1, 4 vCPUs. Each boot opened two independent
Alter/Linux Vulkan clients. All twelve had positive i915 engine
deltas on separate DRM clients. Honoka also used Intel in each VM.

[The test](../tests/graphics/multi.h) keeps both devices alive across
four passes. Each client validates 64 frames per pass. The parent
times 128 frames in total, including the socket barriers. It releases
the clients in turn for the first and last passes and together for the
middle two. Elapsed milliseconds are shown in execution order.

| vCPUs | Boot | Serial 1 | Parallel 2 | Parallel 3 | Serial 4 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 136.3 | 54.8 | 46.1 | 63.9 |
| 4 | 2 | 132.7 | 51.8 | 39.1 | 48.1 |
| 4 | 3 | 142.0 | 47.6 | 34.6 | 47.7 |
| 1 | 4 | 129.7 | 54.7 | 33.8 | 48.7 |
| 1 | 5 | 151.5 | 75.2 | 71.8 | 75.6 |
| 4 | 6 | 144.2 | 57.0 | 33.9 | 46.7 |

With four vCPUs the medians were 142.0, 51.8, 34.6 and 47.7 ms.
The first serial pass was consistently slower than the last one.
Comparing only the first two passes would overstate the benefit
of concurrency. The last parallel pass finished sooner than the
last serial pass even at one vCPU. The host renderers and the GPU
can run while a guest thread waits. These six boots show overlap
and substantial variation with pass order. They do not establish
linear scaling with the guest CPU count.

### Sizing the Debian root filesystem

Run the [4 GiB build](gpu-bare-metal.md#ディスク容量の指定) with the
same graphics cache as the default disk. The test disk SHA-256 was
`7affa5cd05d3b0ff2dafc3ac023ec5ff7fe7679f7ccc58c04f273523b9ce1fd7`.
Both builds had the same Debian manifest, 4 KiB blocks and 22,305
allocated inodes. Free space below is the number of unallocated
ext2 blocks after assembly. Package updates can change this figure.

| `--size-mib` | Root sectors | Image bytes | Allocated blocks | Free GiB |
| ---: | ---: | ---: | ---: | ---: |
| 2048 | 4,194,304 | 2,215,657,984 | 231,346 | 1.12 |
| 4096 | 8,388,608 | 4,363,141,632 | 233,458 | 3.11 |

The 4 GiB disk passed GPT verification and the read-only FAT and
ext2 checks. The USB boot at four vCPUs passed the interactive
Intel test including fdinfo, timestamp, six synchronization validation
instances and return to native Vulkan. One vCPU with standard VGA
passed the framebuffer check and the software Vulkan and Zink tests
without a render node. The same disk was used for both boots.

## Release boot and Debian cross-checks

The [v0.12.0 release](https://github.com/horizon2038/Nanami/releases/tag/v0.12.0)
points to `3cd8b6a9`. We downloaded both archives and verified the public
digests, inner checksum files and submodule revisions. Neither standard
image contains Debian. On x86_64 the published image reached shell input
on KVM with one and four vCPUs for USB and VirtIO VGA, AHCI and standard
VGA, and VirtIO Block and VirtIO VGA. It reached Honoka under TCG with
both CPU counts. The published AArch64 image stopped during Alpha
bootstrap, as did v0.11.2. The [diagnosis and boot tests](../tests/native-performance/bootstrap-frame-hash.md#permanent-4-kib-mappings-at-boot)
cover the userland fix and the affected 4 KiB page path. The original
release assets remain unchanged.

An offline build with that fix produced a 2048 MiB Debian root with
the same SHA-256 as before the Alpha change
(`d07e312ff1c07c01390eefa5bfff7a9cae5da287ec49f7396b23018348263fec`).
The Alpha change is in the EFI partition. The same disk booted over
USB with 1 and 4 vCPUs and the default Debian bundle on each path.

* Standard VGA had no render node. The Vulkan and Zink tests explicitly
  required Lavapipe and returned to Nanami.
* QEMU 10.0.13 with Debian virglrenderer and virgl-server 1.1.0-2 used
  Intel N150 through VirtIO Venus. The console tests checked the expected
  local counter rejection, forwarded fdinfo and device timestamps. Four
  distinct i915 clients per boot accumulated 27.77 to 35.40 ms of engine
  time each. Honoka and a subsequent native Vulkan run had independent
  positive deltas. Host validation layers were off in this regression run.

After [adding disk sizes to the manifest](../thirdparty/debian/README.md#choose-a-disk-size),
a separate 4096 MiB rebuild reported 4,363,141,632 bytes. The root size
matched the GPT sector count and the disk size matched the file length.
Both builds passed GPT, FAT, ext2, EFI and graphics payload checks.
These virtual-machine boots do not qualify the direct Intel driver on
a Core i3-8100.

### Space visible in Debian after reboot

On QEMU 10.0.13 with KVM, use an empty qcow2 overlay over each raw
disk. Boot the regular Debian console on USB with four vCPUs and save
`df -k /` and `stat -f /` in a file under `/root`. Append a marker,
run `sync` and exit. Reuse the same overlay with one vCPU and AHCI,
check the marker and append the second `df -k /` result. The root
filesystem also contains Nanami's files.

| Root MiB | Total KiB | Available KiB on USB | Available KiB after reboot |
| ---: | ---: | ---: | ---: |
| 2048 | 2,097,152 | 1,171,760 | 1,171,756 |
| 4096 | 4,194,304 | 3,260,464 | 3,260,460 |

The 2 GiB disk was the [original interactive build](#interactive-disk-at-3b779ba5).
The 4 GiB build with the Alpha fix had SHA-256
`ed7e60b199296e73d9aae79f13ccc9db1d80c2eae0c4f1c0ded21efaa2ddd74e`.
The marker and both samples were present after shutting down QEMU.
The saved free block counts agreed with the ext2 superblocks. Both
overlays passed `qemu-img check` and their root partitions passed
`e2fsck -fn`.

A separate 8,000,000,000-byte overlay on the 4 GiB disk also retained
the file across two USB boots. Both found 8,388,608 sectors starting at
LBA 133120. Debian's `df -h /` rounded the available space to 3.2G
and reported a total size of 4.0G. The extra space remained unallocated.
The test used OVMF and virtual 512-byte sectors. Physical USB firmware
and boot behavior still need testing.

### Preparing v0.12.1

The [standard image checks](https://github.com/horizon2038/Nanami/actions/runs/52089305160)
on `19f4276c` booted both architectures with one and four vCPUs.
On the local host, 12 consecutive four-vCPU runs passed on the
AArch64 image with the updated Alpha and the original kernel and
root disk. The AArch64 service list is headless.

Rebuild the Debian disks with `disk --offline --builder docker`,
a populated cache and a fresh output directory per size. Changing
the version to 0.12.1 changed the embedded Booter, which includes
Alpha. The local A9N executable, EFI loader and ext2 contents were
identical to the preceding builds at the corresponding sizes.

| Root MiB | SHA-256 of local disk | SHA-256 of ext2 partition |
| ---: | --- | --- |
| 2048 | `6163628317766d71f3f12843cdf918e8acce623609412988a15086b416637407` | `d07e312ff1c07c01390eefa5bfff7a9cae5da287ec49f7396b23018348263fec` |
| 4096 | `c4beaf9da2b9844b4cc5fffbf2c7ddb63e7a37538669bfe10ad1a6acbc82e540` | `73710ba754d22c3c1f99d75b14035c41973c765e3e4a08f8e99be5ee9fd6e4f8` |

Both passed GPT, FAT, ext2 and graphics payload checks. Each booted
on KVM over USB, AHCI and VirtIO Block with one and four vCPUs.
All 12 serial logs reported v0.12.1, LBA 133120 and the expected root
sector count. The emulated CPU models were Broadwell-v4 for one vCPU
and Skylake-Client-v4 for four. This exercises the CPU and storage
paths. It provides no evidence of a physical Broadwell or Skylake GPU.

During a separate four-vCPU rerun of the previous disk, the Debian
sharing checks passed but the native command after the compositor
query lost its first key. The screen showed the first character
before the exit status of `nanami-info` and the remaining command at
the next prompt. The test now requires a fresh cursor transition after
each compositor query. The 4 GiB disk above passed the sharing and
timeline tests, native Vulkan after Debian and nine host synchronization
validation instances at each CPU count. The host was the Intel N150
using VirtIO Venus with Debian's 1.1.0-2 renderer and validation layer
1.4.309. Hardware qualification on the i3-8100 remains open.

### GLX on display-only Debian systems

After v0.12.1, the unified Xfce profile keeps GLX available when
`/dev/dri/renderD128` is absent. The same disk selects a GPU through
DRM if a render service exists. Only the optional DRI3 configuration
needs a render node. The basic image still uses the KMS-only module
list. See [the interactive checks](../thirdparty/debian/README.md)
and [the physical system guide](gpu-bare-metal.md#gpu-を使えない場合も-debian-を試す).

On standard VGA, the 2048 MiB v0.12.1 disk at 3ecde976 reached Xfce
and passed offscreen CPU pixel checks. Yet glxinfo found no RGB GLX
visual or FBConfig, and glxgears exited with status 1. The fallback in
`/init` removed the GLX setting together with the Venus and Zink
overrides. The following results use the updated profile.

| Root MiB | SHA-256 of local disk |
| ---: | --- |
| 2048 | `aa0f44d4aa1d7b8e8ed546e5475f9c3f50e654d1a3a868372c708ab91d58ca53` |
| 4096 | `5bbd4db35830f3aa6c60075dd22eb192b68181098d84d53dfaacd7451f8101b5` |

Both disks passed GPT, FAT and ext2 checks and booted on USB, AHCI and
VirtIO Block at one and four vCPUs. The EFI application, A9N binary,
`init.elf` and graphics payload digests matched v0.12.1. One interleaved
VirtIO Block record required a repeat to read the complete root extent.

* A VGA run on the smaller disk at both CPU counts saved glxinfo and
  vkcube output to separate temporary overlays. Mesa 25.0.7 reported
  OpenGL 4.5 on llvmpipe with `Accelerated: no` and the Vulkan device
  was llvmpipe with `type: Cpu`.
* On the larger disk, `--interactive-framebuffer` with `--debian-desktop
  --interactive-apps --default-bundles` verified the renderer names,
  three changing frames each for glxgears and vkcube, both exits and
  logout. This covered VGA and display-only VirtIO at each CPU count.
  The four console controls with `--interactive-software` passed the
  offscreen Lavapipe and Zink readbacks. No render service was bound.
* One four-vCPU VirtIO run timed out before the desktop launch. The
  shell font message had interleaved with Honoka's display record.
  Matching the complete record within a bounded burst recognized all
  35 saved display logs, including this one, and rejected the opposite
  display type in every case. A fresh boot passed the full check.
* A separate `disk --with-tests` build at 2048 MiB passed the networked
  Xfce tests at both CPU counts with and without a forwarded Intel GPU.
  This covers a signed package index update, fastfetch installation and
  reinstall, Thunar, settings, the terminal, keyboard, pointer and
  cleanup. Xorg initialized DRISWRAST on the software path. Both GPU
  runs also required Vulkan, EGL and GLX pixels, positive i915 render
  time on independent clients and seven host synchronization validation
  instances per boot.

The extra v0.12.1 validation run of the [stock applications](#stock-xfce-applications)
with Debian's 1.1.0-2 host renderer reproduced the ten Zink warnings
and one vkcube VUID 02728 at each CPU count. Both functional checks
finished and both strict checks failed. The display-only profile
change does not modify the forwarded GPU renderer.

On the 4096 MiB disk the five forwarded Intel checks below ran at
both CPU counts. A client counts once per distinct pair of process
and DRM client IDs with a positive increase in i915 render time at
0000:00:02.0. This includes the compositor and the native renderer
after Debian exited. All ten boots returned to the shell.

| Additional interactive options | Clients per boot | Validation instances per boot |
| --- | ---: | ---: |
| Desktop GLX and timestamps | 6 | 8 |
| Desktop GLX and applications | 7 | Off |
| Console fdinfo and timestamps | 6 | 6 |
| Console sharing and timeline | 7 | 9 |
| Console command recording and transfer | 7 | 7 |

The 66 clients used ANV on the Intel N150 through VirtIO Venus. All
60 validation instances on the eight instrumented boots passed with
the 1.1.0-2 host renderer and layer 1.4.309. In the two application
boots glxgears and vkcube each showed three changing frames with their
own increasing engine counters. The console fdinfo control rejected a
claim of local GPU work with exit status 79 on both runs. These are
functional tests, with possible concurrent load on the host.

Four additional Xfce boots used the same 4096 MiB disk without a
render node. Each of VGA and VirtIO 2D ran with one and four vCPUs.
The `--interactive-software` checks exercised Vulkan on Lavapipe and
Zink over Lavapipe through EGL and GLX. Each check required a successful
application exit after framebuffer and X11 pixel comparison, plus a
visible triangle in an independent capture of the entire display.
All twelve triangles appeared and disappeared in sequence. Two boots
also ran the stock demos before selecting Zink. Those boots and the
four application-only boots gave six successful software motion checks
for each demo. None of these figures count towards hardware coverage.

### Measuring the cost of software GLX

A single Intel N150 ran one KVM guest at a time. Compare the 4096 MiB
v0.12.1 disk (A, no GLX visuals on VGA) with the corrected disk (B).
Both booted from USB with 4 GiB RAM, standard VGA and no render node.
The guest disk and firmware variables started fresh each time. Host
page caches were left in place. There were no other local test VMs or
builds. The order was A B B A A B with one vCPU, B A A B B A with four.
For each run, substitute the corresponding image and CPU count.

```sh
python3 -B tests/negoto/qemu-smoke.py --debian-desktop --default-bundles \
    --interactive-framebuffer vga --host-process-stats --image "$image" \
    --storage usb --accel kvm --smp "$cpus" --timeout 155
```

The runner saves `xfce-startup.json` with five Linux process snapshots.
Both stream and desktop measurements start when the keyboard helper
returns from typing the launch command, about 130 ms after sending
Enter. The stream measurement ends on observing Honoka's 1280 × 720
image stream in the serial log. The desktop measurement ends after the
Xfce wallpaper settles. The terminal measurement is independent, from
Ctrl+Alt+T to a settled terminal. Visual observations include a two-second
settling test, host capture and 200 ms polling. These times
exclude firmware and Nanami boot.

The table reports seconds, medians of three boots, and the range for
desktop wall time. Wall time uses the outer snapshot bounds. CPU time
is QEMU user plus system time up to the desktop observation. The guest
column is the part already included in user time. All process counters
used 100 ticks per second and were checked for monotonicity and stable
process identity.

| vCPUs | Disk | Stream | Desktop (range) | QEMU CPU | Of which guest | Terminal |
| ---: | :--- | ---: | ---: | ---: | ---: | ---: |
| 1 | A | 0.407 | 9.767 (9.520–9.779) | 8.68 | 4.03 | 4.106 |
| 1 | B | 2.428 | 11.542 (11.432–11.766) | 10.81 | 4.71 | 3.950 |
| 4 | A | 0.409 | 8.286 (8.116–8.345) | 12.88 | 5.47 | 3.921 |
| 4 | B | 2.838 | 10.745 (10.632–10.861) | 15.83 | 6.56 | 4.155 |

Enabling software GLX added 1.78 seconds (18%) to median desktop
startup on one vCPU and 2.46 seconds (30%) on four. At both CPU
counts most of the extra time elapsed before the first image stream
record. The terminal ranges overlapped. Xorg's log in the separate
networked tests showed 3.02 and 3.28 seconds from starting the GLX
extension to initializing the DRISWRAST provider, under concurrent
load. Those two observations are outside this timing series.

Four separate diagnostic boots enabled QEMU's `blk_co_preadv` trace
from just before typing the command through the settled desktop. The
sum of request lengths and number of trace records matched the changes
in `rd_bytes` and `rd_operations` for `disk` in `info blockstats`.
These include startup reads during the 130 ms after Enter. Trace
overhead is excluded from the timings above.

| vCPUs | Disk | MiB read | Read requests | 64 KiB reads |
| ---: | :--- | ---: | ---: | ---: |
| 1 | A | 62.852 | 1,976 | 774 |
| 1 | B | 259.195 | 5,238 | 3,873 |
| 4 | A | 62.855 | 1,977 | 774 |
| 4 | B | 259.195 | 5,238 | 3,873 |

For each file, match the read offsets to its data blocks from
`debugfs stat` after adding the 65 MiB partition offset. The two B
boots each read all 31,659 blocks of LLVM 19.1, 10,393 of Gallium
25.0.7 and 6,776 of Z3 exactly once. Neither A boot read those
blocks. At 4 KiB per block this accounts for 190.73 MiB or 97% of
the additional bytes. A larger cache for repeat reads would not
remove this initial load. The byte counts do not apportion elapsed
time between I/O, mapping, linking and GLX initialization.

### Testing the Intel drivers with the regular Debian build dependencies

Use the [Debian test procedure](../thirdparty/debian/README.md#intel-gpu-profiles)
with `disk --with-tests --intel-observer`. This is a negative control.
The observer compiles shaders and records batches without submitting
them to a GPU. It has a separate service name. Only the test build
routes Alter's render discovery to that name. The `graphics` feature
on the helper reuses the Intel and Venus component recipes, including
when all the amd64 dependencies have already been built on Linux.
Manual custom driver builds keep their explicit archive settings.

The Linux x86_64 check used the Docker builder's cache offline. The
2048 MiB test disk had SHA-256
`d8f2ec753544dfd26fbb654622713868741269259bd852ba47688caf6b00b9e8`.
Both service binaries in the ext2 image matched their local ELFs.
The desktop autostart entry, `negoto-smoke` and `intel-icd-check`
were present. Guest ICD and checker hashes matched the interactive disk.

After building the test disk, a fresh 4096 MiB interactive build
inherited `NANAMI_INTEL_TEST_OBSERVER=1` from the shell. The builder
cleared the setting. Neither the Linux nor the FreeBSD adapter
contained the test service name. There was no observer executable,
smoke helper or test autostart. The manifest, entire ext2 partition,
EFI loader, kernel and init matched the preceding interactive build.
Of the 4,363,141,632 disk bytes, only 60 changed, all in FAT creation
and modification timestamps in twelve directory entries. Use the
checksum generated with each disk.

All eight USB boots on KVM repeated the
[earlier negative controls](#rejecting-the-no-execution-intel-renderer)
with the same batch, release and memory counts. ANV Gen9 and HasVK Gen8
each ran the console and Xfce with one and four vCPUs. The four
console boots rejected both Vulkan and EGL pixels and checked the
abandoned fence and surviving peer. The four desktop boots independently
rejected Vulkan, EGL and GLX pixels, then passed the network, input
and logout checks. This gives 20 rejected draws in total. Live render
pages returned to zero on every boot. No physical GPU was used.
