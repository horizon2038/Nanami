#![allow(dead_code)]
extern crate self as nanami_client;
extern crate self as nanami_runtime;
pub use nanami_uapi::{RequestError, Word};
pub const OS_RESPONSE_ILLEGAL_OPERATION: Word = 4;
pub mod net {
    pub use nanami_uapi::net::*;
}
use net::tcp_channel::*;
#[path = "../../nanami/servers/apps/net-server/src/app/tcp_channel/queue.rs"]
mod queue;
use std::{
    alloc::{alloc_zeroed, dealloc, Layout},
    collections::VecDeque,
};
struct Memory(*mut u8);
impl Memory {
    fn new() -> Self {
        let p = unsafe { alloc_zeroed(Layout::from_size_align(SHM_BYTES, 4096).unwrap()) };
        assert!(!p.is_null());
        Self(p)
    }
    fn channel(&self) -> Channel {
        unsafe { Channel::at(self.0 as usize, SHM_BYTES).unwrap() }
    }
}
impl Drop for Memory {
    fn drop(&mut self) {
        unsafe {
            dealloc(self.0, Layout::from_size_align(SHM_BYTES, 4096).unwrap());
        }
    }
}
#[derive(Default)]
struct Io {
    base: usize,
    blocked: Vec<usize>,
    sends: Vec<(usize, Vec<u8>, usize)>,
    incoming: VecDeque<(usize, Vec<u8>, bool)>,
    wakes: Vec<usize>,
    finish_error: bool,
}
impl queue::Io for Io {
    fn begin(&mut self) {}
    fn finish(&mut self) -> Result<(), RequestError> {
        if self.finish_error {
            return Err(RequestError::Protocol);
        }
        Ok(())
    }
    fn send(&mut self, id: usize, offset: usize, bytes: usize, flags: usize) -> (usize, usize) {
        if self.blocked.contains(&id) {
            return (net::NET_SERVICE_RESPONSE_WOULD_BLOCK, 0);
        }
        self.sends.push((
            id,
            unsafe {
                std::slice::from_raw_parts((self.base + offset) as *const u8, bytes).to_vec()
            },
            flags,
        ));
        (0, bytes)
    }
    fn receive(&mut self, filter: usize, _: usize, payload: usize) -> (usize, usize, usize, bool) {
        let Some(i) = self
            .incoming
            .iter()
            .position(|(id, _, _)| filter == 0 || *id == filter)
        else {
            return (0, 0, 0, false);
        };
        let (id, bytes, fin) = self.incoming.remove(i).unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                (self.base + payload) as *mut u8,
                bytes.len(),
            );
        }
        (0, bytes.len(), id, fin)
    }
    fn writable(&self, id: usize) -> bool {
        !self.blocked.contains(&id)
    }
    fn notify(&mut self, descriptor: usize) -> Result<(), RequestError> {
        self.wakes.push(descriptor);
        Ok(())
    }
}
fn setup() -> (Memory, queue::State, Io) {
    let mem = Memory::new();
    let mut state = queue::State::EMPTY;
    unsafe {
        state
            .enable(mem.0 as usize, SHM_BYTES, COMPLETE, WRITABLE)
            .unwrap();
    }
    let io = Io {
        base: mem.0 as usize,
        ..Io::default()
    };
    (mem, state, io)
}
unsafe fn command(c: Channel, id: usize, len: usize, op: u32, data: &[u8]) -> usize {
    let span = c.writable().unwrap();
    assert!(span.count() > 0);
    let p = span.address();
    for (i, n) in [id as u32, len as u32, 0, op, 0, 0, c.epoch(), 0]
        .iter()
        .enumerate()
    {
        write(p, i, *n);
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), (p + COMMAND_HEADER) as *mut u8, data.len());
    c.submit(span, 1).unwrap();
    p
}
#[test]
fn blocked_write_does_not_stop_other_writes_or_reads() {
    let (mem, mut state, mut io) = setup();
    let c = mem.channel();
    io.blocked.push(1);
    unsafe {
        let a = command(c, 1, 3, WRITE, b"one");
        let b = command(c, 2, 3, WRITE, b"two");
        let r = command(c, 0, 32, READ, b"");
        io.incoming.push_back((3, b"get".to_vec(), false));
        state.pump(&mut io).unwrap();
        assert_eq!(read(a, 4) as usize, net::NET_SERVICE_RESPONSE_WOULD_BLOCK);
        assert_eq!((read(b, 4), read(b, 5)), (0, 3));
        assert_eq!((read(r, 4), read(r, 5)), (0, 1));
        assert_eq!(io.sends, [(2, b"two".to_vec(), 0)]);
        assert_eq!(c.data.readable().unwrap().count(), 1);
        state.progress(&mut io).unwrap();
        assert!(!io.wakes.contains(&WRITABLE));
        io.blocked.clear();
        state.progress(&mut io).unwrap();
        assert_eq!(io.wakes.last(), Some(&WRITABLE));
    }
}
#[test]
fn results_cannot_be_reused_until_reaped_and_wrap_repeatedly() {
    let (mem, mut state, mut io) = setup();
    let c = mem.channel();
    unsafe {
        for _ in 0..8 {
            for _ in 0..CAPACITY {
                command(c, 2, 1, WRITE, b"x");
            }
            assert_eq!(c.writable().unwrap().count(), 0);
            state.pump(&mut io).unwrap();
            assert_eq!(c.writable().unwrap().count(), 0);
            let done = c.completed().unwrap();
            assert_eq!(done.count(), CAPACITY);
            c.reclaim(done, CAPACITY).unwrap();
            assert_eq!(c.writable().unwrap().count(), CAPACITY);
            assert!(c.reclaim(done, 1).is_err());
        }
    }
    assert_eq!(io.sends.len(), 8 * CAPACITY);
}
#[test]
fn stale_epoch_never_replays_commands_and_reenable_does_not_reset_cursors() {
    let (mem, mut state, mut io) = setup();
    let c = mem.channel();
    unsafe {
        let p = command(c, 2, 1, WRITE, b"x");
        state.reset_configuration();
        state
            .enable(mem.0 as usize, SHM_BYTES, COMPLETE, WRITABLE)
            .unwrap();
        state.pump(&mut io).unwrap();
        assert_eq!(read(p, 4) as usize, OS_RESPONSE_ILLEGAL_OPERATION);
        assert!(io.sends.is_empty());
    }
}
#[test]
fn malformed_prefix_is_rejected_before_side_effects_and_failure_is_sticky() {
    let (mem, mut state, mut io) = setup();
    let c = mem.channel();
    unsafe {
        command(c, 2, 1, WRITE, b"x");
        let invalid = command(c, 3, 1, WRITE, b"y");
        write(invalid, 7, 1);
        assert!(state.pump(&mut io).is_err());
        assert!(c.failed());
        assert!(io.sends.is_empty());
        write(invalid, 7, 0);
        state.pump(&mut io).unwrap();
        assert!(io.sends.is_empty());
    }
}
#[test]
fn receive_credit_limits_preserve_unread_data_and_filtered_read_ownership() {
    let (mem, mut state, mut io) = setup();
    let c = mem.channel();
    unsafe {
        for id in 1..=CAPACITY + 2 {
            io.incoming.push_back((id, b"x".to_vec(), false));
        }
        for _ in 0..4 {
            command(c, 0, 32, READ, b"");
        }
        state.pump(&mut io).unwrap();
        assert_eq!(c.data.readable().unwrap().count(), CAPACITY);
        let p = command(c, 0, 1, READ, b"");
        state.pump(&mut io).unwrap();
        assert_eq!(
            (read(p, 4) as usize, read(p, 5)),
            (net::NET_SERVICE_RESPONSE_WOULD_BLOCK, 0)
        );
        assert_eq!(io.incoming.len(), 2);
        let span = c.data.readable().unwrap();
        c.data.consume(span, span.count()).unwrap();
        command(c, CAPACITY + 2, 1, READ, b"");
        state.pump(&mut io).unwrap();
        let span = c.data.readable().unwrap();
        assert_eq!(read(span.address(), 0) as usize, CAPACITY + 2);
        assert_eq!(io.incoming[0].0, CAPACITY + 1);
    }
}

