# HTTP / network regressions

## Alter/Linux outbound TCP downloads

`network-download.c` verifies a fixed 2-MiB stream from the host loopback server
and reports guest monotonic elapsed time back over TCP. It compares blocking
64-KiB reads with nonblocking, select-before-read calls of 5 bytes followed by
the remainder of a 16-KiB record. This is a TLS-shaped I/O workload, not TLS:
encryption, APT verification, package extraction and filesystem writes are not
included. The clock interval includes payload verification and request I/O,
not guest process startup. Host submission time is not a download-rate metric.

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -ffreestanding -fno-builtin -fno-stack-protector -mno-sse -mno-sse2 \
  -mno-red-zone -O2 -Wall -Wextra -Werror -Wl,-e,_start,--image-base=0x400000 \
  tests/alter-linux/network-download.c tests/alter-linux/signals-x86_64.S \
  -o out/nanami-net-download
cargo xtask build --skip-cpp --no-linux-bins --no-freebsd-bins \
  --linux-bin out/nanami-net-download --size-mib 128 \
  --rootfs out/network-bench-rootfs.img --output-image out/network-bench.img
python3 -B tests/network/qemu-download.py --image out/network-bench.img \
  --output out/network-clean.json --repeat 3
python3 -B tests/network/qemu-download.py --image out/network-bench.img \
  --output out/network-reorder.json --repeat 3 --reorder
```

`--reorder` holds the third data frame until two later frames have arrived,
once per connection. Every original frame is forwarded unchanged. The relay
requires all injected gaps to be released; the guest verifies every byte.
The Python relay itself adds overhead, so compare before/after within the same
mode, not clean-vs-relayed timing as though it measured only network latency.
Successful runs retain JSON and serial logs, and remove temporary pcaps,
screenshots and firmware copies. `--keep-artifacts` retains the capture.
Only the baseline and current candidate image/rootfs should be kept.

Local comparison on Apple Silicon macOS, QEMU TCG `-cpu max`, four vCPUs,
virtio-net and an AHCI snapshot (2026-12-06). Rates are decimal MB/s, medians
of three complete, byte-verified 2-MiB transfers per mode:

| Network condition / guest reads | Before | After |
| --- | ---: | ---: |
| Ordered / blocking | 13.64 | 14.78 |
| Ordered / select, 16-KiB records | 8.27 | 8.07 |
| One reordering / blocking | 1.22 | 12.45 |
| One reordering / select, 16-KiB records | 1.27 | 7.59 |

Timing varies between trials, especially the small-read workload; these samples
do not establish a clean-network speedup. Reordering recovery improves about
10.2x and 6.0x in this controlled test. This is not a measurement of APT end to
end, HTTPS/TLS throughput, Internet RTT, bridged networking or a physical I211.
Across the six reordered connections, captures contain 24 repeated TCP data
sequence numbers before the change and none afterward.

The receiver retains up to four disjoint ranges in its existing receive ring,
without increasing payload storage or allocating packets. Only a contiguous
prefix becomes readable/acknowledged. Overlaps keep their first received bytes;
exhausted range metadata drops the untracked interval for normal retransmission.
SACK and TCP window scaling are not introduced by this change. Kernel/HAL and
NIC drivers are unchanged.

Alter TCP writes now use shared-memory-sized native requests; the native stack
still segments at the negotiated MSS and admits only backed retry storage.
Short writes, EAGAIN and guest-copy faults preserve every completed prefix, and
zero progress cannot spin or be reported as successful delivery. `sendfile`
uses the same larger native submission limit and advances only accepted bytes.

Host checks:

```sh
cargo test --manifest-path tests/native-performance/Cargo.toml \
  --test network --test linux-tcp-write -- --test-threads=1
