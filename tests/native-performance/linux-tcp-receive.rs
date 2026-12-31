//! Production read-ahead and TCP receive; native IPC and guest copyout mocked.
#![allow(dead_code)]
extern crate alloc;
type Word = usize;
thread_local! {
    static FAIL_READ_AHEAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
struct Allocator;
unsafe impl std::alloc::GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        if layout.size() == tcp_receive::READ_AHEAD_BYTES
            && FAIL_READ_AHEAD
                .try_with(|fail| fail.replace(false))
                .unwrap_or(false)
        {
            return std::ptr::null_mut();
        }
        unsafe { std::alloc::GlobalAlloc::alloc(&std::alloc::System, layout) }
    }
    unsafe fn dealloc(&self, address: *mut u8, layout: std::alloc::Layout) {
        unsafe {
            std::alloc::GlobalAlloc::dealloc(&std::alloc::System, address, layout);
        }
    }
}
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;
const EAGAIN: i32 = 11;
const ECONNRESET: i32 = 104;
const EPIPE: i32 = 32;
const ENOMEM: i32 = 12;
const EIO: i32 = 5;
const ENOTCONN: i32 = 107;
const EFAULT: i32 = 14;
const NETWORK_PAYLOAD_OFFSET: usize = 32;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/tcp_receive.rs"]
pub mod tcp_receive;
mod state {
    pub use crate::tcp_receive;
}
struct Runtime {
    network_port: Word,
    network_shm: Word,
    network_shm_size: Word,
    tcp_receive: tcp_receive::TcpReceive,
}
#[derive(Clone, Copy)]
struct LinuxFile {
    posix_fd: Word,
    peer_ip: u32,
    peer_port: u16,
}
fn map_network_error(error: i32) -> i32 {
    error
}
fn write_sockaddr_result(
    _: &mut Runtime,
    _: Word,
    address: Word,
    _: Word,
    _: u32,
    _: u16,
) -> Result<(), i32> {
    if address == Word::MAX {
        return Err(EFAULT);
    }
    Ok(())
}
mod net {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    pub use nanami_uapi::net::*;
    thread_local! {
        pub static READY: RefCell<Result<Word, i32>> = const { RefCell::new(Ok(0)) };
    }
    pub fn net_service_readiness(_: Word, kind: Word, id: Word) -> Result<Word, i32> {
        assert_eq!((kind, id), (NET_READINESS_TCP, 77));
        READY.with(|value| *value.borrow())
    }
    thread_local! {
        pub static REPLIES: RefCell<VecDeque<Result<(Vec<u8>, Word), i32>>> = const { RefCell::new(VecDeque::new()) };
        pub static CALLS: RefCell<Vec<(Word, Word)>> = const { RefCell::new(Vec::new()) };
    }
    pub fn net_service_tcp_recv_on_connection(
        port: Word,
        id: Word,
        _: Word,
        offset: Word,
        limit: Word,
    ) -> Result<(Word, Word), i32> {
        CALLS.with(|calls| calls.borrow_mut().push((id, limit)));
        let (bytes, connection) = REPLIES
            .with(|replies| replies.borrow_mut().pop_front())
            .expect("unexpected extra TCP receive")?;
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                (port + offset) as *mut u8,
                bytes.len().min(limit),
            );
        }
        Ok((bytes.len(), connection))
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/tcp_status.rs"]
mod tcp_status;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/tcp_read.rs"]
mod production;

fn runtime() -> (Vec<u8>, Runtime) {
    net::CALLS.with(|calls| calls.borrow_mut().clear());
    net::REPLIES.with(|replies| replies.borrow_mut().clear());
    let mut memory = vec![0u8; 65536];
    let runtime = Runtime {
        network_port: memory.as_mut_ptr() as Word,
        network_shm: memory.as_mut_ptr() as Word,
        network_shm_size: memory.len(),
        tcp_receive: tcp_receive::TcpReceive::new(),
    };
    (memory, runtime)
}
fn file(id: Word) -> LinuxFile {
    LinuxFile {
        posix_fd: id,
        peer_ip: 0x0a000202,
        peer_port: 443,
    }
}
fn reply(bytes: Vec<u8>, id: Word) {
    net::REPLIES.with(|replies| replies.borrow_mut().push_back(Ok((bytes, id))));
}
fn receive(runtime: &mut Runtime, pid: Word, id: Word, len: usize) -> Vec<u8> {
    let output = std::cell::RefCell::new(Vec::new());
    let bytes = production::receive(runtime, pid, file(id), len, 0, 0, false, |_, bytes| {
        output.borrow_mut().extend_from_slice(bytes);
        Ok(())
    })
    .unwrap();
    let output = output.into_inner();
    assert_eq!(bytes, output.len());
    output
}