#[test]
fn uncertain_finish_faults_the_channel_and_never_replays_owned_bytes() {
    let (mem, mut state, mut io) = setup(); let c = mem.channel();
    unsafe { command(c, 2, 1, WRITE, b"x"); }
    io.finish_error = true;
    assert!(state.pump(&mut io).is_err());
    assert_eq!(io.sends.len(), 1);
    assert!(unsafe { c.failed() });
    io.finish_error = false;
    state.pump(&mut io).unwrap();
    assert_eq!(io.sends.len(), 1);
}

#[test]
fn command_completion_and_reclaim_sequences_wrap_without_early_reuse() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let (mem, mut state, mut io) = setup(); let c = mem.channel();
    unsafe {
        for offset in [0, 64, 128] {
            let counter = &*((mem.0 as usize + COMMAND_OFFSET + offset) as *const AtomicU32);
            counter.store(u32::MAX - 31, Ordering::Relaxed);
        }
        for _ in 0..CAPACITY { command(c, 2, 1, WRITE, b"x"); }
        state.pump(&mut io).unwrap();
        assert_eq!(c.writable().unwrap().count(), 0);
        let a = c.completed().unwrap(); assert_eq!(a.count(), 32); c.reclaim(a, a.count()).unwrap();
        let b = c.completed().unwrap(); assert_eq!(b.count(), 96); c.reclaim(b, b.count()).unwrap();
        assert_eq!(io.sends.len(), CAPACITY);
        assert_eq!(c.completed().unwrap().count(), 0);
    }
}

#[test]
fn concurrent_submission_completion_and_reclamation_keep_payloads_owned() {
    let (mem, _state, _io) = setup(); let base = mem.0 as usize;
    let provider = std::thread::spawn(move || unsafe {
        let c = Channel::at(base, SHM_BYTES).unwrap(); let mut next = 0u32;
        while next < 20_000 {
            let span = c.pending().unwrap();
            for n in 0..span.count() {
                let p = span.address() + n * COMMAND_STRIDE;
                assert_eq!(read(p, 0), next + 1);
                assert_eq!(read(p + COMMAND_HEADER, 0), next ^ 0xdeadbeef);
                write(p, 5, next ^ 0xcafebabe); next += 1;
            }
            c.complete(span, span.count()).unwrap();
            std::hint::spin_loop();
        }
    });
    unsafe {
        let c = mem.channel(); let mut submitted = 0u32; let mut reaped = 0u32;
        while reaped < 20_000 {
            let span = c.writable().unwrap(); let count = span.count().min((20_000 - submitted) as usize);
            for n in 0..count {
                let p = span.address() + n * COMMAND_STRIDE;
                write(p, 0, submitted + 1); write(p + COMMAND_HEADER, 0, submitted ^ 0xdeadbeef); submitted += 1;
            }
            c.submit(span, count).unwrap();
            let done = c.completed().unwrap();
            for n in 0..done.count() {
                let p = done.address() + n * COMMAND_STRIDE;
                assert_eq!(read(p, 0), reaped + 1); assert_eq!(read(p, 5), reaped ^ 0xcafebabe); reaped += 1;
            }
            c.reclaim(done, done.count()).unwrap(); std::hint::spin_loop();
        }
    }
    provider.join().unwrap();
}
