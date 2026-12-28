use crate::Word;

#[path = "net/settings.rs"]
pub mod settings;
pub use settings::*;
#[path = "net/packet_ring.rs"]
pub mod packet_ring;
#[path = "net/tcp_channel.rs"]
pub mod tcp_channel;

pub const NET_DEVICE_REQUEST_SEND: Word = 0x2001;
pub const NET_DEVICE_REQUEST_RECV: Word = 0x2002;
pub const NET_DEVICE_REQUEST_CONTROL: Word = 0x2003;
pub const NET_DEVICE_REQUEST_RECV_BATCH: Word = 0x2004;
/// SEND_BATCH(offset, count): fixed-stride records, u32 LE length then frame.
/// Validates ALL lengths/bounds before consuming anything. Returns
/// (OK, accepted_record_count, stop_status). A full ring returns WOULD_BLOCK
/// in stop_status, including after a prefix; accepted records must not repeat.
pub const NET_DEVICE_REQUEST_SEND_BATCH: Word = 0x2005;
/// TX ring full; no bytes were consumed. Retry after progress/notification.
pub const NET_DEVICE_RESPONSE_WOULD_BLOCK: Word = 0x2000_0001;

pub const NET_DEVICE_CONTROL_LINK_UP: Word = 1;
pub const NET_DEVICE_CONTROL_LINK_DOWN: Word = 2;
pub const NET_DEVICE_CONTROL_ATTACH_SHARED_MEMORY: Word = 16;
pub const NET_DEVICE_CONTROL_GET_MAC: Word = 17;
pub const NET_DEVICE_CONTROL_ATTACH_RX_NOTIFICATION: Word = 18;
pub const NET_DEVICE_CONTROL_GET_FEATURES: Word = 19;
pub const NET_DEVICE_FEATURE_RECV_BATCH: Word = 1;
/// Optional physical-port inventory. Existing single-port providers need not implement it.
pub const NET_DEVICE_FEATURE_PORTS: Word = 2;
pub const NET_DEVICE_FEATURE_SEND_BATCH: Word = 4;
pub const NET_DEVICE_FEATURE_PACKET_RINGS: Word = 8;
/// Owner-only negotiation, before publication: ENABLE_PACKET_RINGS(version).
/// Fixed TX/RX locations/layout are defined by packet_ring. Replies version,
/// capacity; mapping and existing RX notification must be attached first.
pub const NET_DEVICE_CONTROL_ENABLE_PACKET_RINGS: Word = 24;
/// Owner has stopped submitting old traffic; discard queued software TX.
/// RX consumer is discarded by the owner after this synchronous boundary.
pub const NET_DEVICE_CONTROL_PURGE_PACKET_RINGS: Word = 25;
pub const NET_NOTIFICATION_TX: Word = 1 << 21;
pub const NET_DEVICE_TX_BATCH_MAX: usize = 32;
pub const NET_DEVICE_TX_SLOT_STRIDE: usize = 1540;
/// PORT_COUNT returns (count, active_index). PORT_INFO(index) returns (PCI BDF,
/// carrier: bit 0). SELECT_PORT(index) returns the selected MAC, packed like GET_MAC.
/// Selection requires the SHM owner and does not change the shared-memory attachment.
pub const NET_DEVICE_CONTROL_PORT_COUNT: Word = 20;
pub const NET_DEVICE_CONTROL_PORT_INFO: Word = 21;
pub const NET_DEVICE_CONTROL_SELECT_PORT: Word = 22;
/// Optional, SHM-owner-only failure snapshot. Logs device DMA/register state;
/// returns (pending TX descriptors, next RX descriptor ready). No reset/retry.
pub const NET_DEVICE_CONTROL_REPORT_STATUS: Word = 23;
pub const NET_DEVICE_PORT_CARRIER: Word = 1;

/// RECV_BATCH(offset, slots) writes up to `slots` fixed-stride records and
/// returns their count. Each record is a little-endian u32 length followed by
/// that many frame bytes. Unused bytes/records are unspecified. Bounds are
/// validated before dequeuing; the legacy single-frame API remains available.
pub const NET_DEVICE_RX_BATCH_MAX: usize = 32;
pub const NET_DEVICE_RX_FRAME_MAX: usize = 1536;
pub const NET_DEVICE_RX_SLOT_STRIDE: usize = 4 + NET_DEVICE_RX_FRAME_MAX;

