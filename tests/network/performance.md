# HTTP throughput follow-up

## Asynchronous packet queues / ACK piggyback / ingress credit (2026-11-14)

The requested **100,000 HTTP requests/s target remains unmet**. These are
software-emulated QEMU results, not physical I211 throughput. The change is
entirely in userspace; Kernel/HAL, memory attributes, NIC PHY initialization
and interrupt moderation are unchanged. The previous and candidate images
contain the identical Kernel ELF hash recorded below.

The next profile of the earlier batched implementation recorded 347 network
service requests but 2,596 NIC send and 2,423 NIC receive RPCs during a
10,000-request diagnostic. The candidate removes these packet-data RPCs:

- Negotiate two coherent CPU SPSC packet queues with the Intel provider.
  Each direction has 128 fixed slots; 32-bit wrapping producer/consumer indices
  live on separate cache lines. Release publication/acquire consumption,
  checked lengths/spans, exact prefix reclamation and immutable ownership
  prevent reuse before the other endpoint has finished. The shared mapping
  grows from 128 KiB to 1 MiB; private pinned DMA sizes remain unchanged.
- Transfer ownership with notifications, not reply/wait IPCs. A full DMA ring
  retains software TX and arms a 1-ms retry. A full shared RX queue retains
  DMA completions. Partial consumers always return credit notifications;
  outstanding suffixes are re-notified. Up to 128 contiguous packets share
  one RX/TX tail update. Hardware rearm is gated by the owned-IRQ/maintenance
  badge mask; combined badges and physical-GSI/software-bit overlap are
  handled conservatively rather than treating a software bit as exclusive.
- Keep legacy packet RPCs for unnegotiated providers/virtio. Negotiation is
  versioned, SHM-owner-only and idempotent, and forbids mixed scalar data I/O
  afterwards. Software TX purge and RX discard have synchronous reload,
  port-change and link-down boundaries. Uncertain progress is fail-stop.