python3 -B tests/network/test_net_reorder.py
python3 -B tests/negoto/test_net_loss.py
```

### Alter read-ahead and guest-copy follow-up

Network copies now use the existing permission-checked guest RAM views, with
the checked Alpha copy as fallback. This changes neither Kernel/HAL nor the
native network protocol. Read/recvmsg copyouts retain typed, owned sources;
TCP send copyins also admit the synchronous network scratch window.

Small TCP reads may fetch up to 32 KiB into an Alter-owned connection buffer.
Subsequent reads consume that buffer before asking native TCP again. Native
connection IDs, not PID/FD pairs, identify the buffer, so dup/fork readers share
one cursor. The last socket reference closes it. Buffers are allocated lazily,
and failed allocation keeps exact-size native receive available. Guest payload
or sockaddr copy faults do not consume buffered bytes. EOF follows buffered
data, and a different network request cannot overwrite the retained stream.
Large reads retain their direct shared-memory path without an extra buffer copy.

Read-only select can report locally held bytes without a native readiness IPC.
Poll, epoll and write/exception interests still query native status; buffered
readability is combined with the fresh native write/error/hangup flags.
With two complete 16-KiB records available, four header/body reads use one native
receive instead of four. Short native deliveries remain legal and can increase
the guest's read/select count; this is not a promise of one IPC per four reads
for every network trace.

Using the same QEMU workload above, three trials comparing commit `80456e0`
against this follow-up gave the following medians (decimal MB/s):

| Ordered network / guest reads | Before | After |
| --- | ---: | ---: |
| Blocking | 15.34 | 14.95 |
| Select, 16-KiB records | 8.21 | 10.11 |

The select-shaped workload improves about 23%; the blocking samples do not
establish a speed change. Timing includes full byte verification, not only I/O.
These results do not measure APT/HTTPS end to end or physical network devices.

```sh
cargo test --manifest-path tests/native-performance/Cargo.toml \
  --test linux-tcp-receive --test linux-network --test linux-readiness \
  --test linux-guest-copy --test linux-guest-views -- --test-threads=1
```

Compile `network-download.c` with `-DCHECK_STREAM_SEMANTICS`, naming the output
`out/nanami-net-stream-check`, and import it with `--linux-bin` for the QEMU
stream checks. This variant also duplicates the socket, closes the original,
and performs failed/zero-length reads before verifying the remaining bytes.
It is a correctness run, not the timing comparison above:

```sh
python3 -B tests/network/qemu-download.py --image out/network-bench.img \
  --program nanami-net-stream-check --output out/network-stream-check.json --reorder
```

The subsequent TX queue, RX batch and TCP lookup changes are documented in
[HTTP throughput follow-up](performance.md).

### Real Debian APT / HTTPS acquisition

For an existing Debian desktop image with curl and apt-helper installed:

```sh
python3 -B tests/network/qemu-apt-download.py \
  --image thirdparty/debian/build-desktop/nanami-debian.img \
  --output out/apt-network.json
