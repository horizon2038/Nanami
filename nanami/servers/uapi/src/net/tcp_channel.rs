//! TCP async command/completion ABI. Submission, completion and reclamation
//! are distinct: provider completion never permits overwriting an unreaped
//! result. No packet-processing RPC is needed after negotiation.
use crate::RequestError;
use core::{
    ptr,
    sync::atomic::{AtomicU32, Ordering},
};
pub const VERSION: usize = 1;
pub const CAPACITY: usize = 128;
pub const COMMAND_HEADER: usize = 32;
pub const COMMAND_STRIDE: usize = 1504;
pub const COMMAND_OFFSET: usize = 0x10000;
pub const DATA_OFFSET: usize = 0x40000;
pub const DATA_STRIDE: usize = 1488;
pub const DATA_HEADER: usize = 16;
pub const PAYLOAD_MAX: usize = 1460;
pub const SHM_BYTES: usize = 0x80000;
pub const WRITE: u32 = 1;
pub const READ: u32 = 2;
pub const WORK: usize = 1 << 22;
pub const WRITABLE: usize = 1 << 23;
pub const COMPLETE: usize = 1 << 24;
const HEADER: usize = 256;
const _: () = assert!(COMMAND_HEADER + PAYLOAD_MAX <= COMMAND_STRIDE);
const _: () = assert!(COMMAND_OFFSET + HEADER + CAPACITY * COMMAND_STRIDE <= DATA_OFFSET);
const _: () = assert!(DATA_OFFSET + 128 + CAPACITY * DATA_STRIDE <= SHM_BYTES);
pub type Data = super::packet_ring::SharedRing<CAPACITY, DATA_STRIDE>;
#[derive(Clone, Copy)]
pub struct Channel {
    base: usize,
    pub data: Data,
}
#[derive(Clone, Copy)]
pub struct Span {
    sequence: u32,
    address: usize,
    count: usize,
}
impl Span {
    pub fn count(self) -> usize {
        self.count
    }
    pub fn address(self) -> usize {
        self.address
    }
    pub fn ticket(self, index: usize) -> usize {
        self.sequence.wrapping_add(index as u32) as usize & (CAPACITY - 1)
    }
}
impl Channel {
    /// Mapping is coherent/writable/aligned and lives until both endpoints
    /// stop. Exactly one client submits/reclaims, one provider completes.
    pub unsafe fn at(base: usize, bytes: usize) -> Result<Self, RequestError> {
        if bytes < SHM_BYTES || base == 0 || base & 63 != 0 || base.checked_add(SHM_BYTES).is_none()
        {
            return Err(RequestError::InvalidArgument);
        }
        Ok(Self {
            base: base + COMMAND_OFFSET,
            data: Data::at(base + DATA_OFFSET)?,
        })
    }
    unsafe fn counter(self, offset: usize) -> &'static AtomicU32 {
        &*((self.base + offset) as *const AtomicU32)
    }
    /// Provider only, during negotiation before publication. Never on re-enable.
    pub unsafe fn initialize(self) {
        for offset in [0, 64, 128, 192, 196] {
            ptr::write((self.base + offset) as *mut AtomicU32, AtomicU32::new(0));
        }
        self.counter(192).store(1, Ordering::Release);
        self.data.initialize();
    }
    pub unsafe fn epoch(self) -> u32 {
        self.counter(192).load(Ordering::Acquire)
    }
    pub unsafe fn reset_epoch(self) {
        let epoch = self.epoch().wrapping_add(1).max(1);
        self.counter(192).store(epoch, Ordering::Release);
    }
    pub unsafe fn failed(self) -> bool {
        self.counter(196).load(Ordering::Acquire) != 0
    }
    pub unsafe fn fail(self) {
        self.counter(196).store(1, Ordering::Release);
    }
    unsafe fn span(self, first: usize, last: usize, producer: bool) -> Result<Span, RequestError> {
        let a = self.counter(first).load(Ordering::Relaxed);
        let b = self.counter(last).load(Ordering::Acquire);
        let distance = if producer {
            a.wrapping_sub(b)
        } else {
            b.wrapping_sub(a)
        } as usize;
        if distance > CAPACITY {
            return Err(RequestError::Protocol);
        }
        let available = if producer {
            CAPACITY - distance
        } else {
            distance
        };
        let index = a as usize & (CAPACITY - 1);
        Ok(Span {
            sequence: a,
            address: self.base + HEADER + index * COMMAND_STRIDE,
            count: available.min(CAPACITY - index),
        })
    }
    pub unsafe fn writable(self) -> Result<Span, RequestError> {
        self.span(0, 128, true)
    }
    pub unsafe fn pending(self) -> Result<Span, RequestError> {
        self.span(64, 0, false)
    }
    pub unsafe fn completed(self) -> Result<Span, RequestError> {
        self.span(128, 64, false)
    }
    unsafe fn advance(self, offset: usize, span: Span, count: usize) -> Result<(), RequestError> {
        let index = span.sequence as usize & (CAPACITY - 1);
        if count > span.count
            || self.counter(offset).load(Ordering::Relaxed) != span.sequence
            || span.address != self.base + HEADER + index * COMMAND_STRIDE
        {
            return Err(RequestError::Protocol);
        }
        self.counter(offset)
            .store(span.sequence.wrapping_add(count as u32), Ordering::Release);
        Ok(())
    }
    pub unsafe fn submit(self, span: Span, n: usize) -> Result<(), RequestError> {
        self.advance(0, span, n)
    }
    pub unsafe fn complete(self, span: Span, n: usize) -> Result<(), RequestError> {
        self.advance(64, span, n)
    }
    pub unsafe fn reclaim(self, span: Span, n: usize) -> Result<(), RequestError> {
        self.advance(128, span, n)
    }
}
pub unsafe fn read(address: usize, field: usize) -> u32 {
    u32::from_le(ptr::read_unaligned((address as *const u32).add(field)))
}
pub unsafe fn write(address: usize, field: usize, value: u32) {
    ptr::write_unaligned((address as *mut u32).add(field), value.to_le());
}
