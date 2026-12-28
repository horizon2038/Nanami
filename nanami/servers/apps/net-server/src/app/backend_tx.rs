//! Bounded ACK/control-packet batching during an RX pump. Legacy scalar sends
//! retain DMA acceptance semantics; packet-ring sends accept into an owned,
//! bounded CPU queue. Unaccepted tails stay in separate SHM until retry;
//! uncertain transport progress is fail-stop, never replayed.
use core::{cell::Cell, ptr};
use nanami_client::net::*;
use nanami_runtime::{RequestError, Word};

pub const OFFSET: usize = 0x10000;
pub const END: usize = OFFSET + NET_DEVICE_TX_BATCH_MAX * NET_DEVICE_TX_SLOT_STRIDE;
const _: () = assert!(NET_DEVICE_TX_SLOT_STRIDE >= 4 + NET_DEVICE_RX_FRAME_MAX);

pub trait Transport {
    fn single(&mut self, offset: Word, len: Word) -> Result<Word, RequestError>;
    fn batch(&mut self, offset: Word, count: Word) -> Result<(Word, Word), RequestError>;
}

pub struct Device(
    pub Word,
    pub Option<super::backend_async::Backend>,
    pub Word,
);
impl Transport for Device {
    fn single(&mut self, offset: Word, len: Word) -> Result<Word, RequestError> {
        if let Some(backend) = self.1 {
            let span = unsafe { backend.tx.writable()? };
            if span.count() == 0 {
                backend.wake()?;
                return Err(RequestError::Status(NET_DEVICE_RESPONSE_WOULD_BLOCK));
            }
            unsafe {
                let out = span.address() as *mut u8;
                ptr::write_unaligned(out.cast::<u32>(), (len as u32).to_le());
                ptr::copy_nonoverlapping((self.2 + offset) as *const u8, out.add(4), len);
                backend.tx.produce(span, 1)?;
            }
            backend.wake().map_err(|_| RequestError::Protocol)?;
            return Ok(len);
        }
        nanami_client::net::net_device_send(self.0, offset, len)
    }
    fn batch(&mut self, offset: Word, count: Word) -> Result<(Word, Word), RequestError> {
        if let Some(backend) = self.1 {
            let mut lengths = [0; NET_DEVICE_TX_BATCH_MAX];
            for (i, len) in lengths.iter_mut().take(count).enumerate() {
                *len = unsafe {
                    u32::from_le(ptr::read_unaligned(
                        (self.2 + offset + i * NET_DEVICE_TX_SLOT_STRIDE) as *const u32,
                    )) as usize
                };
            }
            let sent = unsafe { backend.send(self.2 + offset, &lengths[..count])? };
            return Ok((
                sent,
                if sent == count {
                    0
                } else {
                    NET_DEVICE_RESPONSE_WOULD_BLOCK
                },
            ));
        }
        nanami_client::net::net_device_send_batch(self.0, offset, count)
    }
}