```

Add `--desktop-load` to keep Xfce running during acquisition. The runner boots
a disposable AHCI snapshot, serves a fixed 2-MiB payload on host loopback,
compares curl HTTP/HTTPS, HTTPS file writes, and APT HTTP/HTTPS acquisition,
and checks the file hashes. TLS verification is disabled only for this local
self-signed fixture; the image's APT configuration is not changed. Temporary
captures and firmware copies are removed on success unless `--keep-artifacts`
is supplied. The helper's wall time includes process startup and two `date`
subprocesses; its own `Fetched` rate is also retained in the JSON report.

A diagnostic run with current native binaries and an existing Debian bundle,
QEMU TCG / four CPUs / virtio / SLIRP on 2026-12-06, reported APT HTTP rates
of 5.31 MB/s without Xfce and 4.83 MB/s with Xfce; HTTPS rates were 3.67 and
3.32 MB/s. All five downloads matched the fixture. These are single diagnostic
runs, not a before/after optimization comparison. SLIRP proxies TCP: these
results do not reproduce or resolve the reported roughly 498-kB/s Internet
download over macOS bridged networking.

For the slow bridged connection, `cargo xtask run --pcap /path/to/net.pcap`
can capture packets at launch. An already-running `-serial mon:stdio` VM can
instead start a small header-focused capture without rebooting. Press Ctrl+A,
then C in its host terminal and enter the following monitor command, choosing
a new output filename:

```text
object_add filter-dump,id=aptcap,netdev=net0,file=/tmp/nanami-apt.pcap,maxlen=128
```

After about 20 seconds of the slow download, run `object_del aptcap` to stop
and flush it; Ctrl+A, then C returns to serial. Analyze the closed capture:

```sh
python3 -B tests/network/pcap-download.py /tmp/nanami-apt.pcap
python3 -B tests/network/test-pcap-download.py
```

The analyzer supports IPv4 Ethernet TCP, limited-length captures, sequence
wrap, cumulative ACKs and repeated ranges. It reports receive-to-ACK spans,
not WAN RTT. Repeated ranges alone do not locate loss. Without both SYNs,
negotiated window scaling is unknown rather than assumed to be zero. A
128-byte capture can still contain a short payload prefix; it is not a
payload-free or anonymous record. Remove captures after summarizing them.

### Bridged download capture / selective receive acknowledgments

The 2026-12-06 bridged APT capture contains a 25.5-ms handshake and a positive
receive window throughout (4,120–46,720 bytes), not a zero-window stall.
Receive-to-cumulative-ACK spans have a 1.18-ms median, a 232-ms p95 and a
1.80-second maximum. Several sequence gaps are visible before frames enter
the guest, followed by delayed arrivals/retransmissions; these spans are not
evidence that ordinary ACK processing takes hundreds of milliseconds.
The capture cannot establish where those packets were delayed or lost.

Two macOS HTTP/1.1 downloads of the same 9,679,304-byte Debian Packages.xz
from the captured CDN address reported 285 and 499 kB/s. The first pinned
the address explicitly; the second resolved to the same address normally.
These were not isolated link-capacity measurements (guest traffic and CDN
variation may overlap), but they do not support attributing a roughly
500-kB/s ceiling exclusively to Alter/Linux.

Native TCP now offers SACK permission on active opens, negotiates the peer's
permission on active/passive opens, and includes up to four retained receive
ranges in control ACKs. The most recently received range is reported first,
as required by [RFC 2018](https://www.rfc-editor.org/rfc/rfc2018.html#section-4).
This reuses the existing reorder ranges and payload ring: no payload queue,
larger receive window, Kernel/HAL change or APT mirror override is introduced.
Full-sized application data segments keep their existing MSS-sized layout;
out-of-order arrivals already generate separate immediate control ACKs.
The transmit queue still retires bytes only on cumulative ACKs and retains
its existing timeout retry policy; no sender SACK scoreboard is added here.

Production-code checks cover both handshake directions, peers without SACK,
four retained ranges, rejection of an unretained fifth range, merging and
gap filling, sequence wrap, application reads, reset, checksums and MSS size.
A 28-segment case modeled on the captured 1,420-byte segments verifies that
one SACK reports all three missing regions and repairs only their bytes.
The 119 network tests pass, and the x86_64 release net-server links. These
checks establish protocol behavior, not a measured bridged throughput gain;
the running user's VM and existing images are not updated by this build.

The current batch/doorbell optimization and its measured limits are documented
there. Build `NANAMI_NET_PROFILE=1` only for diagnostic local-counter totals;
normal builds have no profiling clock reads/updates. `net-control report` logs
software submissions, DMA/MAC state and RX-overrun events without changing
configuration. `qemu-http.py --diagnostics --trace-rx-overrun` captures snapshots
outside benchmark timing and QEMU RX-descriptor-exhaustion events. The diagnostic
command requires a current image. Use separate uninstrumented performance runs.
`python3 tests/network/pcap-summary.py /path/to/net.pcap` distinguishes first
handshake/request timing and repeated SYN/GET packets, not RPS. Its standalone
tests run with `python3 tests/network/test-pcap-summary.py`.

Successful QEMU HTTP runs now remove their large temporary pcaps, screenshots,
firmware variable copies and writable disk overlays after checks complete.
Text logs remain. Add `--keep-artifacts` only when a capture is needed for
analysis, and remove it after summarizing the evidence. Failed runs retain
artifacts for debugging. Keep only the baseline and current candidate images;
do not accumulate one full image/rootfs per tuning experiment.

Negotiated CPU packet queues also have standalone concurrency/ownership tests:

```sh
cargo test --locked --release --manifest-path tests/native-performance/Cargo.toml \
  --test packet-ring --test backend-tx --test network --test intel-net
```

These exercise counter wrap, full queues, exact partial prefixes, malformed
metadata, consumer credit, purge boundaries, and delayed ACK piggyback/timer
fallback. The queue test transfers 100,000 packets between concurrent host
threads; it is a correctness test, not an HTTP throughput result.

## IPv4 settings and file-backed HTTP (2026-11-14)

Current commands and persistence semantics are described in
[IPv4 configuration and HTTP serving](../../nanami/docs/network.md).
DHCP now advances without blocking the service loop; it does not sleep for
address announcements or assign a configured fallback address on failure.
Invalid/missing lease masks leave the address unconfigured. These changes
supersede the older bootstrap/default-mask behavior described below.

```sh
cargo test --locked --manifest-path tests/native-performance/Cargo.toml \
  --test network-settings --test network-configuration --test dhcp \
  --test network --test intel-net --test linux-network --test desktop-tools \
  -- --test-threads=1
