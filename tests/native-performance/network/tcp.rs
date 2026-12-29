//! Real TCP wire/state/receive code. Only IPC/shared memory and the NIC are faked.
use super::*;
use std::cmp::min;
#[path = "../../../nanami/servers/libs/net-wire/src/lib.rs"]
#[allow(unused_attributes)]
mod wire;
use wire::{checksum16, ipv4_checksum, read_u16_be, read_u32_be, write_u16_be, write_u32_be};
#[path = "../../../nanami/servers/apps/net-server/src/app/tcp_state.rs"]
mod state;
use state::*;
#[path = "../../../nanami/servers/apps/net-server/src/app/tcp_rx.rs"]
mod rx;
use rx::{TcpRxBuffer, TcpRxQueue};
#[path = "../../../nanami/servers/apps/net-server/src/app/tcp_tx.rs"]
mod tcp_tx;
#[path = "../../../nanami/servers/apps/net-server/src/app/tcp_wire.rs"]
mod tcp_wire;
use tcp_wire::emit_tcp_segment;
#[path = "../../../nanami/servers/apps/net-server/src/app/readiness.rs"]
mod readiness;
#[path = "../../../nanami/servers/apps/net-server/src/app/tcp.rs"]
mod tcp;
#[path = "../../../nanami/servers/apps/net-server/src/app/tcp_ack.rs"]
mod tcp_ack;
#[path = "../../../nanami/servers/apps/net-server/src/app/tcp_batch.rs"]
mod tcp_batch;
#[path = "../../../nanami/servers/apps/net-server/src/app/tcp_exchange.rs"]
mod tcp_exchange;
mod backend_tx {
    pub struct Device(pub usize, pub Option<()>, pub usize);
}
struct NoTx;
impl NoTx {
    fn begin(&self) {}
    fn finish(&self, _: &mut backend_tx::Device) {}
}
#[path = "../../../nanami/servers/apps/net-server/src/app/tcp_index.rs"]
mod tcp_index;
#[path = "../../../nanami/servers/apps/net-server/src/app/tcp_send.rs"]
mod tcp_send;
use rx::handle_tcp_recv_request;
use tcp_index::{active_tcp_connection_index, TcpIndex};
use tcp_send::handle_tcp_send_request;

const ETH_HDR_LEN: usize = 14;
const IPV4_HDR_LEN: usize = 20;
const BACKEND_TX_OFFSET: Word = 0;
const PEER_IP: [u8; 4] = [10, 0, 2, 2];
const REQUEST_PUMP_BURST: usize = 128;
fn pump_backend_with_budget(_: &mut NetRuntime, _: &mut NetStats, _: usize) -> Word {
    0
}
fn map_request_error_to_status(error: RequestError) -> Word {
    match error {
        RequestError::Status(s) => s,
        _ => OS_RESPONSE_FATAL,
    }
}
#[derive(Clone, Copy)]
struct Session {
    caller_id: Word,
    shm_local: Word,
    shm_size: Word,
}
struct NetRuntime {
    backend_tx: NoTx,
    net_device_port: Word,
    backend_async: Option<()>,
    backend_shm_local: Word,
    mac: [u8; 6],
    ip: [u8; 4],
    tcp_connections: [TcpConnection; TCP_MAX_CONNECTIONS],
    tcp_tx: RefCell<tcp_tx::Queue>,
    tcp_index: TcpIndex,
    tcp_ack: tcp_ack::Pending,
    tcp_rx: TcpRxQueue,
    udp_rx: udp_rx::Queue<'static>,
    icmp_rx: IcmpRxQueue,
    session: Session,
    tx: std::cell::UnsafeCell<[u8; 2048]>,
    emitted: RefCell<Vec<Vec<u8>>>,
    notifications: std::cell::Cell<usize>,
    _storage: BufferStorage,
}
// Release fixture buffers after the queues that borrow them have been dropped.
struct BufferStorage(
    *mut [TcpRxBuffer; TCP_MAX_CONNECTIONS],
    *mut [tcp_tx::Segment; tcp_tx::CAPACITY],
    *mut [udp_rx::Datagram; udp_rx::CAPACITY],
);
impl Drop for BufferStorage {
    fn drop(&mut self) {
        unsafe {
            drop(Box::from_raw(self.0));
            drop(Box::from_raw(self.1));
            drop(Box::from_raw(self.2));
        }
    }
}
#[derive(Default)]
struct NetStats {
    tcp_rx: Word,
    tcp_tx: Word,
}
#[derive(Default)]
struct IcmpRxQueue {
    entries: Vec<IcmpRxEntry>,
}
struct IcmpRxEntry {
    used: bool,
    owner_id: Word,
    identifier: u16,
}
fn get_backend_shm_ptr(runtime: &NetRuntime, _: Word) -> *mut u8 {
    runtime.tx.get().cast()
}
fn emit_frame(runtime: &NetRuntime, len: usize) -> Result<Word, RequestError> {
    if let Some(error) = FAKE.with(|f| f.borrow().send_error) {
        return Err(error);
    }
    if FAKE
        .with(|f| f.borrow().segment_fail_after)
        .is_some_and(|limit| runtime.emitted.borrow().len() >= limit)
    {
        return Err(RequestError::Status(net::NET_SERVICE_RESPONSE_WOULD_BLOCK));
    }
    let frame = unsafe { std::slice::from_raw_parts(runtime.tx.get().cast::<u8>(), len) };
    runtime.emitted.borrow_mut().push(frame.to_vec());
    Ok(len)
}
fn notify_client_sessions(runtime: &NetRuntime) {
    runtime.notifications.set(runtime.notifications.get() + 1);
}
fn session_for(runtime: &NetRuntime, owner: Word) -> Option<Session> {
    (owner == runtime.session.caller_id).then_some(runtime.session)
}
fn session_for_tcp_port(runtime: &NetRuntime, port: u16) -> Option<Session> {
    (port == 80).then_some(runtime.session)
}
fn next_hop_ip(_: &NetRuntime, ip: [u8; 4]) -> [u8; 4] {
    ip
}
fn emit_arp_request(_: &NetRuntime, _: [u8; 4]) -> Result<(), RequestError> {
    Ok(())
}
fn arp_lookup(_: &NetRuntime, _: [u8; 4]) -> Option<[u8; 6]> {
    Some([2; 6])
}

#[test]
fn readiness_is_owner_scoped_and_does_not_consume_tcp_data_or_accept() {
    let (_shm, mut runtime, mut stats) = setup();
    connect(&mut runtime, &mut stats, 0, 100);
    let id = runtime.tcp_connections[0].connection_id;
    let query = |runtime: &NetRuntime, kind, id, owner| {
        readiness::handle_readiness_request(
            runtime,
            ipc::ServiceRequest {
                identifier: owner,
                arg0: kind,
                arg1: id,
                ..ipc::ServiceRequest::default()
            },
        )
    };
    assert_eq!(
        query(&runtime, net::NET_READINESS_TCP, id, 1),
        (0, net::NET_READY_WRITE, 0)
    );
    assert_ne!(query(&runtime, net::NET_READINESS_TCP, id, 2).0, 0);
    runtime.tcp_rx.push(0, 0, b"data");
    for _ in 0..3 {
        assert_eq!(
            query(&runtime, net::NET_READINESS_TCP, id, 1).1,
            net::NET_READY_READ | net::NET_READY_WRITE
        );
    }
    let mut dst = [0; 4];
    assert!(runtime
        .tcp_rx
        .read_for(&runtime.tcp_connections, 1, id, &mut dst)
        .is_some());
    assert_eq!(&dst, b"data");
    runtime.tcp_connections[0].accepted = false;
    assert_eq!(
        query(&runtime, net::NET_READINESS_LISTENER, 80, 1).1,
        net::NET_READY_READ
    );
    assert_eq!(query(&runtime, net::NET_READINESS_LISTENER, 81, 1).1, 0);
    assert!(!runtime.tcp_connections[0].accepted);
    runtime.tcp_connections[0].state = TCP_STATE_CLOSE_WAIT;
    assert_eq!(
        query(&runtime, net::NET_READINESS_TCP, id, 1).1,
        net::NET_READY_READ | net::NET_READY_WRITE | net::NET_READY_READ_CLOSED
    );
}

#[test]
fn readiness_filters_datagram_queues_by_owner_and_port_without_dequeuing() {
    let (_shm, mut runtime, _) = setup();
    for (owner, port) in [(2, 53), (1, 54)] {
        assert!(runtime.udp_rx.bind(owner, port));
        assert!(runtime.udp_rx.push([1; 4], runtime.ip, 53, port, b"reply"));
    }
    runtime.icmp_rx.entries.push(IcmpRxEntry {
        used: true,
        owner_id: 1,
        identifier: 100,
    });
    let query = |runtime: &NetRuntime, kind, id| {
        readiness::handle_readiness_request(
            runtime,
            ipc::ServiceRequest {
                identifier: 1,
                arg0: kind,
                arg1: id,
                ..ipc::ServiceRequest::default()
            },
        )
        .1
    };
    assert_eq!(
        query(&runtime, net::NET_READINESS_UDP, 0),
        net::NET_READY_WRITE
    );
    assert_eq!(
        query(&runtime, net::NET_READINESS_UDP, 53),
        net::NET_READY_WRITE
    );
    assert_eq!(
        query(&runtime, net::NET_READINESS_UDP, 54),
        net::NET_READY_READ | net::NET_READY_WRITE
    );
    assert_eq!(
        query(&runtime, net::NET_READINESS_ICMP, 101),
        net::NET_READY_WRITE
    );
    assert_eq!(
        query(&runtime, net::NET_READINESS_ICMP, 100),
        net::NET_READY_READ | net::NET_READY_WRITE
    );
    assert_eq!(runtime.udp_rx.count, 2);
    assert_eq!(runtime.icmp_rx.entries.len(), 1);
}