pub const NET_SERVICE_REQUEST_SEND: Word = 0x3001;
pub const NET_SERVICE_REQUEST_RECV: Word = 0x3002;
pub const NET_SERVICE_REQUEST_CONTROL: Word = 0x3003;
pub const NET_SERVICE_REQUEST_STATS: Word = 0x3004;
/// Non-consuming, owner-scoped readiness: arg0=kind, arg1=port/connection ID.
pub const NET_SERVICE_REQUEST_READINESS: Word = 0x3005;
/// Read-only ARP snapshot: arg0=SHM offset, arg1=capacity in bytes; returns count.
/// Records contain IPv4 (4 bytes), MAC (6 bytes), then two reserved zero bytes.
pub const NET_SERVICE_REQUEST_ARP_SNAPSHOT: Word = 0x3006;
/// SET_SETTINGS(mode, address|mask<<32, gateway|dns<<32, expected_revision).
/// Saves a validated draft. Reload applies it and terminates existing flows.
pub const NET_SERVICE_REQUEST_SET_SETTINGS: Word = 0x3007;
pub const NET_SERVICE_CONTROL_GET_SETTINGS: Word = 20;
pub const NET_SERVICE_CONTROL_RELOAD: Word = 21;
pub const NET_SERVICE_CONTROL_GET_CONFIG_STATE: Word = 22;
pub const NET_SERVICE_CONTROL_GET_FEATURES: Word = 23;
/// Explicit diagnostic snapshot: logs network/profile and backend DMA/MAC
/// counters. Does not reconfigure/reset the interface; MAC deltas clear on read.
pub const NET_SERVICE_CONTROL_REPORT_STATUS: Word = 24;
pub const NET_SERVICE_FEATURE_TCP_EXCHANGE: Word = 1;
pub const NET_SERVICE_FEATURE_TCP_BATCH: Word = 2;
pub const NET_SERVICE_FEATURE_TCP_CHANNEL: Word = 4;
/// ENABLE_TCP_CHANNEL(version, bound_notification_slot). Owner SHM and RX
/// notification must be attached. Replies (version, capacity); idempotent.
/// Command header: id,len,flags,opcode,status,result,epoch,zero (u32 LE).
/// WRITE has <=1460 bytes at +32. READ has filter id (0=any), 1..128 slots;
/// nonzero filter allows one slot. Result is accepted bytes / DATA records.
/// READ status WOULD_BLOCK means capacity/budget, not an empty TCP queue.
/// DATA: id,len,local_fin,epoch followed by bytes. All lengths are bounded.
/// Legacy TCP data RPCs are forbidden once enabled, to preserve ordering.
pub const NET_SERVICE_CONTROL_ENABLE_TCP_CHANNEL: Word = 25;
/// Another writer changed the draft. Fetch a fresh snapshot before retrying.
pub const NET_SERVICE_RESPONSE_CONFIG_CONFLICT: Word = 0x3000_0002;
pub const NET_ARP_ENTRY_BYTES: usize = 12;
pub const NET_ARP_MAX_ENTRIES: usize = 32;
pub const NET_READINESS_UDP: Word = 1;
pub const NET_READINESS_TCP: Word = 2;
pub const NET_READINESS_LISTENER: Word = 3;
pub const NET_READINESS_ICMP: Word = 4;
pub const NET_READY_READ: Word = 1;
pub const NET_READY_WRITE: Word = 2;
pub const NET_READY_HANGUP: Word = 4;
pub const NET_READY_ERROR: Word = 8;
pub const NET_READY_READ_CLOSED: Word = 16;
pub const NET_SERVICE_REQUEST_UDP_SEND: Word = 0x3010;
pub const NET_SERVICE_REQUEST_UDP_RECV: Word = 0x3011;
pub const NET_SERVICE_REQUEST_TCP_SEND: Word = 0x3020;
pub const NET_SERVICE_REQUEST_TCP_RECV: Word = 0x3021;
pub const NET_SERVICE_REQUEST_TCP_ACCEPT: Word = 0x3022;
pub const NET_SERVICE_REQUEST_TCP_CONNECT: Word = 0x3023;
/// Optional TCP send followed by one multiplexed receive, in a single IPC.
/// Args match TCP_SEND; connection ID 0 means no TX. Bit 8 of flags enables RX.
/// RX uses metadata at SHM[0..12] and payload at SHM[16..1476]. Nonempty TX
/// must not overlap this reserved prefix. All bounds are checked before I/O.
/// Response is (OK, status32 | sent32<<32,
/// received16 | connection_id32<<16 | local_fin1<<48). local_fin annotates EOF
/// when our write side has already sent FIN; it must not provoke another FIN.
/// TX failure/backpressure does not prevent RX; callers must consume both
/// independent outcomes. Existing SEND/RECV APIs and wire metadata stay valid.
pub const NET_SERVICE_REQUEST_TCP_EXCHANGE: Word = 0x3024;
pub const NET_TCP_EXCHANGE_RECEIVE: Word = 0x100;
pub const NET_TCP_EXCHANGE_LOCAL_FIN: Word = 1 << 48;
pub const NET_TCP_EXCHANGE_RX_OFFSET: usize = 16;
pub const NET_TCP_EXCHANGE_RX_MAX: usize = 1460;
pub const NET_TCP_EXCHANGE_RESERVED: usize = NET_TCP_EXCHANGE_RX_OFFSET + NET_TCP_EXCHANGE_RX_MAX;
/// TCP_BATCH(tx_offset, tx_count, rx_offset, rx_slots), <=32 records each.
/// Records have 16-byte LE headers then <=1460 payload bytes, stride 1488.
/// TX input header: [connection_id:u32, length:u32, TCP flags:u32, zero:u32].
/// TX output: [same id, same length, status:u32, accepted_bytes:u32].
/// RX output: [id:u32, length:u32, local_fin:0|1:u32, zero:u32]. EOF has length 0.
/// TX/RX regions must be disjoint; all metadata/ranges are snapshotted and
/// validated before I/O. Each TX has an independent status/prefix; RX continues
/// during TX backpressure. Returns (OK, tx_count, rx_count). Accepted TX may
/// reside in the provider's bounded queue until DMA is available. Never replay
/// a batch with unknown RPC progress. Old SEND/RECV/EXCHANGE remain available.
pub const NET_SERVICE_REQUEST_TCP_BATCH: Word = 0x3025;
pub const NET_TCP_BATCH_MAX: usize = 32;
pub const NET_TCP_BATCH_HEADER: usize = 16;
pub const NET_TCP_BATCH_STRIDE: usize = 1488;
pub const NET_SERVICE_REQUEST_DNS_QUERY: Word = 0x3030;
pub const NET_SERVICE_REQUEST_ICMP_SEND: Word = 0x3040;
pub const NET_SERVICE_REQUEST_ICMP_RECV: Word = 0x3041;

