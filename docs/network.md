# IPv4 configuration and HTTP serving

Nanami has one active IPv4 interface. Intel providers can expose several
physical ports; the network service selects a port with carrier. This is not
simultaneous multi-interface routing.

## Alter/Linux and negoto guests

Execution contexts use the same native IPv4 service by default: UDP/DNS, TCP
and supported raw ICMP echo sockets do not require an opt-in annotation.
Other raw IP protocols are not implemented. This is shared host networking,
not a private Linux network namespace or an unrestricted raw packet interface.
IPv4 `sendmsg`/`recvmsg` use the ordinary socket transport with scatter/gather;
`sendmmsg` supports libc's paired DNS requests and returns partial batch counts.
`MSG_DONTWAIT` is respected by receive waits. Unsupported ancillary transmit
messages and message flags fail explicitly.

Each network client can bind up to 64 UDP ports. The service queues packets
in arrival order per port. It reserves one packet per binding and shares
another 128 slots for bursts. When those slots fill, a new datagram for
a nonempty queue is dropped. Other ports can still receive their first
reply. Unbinding discards unread packets, including on client exit.
Reloading the IPv4 configuration drops queued data but keeps the bindings.

Successful UDP and TCP port binds are silent by default. Build the network
server with `NANAMI_NET_BIND_TRACE=1` to record them on the debug console.

When `/etc/resolv.conf` is absent, Alter supplies the native DNS configuration
to guest libc. A real guest resolver file takes precedence. Tiny Core's recipe
removes its upstream empty placeholder so it cannot shadow DHCP DNS; nonempty
custom files are retained. The Debian import removes the build-host resolver
before packaging. Guests can subsequently write their own configuration.

For QEMU, select an actual network backend (`--net user` or bridged networking).
QEMU's user-mode ICMP limitations are separate from Alter's socket support;
use a gateway ping plus DNS/TCP checks to distinguish them.

## Configuration

`network-service` becomes available after the NIC backend is connected, without
waiting for DHCP. Acquisition is an event-driven state machine, so settings
remain accessible when no DHCP server answers. Failure leaves the address
unconfigured; it does not invent a QEMU-specific fallback address.

Run these commands in the native shell:

```text
net-control show
net-control manual 192.168.10.101 255.255.255.0 192.168.10.1 192.168.10.1
net-control dhcp
```

The last manual argument is an optional DNS server. Use `0.0.0.0` for no
gateway or DNS. The two mode commands above save and immediately apply a
complete configuration. For separate edits:

```text
net-control mode manual
net-control address 192.168.10.42
net-control netmask 255.255.255.0
net-control gateway 192.168.10.1
net-control dns 192.168.10.1
net-control reload
```

Field/mode edits save a draft without disturbing active traffic. `show` reports
both the saved draft and active configuration/state. `reload` validates the
complete saved configuration before changing anything. Applying closes existing
TCP flows and clears learned neighbors, queued packets and pending DNS work;
listening port ownership and client SHM attachments are retained. Applications
must reconnect their outgoing connections.

Saved settings survive reboot in `/nanami/network.settings`. This is a bounded
binary file with two checksummed, versioned records, not a text configuration.
Each successful save writes the inactive record, fsyncs, then verifies it.
A torn record does not replace the preceding valid record. This does not turn
ext2 into a journaled filesystem or guarantee recovery after arbitrary storage
failure. Malformed records and incomplete manual drafts are not silently
applied at startup.

The SDK's `net_service_settings`, `net_service_save_settings`,
`net_service_reload` and `net_service_config_state` provide the same operations.
Save requires the revision returned by read; stale revisions return
`NET_SERVICE_RESPONSE_CONFIG_CONFLICT` instead of overwriting another editor.
The additive UAPI leaves existing IPv4 configuration queries unchanged.

## Network Manager GUI

Launch `network-manager` from the native shell. This is a native Honoka window,
not a wrapper invoking `net-control`. Both clients use the same service API.

- Choose Automatic (DHCP) or Manual; manual mode enables IPv4 fields.
- Save & apply validates, persists and applies the form. Ctrl+S is equivalent.
- Reload (F5) applies the saved settings and discards local edits.
- Refresh reads the latest saved draft without applying it; use it after a
  revision conflict with another GUI/CLI editor.