fn setup() -> (Vec<u8>, NetRuntime, NetStats) {
    FAKE.with(|f| *f.borrow_mut() = Fake::default());
    let mut shm = vec![0; 4096];
    let buffers: Box<[TcpRxBuffer]> = (0..TCP_MAX_CONNECTIONS)
        .map(|_| TcpRxBuffer::EMPTY)
        .collect();
    let tx: Box<[tcp_tx::Segment]> = (0..tcp_tx::CAPACITY)
        .map(|_| tcp_tx::Segment::EMPTY)
        .collect();
    let buffers = Box::into_raw(buffers.try_into().ok().unwrap());
    let tx = Box::into_raw(tx.try_into().ok().unwrap());
    let udp = Box::into_raw(udp::buffers());
    let runtime = NetRuntime {
        backend_tx: NoTx,
        backend_async: None,
        backend_shm_local: 0,
        net_device_port: 0,
        mac: [4; 6],
        ip: [10, 0, 2, 15],
        tcp_connections: [TcpConnection::EMPTY; TCP_MAX_CONNECTIONS],
        tcp_tx: RefCell::new(tcp_tx::Queue::new(unsafe { &mut *tx })),
        tcp_index: TcpIndex::EMPTY,
        tcp_ack: tcp_ack::Pending::new(false),
        udp_rx: udp_rx::Queue::new(unsafe { &mut *udp }),
        icmp_rx: IcmpRxQueue::default(),
        tcp_rx: TcpRxQueue::new(unsafe { &mut *buffers }),
        session: Session {
            caller_id: 1,
            shm_local: shm.as_mut_ptr() as Word,
            shm_size: shm.len(),
        },
        tx: std::cell::UnsafeCell::new([0; 2048]),
        emitted: RefCell::default(),
        notifications: std::cell::Cell::new(0),
        _storage: BufferStorage(buffers, tx, udp),
    };
    (shm, runtime, NetStats::default())
}

#[test]
fn indexed_ids_survive_reuse_but_reject_stale_and_foreign_handles() {
    let (_shm, mut runtime, mut stats) = setup();
    let mut previous = 0;
    for _ in 0..2048 {
        connect(&mut runtime, &mut stats, 0, 100);
        let id = runtime.tcp_connections[0].connection_id;
        assert!(id <= u32::MAX as Word);
        assert_ne!(id, 0);
        assert_ne!(id, previous);
        assert_eq!(active_tcp_connection_index(&runtime, 1, id), Some(0));
        assert_eq!(active_tcp_connection_index(&runtime, 2, id), None);
        if previous != 0 {
            assert_eq!(active_tcp_connection_index(&runtime, 1, previous), None);
        }
        tcp::tcp_reset(&mut runtime, 0);
        assert_eq!(active_tcp_connection_index(&runtime, 1, id), None);
        assert_eq!(
            runtime
                .tcp_index
                .find(&runtime.tcp_connections, PEER_IP, 1000, 80),
            None
        );
        assert_eq!(runtime.tcp_index.vacant(), Some(0));
        previous = id;
    }
}

#[test]
fn tcp_index_removal_preserves_colliding_connections_and_reuses_free_slots() {
    let (_shm, mut runtime, mut stats) = setup();
    for index in 0..TCP_MAX_CONNECTIONS {
        connect(&mut runtime, &mut stats, index, 100);
    }
    assert_eq!(runtime.tcp_index.vacant(), None);
    for index in (0..TCP_MAX_CONNECTIONS).step_by(3) {
        tcp::tcp_reset(&mut runtime, index);
    }
    for index in 0..TCP_MAX_CONNECTIONS {
        let found =
            runtime
                .tcp_index
                .find(&runtime.tcp_connections, PEER_IP, 1000 + index as u16, 80);
        assert_eq!(found, if index % 3 == 0 { None } else { Some(index) });
    }
    for index in (0..TCP_MAX_CONNECTIONS).step_by(3) {
        assert_eq!(runtime.tcp_index.vacant(), Some(index));
        connect(&mut runtime, &mut stats, index, 200);
    }
    assert_eq!(runtime.tcp_index.vacant(), None);
}
fn packet(
    runtime: &mut NetRuntime,
    stats: &mut NetStats,
    port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    data: &[u8],
) -> bool {
    let options: &[u8] = if flags & TCP_FLAG_SYN != 0 { &[2, 4, 5, 180] } else { &[] };
    packet_with_options(runtime, stats, port, seq, ack, flags, data, options)
}

fn packet_with_options(
    runtime: &mut NetRuntime,
    stats: &mut NetStats,
    port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    data: &[u8],
    options: &[u8],
) -> bool {
    assert_eq!(options.len() % 4, 0);
    let header = TCP_HDR_LEN + options.len();
    let mut frame = vec![0; ETH_HDR_LEN + IPV4_HDR_LEN + header + data.len()];
    frame[6..12].copy_from_slice(&[2; 6]);
    let tcp = &mut frame[ETH_HDR_LEN + IPV4_HDR_LEN..];
    write_u16_be(&mut tcp[..2], port);
    write_u16_be(&mut tcp[2..4], 80);
    write_u32_be(&mut tcp[4..8], seq);
    write_u32_be(&mut tcp[8..12], ack);
    tcp[12] = 0x50;
    tcp[13] = flags;
    tcp[TCP_HDR_LEN..header].copy_from_slice(options);
    tcp[12] = (header as u8 / 4) << 4;
    tcp[header..].copy_from_slice(data);
    tcp::process_tcp(runtime, stats, &frame, IPV4_HDR_LEN, PEER_IP, frame.len())
}
fn connect(runtime: &mut NetRuntime, stats: &mut NetStats, index: usize, seq: u32) -> u32 {
    let port = 1000 + index as u16;
    packet(
        runtime,
        stats,
        port,
        seq.wrapping_sub(1),
        0,
        TCP_FLAG_SYN,
        b"",
    );
    let ack = runtime.tcp_connections[index].snd_nxt;
    packet(runtime, stats, port, seq, ack, TCP_FLAG_ACK, b"");
    assert_eq!(runtime.tcp_connections[index].state, TCP_STATE_ESTABLISHED);
    ack
}

#[test]
fn lost_syn_ack_is_retried_with_mss_and_valid_checksums() {
    let (_shm, mut runtime, mut stats) = setup();
    packet(&mut runtime, &mut stats, 1000, 99, 0, TCP_FLAG_SYN, b"");
    let expected = runtime.emitted.borrow()[0].clone();
    let tcp_base = ETH_HDR_LEN + IPV4_HDR_LEN;
    assert_eq!(expected[tcp_base + 12], 0x60);
    assert_eq!(&expected[tcp_base + TCP_HDR_LEN..], &[2, 4, 5, 180]);
    assert_eq!(checksum16(&expected[ETH_HDR_LEN..tcp_base], 0), 0);
    let pseudo_sum = expected[ETH_HDR_LEN + 12..tcp_base]
        .chunks_exact(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]) as u32)
        .sum::<u32>()
        + 6
        + (expected.len() - tcp_base) as u32;
    assert_eq!(checksum16(&expected[tcp_base..], pseudo_sum), 0);
    runtime.emitted.borrow_mut().clear();
    tcp::retry_transmissions(&mut runtime, &mut stats, 1000);
    assert_eq!(runtime.emitted.borrow().as_slice(), &[expected]);
    let ack = runtime.tcp_connections[0].snd_nxt;
    packet(&mut runtime, &mut stats, 1000, 100, ack, TCP_FLAG_ACK, b"");
    runtime.emitted.borrow_mut().clear();
    tcp::retry_transmissions(&mut runtime, &mut stats, 100_000);
    assert!(runtime.emitted.borrow().is_empty());
    assert_eq!(runtime.tcp_connections[0].state, TCP_STATE_ESTABLISHED);
}

#[test]
fn failed_syn_ack_admission_rolls_back_the_unpublished_connection() {
    let (_shm, mut runtime, mut stats) = setup();
    FAKE.with(|f| f.borrow_mut().segment_fail_after = Some(0));
    packet(&mut runtime, &mut stats, 1000, 99, 0, TCP_FLAG_SYN, b"");
    assert!(!runtime.tcp_connections[0].active);
    assert!(runtime
        .tcp_index
        .find(&runtime.tcp_connections, PEER_IP, 1000, 80)
        .is_none());
    FAKE.with(|f| f.borrow_mut().segment_fail_after = None);
    connect(&mut runtime, &mut stats, 0, 100);
}

#[test]
fn retransmission_nic_backpressure_does_not_exhaust_the_wire_retry_budget() {
    let (_shm, runtime, _) = setup();
    let mut queue = runtime.tcp_tx.borrow_mut();
    queue.send(0, 0, TCP_FLAG_SYN, b"", |_| Ok(1)).unwrap();
    for now in (1000..=10_000).step_by(1000) {
        assert!(queue
            .retry(now, |_, _, _, _| false)
            .iter()
            .all(|bits| *bits == 0));
    }
    let mut emitted = false;
    let failed = queue.retry(11_000, |_, seq, flags, data| {
        assert_eq!((seq, flags, data), (0, TCP_FLAG_SYN, &b""[..]));
        emitted = true;
        true
    });
    assert!(emitted);
    assert!(failed.iter().all(|bits| *bits == 0));
}