cargo test -p nanami-xtask
python3 tests/network/qemu-http.py --image out/hardware/nanami.img \
  --nic igb --spare-nic e1000e --late-link \
  --management-checks --gui-checks --guest-port 8080 -n 500 -c 16
python3 tests/network/qemu-http.py --image out/hardware/network-updated.img \
  --nic igb --spare-nic e1000e --late-link --management-checks \
  --manual-bootstrap --guest-port 8080 -n 20 -c 2
python3 tests/network/qemu-http.py --image out/hardware/network-updated.img \
  --nic igb --spare-nic e1000e --late-link --pci-bridge -n 500 -c 1
python3 tests/network/qemu-http.py --image out/hardware/nanami.img \
  --nic e1000e --spare-nic igb --late-link \
  --http-file /bin/shell \
  --expect-file nanami/servers/target/x86_64-unknown-a9n/release/shell -n 20 -c 2
```

The management test uses a private qcow2 overlay: static address application,
save-only field edits, reload, cold VM restart with persisted settings, GUI
save/reload, and restoration of DHCP. The base disk is never modified. GUI
screenshots are retained in the reported log directory for visual inspection.
Other runs retain the original disposable snapshot behavior. Do not rebuild
the base image while any test VM is running.
`--manual-bootstrap` leaves the DHCP LAN disconnected until the CLI has applied
a manual address, testing that configuration is usable during acquisition.
`--gui-checks` uses USB keyboard/mouse input and saves screenshots of manual
field entry, application and the switch back to DHCP. `--pci-bridge` checks the
provider's bridge walk against a real emulated PCI hierarchy.

Before benchmarking, every run checks actual response bytes, split headers,
pipelined GET/HEAD, content length, connection close and invalid request framing.
`--http-file` selects a guest file; `--expect-file` supplies the host byte-for-byte
reference (including large/binary fixtures). The example uses an existing
209-KiB executable as a non-embedded large-file fixture, not as HTML content.
DHCP packet-capture checks continue to validate BOOTP padding/checksums.

Host tests include saved-draft/apply isolation, invalid reload preserving live
state, revision conflicts, failed saves, torn records, GUI field validation,
PCI bridge swizzling, partial TCP submissions, fragmented/pipelined HTTP, HEAD
and half-close ordering. These tests do not measure physical I211 throughput.

## Launcher and DHCP bootstrap regression (2026-10-11)

The Rust launcher selects bridged networking when `BRIDGE_IF` / `--bridge-if`
is specified and preserves an explicit `NET_MODE` / `--net` override:

```text
cargo xtask run --bridge-if en0 --sudo
```

On macOS vmnet may require QEMU elevation. `--sudo` applies only to QEMU,
not builds. `run` does not rebuild the rootfs or boot disk. Argument tests
do not launch QEMU, invoke sudo or write firmware:

```text
cargo test -p nanami-xtask
python3 tests/usb/qemu-launcher.py
```

DHCP previously read only eight packets per 200-ms minimum sleep. A queued
offer behind unrelated LAN traffic could therefore be delayed even with a
working RX notification. Bootstrap now drains bounded 128-frame batches,
waits on the bound RX/timer notification, and retains one replaceable polling
alarm for a polling-only NIC or missing server. Monotonic deadlines include
receive processing time and are not extended by unrelated packets. Outstanding
alarms are cancelled on success, timeout and IPC failure.

DHCP subnet option 1 was also requested but discarded, and native next-hop
selection and Linux `SIOCGIFNETMASK`/broadcast queries assumed `/24`. The stack
now validates and applies the lease's contiguous mask, retains an OFFER mask
when ACK omits it, and gives a valid ACK mask precedence. On-link selection
uses the actual masked addresses. An additive native mask-query control keeps
the existing IPv4-config response unchanged; Linux ifreq layout and syscall
numbers are unchanged. Missing or malformed masks retain the configured default.

```sh
cargo test --locked --release --manifest-path tests/native-performance/Cargo.toml \
  --test dhcp --test network --test linux-network
python3 tests/network/qemu-http.py \
  --image spencer/out/x86_64-pc99-release/spencer.img \
  --multicast --boot-multicast --evict-arp --subnet-prefix 23 -n 1000 -c 10 --timeout 30