- Piggyback one in-order data ACK on an application response, following
  [RFC 9293 section 3.8.6.3](https://www.rfc-editor.org/rfc/rfc9293.html#section-3.8.6.3).
  The <=40-ms service timer independently flushes pending ACKs. Every second
  segment, duplicates/out-of-order data, gap fills, FIN and zero-window events
  retain immediate ACKs. No timer means immediate ACKs. Failed submissions
  retain pending state; successful piggyback/reset clears it.
- Reserve control-response capacity **before dequeuing RX**. Code review found
  that consuming SYNs with a full retained TX queue could ignore SYN-ACK
  backpressure and rely on client retransmission. The earlier candidate's
  100,000-request capture had 22 repeated SYNs and a 5.6-second handshake tail,
  consistent with that failure path, despite zero failed requests. The final
  candidate stops at the unconsumed RX prefix until TX credit returns.

### Repeated uninstrumented comparison

Same four-CPU QEMU/igb/disconnected e1000e/delayed-link setup, SLIRP workaround,
363-byte body, **no Keep-Alive**, and captured packets as in the previous stage.
Fresh VMs run sequentially; no builds run during the paired timings.

| Sample | Requests | Concurrency | RPS | Failed | Longest request |
| --- | ---: | ---: | ---: | ---: | ---: |
| Earlier final batched image | 100,000 | 100 | 5,867.33 | 0 | 148 ms |
| Asynchronous + ACK + credit, first long run | 100,000 | 100 | 8,247.10 | 0 | 74 ms |
| Paired control, earlier batched image | 100,000 | 100 | 6,496.11 | 0 | 43 ms |
| Paired candidate, asynchronous + ACK + credit | 100,000 | 100 | 9,025.79 | 0 | 48 ms |
| Candidate, higher concurrency | 10,000 | 1,000 | 6,487.85 | 0 | 1,110 ms |

The new paired sample improves throughput by about 39%; the 8,247/9,026
variation is retained, not replaced by the best score. The two concurrency-100
candidate captures have zero repeated SYN/first-GET packets and zero QEMU
RX-exhaustion trace events. The paired candidate's first handshake maximum
is 9.9 ms and first-request-to-response maximum 13.9 ms. These are capture
spans, not full ApacheBench latency. The concurrency-1000 sample used explicit
pre/post diagnostics (an extra process changes placement) and has zero guest
SYN/GET repeats/exhaustion events; its longer host-side latency is not erased
by the concurrency-100 results. No hardware or 100k-RPS acceptance is claimed.

A separate one-CPU topology diagnostic completes 10,000 requests at concurrency
100, 7,458 RPS and zero failures. It does not outperform the four-CPU candidate
and does not establish a Kernel/IPI defect. No affinity pinning or scheduler
policy change follows from this sample (`http-async-credit-one-core.log`).

Validation: 189 selected production-code tests pass in Release and ASan, plus
four pcap tests. Concurrent host endpoints transfer 100,000 packets with full,
wraparound, prefix and malformed-metadata cases. A TSan build was attempted,
but its executable faults before even `--list`; no TSan validation is claimed.
ARM net-server/http-server compile and link; ARM is compile-only coverage.
QEMU passes manual settings while DHCP is disconnected, save-only drafts,
reload/cold-reboot persistence/DHCP restoration, IRQ-shared e1000e timer mode,
1-CPU virtio, and byte-exact approximately 209-KiB serving on port 8080.
The first IRQ-shared runner was interrupted after an interleaved serial word
prevented its readiness match; the retry accepts the explicit IRQ-denied
timer-fallback diagnostic and completes. Neither the failure nor retry is a
throughput comparison.
An earlier async prototype also failed configuration bootstrap because its
new doorbell occupied the settings VFS slot. The final implementation uses a
separate slot 25, with an explicit regression assertion and the cold-persistence
test above; that failed prototype is not included as a throughput sample.

Candidate image: `out/hardware/http-async-credit.img`. The previous
`http-perf.img` remains untouched for comparison. Logs are
`out/hardware/http-async-paired-{before,after}.log`,
`http-async-credit-long-c100.log`, `http-async-credit-c1000.log`,
`http-async-credit-{management,shared-intx-retry,virtio,file}.log`,
`http-async-credit-{native,asan,arm,tsan,tsan-startup}.log`.

```sh
python3 tests/network/qemu-http.py --image out/hardware/http-async-credit.img \
  --nic igb --spare-nic e1000e --late-link --fix-slirp-backlog \
  --trace-rx-overrun -n 100000 -c 100
```

## Batched pipeline / RX capacity / doorbells (2026-11-14)

The current target is **100,000 requests/s on the physical system**, not an
assumed result. Kernel/HAL changes are not part of this implementation. The
earlier IPI attribution was not established and was withdrawn. Baseline and
optimized images contain the same Kernel ELF SHA-256:
`a55efe9deec45ea4f38d4e2aacbca4e81fcd2efdab059134217539bf9007a9b7`.

### Evidence and implementation

Opt-in profiling observed 32,902 NIC send IPCs at a snapshot with 8,192
network-service requests. HTTP was mostly inside network exchange IPC;
parsing/copying alone was not the main cost. Measurements are inclusive local
counter ticks, including IPC descheduling, never cross-core timestamp differences.
Instrumented runs are separate from uninstrumented throughput measurements.

After batching, packet timing located long waits in SYN-to-SYN-ACK, not GET
processing. The 128-entry ring diagnostic recorded **68** QEMU
`e1000e_rx_not_written_to_guest` events and approximately 5.9-second handshake
tails despite MPC=0. QEMU's [igb receive code](https://github.com/qemu/qemu/blob/master/hw/net/igb_core.c)
raises RXO and skips DMA on RX-descriptor exhaustion without updating MPC on
that path. MPC=0 cannot exclude loss in this emulator. With 1,024 descriptors,
the corresponding trace count and repeated SYN count were **0**, and maximum
handshake time was approximately 9 ms in that sample. This identifies an
emulated RX-capacity problem, not a hardware result.

- Negotiated TCP batches carry at most 32 independent sends/receives per IPC.
  Each send reports its own status/prefix; reads continue during another peer's
  backpressure. All bounds, disjoint regions and metadata are checked/snapshotted
  before I/O. Unknown RPC progress is fail-stop, not replayed. Older providers
  retain scalar exchange or SEND/RECV paths.
- HTTP stages response chunks and commits cursors only after confirmed results.
  Round-robin budgets, fragmented/pipelined GET/HEAD, half-close, full-table
  filtering and EOF-after-FIN remain supported. A host test serves 100 streams
  in five batch IPCs versus 101 scalar exchange IPCs; this is not an RPS claim.
- RX-generated ACKs and batched response segments use a bounded 32-frame SHM
  queue. Only a confirmed DMA prefix is removed; backpressure retains its tail
  with one 1-ms retry wakeup. Reload/port change/link-down discard queued frames.
  Uncertain transport state remains poisoned across reconfiguration. Ordinary
  scalar SEND retains immediate DMA-acceptance semantics.
- Intel rings grow from 128 to 1,024 descriptors, with derived, disjoint aligned
  offsets. Pinned DMA grows from 532,480 to 4,227,072 bytes per physical port,
  before allocator overhead. [I211 datasheet 333017](https://cdrdv2-public.intel.com/333017/333017%20-%20I211_Datasheet_v_3_4.pdf)
  sections 8.9.6/8.11.12 permit the chosen 16-KiB, 128-byte-multiple rings; these
  are also below Intel's [e1000e driver bounds](https://github.com/torvalds/linux/blob/master/drivers/net/ethernet/intel/e1000e/e1000.h).
  Family-specific initialization, coherence and memory attributes are unchanged.
- TX publishes an accepted batch prefix with one tail write, including partial
  backpressure. RX returns all recycled descriptors with one tail write, even
  short/all-malformed batches. Release/acquire ordering and per-descriptor
  completions remain; isolated DHCP packets never wait to fill a batch.

### Uninstrumented end-to-end measurements

Same host, QEMU x86_64 software emulation, four CPUs, `igb` with an earlier
disconnected `e1000e`, delayed carrier, 363-byte HTML, **no Keep-Alive**, same
Darwin `--fix-slirp-backlog`. Fresh VMs ran sequentially. Individual samples
are not confidence intervals or physical throughput claims.

| Image | Requests | Concurrency | RPS | Failed |
| --- | ---: | ---: | ---: | ---: |
| Committed baseline | 10,000 | 100 | 1,418.12 | 0 |
| Scalar exchange | 10,000 | 100 | 1,473.57 | 0 |
| Also RX-generated TX batching | 10,000 | 100 | 1,686.89 | 0 |
| TCP batches, still 128-entry rings (long SYN retry tail) | 10,000 | 100 | 1,273.49 | 0 |
| Full batching, 1,024-entry rings, batched doorbells | 10,000 | 100 | 5,813.85 | 0 |
| Same optimized image, longer run | 100,000 | 100 | 5,952.82 | 0 |
| Same optimized image, high concurrency | 10,000 | 1,000 | 3,385.61 | 0 |
| Final rebuild, including offline/reload safety checks | 100,000 | 100 | 5,867.33 | 0 |

The ring-size diagnostic runs used `--diagnostics --trace-rx-overrun`; the extra
diagnostic process changes process placement, so their approximately 1,377/4,588
RPS are not isolated component speedups versus the table. The concurrency-1000
row also used post-timing snapshots/overrun tracing and had zero exhaustion
events. Do not substitute its concurrency-100 score for that workload.
The original 5,000-RPS threshold is exceeded at concurrency 100, but **100,000
RPS has not been demonstrated**, nor has the physical I211 50-RPS symptom been
verified with the new image.

The byte-exact approximately 209-KiB file on port 8080 completed 100/100 at
concurrency 10 with zero failures (129 RPS). Separate 1-CPU virtio and four-CPU
e1000e runs each completed 10,000/10,000 at concurrency 100, zero failures.
These are compatibility checks, not matched igb performance comparisons.

Validation: 171 production-code host tests pass in Release and with
AddressSanitizer; all four pcap-summary tests pass. The final image also passes
manual IP configuration with the DHCP LAN disconnected, saved draft/reload,
cold-reboot persistence, restoration to DHCP, and HTTP on port 8080. The latter
checks include byte equality, fragmented headers, pipelined GET/HEAD and invalid
request framing. The x86_64 image builds, and AArch64 net-server/http-server
builds provide compile-only coverage.

Logs: `out/hardware/http-doorbell-*.log`, `http-fullbatch-ring128-trace.log`,
`http-ring1024-diagnostic-c100.log`, `http-final-long-c100.log`,
`http-final-config.log`. Final rebuild: `out/hardware/http-perf.img`.
The old scalar-exchange image is preserved as `http-exchange-before-batch.img`;
the committed baseline remains `network-updated.img` in the same directory.

```sh
python3 tests/network/qemu-http.py --image out/hardware/http-perf.img \
  --nic igb --spare-nic e1000e --late-link --fix-slirp-backlog -n 100000 -c 100
# Diagnostic snapshots / emulator trace, separate from ordinary throughput runs.
python3 tests/network/qemu-http.py --image out/hardware/http-perf.img \
  --nic igb --spare-nic e1000e --late-link --fix-slirp-backlog \
  --diagnostics --trace-rx-overrun -n 10000 -c 1000
python3 tests/network/pcap-summary.py /path/to/net.pcap
```

On hardware, `net-control report` records software submissions, RX-overrun IRQ
events, DMA state and MAC deltas without reconfiguration. MAC deltas clear on
read; coalesced overrun IRQs are not exact dropped-packet counts. Build with
`NANAMI_NET_PROFILE=1` only for local-counter profiling; normal builds perform
no profile clock reads/updates. The pcap summary times each flow's first request,
not all Keep-Alive requests or RPS. Earlier sections below are historical stages.

## Full-duplex IPC follow-up (2026-11-14)

The physical-machine acceptance workload is a 363-byte response with no
Keep-Alive. Supplied I211 measurements stay near 50--51 RPS at concurrency
10, 100 and 1000; mean processing latency grows roughly with concurrency.
That pattern indicates a serialized bottleneck, but does not by itself locate
it in the HTTP server, network stack, NIC or Kernel.

This follow-up indexes EOF delivery, avoids irrelevant ACK-only application
notifications, parses complete HTTP headers without retaining a request copy,
and adds a negotiated TCP send/receive exchange. A production-reactor host test
delivers 100 independent requests in 101 exchange IPCs (initial receive plus
one send/receive per response). This is an IPC count, not a throughput claim.
Partial writes, ownership, bounds, independent RX during TX backpressure,
half-close, pipelining, full response tables and uncertain RPC progress are
covered by tests. The Kernel, NIC configuration, response bytes and wire ACK
policy are unchanged.

Sequential, fresh-VM samples on the same host, QEMU x86_64 software emulation,
4 CPUs, `igb` with an earlier disconnected `e1000e` and delayed carrier:

| Image | Requests | Concurrency | Keep-Alive | RPS | Failed |
| --- | ---: | ---: | --- | ---: | ---: |
| Committed baseline | 10,000 | 16 | No | 1,481.86 | 0 |
| Exchange | 10,000 | 16 | No | 1,570.08 | 0 |
| Committed baseline | 10,000 | 100 | No | 1,418.12 | 0 |
| Exchange | 10,000 | 100 | No | 1,473.57 | 0 |
| Exchange, high-concurrency stress | 10,000 | 1000 | No | 151.73 | 0 |
| Committed baseline | 10,000 | 16 | Yes | 2,770.84 | 0 |
| Exchange | 10,000 | 100 | Yes | 2,869.28 | 0 |

The last two rows have **different concurrency** and are not a paired speedup
comparison. Keep-Alive numbers are not substitutes for the acceptance workload.
The small no-Keep-Alive differences are single-sample results and may contain
host/emulation variance. **5,000 RPS has not been demonstrated.** Neither the
physical 50-RPS bottleneck nor its resolution has been reproduced/verified by
these virtual measurements. Logs are `out/hardware/http-perf-baseline-*.log`
and `out/hardware/http-perf-exchange-*.log`; baseline image
`out/hardware/network-updated.img` is preserved. The test image is
`out/hardware/http-perf.img`.

The concurrency-1000 run completed, but its long tail reached 65.9 seconds;
it must not be represented by the concurrency-100 score. Capture inspection
while it was running found repeated inbound SYN/data frames. That is evidence
of retransmission activity, not proof of whether the loss occurred in the
guest ring, guest protocol processing, SLIRP or host forwarding. This stack
still lacks outgoing TCP retransmission timers. The stress result is not
accepted as a performance success.
The preserved baseline also failed this stress workload: ApacheBench aborted
with a connection reset after 9,993 of 10,000 requests (74.6-second wall time).
It produced no completed benchmark RPS report; this is not a zero-failure
baseline sample. Its log is `out/hardware/http-perf-baseline-long-c1000.log`.

Validation: 127 production-code host tests pass in Release and with
AddressSanitizer. QEMU also passes byte-exact serving of the approximately
209-KiB `/bin/shell` file on port 8080 (100 requests, concurrency 10), and
1-CPU virtio regression coverage (1,000 requests, concurrency 100), both with
zero ApacheBench failures. These cover compatibility/correctness rather than
the physical throughput target. x86_64 services/image and AArch64 net-server
and http-server build; AArch64 is compile-only coverage.

The preliminary IPI attribution was not established and was withdrawn. No APIC
attributes, MTRRs, PAT settings or Kernel code changed. See the newer
packet/counter-based investigation above.

Reproduce the no-Keep-Alive comparison with each preserved image:

```sh
python3 tests/network/qemu-http.py \
  --image out/hardware/http-perf.img --nic igb --spare-nic e1000e \
  --late-link --fix-slirp-backlog -n 10000 -c 100
```

`--fix-slirp-backlog` is the same Darwin-only harness workaround for baseline
and modified images, not a guest optimization. Tests verify actual DHCP wire
format and HTTP file bytes, split headers, pipelined GET/HEAD and invalid body
framing before starting ApacheBench.

## Static settings / file-backed HTTP follow-up (2026-11-14)

See [IPv4 configuration and HTTP serving](../../nanami/docs/network.md) for
the new CLI, GUI, persistence and file/port options. The current changes also
enable per-port Intel INTx with bridge swizzling, select I211's EITR[0] rather
than legacy ITR, reduce pending-response retry from 10 to 1 ms, preserve partial
TCP writes, and remove the redundant empty RECV_BATCH IPC after a short batch.
The latter is checked by a production-code host test: a one-frame batch needs
one receive IPC instead of two, and a later arrival still drains normally.

Same host, QEMU software emulation, 4 CPUs, primary `igb` with an earlier
disconnected `e1000e`, delayed carrier, default 363-byte HTML and no keep-alive:

| Image / sample | `ab -n 500 -c 1` RPS | `ab -n 500 -c 16` RPS |
| --- | ---: | ---: |
| Before these changes | 1,116.69 | 1,189.55 |
| Initial implementation, before short-batch drain optimization | 958.92 | 1,067.52 |
| Final implementation | 1,001.07 | 1,376.67 |

All samples completed 500 requests with zero failures. These are individual,
short samples, not confidence intervals or isolated component speedups. The
final image improves the concurrent sample but not the serial sample; there
is no consistent overall throughput gain demonstrated here. The physical
approximately 50-rps symptom was not reproduced in QEMU, so its resolution is
**not hardware-verified**. Compare a longer, identical workload on that machine,
with the same content, concurrency and keep-alive policy, for example:

```text
ab -n 10000 -c 1 http://192.168.10.101:8080/
ab -n 10000 -c 16 http://192.168.10.101:8080/
```

Logs are under `out/hardware/network-http-before-c*.log` and
`out/hardware/network-http-optimized-c*.log`. Additional integration checks
cover the native GUI, configuration while DHCP is unanswered, cold-restart
persistence, PCI bridge IRQ routing, and a byte-exact 209,160-byte file served
on port 8080. Those are correctness checks, not physical throughput evidence.

## Earlier queue/index work

This follows the receive-loss fixes in [HTTP / network regressions](README.md).
It changes user-space net-server, virtio-net and their SDK transport only;
A9N, interrupt/register writeback and the HTTP response format are unchanged.

## Changes

- **Pipelined TX:** previously each SEND copied into one DMA buffer, kicked
  the NIC and spun for that packet's completion before replying. Up to 64
  descriptor chains now have their own header and payload storage. SEND
  replies after copying/publishing the packet. Only a full queue waits for
  completion. Used descriptor IDs, not submission order, decide which buffer
  can be reused. A timeout or notification error does not release in-flight
  storage. TX-only completion interrupts are suppressed; RX IRQ rearming is
  unchanged. Smaller negotiated queues use fewer chains.
- **Batched RX:** feature negotiation enables RECV_BATCH with up to 32
  independent frame records per IPC; unsupported backends retain the old
  single-frame API. The driver drains the software queue first, then copies
  NIC buffers directly into SHM and kicks RX once per batch. RX DMA capacity
  grows from 8 to at most 64 buffers. Batch bounds are checked before consuming
  packets. RX batch storage is disjoint from the TX workspace, so constructing
  an ACK cannot overwrite unprocessed frames.
- **Indexed TCP:** inbound tuples use a fixed chained hash index instead of
  scanning all 1,024 connections. A free bitmap replaces ordinary allocation
  scans. Nonzero connection IDs encode slot and generation; SEND directly
  checks that slot, its owner and exact ID. Reuse invalidates the previous ID.
  IDs remain nonzero 32-bit values for existing metadata consumers. The
  default-ID compatibility path and full-table FIN_WAIT2 reclamation still
  scan; neither is the ordinary explicit-ID HTTP send/allocate path.

Queue ordering follows the [Virtio split-ring specification](https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html):
payload/descriptors precede available-index publication, and used completion
is acquired before reading/reusing device-owned buffers. This is still the
legacy PCI driver, not a modern PCI/MMIO virtio implementation.

The extra bounded memory is deliberate: the DMA request grows from 48 KiB
to 228 KiB (before the allocator's rounding), and TCP indices occupy 10,368
bytes. This is not additional per-packet allocation. RX batching uses the
already allocated 128-KiB backend SHM. The rebuilt x86_64 net-server main
stack frame is 102,616 bytes, below its 256-KiB stack; TCP payload buffers
remain in static storage.

## Measurements (2026-09-15)

Same host, QEMU 11.1.1 x86_64 software emulation, 4 guest CPUs, `-cpu max`,
the same HTTP response and `ab -n 10000 -c 1000` workload, no Keep-Alive
and no injected traffic. Every run below completed all 10,000 requests with
zero failures. Runs were sequential, with a fresh VM per sample. Darwin's
test-only `--fix-slirp-backlog` was enabled for every image, including baseline.

| Cumulative change | RPS | Time (s) |
| --- | ---: | ---: |
| Completed-request baseline, before this follow-up | 347.46 | 28.780 |
| Pipelined TX / suppress TX-only interrupts | 591.04 | 16.919 |
| Also batched RX / more RX buffers | 1,019.53 | 9.808 |
| Also TCP indices | 1,059.57 | 9.438 |

These are end-to-end QEMU timings, not bare-metal results or CPU-profile
percentages. The staged RX row includes both batching and buffer capacity;
it does not isolate their individual contributions. Likewise, the relatively
small final increment is not proof of an exact isolated hash-index speedup.

A second baseline/final pair measured **313.25 / 907.42 RPS** (31.923 / 11.020 s),
again 10,000 completions and zero failures in each run. Across the two pairs,
the measured improvement is approximately **2.9–3.0 times**. Host scheduling
and emulation variance remain visible; no bare-metal speedup is claimed.

Reproduce after building with `cargo xtask build --rebuild-rootfs`:

```sh
python3 tests/network/qemu-http.py \
  --image spencer/out/x86_64-pc99-release/spencer.img \
  --fix-slirp-backlog -n 10000 -c 1000
```

On non-Darwin hosts omit `--fix-slirp-backlog`. Do not compare the RPS of
`--multicast --evict-arp` stress runs with this non-injected baseline.

## Validation and limits

- Release and AddressSanitizer: 104 host correctness tests passed, including
  40 production-code network tests. Four unrelated timing tests stay ignored.
- x86_64 and AArch64 target-selected native services build successfully.
  AArch64 is compile coverage only, not a NIC hardware validation.
- 4-CPU multicast / neighbor-cache-pressure load: 10,000 / 10,000 completed,
  zero failures. No next-hop ARP query occurred in this sample; it does not
  independently prove the ARP retry path was exercised (host tests cover it).
- Final image, 1 CPU and multicast, n=1000/c=1000: 1,000 / 1,000 completed,
  zero failures. With Keep-Alive and neighbor-cache pressure, n=10000/c=1000:
  10,000 / 10,000 completed, zero failures. Neither sample generated a
  next-hop ARP query.
- The normal explicit-ID SEND lookup is inlined into the release binary:
  slot masking plus active/owner/exact-ID checks, with no 1,024-entry fallback.
- A9N kernel ELF SHA-256 remains
  `bb98956fa845b877fc3067cbd7c23c9995f2d30f848b78e99455bc488a50bb5a`.

NIC SEND still uses one IPC per transmitted frame; this work batches RX, not
TX IPC. Full TX queues retain bounded waiting rather than inventing a
zero-progress retry status after a partially consumed TCP send. Outbound TCP
retransmission timers, half-open expiry, full TIME_WAIT and the limitations
described in the receive-fix report are not implemented by this optimization.