#[test]
fn tls_shaped_reads_share_one_receive_and_survive_scratch_reuse() {
    let (mut memory, mut runtime) = runtime();
    let record: Vec<_> = (0..32768).map(|offset| offset as u8).collect();
    reply(record.clone(), 77);
    assert_eq!(receive(&mut runtime, 1, 77, 5), record[..5]);
    assert!(runtime.tcp_receive.readable(77));
    // Another send/UDP/connection may reuse the entire network IPC window.
    memory.fill(0xcc);
    // A dup/fork reader has the same native ID, but a different task/FD.
    assert_eq!(receive(&mut runtime, 2, 77, 16379), record[5..16384]);
    assert_eq!(receive(&mut runtime, 1, 77, 5), record[16384..16389]);
    assert_eq!(receive(&mut runtime, 2, 77, 16379), record[16389..]);
    assert!(!runtime.tcp_receive.readable(77));
    net::CALLS.with(|calls| assert_eq!(*calls.borrow(), [(77, 32768)]));
}

#[test]
fn failed_payload_and_address_output_do_not_consume_buffered_bytes() {
    let (_memory, mut runtime) = runtime();
    reply(b"hello world".to_vec(), 77);
    assert_eq!(
        production::receive(&mut runtime, 1, file(77), 5, 0, 0, false, |_, _| Err(EFAULT)),
        Err(EFAULT)
    );
    assert_eq!(
        production::receive(&mut runtime, 1, file(77), 5, Word::MAX, 0, false, |_, bytes| {
            assert_eq!(bytes, b"hello");
            Ok(())
        }),
        Err(EFAULT)
    );
    assert_eq!(receive(&mut runtime, 2, 77, 64), b"hello world");
    net::CALLS.with(|calls| assert_eq!(calls.borrow().len(), 1));
}

#[test]
fn independent_connections_partial_drain_and_last_close_release_do_not_mix_streams() {
    let (_memory, mut runtime) = runtime();
    for id in [77, 9, 123] {
        reply(vec![id as u8; 32], id);
        assert_eq!(receive(&mut runtime, 1, id, 5), vec![id as u8; 5]);
    }
    assert_eq!(receive(&mut runtime, 2, 77, 7), vec![77; 7]);
    runtime.tcp_receive.release(77);
    assert!(!runtime.tcp_receive.readable(77));
    assert_eq!(receive(&mut runtime, 1, 9, 64), vec![9; 27]);
    reply(b"new owner".to_vec(), 77);
    assert_eq!(receive(&mut runtime, 3, 77, 64), b"new owner");
    assert_eq!(receive(&mut runtime, 1, 123, 64), vec![123; 27]);
}

#[test]
fn data_precedes_eof_and_an_empty_nonblocking_receive_remains_eagain() {
    let (_memory, mut runtime) = runtime();
    reply(b"prefix".to_vec(), 77);
    reply(Vec::new(), 77);
    reply(Vec::new(), 0);
    assert_eq!(receive(&mut runtime, 1, 77, 3), b"pre");
    assert_eq!(receive(&mut runtime, 1, 77, 3), b"fix");
    assert_eq!(receive(&mut runtime, 1, 77, 3), b"");
    assert_eq!(
        production::receive(&mut runtime, 1, file(77), 3, 0, 0, false, |_, _| panic!(
            "empty receive must not copy"
        )),
        Err(EAGAIN)
    );
}