```

Nine production-DHCP/routing host tests cover a 64-frame burst, an RX wake
before the polling alarm, continuous traffic with processing cost, absent-server deadlines
and cancellation after notification errors, OFFER/ACK precedence, invalid masks
and routing for every prefix length. Linux ABI tests also check native masks
and computed broadcasts for `/16`, `/23` and `/25`. The burst took 2,950 simulated ms
before the fix and at most 400 ms afterward, including address announcements.
The QEMU test passed 1,000/1,000 requests with zero failures while injecting
multicast during DHCP bootstrap and ARP-cache eviction during HTTP operation
on a `/23` subnet. A separate `/25` run without injection also completed
1,000/1,000 with zero failures. Both verified the guest's applied DHCP mask.
This is a private virtual-LAN test, not an actual vmnet-bridged or hardware
validation; host bridge testing still requires sudo authentication.

## ARP-resolution loss

The bridged-network failure combined a one-entry ARP cache, learning from
IPv4 packets before destination filtering, and treating an ARP miss as a
disconnected HTTP client. GETs were acknowledged but their responses were
discarded when unrelated multicast displaced the client's neighbor entry.

The fix keeps 32 neighbors, ignores unrelated IPv4 traffic for neighbor
learning, and returns `NET_SERVICE_RESPONSE_WOULD_BLOCK` from TCP_SEND on an
ARP miss. Neither payload nor FIN is consumed. HTTP retains the response/FIN
and retries; only an idle reactor with pending TX uses a 10-ms timer and
backend poll. A full HTTP response table stops dequeuing new requests.
Normal idle still waits on RX notifications. Alter maps this status to EAGAIN.

## TCP receive and NIC backlog

The remaining load failures had separate receive-side problems:

- All TCP connections shared 32 packet slots, but the advertised window was
  always 65,535 bytes. A backend pump can receive 128 frames before returning
  to the application. Overflowed GETs stayed unacknowledged and had to compete
  with new traffic on every retransmission.
- The virtio driver's software queue overwrote its oldest packets when full.
  This discarded unprocessed SYNs and ACKs, including during retransmission
  bursts. Increasing only the TCP connection table did not fix it.

Each of the 1,024 TCP slots now owns a bounded 1,460-byte stream buffer.
Only backed receive credit is advertised. Consumed bytes reopen the window
once at least half a buffer is available (receiver SWS avoidance); a window
update ACK wakes a zero-window sender without waiting for another application
send. Duplicate/overlapping data and zero-window probes are acknowledged
using the current receive sequence and window.
See [RFC 9293 receiver window management](https://www.rfc-editor.org/rfc/rfc9293.html#section-3.8.6).

The ready queue rotates connection indices, not packet-sized entries.
Partial reads preserve the remainder, SHM bounds are checked before consuming
data, and reset removes stale queued bytes before slot reuse. Buffers use
roughly 1.5 MiB of static storage including metadata; they are not placed on
the 256-KiB user stack. No allocation or packet-sized clearing is needed on
receive/read/reset. A slow reader cannot consume another connection's credit,
and a full TCP buffer does not stop the shared NIC/ARP/UDP pump.

Retransmitted SYNs retain the live connection ID/state. FIN is accepted only
after preceding data is received, including data+FIN packets. Connections
with unacknowledged outgoing data/FIN are no longer reclaimed for new SYNs.
A pure ACK in CLOSE_WAIT no longer triggers an ACK loop.

The virtio driver now limits each software-queue fill to its free slots.
Excess completions remain in the NIC used ring until the client drains the
queue; already queued packets are not overwritten. This initial backlog fix
did not change DMA buffer counts or IRQ handling. The throughput follow-up
increases DMA buffering while retaining the lossless backlog/rearm behavior.
Neither change modifies A9N.

This is not a complete TCP implementation: outbound data retransmission
timers, half-open connection expiry and full TIME_WAIT handling are still
outside this change. No bare-metal retest is claimed.

## Host regression tests

From the repository root:

```sh
cargo test --release --manifest-path tests/native-performance/Cargo.toml --test network
RUSTFLAGS=-Zsanitizer=address cargo test \
  --manifest-path tests/native-performance/Cargo.toml \
  --target aarch64-apple-darwin --test network