#[test]
fn lost_data_retries_the_owned_bytes_and_ack_stops_the_timer() {
    let (mut shm, mut runtime, mut stats) = setup();
    let seq = connect(&mut runtime, &mut stats, 0, 100);
    let id = runtime.tcp_connections[0].connection_id;
    runtime.emitted.borrow_mut().clear();
    shm[..5].copy_from_slice(b"hello");
    let result = handle_tcp_send_request(
        &mut runtime,
        ipc::ServiceRequest {
            identifier: 1,
            arg0: 0,
            arg1: 5,
            arg2: TCP_FLAG_ACK as Word,
            arg3: id,
            ..Default::default()
        },
        &mut stats,
    );
    assert_eq!(result, (OS_RESPONSE_OK, 5, 0));
    shm[..5].fill(b'x');
    runtime.emitted.borrow_mut().clear(); // The wire loses the accepted segment.
    tcp::retry_transmissions(&mut runtime, &mut stats, 999);
    assert!(runtime.emitted.borrow().is_empty());
    tcp::retry_transmissions(&mut runtime, &mut stats, 1000);
    {
        let frames = runtime.emitted.borrow();
        assert_eq!(frames.len(), 1);
        assert_eq!(
            read_u32_be(&frames[0][ETH_HDR_LEN + IPV4_HDR_LEN + 4..]),
            seq
        );
        assert_eq!(
            &frames[0][ETH_HDR_LEN + IPV4_HDR_LEN + TCP_HDR_LEN..],
            b"hello"
        );
    }
    packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        seq.wrapping_add(5),
        TCP_FLAG_ACK,
        b"",
    );
    runtime.emitted.borrow_mut().clear();
    tcp::retry_transmissions(&mut runtime, &mut stats, 100_000);
    assert!(runtime.emitted.borrow().is_empty());
}

#[test]
fn partial_ack_wraps_and_keeps_only_the_unacknowledged_fin() {
    let (_shm, runtime, _) = setup();
    let mut queue = runtime.tcp_tx.borrow_mut();
    queue
        .send(
            0,
            u32::MAX - 1,
            TCP_FLAG_ACK | TCP_FLAG_FIN,
            b"abcd",
            |_| Ok(4),
        )
        .unwrap();
    queue.acknowledge(0, 1);
    queue.retry(1000, |index, seq, flags, data| {
        assert_eq!(
            (index, seq, flags, data),
            (0, 1, TCP_FLAG_ACK | TCP_FLAG_FIN, &b"d"[..])
        );
        true
    });
    queue.acknowledge(0, 2);
    queue.retry(2000, |_, seq, flags, data| {
        assert_eq!(
            (seq, flags, data),
            (2, TCP_FLAG_ACK | TCP_FLAG_FIN, &b""[..])
        );
        true
    });
    queue.acknowledge(0, 3);
    queue.retry(100_000, |_, _, _, _| panic!("ACKed FIN retransmitted"));
}

#[test]
fn retransmit_capacity_and_failed_nic_admission_never_lose_owned_sequence_space() {
    let (_shm, runtime, _) = setup();
    let mut queue = runtime.tcp_tx.borrow_mut();
    assert!(queue
        .send(0, 0, TCP_FLAG_ACK, b"x", |_| Err(RequestError::Transport))
        .is_err());
    queue.retry(100_000, |_, _, _, _| panic!("failed send published"));
    for seq in 0..tcp_tx::CAPACITY as u32 {
        queue
            .send(
                seq as usize / tcp_tx::PER_CONNECTION,
                seq % tcp_tx::PER_CONNECTION as u32,
                TCP_FLAG_ACK,
                b"x",
                |_| Ok(1),
            )
            .unwrap();
    }
    assert!(!queue.writable(0));
    assert!(matches!(
        queue.send(0, tcp_tx::PER_CONNECTION as u32, TCP_FLAG_ACK, b"x", |_| {
            panic!("emitted without retaining retry data")
        }),
        Err(RequestError::Status(net::NET_SERVICE_RESPONSE_WOULD_BLOCK))
    ));
    assert!(queue.acknowledge(0, 1));
    assert!(queue.writable(0));
    for index in 0..TCP_MAX_CONNECTIONS {
        queue.reset(index);
    }
    for seq in 0..tcp_tx::CAPACITY as u32 {
        queue
            .send(
                seq as usize / tcp_tx::PER_CONNECTION,
                seq % tcp_tx::PER_CONNECTION as u32,
                TCP_FLAG_ACK,
                b"y",
                |_| Ok(1),
            )
            .unwrap();
    }
    assert!(!queue.writable(0));
}

#[test]
fn timed_out_connection_releases_retry_storage_and_wakes_its_owner() {
    let (_shm, mut runtime, mut stats) = setup();
    let seq = connect(&mut runtime, &mut stats, 0, 100);
    emit_tcp_segment(
        &runtime,
        [2; 6],
        PEER_IP,
        80,
        1000,
        seq,
        100,
        TCP_FLAG_ACK,
        TCP_PAYLOAD_MAX as u16,
        b"lost",
    )
    .unwrap();
    for now in [1000, 3000, 7000, 15_000, 31_000, 47_000, 63_000] {
        tcp::retry_transmissions(&mut runtime, &mut stats, now);
    }
    assert!(!runtime.tcp_connections[0].active);
    assert_eq!(runtime.notifications.get(), 1);
    runtime.emitted.borrow_mut().clear();
    tcp::retry_transmissions(&mut runtime, &mut stats, 100_000);
    assert!(runtime.emitted.borrow().is_empty());
}

#[test]
fn peer_mss_limits_segmentation_instead_of_sending_oversized_tls_records() {
    let (mut shm, mut runtime, mut stats) = setup();
    let seq = connect(&mut runtime, &mut stats, 0, 100);
    runtime.tcp_connections[0].peer_mss = 512;
    let id = runtime.tcp_connections[0].connection_id;
    shm[..1300].fill(9);
    runtime.emitted.borrow_mut().clear();
    assert_eq!(
        handle_tcp_send_request(
            &mut runtime,
            ipc::ServiceRequest {
                identifier: 1,
                arg0: 0,
                arg1: 1300,
                arg2: TCP_FLAG_ACK as Word,
                arg3: id,
                ..Default::default()
            },
            &mut stats
        ),
        (0, 1300, 0)
    );
    let frames = runtime.emitted.borrow();
    assert_eq!(
        frames
            .iter()
            .map(|frame| frame.len() - ETH_HDR_LEN - IPV4_HDR_LEN - TCP_HDR_LEN)
            .collect::<Vec<_>>(),
        [512, 512, 276]
    );
    assert_eq!(runtime.tcp_connections[0].snd_nxt, seq.wrapping_add(1300));
}
fn receive(
    runtime: &mut NetRuntime,
    stats: &mut NetStats,
    id: Word,
    max: Word,
) -> (Word, Word, Word) {
    rx::handle_tcp_recv_request(
        runtime,
        ipc::ServiceRequest {
            code: 0,
            identifier: 1,
            arg0: 0,
            arg1: 128,
            arg2: max,
            arg3: id,
        },
        stats,
    )
}
fn ack_window(runtime: &NetRuntime) -> (u32, u16) {
    let frames = runtime.emitted.borrow();
    let tcp = &frames.last().unwrap()[ETH_HDR_LEN + IPV4_HDR_LEN..];
    (read_u32_be(&tcp[8..12]), read_u16_be(&tcp[14..16]))
}

#[test]
fn simultaneous_gets_have_reserved_capacity_not_a_shared_32_packet_limit() {
    let (shm, mut runtime, mut stats) = setup();
    for index in 0..TCP_MAX_CONNECTIONS {
        let ack = connect(&mut runtime, &mut stats, index, 100);
        packet(
            &mut runtime,
            &mut stats,
            1000 + index as u16,
            100,
            ack,
            TCP_FLAG_ACK,
            b"GET / HTTP/1.0\r\n\r\n",
        );
        assert_eq!(runtime.tcp_connections[index].rcv_nxt, 118);
    }
    assert_eq!(runtime.tcp_rx.count, TCP_MAX_CONNECTIONS);
    for id in 1..=TCP_MAX_CONNECTIONS {
        assert_eq!(
            receive(&mut runtime, &mut stats, 0, 1400),
            (OS_RESPONSE_OK, 18, id)
        );
        assert_eq!(&shm[128..146], b"GET / HTTP/1.0\r\n\r\n");
    }
    assert_eq!(runtime.tcp_rx.count, 0);
}

#[test]
fn reordered_payload_is_held_until_the_gap_arrives_then_acked_as_one_prefix() {
    let (shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    packet(&mut runtime, &mut stats, 1000, 103, ack, TCP_FLAG_ACK, b"def");
    assert_eq!(ack_window(&runtime), (100, TCP_RX_CAPACITY as u16));
    assert_eq!(receive(&mut runtime, &mut stats, 1, 100).1, 0);
    assert_eq!(runtime.tcp_rx.count, 0);
    packet(&mut runtime, &mut stats, 1000, 106, ack, TCP_FLAG_ACK, b"ghi");
    packet(&mut runtime, &mut stats, 1000, 100, ack, TCP_FLAG_ACK, b"abc");
    assert_eq!(ack_window(&runtime).0, 109);
    assert_eq!(receive(&mut runtime, &mut stats, 1, 100).1, 9);
    assert_eq!(&shm[128..137], b"abcdefghi");
    assert_eq!(runtime.tcp_rx.count, 0);
}

fn sack_blocks(runtime: &NetRuntime) -> Vec<(u32, u32)> {
    let frames = runtime.emitted.borrow();
    let frame = frames.last().expect("emitted ACK");
    let tcp_base = ETH_HDR_LEN + IPV4_HDR_LEN;
    let tcp = &frame[tcp_base..];
    let header = (tcp[12] >> 4) as usize * 4;
    assert_eq!(checksum16(&frame[ETH_HDR_LEN..tcp_base], 0), 0);
    let pseudo = frame[ETH_HDR_LEN + 12..tcp_base].chunks_exact(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]) as u32).sum::<u32>()
        + 6 + tcp.len() as u32;
    assert_eq!(checksum16(tcp, pseudo), 0);
    if header == TCP_HDR_LEN {
        return Vec::new();
    }
    let options = &tcp[TCP_HDR_LEN..header];
    assert_eq!(&options[..3], &[1, 1, 5]);
    assert_eq!(options[3] as usize + 2, options.len());
    options[4..].chunks_exact(8)
        .map(|block| (read_u32_be(&block[..4]), read_u32_be(&block[4..]))).collect()
}