#[test]
fn large_reads_stay_direct_and_bad_native_lengths_or_identities_are_rejected() {
    let (_memory, mut runtime) = runtime();
    reply(vec![0x5a; 32000], 77);
    assert_eq!(receive(&mut runtime, 1, 77, 65536), vec![0x5a; 32000]);
    assert!(!runtime.tcp_receive.readable(77));
    net::CALLS.with(|calls| assert_eq!(*calls.borrow(), [(77, 65504)]));
    reply(vec![0xcc; tcp_receive::READ_AHEAD_BYTES + 1], 77);
    reply(vec![0xcc; 1], 78);
    for _ in 0..2 {
        assert_eq!(
            production::receive(&mut runtime, 1, file(77), 5, 0, 0, false, |_, _| panic!(
                "invalid native reply must not copy"
            )),
            Err(EIO)
        );
    }
    assert_eq!(
        production::receive(&mut runtime, 1, file(0), 5, 0, 0, false, |_, _| panic!(
            "unconnected receive must not copy"
        )),
        Err(ENOTCONN)
    );
}

#[test]
fn prepare_never_overwrites_unread_data_and_capacity_is_only_an_optimization() {
    let mut buffers = tcp_receive::TcpReceive::new();
    for (id, capacity) in [(0, 16), (1, 0), (1, tcp_receive::READ_AHEAD_BYTES + 1)] {
        assert!(!buffers.prepare(id, capacity));
    }
    assert!(buffers.prepare(1, 16));
    assert!(!buffers.fill(1, &[0; 17]));
    assert!(buffers.fill(1, b"hello"));
    assert!(!buffers.prepare(1, 16));
    assert!(!buffers.fill(1, b"new"));
    assert_eq!(buffers.data(1, 99), Some(&b"hello"[..]));
    buffers.consume(1, 99);
    assert!(!buffers.readable(1));
    assert!(buffers.prepare(1, 16));
    assert!(buffers.fill(1, b"new"));
    assert_eq!(buffers.data(1, 99), Some(&b"new"[..]));
}

#[test]
fn read_ahead_allocation_failure_keeps_exact_size_native_receive_available() {
    let (_memory, mut runtime) = runtime();
    reply(b"hello".to_vec(), 77);
    FAIL_READ_AHEAD.with(|fail| fail.set(true));
    assert_eq!(receive(&mut runtime, 1, 77, 5), b"hello");
    assert!(!FAIL_READ_AHEAD.with(|fail| fail.get()));
    assert!(!runtime.tcp_receive.readable(77));
    net::CALLS.with(|calls| assert_eq!(*calls.borrow(), [(77, 5)]));
    reply(b"next".to_vec(), 77);
    assert_eq!(receive(&mut runtime, 1, 77, 5), b"next");
}

#[test]
fn peeking_at_a_stream_keeps_the_first_byte_for_the_next_reader() {
    let (mut memory, mut runtime) = runtime();
    reply(b"first reply".to_vec(), 77);
    for len in [1, 3, 64] {
        let count = len.min(b"first reply".len());
        assert_eq!(
            production::receive(&mut runtime, 1, file(77), len, 0, 0, true, |_, data| {
                assert_eq!(data, &b"first reply"[..count]);
                Ok(())
            }),
            Ok(count)
        );
        assert!(runtime.tcp_receive.readable(77));
        memory.fill(0xcc);
    }
    assert_eq!(receive(&mut runtime, 2, 77, 5), b"first");
    assert_eq!(
        production::receive(&mut runtime, 1, file(77), 1, 0, 0, true, |_, data| {
            assert_eq!(data, b" ");
            Ok(())
        }),
        Ok(1)
    );
    assert_eq!(receive(&mut runtime, 2, 77, 64), b" reply");
    net::CALLS.with(|calls| assert_eq!(calls.borrow().len(), 1));
}