```

The network tests include production ARP/IP, TCP wire/state/receive/send,
HTTP reactor, TCP indices, backend batch pump and virtio queue code, with
IPC/device I/O mocked.
They cover ARP retry, all 1,024 connections receiving before any app reads,
partial reads, window closing/reopening, sequence wrap/overlap, duplicate SYN,
FIN ordering, invalid SHM requests, connection cleanup/isolation, and a full
software queue leaving NIC completions pending. The throughput follow-up adds
slot-generation reuse/wrap, hash-collision cleanup, TX buffer ownership and
out-of-order completion, used/available index wrap, full TX queues, batch bounds,
packet ordering across software/DMA queues, and the legacy backend fallback.

For the entire native suite, add `-- --test-threads=1`: some allocator tests
share a process-global mapping mock.
Release and AddressSanitizer runs passed all 104 correctness tests, including
40 network tests (4 separate timing tests ignored).

## QEMU integration

Build an x86_64 image first. The runner boots a disk snapshot, launches HTTP
through the shell, and runs host ApacheBench. It needs QEMU, Python 3, and ab.
It uses ephemeral loopback ports, restricted QEMU user networking, and a
private virtual hub for injected packets. It neither writes the image nor
sends injected traffic onto the host LAN. Serial logs, ab output and a packet
capture are retained in the printed temporary directory.

```sh
python3 tests/network/qemu-http.py \
  --image spencer/out/x86_64-pc99-release/spencer.img \
  --multicast --evict-arp -n 10000 -c 100
python3 tests/network/qemu-http.py \
  --image spencer/out/x86_64-pc99-release/spencer.img \
  --multicast --evict-arp -n 10000 -c 1000
```

On Darwin, add `--fix-slirp-backlog` for these high-concurrency tests (requires
a C compiler). Upstream [libslirp uses listen(s, 1) for host forwarding](https://github.com/qemu/libslirp/blob/master/src/socket.c).
This caused host-side timeouts even after every GET observed at the guest
had received a response. The option builds a temporary interposer that raises
that backlog to SOMAXCONN **only in the test QEMU process**. It does not change
host sysctls, installed libraries, Nanami or A9N. The application-side workload
is still unmodified `ab -n ... -c ...`; the correction is logged in qemu.log.
Without the option, the runner preserves normal QEMU behavior.

`--multicast` injects unrelated IPv4/UDP multicast every 10 ms.
Add `--boot-multicast` to start that traffic during DHCP bootstrap; it requires
`--multicast`. By default injection begins only after HTTP starts.
`--subnet-prefix 23|24|25` changes the private DHCP subnet and asserts the
guest's applied mask before HTTP testing (default: 24).
`--evict-arp` also advertises 40 neighbors every 500 ms, exceeding cache
capacity. The runner counts guest ARP requests for the HTTP next hop.
It fails unless ab reports all requested responses complete with zero failures.
`--keep-alive` and `--smp 1` exercise repeated stream reads and single-CPU
scheduling.

## Validation (2026-09-15)

- Original ARP failure: multicast n=1000/c=100 stopped at 782 completions.
  The ARP fix alone completed that short test.
- With TCP receive fixes and 1,024 connections, but before the NIC fix:
  n=10000/c=1000 stopped at 9,558. All observed GETs had responses; 442 SYNs
  never received a SYN-ACK despite repeated retries. This used the backlog
  correction, so host listener overflow was not the sole remaining problem.
- With both receive fixes, 4 CPUs, multicast plus forced ARP eviction:
  n=10000/c=1000 completed **10,000/10,000, zero failures**. The capture had
  exactly 10,000 SYNs and SYN-ACKs, and no GET without a response. 55 next-hop
  ARP queries exercised resolution/retry.
- Same final image, 4 CPUs, multicast plus eviction: n=10000/c=100 completed
  **10,000/10,000, zero failures**, with 12 next-hop ARP queries.
- 1 CPU, multicast, n=1000/c=1000: **1,000/1,000, zero failures**.
- 1 CPU, Keep-Alive, multicast plus eviction, n=10000/c=1000:
  **10,000/10,000, zero failures**, with 23 next-hop ARP queries.
- The QEMU load results above use the explicit Darwin backlog correction.
  Their timings include software CPU emulation and deliberately heavy ARP
  churn; they are not bare-metal throughput measurements.
- x86_64 and AArch64 native services built. The x86_64 boot image was rebuilt;
  A9N's kernel ELF SHA-256 remained
  `bb98956fa845b877fc3067cbd7c23c9995f2d30f848b78e99455bc488a50bb5a`.