#[derive(Clone, Copy)]
struct State {
    head: usize,
    len: usize,
    deferred: bool,
    online: bool,
    failure: Option<RequestError>,
}
pub struct Queue {
    enabled: bool,
    state: Cell<State>,
    pub retry_armed: Cell<bool>,
}
impl Queue {
    pub const fn new(enabled: bool) -> Self {
        Self {
            enabled,
            state: Cell::new(State {
                head: 0,
                len: 0,
                deferred: false,
                online: true,
                failure: None,
            }),
            retry_armed: Cell::new(false),
        }
    }
    pub fn pending(&self) -> bool {
        self.state.get().len != 0
    }
    pub fn can_queue(&self) -> bool {
        let state = self.state.get();
        state.online
            && state.failure.is_none()
            && (!self.enabled || state.len < NET_DEVICE_TX_BATCH_MAX)
    }
    /// Reserve up to one generated control frame per incoming packet. Never
    /// dequeue another RX prefix while a full retained TX queue cannot drain.
    pub fn receive_credits(&self, io: &mut impl Transport) -> usize {
        if !self.enabled {
            return usize::MAX;
        }
        if self.state.get().len == NET_DEVICE_TX_BATCH_MAX {
            self.flush(io);
        }
        let state = self.state.get();
        if state.failure.is_some() || !state.online {
            return 0;
        }
        NET_DEVICE_TX_BATCH_MAX - state.len
    }
    pub fn failure(&self) -> Option<RequestError> {
        self.state.get().failure
    }
    pub fn poison(&self) {
        let mut state = self.state.get();
        state.failure = Some(RequestError::Protocol);
        self.state.set(state);
    }
    pub fn clear(&self) {
        let mut state = self.state.get();
        state.head = 0;
        state.len = 0;
        // Never erase uncertain transport state, even on configuration reload.
        self.state.set(state);
    }
    pub fn online(&self) -> bool {
        let state = self.state.get();
        state.online && state.failure.is_none()
    }
    pub fn set_online(&self, online: bool) {
        if !online {
            self.clear();
        }
        let mut state = self.state.get();
        state.online = online;
        self.state.set(state);
    }
    pub fn begin(&self) {
        let mut state = self.state.get();
        assert!(!state.deferred);
        state.deferred = self.enabled;
        self.state.set(state);
    }
    pub fn finish(&self, io: &mut impl Transport) {
        let mut state = self.state.get();
        state.deferred = false;
        self.state.set(state);
        self.flush(io);
    }
    pub fn flush(&self, io: &mut impl Transport) {
        let mut state = self.state.get();
        while state.len != 0 && state.failure.is_none() {
            let count = state.len.min(NET_DEVICE_TX_BATCH_MAX - state.head);
            match nanami_runtime::net_profile::measure(
                nanami_runtime::net_profile::Stage::BackendTx,
                || io.batch(OFFSET + state.head * NET_DEVICE_TX_SLOT_STRIDE, count),
            ) {
                Ok((sent, status)) if sent <= count && (status != 0 || sent == count) => {
                    state.head = (state.head + sent) % NET_DEVICE_TX_BATCH_MAX;
                    state.len -= sent;
                    if status == NET_DEVICE_RESPONSE_WOULD_BLOCK {
                        break;
                    }
                    if status != 0 {
                        state.failure = Some(RequestError::Status(status));
                    }
                }
                _ => {
                    // A failed/malformed RPC may have consumed any prefix.
                    // Do not guess that it consumed zero and replay frames.
                    state.failure = Some(RequestError::Protocol);
                }
            }
        }
        self.state.set(state);
    }
    /// Shared mapping has END bytes; the validated frame occupies scratch.
    pub unsafe fn send(
        &self,
        shared: Word,
        scratch: Word,
        len: Word,
        io: &mut impl Transport,
    ) -> Result<Word, RequestError> {
        if !(14..=NET_DEVICE_RX_FRAME_MAX).contains(&len) {
            return Err(RequestError::InvalidArgument);
        }
        if let Some(error) = self.failure() {
            return Err(error);
        }
        if !self.state.get().online {
            return Err(RequestError::Unsupported);
        }
        if !self.state.get().deferred {
            self.flush(io);
            if let Some(error) = self.failure() {
                return Err(error);
            }
            if self.pending() {
                return Err(RequestError::Status(NET_DEVICE_RESPONSE_WOULD_BLOCK));
            }
            let result = nanami_runtime::net_profile::measure(
                nanami_runtime::net_profile::Stage::BackendTx,
                || io.single(scratch, len),
            );
            if matches!(
                result,
                Err(RequestError::Protocol | RequestError::Transport)
            ) {
                self.poison();
            }
            return result;
        }
        if self.state.get().len == NET_DEVICE_TX_BATCH_MAX {
            self.flush(io);
        }
        let mut state = self.state.get();
        if let Some(error) = state.failure {
            return Err(error);
        }
        if state.len == NET_DEVICE_TX_BATCH_MAX {
            return Err(RequestError::Status(NET_DEVICE_RESPONSE_WOULD_BLOCK));
        }
        let tail = (state.head + state.len) % NET_DEVICE_TX_BATCH_MAX;
        let destination = (shared + OFFSET + tail * NET_DEVICE_TX_SLOT_STRIDE) as *mut u8;
        ptr::write_unaligned(destination.cast::<u32>(), (len as u32).to_le());
        ptr::copy_nonoverlapping((shared + scratch) as *const u8, destination.add(4), len);
        state.len += 1;
        self.state.set(state);
        Ok(len)
    }
}