#[test]
fn even_a_large_peek_needs_retained_storage_before_native_receive() {
    let (_memory, mut runtime) = runtime();
    let len = 2 * tcp_receive::READ_AHEAD_BYTES;
    reply(b"hello".to_vec(), 77);
    FAIL_READ_AHEAD.with(|flag| flag.set(true));
    assert_eq!(
        production::receive(&mut runtime, 1, file(77), len, 0, 0, true, |_, _| Ok(())),
        Err(ENOMEM)
    );
    net::CALLS.with(|calls| assert!(calls.borrow().is_empty()));
    assert_eq!(
        production::receive(&mut runtime, 1, file(77), len, 0, 0, true, |_, data| {
            assert_eq!(data, b"hello");
            Ok(())
        }),
        Ok(5)
    );
    assert_eq!(receive(&mut runtime, 2, 77, 64), b"hello");
    net::CALLS.with(|calls| assert_eq!(*calls.borrow(), [(77, tcp_receive::READ_AHEAD_BYTES)]));
}

fn retired() {
    net::READY.with(|value| {
        *value.borrow_mut() = Ok(net::NET_READY_READ | net::NET_READY_WRITE
            | net::NET_READY_HANGUP | net::NET_READY_ERROR)
    });
}

#[test]
fn reset_after_buffered_bytes_is_reported_once_across_readers() {
    let (_memory, mut r) = runtime();
    reply(b"abc".to_vec(), 77);
    assert_eq!(receive(&mut r, 1, 77, 1), b"a");
    retired();
    assert_eq!(receive(&mut r, 2, 77, 16), b"bc");
    // The native receive queue has already dropped the reset stream.
    // This empty result is also used when a live connection has no data.
    reply(Vec::new(), 0);
    assert_eq!(
        production::receive(&mut r, 1, file(77), 4096, 0, 0, false, |_, _| unreachable!()),
        Err(ECONNRESET)
    );
    assert!(receive(&mut r, 2, 77, 17408).is_empty());
    r.tcp_receive.release(77);
    reply(b"new".to_vec(), 77);
    assert_eq!(receive(&mut r, 3, 77, 8), b"new");
}

#[test]
fn reset_is_pending_until_reported_by_so_error_or_a_failed_send() {
    let (_memory, mut r) = runtime();
    reply(b"bytes".to_vec(), 77);
    assert_eq!(receive(&mut r, 1, 77, 1), b"b");
    retired();
    assert_eq!(tcp_status::sent(&mut r, 77, Ok(64)), Ok(64));
    assert_eq!(tcp_status::pending(&r, 77), Ok(true));
    assert_eq!(tcp_status::pending(&r, 77), Ok(true));
    tcp_status::consume(&mut r, 77).unwrap();
    assert_eq!(tcp_status::pending(&r, 77), Ok(false));
    assert_eq!(receive(&mut r, 2, 77, 8192), b"ytes");
    assert!(receive(&mut r, 2, 77, 8192).is_empty());
    assert_eq!(tcp_status::sent(&mut r, 77, Err(EAGAIN)), Err(EPIPE));
    r.tcp_receive.release(77);
    assert_eq!(tcp_status::sent(&mut r, 77, Err(EAGAIN)), Err(ECONNRESET));
    assert_eq!(tcp_status::pending(&r, 77), Ok(false));
}

#[test]
fn no_error_on_live_backpressure_or_completion_of_local_fin() {
    let (_memory, mut r) = runtime();
    net::READY.with(|value| *value.borrow_mut() = Ok(net::NET_READY_READ));
    assert_eq!(tcp_status::sent(&mut r, 77, Err(EAGAIN)), Err(EAGAIN));
    assert!(r.tcp_receive.set_state(77, tcp_receive::StreamState::WriteShut));
    retired();
    assert_eq!(tcp_status::pending(&r, 77), Ok(false));
    reply(Vec::new(), 0);
    assert!(receive(&mut r, 1, 77, 4096).is_empty());
    assert!(receive(&mut r, 2, 77, 4096).is_empty());
}

#[test]
fn failed_status_query_does_not_latch_a_disconnect() {
    let (_memory, mut r) = runtime();
    net::READY.with(|value| *value.borrow_mut() = Err(EIO));
    reply(Vec::new(), 0);
    assert_eq!(
        production::receive(&mut r, 1, file(77), 65536, 0, 0, false, |_, _| unreachable!()),
        Err(EIO)
    );
    reply(b"live".to_vec(), 77);
    assert_eq!(receive(&mut r, 1, 77, 65536), b"live");
}
