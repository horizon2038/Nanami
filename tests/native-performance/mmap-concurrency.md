# File-mmap head-of-line blocking and continuation gate

This is evidence for the next user-level architectural change, **not** a
production browser-speedup claim. Production runtime sources remain identical
to `dad1a66`; the exploratory generic poll helper was withdrawn. The Kernel,
A9N ABI, Alpha, Booter, cache budget, guest packages and standard image contents
are unchanged. The existing three owned test images are reused.

The sections below preserve the original `dad1a66` diagnosis/probe results.
The subsequent integrated implementation and new measurements are documented
in [deferred-file-mmap.md](deferred-file-mmap.md).

## Isolate service latency from rendering

`tests/alter-linux/mmap-latency.c` is an integer-only Linux ABI fixture. One
task maps a sparse ELF-shaped file while an independent fork sibling records
progress intervals consisting of getpid and monotonic-clock requests. It
uses pipe handshakes and one shared control page, not GTK, downloads, a fixed
sleep or a timer-polling workaround.

Clock timestamps are continuous: a newly bracketed measurement could hide a
wait in its opening clock request. Measurement starts before waking the mapper
and always records a first interval, even if the mapper finishes first. The
mapper waits for the observer's acknowledgement before validation faults and
whole-range munmap, keeping those later operations outside the interval.
These are service-clock elapsed observations, not CPU accounting, rendered
frames or a guarantee about scheduling after the final clock reply.

The fixture checks sparse data, markers, partial EOF-page zeroes and release.
For a 96-MiB-plus-17-byte file, larger than the unchanged 64-MiB snapshot
budget, it compares a whole private mmap with a PROT_NONE reservation filled
by 2-MiB-aligned fixed private file mappings. Both initialize all file bytes;
the latter bounds useful service work between opportunities for another task
to issue a request. It is an **experiment**, not an APT/browser workaround.
The balanced sequence is whole/pieces/pieces/whole, then
pieces/whole/whole/pieces. Smaller files provide ordinary cold/repeat controls.

Build with the existing freestanding x86_64 Clang fixture flags and
`tests/alter-linux/signals-x86_64.S`; no libc or SIMD is used. Tests run in
four-CPU, 4-GiB x86_64 TCG/AHCI snapshot VMs without a concurrent host build,
test, profiler or VM. No user image or USB device is opened.

| Measured executable | SHA-256 |
| --- | --- |
| Unchanged Kernel | `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887` |
| Same Booter/Alpha embedding | `b2dbf6c22e841df40fa006302b41ad8a76d10372c5561486e5bb3aea29ab7fe6` |
| Production Alter, restored byte for byte | `46b8f795ebd628d1e024bd984a88f6387a4625032167bc84cff1e2fb9a8ba452` |
| Final mmap-latency fixture | `31968b5d22b58a1be9f372da4bae3c2e0addee5f8f248dce882f20e4728ff998` |

The first corrected full-map trial observes 32-MiB mapping/observer maxima of
82.659/82.813 ms and 96-MiB mapping/observer maxima of 170.977/171.182 ms.
Those exploratory observations motivated bounded work. Use the final balanced
logs for comparisons: an initial pilot omitted time queued in its opening
clock, and an earlier balanced pilot allowed munmap to overlap the last sample.
Their raw logs are retained, not silently mixed into final measurements.

Two final VMs run the balanced sequence (eight measurements per mode overall).
Both complete all data and cleanup checks. These are two small fixture trials,
not independent browser/hardware performance samples.

| Observation | Whole mmap | 2-MiB pieces |
| --- | ---: | ---: |
| Median mapper elapsed | 146.798 ms | 139.462 ms |
| Median of each run's longest observer interval | 146.899 ms | 6.7195 ms |
| Range of those longest observer intervals | 144.101–186.772 ms | 6.182–7.300 ms |
| Observer progress intervals per mapping | 2–3 | 27–43 |

All mapper elapsed observations, in within-mode run order:

- Whole: 182.403 / 144.854 / 144.154 / 144.538 / 186.717 / 146.256 / 147.340 / 147.849 ms.
- Pieces: 139.110 / 140.780 / 138.935 / 137.170 / 139.452 / 142.326 / 142.315 / 139.472 ms.

All longest observer intervals:

- Whole: 182.614 / 145.123 / 144.101 / 144.957 / 186.772 / 146.514 / 147.284 / 148.026 ms.
- Pieces: 6.623 / 6.462 / 6.562 / 6.816 / 6.182 / 7.282 / 7.205 / 7.300 ms.

Idle controls have 512 intervals per VM, averaging 0.124/0.129 ms, with maxima
0.667/0.872 ms. Thus a complete synchronous mapping can delay independent
service requests for approximately its own duration. Bounded work creates
progress opportunities without trading away total throughput in these sparse
fixtures. This is not a proof of disk bandwidth, GUI input-to-paint latency,
statistical significance, or that no other source of stalls exists.

## Native queued-continuation gate

The opt-in runtime example `continuation-probe` demonstrates a mechanism that
does not require ambiguous nonblocking receive. A native helper submits one
normal WORK Call at a time; the parent performs one bounded source construction
and release, then replies. The helper rejoins the ordinary IPC queue when
there is more work. A separate observer submits PING Calls to the same parent.

An unbound dedicated notification port wakes an idle helper. Unlike a PCB-bound
notification, a wake arriving before the final Work reply cannot interrupt
that Call/reply exchange; it stays pending until the helper waits. The helper
sleeps with no work, and its shutdown uses the same lossless wake path. There
is no busy-wait, fixed wait or Kernel polling. The parent owns and reaps both
children, and each temporary source is released before the next step.

The native run passes 48 two-MiB initialization/release steps (96 MiB), 82 PING
replies, all 48 observed progress transitions and 77 PINGs while work remains.
The exact probe ELF is
`45be4e1eded6afca5114b2d002ca71411506a284ad36c15177ac64a9aa5a0588`.
The example builds for x86_64 and AArch64; only x86_64 runs here.
Its standalone Cargo workspace generates a disposable lock on the first
offline build; do not require `--locked` before that lock exists.

This fixture starts helpers by editing only the entry in an owned read window
of its exact injected ELF. It never writes that file. It is not a production
worker loader: a versioned export or a small embedded worker image is needed
instead of assuming that a hot-replaced executable shares runtime addresses.
The gate proves queue interleaving and helper wake/shutdown, not original Linux
fault completion, signal/cancellation, shared-VM barriers or retained-FD lifetime.

## Rejected generic poll

The tentative runtime helper treated `TryAgain` as an empty queue. Six mock
tests passed that model, but a native probe contradicted it: empty nonblocking
Receive returned success, retaining the input 237-word header (`0x1da`) and
leaving identifiers unsuitable as a receipt marker. The ordinary zero-word
probe was misdecoded as a request. Read-only inspection of the receive path
agrees with the observed unchanged-header success; no Kernel edit is made.

Treating zero-length messages as empty instead would conflate legitimate
normal messages with no receipt. The helper and its mock-only tests were
therefore removed, not enabled behind a performance flag. The original blocking
runtime and its 25 IPC tests are restored and pass. The 3,171-test exploratory
suite includes those six withdrawn cases; it is not a claim of six additional
final production regressions. Prior unchanged production validation remains
3,165 passed / 25 intentionally ignored across 171 targets.

Evidence is under `out/vm-peers-8t4X3i/`: `mmap-*` and `continuation-*` logs,
frozen fixtures, preparation scripts and exact private temporary-log paths.
No production request scheduling is changed by this evidence commit. Practical
hardware performance and commercial-OS parity remain unproven.