#[test]
fn sack_permission_is_negotiated_on_both_active_and_passive_connections() {
    for allowed in [false, true] {
        let (_shm, mut runtime, mut stats) = setup();
        let options: &[u8] = if allowed { &[2, 4, 5, 180, 4, 2, 1, 1] } else { &[2, 4, 5, 180] };
        packet_with_options(&mut runtime, &mut stats, 1000, 99, 0, TCP_FLAG_SYN, b"", options);
        assert_eq!(runtime.tcp_connections[0].peer_sack, allowed);
        let syn_ack = runtime.emitted.borrow()[0].clone();
        let tcp = ETH_HDR_LEN + IPV4_HDR_LEN;
        assert_eq!(&syn_ack[tcp + TCP_HDR_LEN..tcp + TCP_HDR_LEN + 4], &[2, 4, 5, 180]);
        assert_eq!(syn_ack[tcp + 12] >> 4, if allowed { 7 } else { 6 });
        if allowed {
            assert_eq!(&syn_ack[tcp + TCP_HDR_LEN + 4..], &[1, 1, 4, 2]);
        }
        let ack = runtime.tcp_connections[0].snd_nxt;
        packet(&mut runtime, &mut stats, 1000, 100, ack, TCP_FLAG_ACK, b"");
        packet(&mut runtime, &mut stats, 1000, 103, ack, TCP_FLAG_ACK, b"def");
        assert_eq!(sack_blocks(&runtime), if allowed { vec![(103, 106)] } else { vec![] });

        // Reuse the indexed tuple as an active open. The peer's SYN-ACK,
        // rather than our offer, decides whether SACKs may be sent to it.
        tcp::tcp_reset(&mut runtime, 0);
        connect(&mut runtime, &mut stats, 0, 100);
        runtime.tcp_connections[0].state = TCP_STATE_SYN_SENT;
        runtime.tcp_connections[0].rcv_nxt = 0;
        let conn = runtime.tcp_connections[0];
        emit_tcp_segment(&runtime, [2; 6], PEER_IP, 80, 1000, conn.snd_iss, 0,
            TCP_FLAG_SYN, TCP_RX_CAPACITY as u16, b"").unwrap();
        let syn = runtime.emitted.borrow().last().unwrap().clone();
        assert_eq!(&syn[tcp + TCP_HDR_LEN..], &[2, 4, 5, 180, 1, 1, 4, 2]);
        packet_with_options(&mut runtime, &mut stats, 1000, 199, conn.snd_nxt,
            TCP_FLAG_SYN | TCP_FLAG_ACK, b"", options);
        assert_eq!(runtime.tcp_connections[0].state, TCP_STATE_ESTABLISHED);
        assert_eq!(runtime.tcp_connections[0].peer_sack, allowed);
    }
}