pub const NET_SERVICE_CONTROL_LINK_UP: Word = 1;
pub const NET_SERVICE_CONTROL_LINK_DOWN: Word = 2;
pub const NET_SERVICE_CONTROL_POLL: Word = 3;
pub const NET_SERVICE_CONTROL_ATTACH_SHARED_MEMORY: Word = 16;
pub const NET_SERVICE_CONTROL_GET_IPV4_CONFIG: Word = 17;
/// GET_MAC returns (packed MAC, service link flags). Older servers leave
/// the second word zero for their always-up virtual interface.
pub const NET_SERVICE_CONTROL_GET_MAC: Word = 18;
pub const NET_SERVICE_MAC_LINK_DOWN: Word = 1;
pub const NET_SERVICE_CONTROL_GET_IPV4_NETMASK: Word = 19;
pub const NET_SERVICE_CONTROL_UDP_BIND: Word = 32;
pub const NET_SERVICE_CONTROL_TCP_BIND: Word = 33;
pub const NET_SERVICE_CONTROL_UDP_UNBIND: Word = 34;
pub const NET_SERVICE_CONTROL_TCP_UNBIND: Word = 35;
pub const NET_SERVICE_CONTROL_ATTACH_RX_NOTIFICATION: Word = 36;

pub const NET_NOTIFICATION_RX: Word = 1 << 20;

/// TCP_SEND could not resolve the next-hop MAC. No data or FIN was consumed;
/// retain the response and retry after receiving packets or a retry timer.
pub const NET_SERVICE_RESPONSE_WOULD_BLOCK: Word = 0x3000_0001;

pub const TCP_RX_META_LEN: Word = 12;
pub const TCP_ACCEPT_META_LEN: Word = 12;
pub const ICMP_RX_META_LEN: Word = 8;
