#![allow(dead_code)]
extern crate self as nanami_client;
extern crate self as nanami_runtime;
pub use nanami_uapi::{RequestError, Word};
pub use std::println;
pub mod net {
    pub use nanami_uapi::net::*;
    pub fn net_device_send(_: usize, _: usize, _: usize) -> Result<usize, super::RequestError> {
        unreachable!()
    }
    pub fn net_device_send_batch(
        _: usize,
        _: usize,
        _: usize,
    ) -> Result<(usize, usize), super::RequestError> {
        unreachable!()
    }
    pub fn net_device_control_ex(
        _: usize,
        _: usize,
        _: usize,
        _: usize,
    ) -> Result<(usize, usize, usize), super::RequestError> {
        Ok((0, packet_ring::VERSION, packet_ring::CAPACITY))
    }
}
pub const PROCESS_SLOT_NOTIFICATION: usize = 21;
pub fn request_notification_port_copy(
    _: usize,
    _: usize,
    destination: usize,
    _: usize,
) -> Result<(), RequestError> {
    assert_eq!(destination, 25, "must not occupy the settings VFS slot 24");
    Ok(())
}
pub mod ipc {
    pub fn process_slot_descriptor(slot: usize) -> usize {
        slot
    }
    pub fn notification_notify(_: usize) -> Result<(), super::RequestError> {
        if super::NOTIFY_FAILURE.with(|failure| failure.get()) {
            return Err(super::RequestError::Transport);
        }
        Ok(())
    }
}
thread_local! { static NOTIFY_FAILURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
#[path = "../../nanami/servers/apps/net-server/src/app/backend_async.rs"]
mod backend_async;
pub mod diagnostics {
    pub fn local_stamp() -> Option<u64> {
        Some(0)
    }
}
#[path = "../../nanami/servers/libs/nanami-runtime/src/net_profile.rs"]
pub mod net_profile;
#[path = "../../nanami/servers/apps/net-server/src/app/backend_tx.rs"]
mod tx;
use net::*;
use std::collections::VecDeque;
use tx::{Queue, Transport};

#[test]
fn async_device_retains_exact_tail_until_consumer_returns_credit() {
    let mut storage = vec![0u8; packet_ring::SHM_BYTES + 64];
    let shared = (storage.as_mut_ptr() as usize + 63) & !63;
    let ring = unsafe { packet_ring::Ring::at(shared + packet_ring::TX_OFFSET).unwrap() };
    unsafe {
        ring.initialize();
        let span = ring.writable().unwrap();
        ring.produce(span, 127).unwrap();
    }
    let backend = backend_async::Backend::connect(7, 10, shared).unwrap();
    let mut device = tx::Device(7, Some(backend), shared);
    let q = Queue::new(true);
    q.begin();
    for n in 0..32 {
        unsafe {
            std::ptr::write_bytes((shared + 4096) as *mut u8, n as u8, 64);
            q.send(shared, 4096, 64, &mut device).unwrap();
        }
    }
    q.finish(&mut device);
    assert!(q.pending());
    unsafe {
        let span = ring.readable().unwrap();
        assert_eq!(span.count(), 128);
        let data = std::slice::from_raw_parts(
            (span.address() + 127 * packet_ring::STRIDE + 4) as *const u8,
            64,
        );
        assert_eq!(data, [0; 64]);
        ring.consume(span, 128).unwrap();
    }
    q.flush(&mut device);
    assert!(!q.pending());
    unsafe {
        let span = ring.readable().unwrap();
        assert_eq!(span.count(), 31);
        for i in 0..31 {
            let data = std::slice::from_raw_parts(
                (span.address() + i * packet_ring::STRIDE + 4) as *const u8,
                64,
            );
            assert_eq!(data, [(i + 1) as u8; 64]);
        }
    }
}

#[test]
fn published_async_send_with_a_failed_wakeup_is_fail_stop_not_replayed() {
    let mut storage = vec![0u8; packet_ring::SHM_BYTES + 64];
    let shared = (storage.as_mut_ptr() as usize + 63) & !63;
    let ring = unsafe { packet_ring::Ring::at(shared + packet_ring::TX_OFFSET).unwrap() };
    unsafe {
        ring.initialize();
    }
    let backend = backend_async::Backend::connect(7, 10, shared).unwrap();
    let mut device = tx::Device(7, Some(backend), shared);
    let q = Queue::new(true);
    NOTIFY_FAILURE.with(|failure| failure.set(true));
    assert!(unsafe { q.send(shared, 4096, 64, &mut device) }.is_err());
    NOTIFY_FAILURE.with(|failure| failure.set(false));
    assert!(q.failure().is_some());
    assert_eq!(unsafe { ring.readable().unwrap().count() }, 1);
    q.clear();
    assert!(unsafe { q.send(shared, 4096, 64, &mut device) }.is_err());
    assert_eq!(unsafe { ring.readable().unwrap().count() }, 1);
}
struct Io {
    shm: Vec<u8>,
    replies: VecDeque<Result<(usize, usize), RequestError>>,
    accepted: Vec<Vec<u8>>,
    batches: Vec<usize>,
    singles: usize,
}
impl Io {
    fn new() -> Self {
        Self {
            shm: vec![0; tx::END],
            replies: VecDeque::new(),
            accepted: Vec::new(),
            batches: Vec::new(),
            singles: 0,
        }
    }
    fn enqueue(&mut self, queue: &Queue, byte: u8) -> Result<usize, RequestError> {
        self.shm[4096..4160].fill(byte);
        unsafe { queue.send(self.shm.as_ptr() as usize, 4096, 64, self) }
    }
}
impl Transport for Io {
    fn single(&mut self, offset: usize, len: usize) -> Result<usize, RequestError> {
        self.singles += 1;
        self.accepted.push(self.shm[offset..offset + len].to_vec());
        Ok(len)
    }
    fn batch(&mut self, offset: usize, count: usize) -> Result<(usize, usize), RequestError> {
        self.batches.push(count);
        let result = self.replies.pop_front().unwrap_or(Ok((count, 0)));
        if let Ok((accepted, _)) = result {
            for i in 0..accepted.min(count) {
                let record = offset + i * NET_DEVICE_TX_SLOT_STRIDE;
                let len =
                    u32::from_le_bytes(self.shm[record..record + 4].try_into().unwrap()) as usize;
                self.accepted
                    .push(self.shm[record + 4..record + 4 + len].to_vec());
            }
        }
        result
    }
}
#[test]
fn rx_generated_packets_use_one_batch_and_keep_owned_payloads() {
    let q = Queue::new(true);
    let mut io = Io::new();
    q.begin();
    for n in 0..32 {
        assert_eq!(io.enqueue(&q, n), Ok(64));
    }
    assert!(io.batches.is_empty());
    q.finish(&mut io);
    assert_eq!(io.batches, [32]);
    assert_eq!(io.singles, 0);
    assert!(!q.pending());
    for n in 0..32 {
        assert_eq!(io.accepted[n], [n as u8; 64]);
    }
}
#[test]
fn partial_batch_retains_tail_and_prevents_application_send_reordering() {
    let q = Queue::new(true);
    let mut io = Io::new();
    q.begin();
    for n in 0..32 {
        io.enqueue(&q, n).unwrap();
    }
    io.replies
        .push_back(Ok((30, NET_DEVICE_RESPONSE_WOULD_BLOCK)));
    q.finish(&mut io);
    io.replies
        .push_back(Ok((0, NET_DEVICE_RESPONSE_WOULD_BLOCK)));
    assert_eq!(
        io.enqueue(&q, 99),
        Err(RequestError::Status(NET_DEVICE_RESPONSE_WOULD_BLOCK))
    );
    assert_eq!(io.singles, 0);
    q.begin();
    io.enqueue(&q, 32).unwrap();
    io.enqueue(&q, 33).unwrap();
    q.finish(&mut io);
    assert_eq!(io.batches, [32, 2, 2, 2]);
    assert_eq!(io.accepted.len(), 34);
    for n in 0..34 {
        assert_eq!(io.accepted[n], [n as u8; 64]);
    }
    assert!(!q.pending());
}
#[test]
fn unknown_progress_or_malformed_reply_poison_the_queue_without_replay() {
    for reply in [Err(RequestError::Transport), Ok((0, 0)), Ok((33, 0))] {
        let q = Queue::new(true);
        let mut io = Io::new();
        q.begin();
        io.enqueue(&q, 1).unwrap();
        io.replies.push_back(reply);
        q.finish(&mut io);
        assert!(q.failure().is_some());
        q.clear();
        assert!(io.enqueue(&q, 2).is_err());
        q.flush(&mut io);
        assert_eq!(io.batches.len(), 1);
    }
}
#[test]
fn full_retained_queue_rejects_new_frames_without_overwriting() {
    let q = Queue::new(true);
    let mut io = Io::new();
    q.begin();
    for n in 0..32 {
        io.enqueue(&q, n).unwrap();
    }
    io.replies
        .push_back(Ok((0, NET_DEVICE_RESPONSE_WOULD_BLOCK)));
    assert!(io.enqueue(&q, 99).is_err());
    q.finish(&mut io);
    assert_eq!(io.accepted.len(), 32);
    for n in 0..32 {
        assert_eq!(io.accepted[n], [n as u8; 64]);
    }
}

#[test]
fn ingress_credit_stops_before_an_unretainable_control_response() {
    let q = Queue::new(true);
    let mut io = Io::new();
    q.begin();
    assert_eq!(q.receive_credits(&mut io), 32);
    for n in 0..32 {
        io.enqueue(&q, n).unwrap();
    }
    io.replies
        .push_back(Ok((0, NET_DEVICE_RESPONSE_WOULD_BLOCK)));
    assert_eq!(q.receive_credits(&mut io), 0);
    assert!(io.accepted.is_empty());
    io.replies
        .push_back(Ok((3, NET_DEVICE_RESPONSE_WOULD_BLOCK)));
    assert_eq!(q.receive_credits(&mut io), 3);
    for n in 32..35 {
        io.enqueue(&q, n).unwrap();
    }
    q.finish(&mut io);
    assert_eq!(io.accepted.len(), 35);
    for n in 0..35 {
        assert_eq!(io.accepted[n], [n as u8; 64]);
    }
}
#[test]
fn administrative_link_down_discards_queued_frames_without_poison_or_replay() {
    let q = Queue::new(true);
    let mut io = Io::new();
    q.begin();
    io.enqueue(&q, 1).unwrap();
    io.replies
        .push_back(Ok((0, NET_DEVICE_RESPONSE_WOULD_BLOCK)));
    q.finish(&mut io);
    assert!(q.online());
    q.set_online(false);
    assert!(!q.online());
    assert!(!q.pending());
    assert_eq!(io.enqueue(&q, 2), Err(RequestError::Unsupported));
    q.flush(&mut io);
    assert!(q.failure().is_none());
    assert_eq!(io.batches.len(), 1);
    q.set_online(true);
    assert!(q.online());
    assert_eq!(io.enqueue(&q, 3), Ok(64));
    assert_eq!(io.accepted, [vec![3; 64]]);
}

#[test]
fn disabled_batching_and_normal_application_sends_keep_the_legacy_path() {
    for enabled in [false, true] {
        let q = Queue::new(enabled);
        let mut io = Io::new();
        io.enqueue(&q, 1).unwrap();
        assert_eq!(io.singles, 1);
        assert!(io.batches.is_empty());
        if !enabled {
            q.begin();
            io.enqueue(&q, 2).unwrap();
            q.finish(&mut io);
            assert_eq!(io.singles, 2);
        }
    }
}