- Tab changes fields; Ctrl+A selects a value. Ctrl+W closes the window.

The active address and acquisition state update independently of unsaved form
edits. Invalid input is reported in the window without applying it.

## HTTP server

```text
http-server
http-server --port 8080 --file /www/example.html
http-server --port 8080 --file /www/example.html --css /www/example.css
```

Defaults are port 80, `/www/index.html` and `/www/style.css`. The rootfs builder
installs the default HTML/CSS as ordinary files. Put custom files on the guest
filesystem before starting the server. Startup loads and validates regular
files once (HTML plus CSS at most 4 MiB); requests use immutable cached content
and prebuilt headers, with no per-request filesystem I/O. Restart the process
to reload changed files. A missing file fails startup rather than serving
embedded fallback content. Port must be between 1 and 65535.

GET/HEAD serve `/` and `/index.html` from the selected HTML file and `/style.css`
from the selected stylesheet; other paths return 404. Request headers may span
TCP reads. HTTP/1.0/1.1 persistence and bounded pipelining are supported. Header
limits are 8 KiB per request and 16 KiB pending per active response slot (128
slots). Requests with bodies/Transfer-Encoding, invalid framing or duplicate
Host/Content-Length fields are rejected and closed. This is a small static
server, not a general application or TLS server.

For QEMU user networking, forward the selected guest port explicitly, e.g.
`cargo xtask run --hostfwd tcp:127.0.0.1:8080-:8080`. A bridged/hardware guest
uses its configured LAN address directly.

## Throughput changes and validation

Intel multi-port providers now resolve PCI bridge INTx swizzling before using
ACPI root routing. Routable ports use interrupt-driven RX even when several
NICs exist; unavailable/shared routes retain a 2-ms fallback. I211/igb uses
EITR[0], while legacy devices use ITR, with a 32.768-us moderation interval.
See the [Intel provider documentation](../nanami/servers/core-services/intel-net/README.md).

A full TX ring returns retryable backpressure. TCP_SEND reports an accepted
prefix if a later segment cannot be submitted; HTTP advances by exactly that
prefix and does not repeat data or FIN. Deferred responses retry after 1 ms
instead of the preceding 10-ms wait. Ordinary idle still waits for RX events.
A short RX batch now ends the drain immediately instead of issuing another
IPC solely to reconfirm that the queue is empty. Full batches still drain up
to the budget, and later packets use the existing RX notification/timer path.

HTTP now prefers `NET_SERVICE_FEATURE_TCP_BATCH`, logging `transport=tcp-batch`.
It carries at most 32 independent sends/receives in one IPC, with disjoint SHM
records, per-stream status and accepted prefixes. Intel providers also batch
packet submissions and RX/TX tail writes, using 1,024-entry rings. Unaccepted
packet-batch tails stay in separate SHM with bounded retry wakeups. Reload,
port changes and administrative link-down discard queued frames; an unknown
transport failure remains fail-stop rather than replaying uncertain data.

When both endpoints negotiate `NET_DEVICE_FEATURE_PACKET_RINGS`, Intel packet
traffic uses two CPU-coherent SPSC shared queues instead of SEND/RECV RPCs.
Startup logs `backend transport=packet-rings`. Each direction has 128 slots;
release/acquire publication transfers ownership without exposing live DMA
buffers. Notifications publish work/returned RX credit; a full software queue
retains its tail, and a full DMA ring has a bounded 1-ms progress retry.
Receive work is limited by available control-response capacity, so consuming
a SYN cannot silently lose its SYN-ACK to an already-full TX queue. Reload,
port selection and link-down synchronously purge queued software TX, then
discard software RX at its owning consumer. Already submitted DMA is not
retracted. Older Intel providers and virtio retain the existing RPC paths.
Acceptance into this bounded software queue is not proof of wire delivery.

