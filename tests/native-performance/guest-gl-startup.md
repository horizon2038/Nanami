# Guest GL initialization: bounded callsite diagnosis

This is host-only diagnostic tooling, not a runtime performance fix. Kernel,
ABI, Alpha, Alter and the shipped Debian profile are unchanged by this work.
There is no demonstrated practical-hardware performance improvement here.

## Opt-in sampler

`tcg-callsite.h` is compiled only with `NANAMI_TCG_CALLSITE`. Its caller must
supply an explicitly verified `NANAMI_CALLSITE_PC`; an optional second PC uses
`NANAMI_CALLSITE_PC2`. Default `tcg-profile.c` builds contain no sampling hooks.
These are x86_64 memset-entry diagnostics, not a general call-stack unwinder.
The callback checks the actual first instruction bytes `c5 f9 6e c6` before
registration; that check alone is not proof of an entire function's identity.

During the parent capture's ACTIVE phase, the first 128 matching entries with
RDX >= 65,536 record RDI/RSI/RDX/RSP/RBP/CR3/FS_BASE and an optional eight-byte
stack return address. Register and memory access is read-only. Missing or
short reads remain explicitly invalid; values are not inferred. Once full,
no further register/memory reads occur. Saturated counters set an overflow
flag. Comment rows preserve the existing profile reader's CSV compatibility.

This is a biased, bounded sample, not CPU accounting, an exact copy-byte total
or a PID trace. CR3 and FS_BASE are context observations, not authoritative
process attribution. Stack returns can involve tail calls and stale debug
reads; exact ELF and call-instruction evidence is required independently.

Model tests cover phase gating, both configured PCs, signature/address
mismatches, minimum length, short/failed register and memory reads, invalid
CPU, the sampling bound, no reads after the bound, counter overflow and export.
The same suite includes the existing parent profiler tests. Default builds
and ASan/UBSan runs are checked separately.

## Exact guest evidence

Evidence and owned runners live under `out/vm-peers-8t4X3i/callsite-*`.
Three separate diagnostic snapshot VMs finish HTTP/JS/title, HTTPS, EWMH
replies and cleanup with zero producer status. Each restores the original
three-launch script before releasing the owned image. No user image or USB
is opened for writes. No instrumented elapsed time is a normal-build result.

| Input | Identity |
| --- | --- |
| Kernel SHA-256 | `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887` |
| Alpha SHA-256 | `f4ef37df11c58ad3d391ccdc3d8ca005531572e152293191418ee5ea3bf02e81` |
| Booter SHA-256 | `88b46ff1b89041982fa3ff748454920376ed4b096f2221391c7850dd217999c3` |
| Normal Alter SHA-256 | `421f346d56d9a1fb75228a94a3eadb187169f61fca595a6f1ec0f15e335ed33e` |
| Custom diagnostic plugin SHA-256 | `acb2ac56b173036a2f08c65910c39650040ba3526882b1b030013fec191636e8` |
| Guest libc SHA-256 | `cc7377e8816cefadbb4ee083f5387f67a4a883d90bc273160842a6ac075af662` |
| Guest Gallium Build ID | `f34ab849e878d8ffbbb15533a597ca31ebd583ec` |

The actual plugin uses PCs `0x1006104c0` and `0x100610450`, verified against
the captured guest libc, not arbitrary symbol addresses. Both current test
models and the native plugin use the installed QEMU plugin API header.
The parent translation table reaches its 131,072-entry capacity (the maps
capture reports 503,293 dropped translations during the phase). Its rows
are therefore incomplete diagnostic weights, not a whole-guest instruction
distribution. Entry hooks are installed independently before table admission;
the separate sample bound/overflow/read-validity fields still need checking.

All three captures fill the 128-row bound without counter overflow or RDX
read failure. Their entries/after-limit counts are 171,788/153,014,
148,986/131,072 and 142,237/123,564. After-limit counts include every later
matching entry, not necessarily only large requests. All retained samples
have validity mask `ff` and RSI zero; the common requested length is `0x23a18`.
They do not establish a total amount of unique memory written.

The maps capture identifies a Gallium-shaped PT_LOAD layout at bias
`0x237fe00000`. Its common observed return `0x238057718d` resolves to ELF
offset `0x77718d`. Exact Build-ID-matched Debian debuginfo identifies
`ureg_create_with_screen` at `src/gallium/auxiliary/tgsi/tgsi_ureg.c:2241`.
Disassembly independently shows a `calloc(1, 0x23a10)` call returning there;
libc's rounded zero length agrees with the samples. Other observed offsets
resolve to `draw_llvm_create` (`0x7b1c3a`) and `lp_scene_create` (`0x87f380`).
The nearest exported symbol is not used as the function name. Guest procfs
currently omits file paths/offsets for these VMAs, so VMA size or a CR3 alone
is not treated as conclusive ELF/PID identification.