#[test]
fn sack_reports_all_retained_blocks_with_the_triggering_block_first() {
    let (_shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    runtime.tcp_connections[0].peer_sack = true;
    for offset in [10, 30, 20] {
        packet(&mut runtime, &mut stats, 1000, 100 + offset, ack, TCP_FLAG_ACK, b"xxxxx");
    }
    assert_eq!(ack_window(&runtime).0, 100);
    assert_eq!(sack_blocks(&runtime), [(120, 125), (110, 115), (130, 135)]);
    packet(&mut runtime, &mut stats, 1000, 114, ack, TCP_FLAG_ACK, b"xxxxxxx");
    assert_eq!(sack_blocks(&runtime), [(110, 125), (130, 135)]);
    packet(&mut runtime, &mut stats, 1000, 100, ack, TCP_FLAG_ACK, &[0; 10]);
    assert_eq!(ack_window(&runtime).0, 125);
    assert_eq!(sack_blocks(&runtime), [(130, 135)]);
    packet(&mut runtime, &mut stats, 1000, 125, ack, TCP_FLAG_ACK, &[0; 5]);
    assert_eq!(ack_window(&runtime).0, 135);
    assert!(sack_blocks(&runtime).is_empty());
}

#[test]
fn sack_excludes_dropped_ranges_and_clears_on_reset() {
    let (_shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    runtime.tcp_connections[0].peer_sack = true;
    for offset in [2, 4, 6, 8, 10] {
        packet(&mut runtime, &mut stats, 1000, 100 + offset, ack, TCP_FLAG_ACK, b"x");
    }
    assert_eq!(sack_blocks(&runtime), [(108, 109), (102, 103), (104, 105), (106, 107)]);
    assert_eq!(runtime.emitted.borrow().last().unwrap().len(),
        ETH_HDR_LEN + IPV4_HDR_LEN + TCP_HDR_LEN + 36);
    runtime.tcp_rx.reset(0);
    tcp::emit_ack(&runtime, &mut stats, 0, [2; 6]);
    assert!(sack_blocks(&runtime).is_empty());
    tcp::tcp_reset(&mut runtime, 0);
    assert!(!runtime.tcp_connections[0].peer_sack);
}

#[test]
fn sack_sequence_edges_wrap_and_application_reads_do_not_move_them() {
    let (_shm, mut runtime, mut stats) = setup();
    let start = u32::MAX - 5;
    let ack = connect(&mut runtime, &mut stats, 0, start);
    runtime.tcp_connections[0].peer_sack = true;
    packet(&mut runtime, &mut stats, 1000, start.wrapping_add(8), ack, TCP_FLAG_ACK, b"xxxx");
    assert_eq!(sack_blocks(&runtime), [(2, 6)]);
    packet(&mut runtime, &mut stats, 1000, start, ack, TCP_FLAG_ACK, b"abcd");
    assert_eq!(ack_window(&runtime).0, start.wrapping_add(4));
    assert_eq!(sack_blocks(&runtime), [(2, 6)]);
    assert_eq!(receive(&mut runtime, &mut stats, 1, 4).1, 4);
    assert_eq!(sack_blocks(&runtime), [(2, 6)]);
}

#[test]
fn one_sack_reports_three_receive_holes_without_serial_timeout_recovery() {
    let (shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    runtime.tcp_connections[0].peer_sack = true;
    let segment = [b'x'; 1420]; // MSS seen in the bridged APT capture.
    let missing = [1, 3, 6];
    for index in 0..28 {
        if !missing.contains(&index) {
            packet(&mut runtime, &mut stats, 1000, 100 + index * segment.len() as u32,
                ack, TCP_FLAG_ACK, &segment);
        }
    }
    let blocks = sack_blocks(&runtime);
    assert_eq!(ack_window(&runtime).0, 1520);
    assert_eq!(blocks, [(10040, 39860), (2940, 4360), (5780, 8620)]);
    // The sender can identify and repair all three gaps from this ACK, without
    // waiting for one cumulative ACK/timeout per gap. No retained data is resent.
    for index in missing {
        packet(&mut runtime, &mut stats, 1000, 100 + index * segment.len() as u32,
            ack, TCP_FLAG_ACK, &segment);
    }
    assert_eq!(ack_window(&runtime).0, 39860);
    assert!(sack_blocks(&runtime).is_empty());
    let mut received = Vec::new();
    loop {
        let length = receive(&mut runtime, &mut stats, 1, 3000).1;
        if length == 0 {
            break;
        }
        received.extend_from_slice(&shm[128..128 + length]);
    }
    assert_eq!(received, vec![b'x'; 28 * segment.len()]);
}

#[test]
fn sack_control_options_do_not_enlarge_full_sized_application_segments() {
    let (_shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    runtime.tcp_connections[0].peer_sack = true;
    packet(&mut runtime, &mut stats, 1000, 110, ack, TCP_FLAG_ACK, b"gap");
    emit_tcp_segment(&runtime, [2; 6], PEER_IP, 80, 1000, ack, 100, TCP_FLAG_ACK,
        TCP_RX_CAPACITY as u16, &[b'x'; TCP_PAYLOAD_MAX]).unwrap();
    let frame = runtime.emitted.borrow().last().unwrap().clone();
    assert_eq!(frame.len(), ETH_HDR_LEN + IPV4_HDR_LEN + TCP_HDR_LEN + TCP_PAYLOAD_MAX);
    assert_eq!(frame[ETH_HDR_LEN + IPV4_HDR_LEN + 12] >> 4, 5);
}

#[test]
fn overlapping_retransmission_preserves_the_first_received_copy() {
    let (shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    packet(&mut runtime, &mut stats, 1000, 103, ack, TCP_FLAG_ACK, b"DEF");
    packet(&mut runtime, &mut stats, 1000, 102, ack, TCP_FLAG_ACK, b"cxxxg");
    packet(&mut runtime, &mut stats, 1000, 100, ack, TCP_FLAG_ACK, b"abXXXXXXX");
    assert_eq!(runtime.tcp_connections[0].rcv_nxt, 109);
    assert_eq!(receive(&mut runtime, &mut stats, 1, 100).1, 9);
    assert_eq!(&shm[128..137], b"abcDEFgXX");
}

#[test]
fn range_pressure_drops_only_untracked_bytes_and_never_blocks_gap_filling() {
    let (shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    for offset in [2, 4, 6, 8, 10] {
        packet(&mut runtime, &mut stats, 1000, 100 + offset, ack,
            TCP_FLAG_ACK, &[b'a' + offset as u8]);
        assert_eq!(runtime.tcp_connections[0].rcv_nxt, 100);
    }
    packet(&mut runtime, &mut stats, 1000, 100, ack, TCP_FLAG_ACK, b"abcdefghij");
    assert_eq!(runtime.tcp_connections[0].rcv_nxt, 110);
    assert_eq!(receive(&mut runtime, &mut stats, 1, 100).1, 10);
    assert_eq!(&shm[128..138], b"abcdefghij");
    packet(&mut runtime, &mut stats, 1000, 110, ack, TCP_FLAG_ACK, b"k");
    assert_eq!(receive(&mut runtime, &mut stats, 1, 100).1, 1);
    assert_eq!(shm[128], b'k');
}

#[test]
fn gap_storage_survives_ring_and_sequence_wrap_without_exposing_holes() {
    let (_shm, mut runtime, mut stats) = setup();
    let initial = u32::MAX - 100;
    let ack = connect(&mut runtime, &mut stats, 0, initial);
    let prefix = TCP_RX_CAPACITY - 20;
    packet(&mut runtime, &mut stats, 1000, initial, ack, TCP_FLAG_ACK, &vec![b'x'; prefix]);
    let mut output = vec![0; prefix];
    assert_eq!(runtime.tcp_rx.read_for(&runtime.tcp_connections, 1, 1, &mut output),
        Some((0, prefix, true)));
    let next = initial.wrapping_add(prefix as u32);
    let tail: Vec<u8> = (10..30).collect();
    packet(&mut runtime, &mut stats, 1000, next.wrapping_add(10), ack, TCP_FLAG_ACK, &tail);
    assert_eq!(runtime.tcp_connections[0].rcv_nxt, next);
    assert!(!runtime.tcp_rx.readable(0));
    packet(&mut runtime, &mut stats, 1000, next, ack, TCP_FLAG_ACK, &(0..10).collect::<Vec<u8>>());
    assert_eq!(runtime.tcp_connections[0].rcv_nxt, next.wrapping_add(30));
    assert_eq!(runtime.tcp_rx.read_for(&runtime.tcp_connections, 1, 1, &mut output).unwrap().1, 30);
    assert_eq!(&output[..30], &(0..30).collect::<Vec<u8>>());
}

#[test]
fn reorder_credit_never_exceeds_the_advertised_right_edge_and_reset_forgets_it() {
    let (_shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    packet(&mut runtime, &mut stats, 1000, 100 + TCP_RX_CAPACITY as u32 - 2, ack,
        TCP_FLAG_ACK, b"abc");
    packet(&mut runtime, &mut stats, 1000, 100, ack, TCP_FLAG_ACK,
        &vec![b'x'; TCP_RX_CAPACITY - 2]);
    assert_eq!(runtime.tcp_connections[0].rcv_nxt, 100 + TCP_RX_CAPACITY as u32);
    let mut output = vec![0; TCP_RX_CAPACITY];
    assert_eq!(runtime.tcp_rx.read_for(&runtime.tcp_connections, 1, 1, &mut output).unwrap().1,
        TCP_RX_CAPACITY);
    assert_eq!(&output[TCP_RX_CAPACITY - 2..], b"ab");
    packet(&mut runtime, &mut stats, 1000, 110 + TCP_RX_CAPACITY as u32, ack, TCP_FLAG_ACK, b"stale");
    runtime.tcp_rx.reset(0);
    assert_eq!(runtime.tcp_rx.push(0, 0, b"0123456789"), 10);
    assert_eq!(runtime.tcp_rx.read_for(&runtime.tcp_connections, 1, 1, &mut output).unwrap().1, 10);
    assert_eq!(&output[..10], b"0123456789");
}

#[test]
fn arbitrary_reordering_and_retransmission_deliver_a_single_contiguous_stream() {
    for seed in 0..24u32 {
        let (_shm, mut runtime, mut stats) = setup();
        let initial = u32::MAX - 100;
        let ack = connect(&mut runtime, &mut stats, 0, initial);
        let expected: Vec<u8> = (0..20 * 512).map(|index| (index % 251) as u8).collect();
        let mut order: Vec<usize> = (0..20).collect();
        let mut random = seed + 1;
        for index in (1..order.len()).rev() {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            order.swap(index, random as usize % (index + 1));
        }
        let mut received = Vec::new();
        for index in order.into_iter().chain(0..20) {
            let offset = index * 512;
            packet(&mut runtime, &mut stats, 1000, initial.wrapping_add(offset as u32), ack,
                TCP_FLAG_ACK, &expected[offset..offset + 512]);
            let mut output = [0; 700];
            while let Some((_, bytes, _)) = runtime.tcp_rx.read_for(&runtime.tcp_connections, 1, 1, &mut output) {
                received.extend_from_slice(&output[..bytes]);
            }
            assert_eq!(received, expected[..received.len()], "seed={seed}");
        }
        assert_eq!(received, expected, "seed={seed}");
        assert_eq!(runtime.tcp_connections[0].rcv_nxt, initial.wrapping_add(expected.len() as u32));
    }
}

#[test]
fn reordered_fin_is_not_reported_before_its_preceding_data() {
    let (shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    packet(&mut runtime, &mut stats, 1000, 103, ack, TCP_FLAG_ACK | TCP_FLAG_FIN, b"def");
    assert_eq!(runtime.tcp_connections[0].state, TCP_STATE_ESTABLISHED);
    assert!(!runtime.tcp_connections[0].eof_pending);
    packet(&mut runtime, &mut stats, 1000, 100, ack, TCP_FLAG_ACK, b"abc");
    assert_eq!(runtime.tcp_connections[0].rcv_nxt, 106);
    packet(&mut runtime, &mut stats, 1000, 106, ack, TCP_FLAG_ACK | TCP_FLAG_FIN, b"");
    assert_eq!(receive(&mut runtime, &mut stats, 1, 100).1, 6);
    assert_eq!(&shm[128..134], b"abcdef");
    assert_eq!(receive(&mut runtime, &mut stats, 1, 100), (OS_RESPONSE_OK, 0, 1));
}

#[test]
fn a_packet_flight_is_buffered_and_one_rpc_reads_more_than_one_mss() {
    let (shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    assert_eq!(runtime.tcp_rx.window(0), TCP_RX_CAPACITY as u16);
    for index in 0..TCP_RX_CAPACITY / TCP_PAYLOAD_MAX {
        packet(
            &mut runtime,
            &mut stats,
            1000,
            100 + (index * TCP_PAYLOAD_MAX) as u32,
            ack,
            TCP_FLAG_ACK,
            &[index as u8; TCP_PAYLOAD_MAX],
        );
    }
    assert_eq!(runtime.tcp_rx.window(0), 0);
    assert_eq!(runtime.tcp_rx.count, 1);
    assert_eq!(
        receive(&mut runtime, &mut stats, 1, 3000),
        (OS_RESPONSE_OK, 3000, 1)
    );
    assert_eq!(&shm[128..1588], &[0; TCP_PAYLOAD_MAX]);
    assert_eq!(&shm[1588..3048], &[1; TCP_PAYLOAD_MAX]);
    assert_eq!(&shm[3048..3128], &[2; 80]);
    assert_eq!(ack_window(&runtime), (100 + TCP_RX_CAPACITY as u32, 3000));
}

#[test]
fn full_window_does_not_ack_and_drop_and_read_sends_window_update() {
    let (shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    let data = vec![b'x'; TCP_RX_CAPACITY];
    packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        &data,
    );
    let end = 100 + data.len() as u32;
    assert_eq!(ack_window(&runtime), (end, 0));
    packet(
        &mut runtime,
        &mut stats,
        1000,
        end,
        ack,
        TCP_FLAG_ACK,
        b"next",
    );
    assert_eq!(ack_window(&runtime), (end, 0));
    assert_eq!(
        receive(&mut runtime, &mut stats, 1, 1460),
        (OS_RESPONSE_OK, 1460, 1)
    );
    assert_eq!(&shm[128..1588], &data[..1460]);
    assert_eq!(ack_window(&runtime), (end, 1460));
    packet(
        &mut runtime,
        &mut stats,
        1000,
        end,
        ack,
        TCP_FLAG_ACK,
        b"next",
    );
    let mut received = Vec::new();
    loop {
        let len = receive(&mut runtime, &mut stats, 1, 1400).1;
        if len == 0 {
            break;
        }
        received.extend_from_slice(&shm[128..128 + len]);
    }
    assert_eq!(&received[..TCP_RX_CAPACITY - 1460], &data[1460..]);
    assert_eq!(&received[TCP_RX_CAPACITY - 1460..], b"next");
}

#[test]
fn small_reads_do_not_shrink_or_prematurely_open_the_advertised_right_edge() {
    let (_shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        &vec![0; TCP_RX_CAPACITY],
    );
    let sent = runtime.emitted.borrow().len();
    for _ in 0..14 {
        assert_eq!(receive(&mut runtime, &mut stats, 1, 100).1, 100);
    }
    assert_eq!(runtime.emitted.borrow().len(), sent);
    assert_eq!(runtime.tcp_rx.window(0), 0);
    receive(&mut runtime, &mut stats, 1, 100);
    let end = 100 + TCP_RX_CAPACITY as u32;
    assert_eq!(ack_window(&runtime), (end, 1500));
    packet(
        &mut runtime,
        &mut stats,
        1000,
        end - 1,
        ack,
        TCP_FLAG_ACK,
        b"x",
    );
    assert_eq!(ack_window(&runtime), (end, 1500));
}

#[test]
fn partial_window_acceptance_retries_only_the_tail_before_fin() {
    let (shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    let prefix = TCP_RX_CAPACITY - 160;
    let tail_seq = 100 + prefix as u32;
    packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        &vec![b'a'; prefix],
    );
    packet(
        &mut runtime,
        &mut stats,
        1000,
        tail_seq,
        ack,
        TCP_FLAG_ACK | TCP_FLAG_FIN,
        &[b'b'; 300],
    );
    assert_eq!(ack_window(&runtime), (100 + TCP_RX_CAPACITY as u32, 0));
    assert!(!runtime.tcp_connections[0].eof_pending);
    let mut bytes = vec![0; TCP_RX_CAPACITY];
    assert_eq!(
        runtime
            .tcp_rx
            .read_for(&runtime.tcp_connections, 1, 1, &mut bytes),
        Some((0, TCP_RX_CAPACITY, true))
    );
    assert_eq!(&bytes[..prefix], &vec![b'a'; prefix]);
    assert_eq!(&bytes[prefix..], &[b'b'; 160]);
    packet(
        &mut runtime,
        &mut stats,
        1000,
        tail_seq,
        ack,
        TCP_FLAG_ACK | TCP_FLAG_FIN,
        &[b'b'; 300],
    );
    assert_eq!(ack_window(&runtime).0, tail_seq + 301);
    assert_eq!(receive(&mut runtime, &mut stats, 1, 1460).1, 140);
    assert_eq!(&shm[128..268], &[b'b'; 140]);
    assert_eq!(
        receive(&mut runtime, &mut stats, 1, 1460),
        (OS_RESPONSE_OK, 0, 1)
    );
}

#[test]
fn retransmission_overlap_and_sequence_wrap_preserve_stream_bytes_once() {
    let (shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, u32::MAX - 2);
    packet(
        &mut runtime,
        &mut stats,
        1000,
        u32::MAX - 2,
        ack,
        TCP_FLAG_ACK,
        b"abc",
    );
    packet(
        &mut runtime,
        &mut stats,
        1000,
        u32::MAX - 2,
        ack,
        TCP_FLAG_ACK,
        b"abcdef",
    );
    assert_eq!(ack_window(&runtime).0, 3);
    assert_eq!(receive(&mut runtime, &mut stats, 1, 1400).1, 6);
    assert_eq!(&shm[128..134], b"abcdef");
}

#[test]
fn duplicate_syn_does_not_replace_connection_id_or_discard_buffered_data() {
    let (shm, mut runtime, mut stats) = setup();
    packet(&mut runtime, &mut stats, 1000, 99, 0, TCP_FLAG_SYN, b"");
    packet(&mut runtime, &mut stats, 1000, 99, 0, TCP_FLAG_SYN, b"");
    assert_eq!(runtime.tcp_index.vacant(), Some(1));
    let ack = runtime.tcp_connections[0].snd_nxt;
    packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        b"GET",
    );
    packet(&mut runtime, &mut stats, 1000, 99, 0, TCP_FLAG_SYN, b"");
    assert_eq!(runtime.tcp_index.vacant(), Some(1));
    assert_eq!(runtime.tcp_connections[0].state, TCP_STATE_ESTABLISHED);
    assert_eq!(
        receive(&mut runtime, &mut stats, 1, 1400),
        (OS_RESPONSE_OK, 3, 1)
    );
    assert_eq!(&shm[128..131], b"GET");
}

#[test]
fn tcp_batch_receive_survives_tx_backpressure_and_reports_local_fin_eof() {
    use net::*;
    let (_old, mut r, mut s) = setup();
    let mut shm = vec![0u8; 0x20000];
    r.session.shm_local = shm.as_mut_ptr() as Word;
    r.session.shm_size = shm.len();
    connect(&mut r, &mut s, 0, 100);
    connect(&mut r, &mut s, 1, 200);
    r.tcp_rx.mark_eof(1);
    r.tcp_connections[1].state = TCP_STATE_LAST_ACK;
    shm[0x10000..0x10004].copy_from_slice(&1u32.to_le_bytes());
    shm[0x10004..0x10008].copy_from_slice(&10u32.to_le_bytes());
    shm[0x10008..0x1000c].copy_from_slice(&0x19u32.to_le_bytes());
    FAKE.with(|f| {
        f.borrow_mut().send_error = Some(RequestError::Status(NET_SERVICE_RESPONSE_WOULD_BLOCK))
    });
    let request = || ipc::ServiceRequest {
        code: NET_SERVICE_REQUEST_TCP_BATCH,
        identifier: 1,
        arg0: 0x10000,
        arg1: 1,
        arg2: 0,
        arg3: 1,
    };
    let foreign = ipc::ServiceRequest {
        identifier: 2,
        ..request()
    };
    assert_eq!(
        tcp_batch::handle(&mut r, foreign, &mut s).0,
        OS_RESPONSE_PERMISSION_DENIED
    );
    assert_eq!(r.tcp_rx.count, 1);
    assert_eq!(tcp_batch::handle(&mut r, request(), &mut s), (0, 1, 1));
    assert_eq!(
        u32::from_le_bytes(shm[0x10008..0x1000c].try_into().unwrap()) as Word,
        NET_SERVICE_RESPONSE_WOULD_BLOCK
    );
    assert_eq!(
        u32::from_le_bytes(shm[0x1000c..0x10010].try_into().unwrap()),
        0
    );
    assert_eq!(u32::from_le_bytes(shm[..4].try_into().unwrap()), 2);
    assert_eq!(u32::from_le_bytes(shm[4..8].try_into().unwrap()), 0);
    assert_eq!(u32::from_le_bytes(shm[8..12].try_into().unwrap()), 1);
    assert_eq!(r.tcp_rx.count, 0);
}

#[test]
fn repeated_fin_or_data_after_local_close_consumes_no_more_sequence_space() {
    let (_shm, mut r, mut s) = setup();
    connect(&mut r, &mut s, 0, 100);
    for state in [TCP_STATE_FIN_WAIT1, TCP_STATE_FIN_WAIT2, TCP_STATE_LAST_ACK] {
        r.tcp_connections[0].state = state;
        let sequence = r.tcp_connections[0].snd_nxt;
        let before = r.emitted.borrow().len();
        for len in [0, 10] {
            assert_eq!(
                handle_tcp_send_request(
                    &mut r,
                    ipc::ServiceRequest {
                        identifier: 1,
                        arg0: 2048,
                        arg1: len,
                        arg2: 0x19,
                        arg3: 1,
                        ..Default::default()
                    },
                    &mut s
                )
                .0,
                OS_RESPONSE_ILLEGAL_OPERATION
            );
        }
        assert_eq!(r.tcp_connections[0].snd_nxt, sequence);
        assert_eq!(r.emitted.borrow().len(), before);
    }
}

#[test]
fn tcp_batch_validates_every_record_before_any_send_or_receive() {
    use net::*;
    let (_old_shm, mut runtime, mut stats) = setup();
    let mut shm = vec![0u8; 0x20000];
    runtime.session.shm_local = shm.as_mut_ptr() as Word;
    runtime.session.shm_size = shm.len();
    connect(&mut runtime, &mut stats, 0, 100);
    connect(&mut runtime, &mut stats, 1, 200);
    runtime.tcp_rx.push(0, 0, b"GET");
    let before = runtime.emitted.borrow().len();
    let request = |tx, count, rx, slots| ipc::ServiceRequest {
        code: NET_SERVICE_REQUEST_TCP_BATCH,
        identifier: 1,
        arg0: tx,
        arg1: count,
        arg2: rx,
        arg3: slots,
    };
    for n in 0..2 {
        let o = 0x10000 + n * NET_TCP_BATCH_STRIDE;
        shm[o..o + 4].copy_from_slice(&((n + 1) as u32).to_le_bytes());
        shm[o + 4..o + 8].copy_from_slice(&10u32.to_le_bytes());
        shm[o + 8..o + 12].copy_from_slice(&0x19u32.to_le_bytes());
    }
    let bad = 0x10000 + NET_TCP_BATCH_STRIDE + 4;
    shm[bad..bad + 4].copy_from_slice(&1461u32.to_le_bytes());
    assert_eq!(
        tcp_batch::handle(&mut runtime, request(0x10000, 2, 0, 2), &mut stats).0,
        OS_RESPONSE_INVALID_ARGUMENT
    );
    shm[bad..bad + 4].copy_from_slice(&10u32.to_le_bytes());
    for args in [
        (0x10000, 33, 0, 1),
        (usize::MAX, 1, 0, 1),
        (0, 2, 0, 2),
        (0x10000, 2, usize::MAX, 1),
        (0, 0, 0, 0),
    ] {
        assert_eq!(
            tcp_batch::handle(
                &mut runtime,
                request(args.0, args.1, args.2, args.3),
                &mut stats
            )
            .0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    assert_eq!(runtime.emitted.borrow().len(), before);
    assert_eq!(runtime.tcp_rx.count, 1);
    assert_eq!(
        tcp_batch::handle(&mut runtime, request(0x10000, 2, 0, 2), &mut stats),
        (0, 2, 1)
    );
    assert_eq!(u32::from_le_bytes(shm[8..12].try_into().unwrap()), 0);
    assert_eq!(&shm[NET_TCP_BATCH_HEADER..][..3], b"GET");
}

#[test]
fn exchange_checks_all_ranges_and_ownership_before_any_io() {
    let (_shm, mut r, mut s) = setup();
    connect(&mut r, &mut s, 0, 100);
    r.tcp_rx.push(0, 0, b"GET");
    let emitted = r.emitted.borrow().len();
    let request = || ipc::ServiceRequest {
        code: net::NET_SERVICE_REQUEST_TCP_EXCHANGE,
        identifier: 1,
        arg0: 2048,
        arg1: 10,
        arg2: 0x10 | net::NET_TCP_EXCHANGE_RECEIVE,
        arg3: 1,
    };
    let mut foreign = request();
    foreign.identifier = 2;
    assert_eq!(
        tcp_exchange::handle(&mut r, foreign, &mut s).0,
        OS_RESPONSE_PERMISSION_DENIED
    );
    for (offset, len) in [
        (0, 10),
        (1475, 1),
        (4090, 10),
        (usize::MAX, 10),
        (2048, usize::MAX),
    ] {
        let mut bad = request();
        bad.arg0 = offset;
        bad.arg1 = len;
        assert_eq!(
            tcp_exchange::handle(&mut r, bad, &mut s).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    let mut bad = request();
    bad.arg2 |= 0x200;
    assert_eq!(
        tcp_exchange::handle(&mut r, bad, &mut s).0,
        OS_RESPONSE_INVALID_ARGUMENT
    );
    let mut bad = request();
    bad.arg3 = 0;
    assert_eq!(
        tcp_exchange::handle(&mut r, bad, &mut s).0,
        OS_RESPONSE_INVALID_ARGUMENT
    );
    assert_eq!(r.tcp_rx.count, 1);
    assert_eq!(r.emitted.borrow().len(), emitted);
}

#[test]
fn exchange_tx_backpressure_does_not_hide_received_data() {
    let (shm, mut r, mut s) = setup();
    connect(&mut r, &mut s, 0, 100);
    r.tcp_rx.push(0, 0, b"GET");
    FAKE.with(|f| {
        f.borrow_mut().send_error =
            Some(RequestError::Status(net::NET_SERVICE_RESPONSE_WOULD_BLOCK))
    });
    let result = tcp_exchange::handle(
        &mut r,
        ipc::ServiceRequest {
            code: net::NET_SERVICE_REQUEST_TCP_EXCHANGE,
            identifier: 1,
            arg0: 2048,
            arg1: 4,
            arg2: 0x10 | net::NET_TCP_EXCHANGE_RECEIVE,
            arg3: 1,
        },
        &mut s,
    );
    assert_eq!(
        result,
        (0, net::NET_SERVICE_RESPONSE_WOULD_BLOCK, (1 << 16) | 3)
    );
    assert_eq!(&shm[net::NET_TCP_EXCHANGE_RX_OFFSET..][..3], b"GET");
    assert_eq!(
        r.tcp_connections[0].snd_nxt,
        r.tcp_connections[0].snd_iss + 1
    );
}

#[test]
fn exchange_annotates_only_eof_after_the_local_write_side_closed() {
    for local_closed in [false, true] {
        let (_shm, mut runtime, mut stats) = setup();
        connect(&mut runtime, &mut stats, 0, 100);
        connect(&mut runtime, &mut stats, 1, 200);
        // The EOF can belong to a different stream than the outgoing response.
        let eof_id = runtime.tcp_connections[1].connection_id;
        runtime.tcp_connections[1].state = if local_closed {
            TCP_STATE_LAST_ACK
        } else {
            TCP_STATE_CLOSE_WAIT
        };
        runtime.tcp_rx.mark_eof(1);
        let result = tcp_exchange::handle(
            &mut runtime,
            ipc::ServiceRequest {
                code: net::NET_SERVICE_REQUEST_TCP_EXCHANGE,
                identifier: 1,
                arg0: 2048,
                arg1: 4,
                arg2: 0x19 | net::NET_TCP_EXCHANGE_RECEIVE,
                arg3: 1,
            },
            &mut stats,
        );
        assert_eq!(result.0, OS_RESPONSE_OK);
        assert_eq!(result.1, 4 << 32);
        let expected = if local_closed {
            (eof_id << 16) | net::NET_TCP_EXCHANGE_LOCAL_FIN
        } else {
            eof_id << 16
        };
        assert_eq!(result.2, expected);
        assert_eq!(runtime.tcp_rx.count, 0);
    }
}

#[test]
fn exchange_reports_partial_tx_and_rx_independently_without_repeating_fin() {
    let (_old_shm, mut r, mut s) = setup();
    let mut shm = vec![7u8; 8192];
    r.session.shm_local = shm.as_mut_ptr() as Word;
    r.session.shm_size = shm.len();
    connect(&mut r, &mut s, 0, 100);
    let sequence = r.tcp_connections[0].snd_nxt;
    r.tcp_rx.push(0, 0, b"GET");
    r.emitted.borrow_mut().clear();
    FAKE.with(|f| f.borrow_mut().segment_fail_after = Some(1));
    let result = tcp_exchange::handle(
        &mut r,
        ipc::ServiceRequest {
            code: net::NET_SERVICE_REQUEST_TCP_EXCHANGE,
            identifier: 1,
            arg0: 2048,
            arg1: 3000,
            arg2: 0x19 | net::NET_TCP_EXCHANGE_RECEIVE,
            arg3: 1,
        },
        &mut s,
    );
    assert_eq!(result, (0, 1460 << 32, (1 << 16) | 3));
    assert_eq!(r.tcp_connections[0].snd_nxt, sequence + 1460);
    assert_eq!(r.tcp_connections[0].state, TCP_STATE_ESTABLISHED);
    FAKE.with(|f| f.borrow_mut().segment_fail_after = None);
    assert_eq!(
        tcp_exchange::handle(
            &mut r,
            ipc::ServiceRequest {
                code: net::NET_SERVICE_REQUEST_TCP_EXCHANGE,
                identifier: 1,
                arg0: 2048 + 1460,
                arg1: 1540,
                arg2: 0x19,
                arg3: 1,
            },
            &mut s
        ),
        (0, 1540 << 32, 0)
    );
    assert_eq!(r.tcp_connections[0].snd_nxt, sequence + 3001);
    let frames = r.emitted.borrow();
    let payload: Vec<_> = frames
        .iter()
        .flat_map(|f| {
            f[ETH_HDR_LEN + IPV4_HDR_LEN + TCP_HDR_LEN..]
                .iter()
                .copied()
        })
        .collect();
    assert_eq!(payload, vec![7; 3000]);
    assert_eq!(
        frames
            .iter()
            .filter(|f| f[ETH_HDR_LEN + IPV4_HDR_LEN + 13] & TCP_FLAG_FIN != 0)
            .count(),
        1
    );
}

#[test]
fn notifications_follow_data_and_connection_state_not_ack_traffic() {
    let (_shm, mut runtime, mut stats) = setup();
    assert!(!packet(
        &mut runtime,
        &mut stats,
        1000,
        99,
        0,
        TCP_FLAG_SYN,
        b""
    ));
    let ack = runtime.tcp_connections[0].snd_nxt;
    assert!(packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        b""
    ));
    assert!(!packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        b""
    ));
    assert!(packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        b"GET"
    ));
    assert!(!packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        b"GET"
    ));
    assert!(packet(
        &mut runtime,
        &mut stats,
        1000,
        103,
        ack,
        TCP_FLAG_ACK | TCP_FLAG_FIN,
        b""
    ));
    assert!(!packet(
        &mut runtime,
        &mut stats,
        1000,
        104,
        ack,
        TCP_FLAG_ACK,
        b""
    ));
    assert!(packet(
        &mut runtime,
        &mut stats,
        1000,
        104,
        ack,
        TCP_FLAG_RST,
        b""
    ));
}

#[test]
fn eof_ready_entries_are_unique_owner_scoped_and_removed_before_slot_reuse() {
    let (_shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    let old_id = runtime.tcp_connections[0].connection_id;
    packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK | TCP_FLAG_FIN,
        b"",
    );
    assert_eq!(runtime.tcp_rx.count, 1);
    runtime.tcp_rx.mark_eof(0);
    assert_eq!(runtime.tcp_rx.count, 1);
    let mut bytes = [0; 8];
    assert!(runtime
        .tcp_rx
        .read_for(&runtime.tcp_connections, 2, 0, &mut bytes)
        .is_none());
    assert_eq!(runtime.tcp_rx.count, 1);
    assert_eq!(
        receive(&mut runtime, &mut stats, old_id, 10),
        (0, 0, old_id)
    );
    assert_eq!(runtime.tcp_rx.count, 1); // filtered EOF does not consume the multiplexed event
    tcp::tcp_reset(&mut runtime, 0);
    assert_eq!(runtime.tcp_rx.count, 0);
    let ack = connect(&mut runtime, &mut stats, 0, 200);
    let new_id = runtime.tcp_connections[0].connection_id;
    assert_ne!(old_id, new_id);
    packet(
        &mut runtime,
        &mut stats,
        1000,
        200,
        ack,
        TCP_FLAG_ACK | TCP_FLAG_FIN,
        b"",
    );
    assert_eq!(receive(&mut runtime, &mut stats, old_id, 10), (0, 0, 0));
    assert_eq!(receive(&mut runtime, &mut stats, 0, 10), (0, 0, new_id));
    assert_eq!(runtime.tcp_rx.count, 0);
    for _ in 0..1000 {
        assert_eq!(receive(&mut runtime, &mut stats, 0, 10), (0, 0, 0));
    }
    assert_eq!(
        receive(&mut runtime, &mut stats, new_id, 10),
        (0, 0, new_id)
    );
}

#[test]
fn delayed_ack_is_piggybacked_on_a_response_without_an_extra_packet() {
    let (mut shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    runtime.tcp_ack = tcp_ack::Pending::new(true);
    runtime.emitted.borrow_mut().clear();
    assert!(packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        b"GET"
    ));
    assert!(runtime.emitted.borrow().is_empty());
    let id = runtime.tcp_connections[0].connection_id;
    assert_eq!(receive(&mut runtime, &mut stats, id, 100), (0, 3, id));
    shm[128..133].copy_from_slice(b"hello");
    assert_eq!(
        tcp_send::handle_tcp_send_request(
            &mut runtime,
            ipc::ServiceRequest {
                identifier: 1,
                arg0: 128,
                arg1: 5,
                arg2: TCP_FLAG_ACK as Word | TCP_FLAG_FIN as Word,
                arg3: id,
                ..Default::default()
            },
            &mut stats
        )
        .0,
        0
    );
    tcp_ack::flush(&mut runtime, &mut stats);
    assert_eq!(runtime.emitted.borrow().len(), 1);
    let frames = runtime.emitted.borrow();
    assert_eq!(
        read_u32_be(&frames[0][ETH_HDR_LEN + IPV4_HDR_LEN + 8..]),
        103
    );
    assert_eq!(
        &frames[0][ETH_HDR_LEN + IPV4_HDR_LEN + TCP_HDR_LEN..],
        b"hello"
    );
}

#[test]
fn delayed_ack_flushes_without_an_application_response_and_retries_backpressure() {
    let (_shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    runtime.tcp_ack = tcp_ack::Pending::new(true);
    runtime.emitted.borrow_mut().clear();
    packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        b"GET",
    );
    FAKE.with(|f| f.borrow_mut().segment_fail_after = Some(0));
    tcp_ack::flush(&mut runtime, &mut stats);
    assert!(runtime.emitted.borrow().is_empty());
    FAKE.with(|f| f.borrow_mut().segment_fail_after = None);
    tcp_ack::flush(&mut runtime, &mut stats);
    assert_eq!(runtime.emitted.borrow().len(), 1);
    tcp_ack::flush(&mut runtime, &mut stats);
    assert_eq!(runtime.emitted.borrow().len(), 1);
    packet(
        &mut runtime,
        &mut stats,
        1000,
        103,
        ack,
        TCP_FLAG_ACK,
        b"more",
    );
    tcp::tcp_reset(&mut runtime, 0);
    tcp_ack::flush(&mut runtime, &mut stats);
    assert_eq!(runtime.emitted.borrow().len(), 1);
}

#[test]
fn a_segment_filling_an_observed_receive_hole_does_not_wait_for_delayed_ack() {
    let (_shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    runtime.tcp_ack = tcp_ack::Pending::new(true);
    runtime.emitted.borrow_mut().clear();
    packet(
        &mut runtime,
        &mut stats,
        1000,
        200,
        ack,
        TCP_FLAG_ACK,
        b"hole",
    );
    assert_eq!(runtime.emitted.borrow().len(), 1);
    packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        b"GET",
    );
    assert_eq!(runtime.emitted.borrow().len(), 2);
    tcp_ack::flush(&mut runtime, &mut stats);
    assert_eq!(runtime.emitted.borrow().len(), 2);
}

#[test]
fn every_second_segment_duplicates_holes_fin_and_zero_window_are_acked_immediately() {
    let (_shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    runtime.tcp_ack = tcp_ack::Pending::new(true);
    runtime.emitted.borrow_mut().clear();
    packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        b"GET",
    );
    assert_eq!(runtime.emitted.borrow().len(), 0);
    packet(
        &mut runtime,
        &mut stats,
        1000,
        103,
        ack,
        TCP_FLAG_ACK,
        b" / ",
    );
    assert_eq!(runtime.emitted.borrow().len(), 1);
    packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        b"GET",
    );
    packet(
        &mut runtime,
        &mut stats,
        1000,
        200,
        ack,
        TCP_FLAG_ACK,
        b"hole",
    );
    assert_eq!(runtime.emitted.borrow().len(), 3);
    packet(
        &mut runtime,
        &mut stats,
        1000,
        106,
        ack,
        TCP_FLAG_ACK | TCP_FLAG_FIN,
        b"",
    );
    assert_eq!(runtime.emitted.borrow().len(), 4);
    tcp::tcp_reset(&mut runtime, 0);
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    runtime.emitted.borrow_mut().clear();
    packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        &vec![1; TCP_RX_CAPACITY],
    );
    assert_eq!(runtime.emitted.borrow().len(), 1);
    tcp_ack::flush(&mut runtime, &mut stats);
    assert_eq!(runtime.emitted.borrow().len(), 1);
}

#[test]
fn fin_cannot_skip_a_receive_hole_and_payload_fin_orders_data_before_eof() {
    let (shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    packet(
        &mut runtime,
        &mut stats,
        1000,
        103,
        ack,
        TCP_FLAG_ACK | TCP_FLAG_FIN,
        b"",
    );
    assert!(!runtime.tcp_connections[0].eof_pending);
    assert_eq!(runtime.tcp_connections[0].state, TCP_STATE_ESTABLISHED);
    packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK | TCP_FLAG_FIN,
        b"GET",
    );
    assert_eq!(ack_window(&runtime).0, 104);
    assert_eq!(
        receive(&mut runtime, &mut stats, 1, 1400),
        (OS_RESPONSE_OK, 3, 1)
    );
    assert_eq!(&shm[128..131], b"GET");
    assert_eq!(
        receive(&mut runtime, &mut stats, 1, 1400),
        (OS_RESPONSE_OK, 0, 1)
    );
    assert_eq!(
        receive(&mut runtime, &mut stats, 1, 1400),
        (OS_RESPONSE_OK, 0, 1)
    );
    assert_eq!(
        receive(&mut runtime, &mut stats, 0, 1400),
        (OS_RESPONSE_OK, 0, 1)
    );
    assert_eq!(
        receive(&mut runtime, &mut stats, 0, 1400),
        (OS_RESPONSE_OK, 0, 0)
    );
    assert_eq!(
        receive(&mut runtime, &mut stats, 1, 1400),
        (OS_RESPONSE_OK, 0, 1)
    );
    let sent = runtime.emitted.borrow().len();
    packet(&mut runtime, &mut stats, 1000, 104, ack, TCP_FLAG_ACK, b"");
    assert_eq!(
        runtime.emitted.borrow().len(),
        sent,
        "do not ACK a pure ACK in CLOSE_WAIT"
    );
}

#[test]
fn rejected_receive_and_zero_length_receive_leave_data_queued() {
    let (_shm, mut runtime, mut stats) = setup();
    let ack = connect(&mut runtime, &mut stats, 0, 100);
    packet(
        &mut runtime,
        &mut stats,
        1000,
        100,
        ack,
        TCP_FLAG_ACK,
        b"GET",
    );
    for offset in [4090, usize::MAX] {
        let request = ipc::ServiceRequest {
            code: 0,
            identifier: 1,
            arg0: offset,
            arg1: 128,
            arg2: 10,
            arg3: 1,
        };
        assert_eq!(
            rx::handle_tcp_recv_request(&mut runtime, request, &mut stats).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    assert_eq!(
        receive(&mut runtime, &mut stats, 1, 0),
        (OS_RESPONSE_OK, 0, 0)
    );
    assert_eq!(receive(&mut runtime, &mut stats, 1, 1400).1, 3);
}

#[test]
fn reset_removes_only_that_connections_ready_index_before_reuse() {
    let (shm, mut runtime, mut stats) = setup();
    for index in 0..4 {
        let ack = connect(&mut runtime, &mut stats, index, 100);
        packet(
            &mut runtime,
            &mut stats,
            1000 + index as u16,
            100,
            ack,
            TCP_FLAG_ACK,
            &[index as u8],
        );
    }
    tcp::tcp_reset(&mut runtime, 1);
    assert_eq!(runtime.tcp_rx.count, 3);
    assert_eq!(runtime.tcp_rx.window(1), TCP_RX_CAPACITY as u16);
    for index in [0, 2, 3] {
        assert_eq!(
            receive(&mut runtime, &mut stats, 0, 10),
            (OS_RESPONSE_OK, 1, index + 1)
        );
        assert_eq!(shm[128], index as u8);
    }
}

#[test]
fn slow_reader_cannot_exhaust_another_connections_receive_credit() {
    let (_shm, mut runtime, mut stats) = setup();
    for index in 0..2 {
        let ack = connect(&mut runtime, &mut stats, index, 100);
        packet(
            &mut runtime,
            &mut stats,
            1000 + index as u16,
            100,
            ack,
            TCP_FLAG_ACK,
            &vec![0; TCP_RX_CAPACITY],
        );
    }
    assert_eq!(
        receive(&mut runtime, &mut stats, 2, 1460),
        (OS_RESPONSE_OK, 1460, 2)
    );
    assert_eq!(runtime.tcp_rx.window(0), 0);
    assert_eq!(runtime.tcp_rx.window(1), 1460);
    assert_eq!(runtime.tcp_rx.count, 2);
}

#[test]
fn allocation_does_not_reclaim_unacknowledged_response_or_fin() {
    let (_shm, mut runtime, mut stats) = setup();
    for index in 0..TCP_MAX_CONNECTIONS {
        connect(&mut runtime, &mut stats, index, 100);
    }
    runtime.tcp_connections[0].state = TCP_STATE_FIN_WAIT1;
    runtime.tcp_connections[1].state = TCP_STATE_LAST_ACK;
    assert_eq!(tcp::allocate_tcp_connection(&runtime), None);
    runtime.tcp_connections[2].state = TCP_STATE_FIN_WAIT2;
    assert_eq!(tcp::allocate_tcp_connection(&runtime), Some(2));
}