Older providers/smaller mappings retain `NET_SERVICE_FEATURE_TCP_EXCHANGE`,
logging `transport=tcp-exchange`, or `transport=legacy`. The exchange operation
sends one response chunk and receives the next stream chunk in one synchronous
IPC. Its send status/accepted prefix and receive result are independent:
backpressure must not hide a newly received request. A lost RPC has uncertain
TX progress and is never automatically replayed. Older providers keep the
separate SEND/RECV path. Complete GET/HEAD headers are parsed directly in RX SHM;
only incomplete headers and pipeline tails need a retained copy.

TCP EOF delivery uses the existing ready-index queue instead of scanning every
connection on an empty read. EOF remains ordered after unread data and scoped
to the stream owner/generation. Exchange EOF also identifies a locally closed
write side, so draining an old EOF cannot send FIN a second time. ACK-only
traffic no longer wakes application subscribers when public readiness is
unchanged; raw capture, data, EOF, state transitions and neighbor changes still
wake them. One in-order TCP data ACK can now be piggybacked on the application's
response; a service timer with a period no longer than 40 ms flushes it even
without a response. Every second segment, duplicates/out-of-order data, gap
fills, FIN and zero-window events are acknowledged immediately. Without a
timer, ACKs remain immediate. Failed ACK submission remains pending; connection
reset clears its generation's pending ACK. See
[RFC 9293 section 3.8.6.3](https://www.rfc-editor.org/rfc/rfc9293.html#section-3.8.6.3).
Neither Kernel/HAL, memory attributes nor NIC interrupt moderation changed.
See the measurements.

`net-control report` explicitly writes software counters, DMA state and MAC
counter deltas to the system log without changing IP settings or resetting the
interface. MAC deltas clear on read; RX-overrun IRQ events may coalesce and do
not count individual lost packets. Optional local-counter profiling requires
a `NANAMI_NET_PROFILE=1` build and is disabled in ordinary builds. Use separate
instrumented and uninstrumented runs when measuring throughput.

Host and QEMU regression commands are documented in
[network tests](../tests/network/README.md). Virtual throughput is not a
measurement of the physical I219/I211 system; repeat the same request count,
concurrency and keep-alive policy on that system to compare the reported
approximately 50 rps. The existing stack's outgoing TCP retransmission and
congestion-control limitations are not resolved by the throughput changes alone.

## TCP loss recovery

Each connection has 46,720 bytes of reserved receive capacity (32 local-MSS
segments), rather than a single 1,460-byte window. The receive RPC can drain
multiple segments into the caller's requested SHM range, bounded by that
capacity and the existing 16-bit metadata length. One slow reader cannot
consume another connection's advertised credit. Reads reopen the window after
an additional min(MSS, half the buffer) bytes become free; smaller reads never shrink the
already advertised right edge. The bounded static RX pool is about 46 MiB
for 1,024 connection records, including bookkeeping. A larger window removes
the one-packet-per-RTT limit, but is not a measured guarantee of Internet speed.

TCP retains unacknowledged SYN, data and FIN independently of NIC completion.
A fixed pool holds 2,048 segments, with a maximum of 32 per connection; normal
queue insertion is O(1). The server copies accepted bytes before transmission,
so later writes to a client's shared buffer cannot change a retransmission.
Exhausted storage returns ordinary write backpressure; an ACK that restores
capacity wakes blocked clients. Partial cumulative ACKs trim the retained
prefix, including when sequence numbers wrap or only FIN remains outstanding.

The existing service-maintenance timer checks actual monotonic deadlines.
The oldest outstanding segment is retried after 1 second, with exponential
backoff capped at 16 seconds. Six unanswered retransmissions close the
connection and release its storage. NIC admission failures do not consume
the retry budget or advance sequence space. SYN advertises the local MSS;
the peer's MSS limits outgoing segments, with the IPv4 default of 536 bytes
when no MSS option is present. This is not a complete congestion-control,
SACK, out-of-order buffering or path-MTU implementation.

A QEMU test drops one outgoing APT TLS packet and requires both an identical
TCP retransmission and a successful HTTPS `apt update`. Before loss recovery,
the same condition produces APT's `Could not wait for server fd - select
(11: Resource temporarily unavailable)` error. That message can report a
socket's earlier `EAGAIN` after a select timeout; it does not by itself prove
that select returned `EAGAIN`. See the [Debian desktop check](../thirdparty/debian/README.md).