## Confirmed compatibility gap, not yet a measured cause

The separate Mesa-verbose run reports DRI3/DRI2 failures, falls back to
surfaceless swrast without DRM, and finally reports that GTK has no usable
GL implementation. The shipped Xorg profile explicitly disables GLX.

The guest shader-cache index is exactly 1,310,728 bytes (`0x140008`). Actual
Gallium `disk_cache_mmap_cache_index` disassembly requests
`mmap(NULL, 0x140008, PROT_READ|PROT_WRITE, MAP_SHARED, fd, 0)` at offset
`0x56c571`. This matches the Alter failure log; `memfd::map_read_file` rejects
ordinary-file writable shared mappings with EOPNOTSUPP. The mapping gap is
real, but its contribution to cold/warm browser latency is not quantified.

Removing that rejection or returning a private copy would be incorrect.
Writable aliases must remain coherent with native file reads/writes, other
mappings, fork, close, unmap, sync, truncate, unlink and storage freeze. The
current VFS read-page provider has separate RAM aliases updated by native
writes; writes through those aliases do not currently update the block cache.
Those lifetime/writeback requirements must precede any enabling change.

## Rejected environment-only ablation

Four uninstrumented snapshot VMs use normal / `GDK_DEBUG=nogl` / `nogl` /
normal ordering, three launches each. Only the owned guest session script is
changed between terminal producers; the original script is restored and its
SHA-256 read back as
`17c6c208af0f5c0e401d3fcf52912fd4f5dc3f5c369df6704146c1e6bccfb420`.
No profiler, host build/test or second VM overlaps the elapsed measurements.
Every launch passes the original functional endpoints and child cleanup.

| Median endpoint | Normal | Diagnostic environment |
| --- | ---: | ---: |
| Window, six observations each | 5463.4425 ms | 5509.6310 ms |
| Document/JS title, six each | 10770.2265 ms | 10775.7195 ms |
| HTTPS after navigation, six each | 1508.5935 ms | 1508.8045 ms |
| Loaded EWMH reply, sixty each | 3.5520 ms | 4.0645 ms |

Raw samples are in `callsite-ablation-{baseline,candidate}-{a,b}.log` and
`callsite-ablation-analysis.json`. The same GTK GL initialization warning is
still present in **all six** environment-candidate launches, and their serial
logs still contain the rejected shader-index mapping. The manipulation has
not been shown to remove the measured GL-initialization path. These numbers
do not isolate GL's cost, prove that GL is cheap, or establish a speedup.
The environment setting is not shipped as an optimization or workaround.
GTK documents `nogl` under
[its debugging options](https://docs.gtk.org/gtk3/running.html), whose
availability depends on how GTK was built.

## Software GLX feasibility pilot

One further uninstrumented snapshot changes only the owned Xorg configuration
from `Disable "glx"` to `Load "glx"`, retaining modesetting's
`AccelMethod "none"`. The producer exits zero and HTTP/JS/title, HTTPS, EWMH
and cleanup checks pass. The Xorg log reports that the screen is not DRI2
capable, then initializes swrast and the DRISWRAST GL provider. This run no
longer prints the earlier GTK GL initialization warning. A dedicated GL
context/render/readback test was not performed, so the log and browser checks
are not presented as full GL compatibility validation.

The single cold launch takes 7717.707 ms to map its window, 16508.519 ms to
reach the document title and 1934.101 ms for subsequent HTTPS navigation.
This is a feasibility pilot, not an interleaved performance comparison, and
does not justify shipping the configuration as an optimization. Shader-cache
write mappings still fail with EOPNOTSUPP. The original Xorg configuration
and session are restored with byte-for-byte readback after the producer exits;
the configuration's original permission mode is retained. See
`callsite-glx-{pilot,producer}.log` and its owned restore runner.

## Storage discipline

After all related producers terminate and their results are collected, remove
the rejected JavaScriptCore extraction/symbol listing and three completed host
test executables. The five owned generated files used 32,716 allocated KiB
(about 32 MiB); pre-deletion hashes/ownership checks are recorded in
`callsite-cleanup.txt`. They are reproducible. Retain the Gallium/debug evidence,
raw captures, current/previous normal executables and the single test image.
User images, USB data and recovery files are untouched.
