//! Coherent CPU-to-CPU SPSC packet ring; never mapped as device DMA memory.
//! Each direction has exactly one producer and one consumer. A slot remains
//! owned by its producer until release publication, and by its consumer until
//! release reclamation. All peer-controlled indices/lengths are bounded.
use crate::RequestError;
use core::{
    ptr,
    sync::atomic::{AtomicU32, Ordering},
};

pub const CAPACITY: usize = 128;
pub const STRIDE: usize = 1540;
pub const HEADER: usize = 128;
pub const BYTES: usize = HEADER + CAPACITY * STRIDE;
pub const TX_OFFSET: usize = 0x20000;
pub const RX_OFFSET: usize = 0x60000;
pub const SHM_BYTES: usize = 0x100000;
pub const VERSION: usize = 1;
const _: () = assert!(CAPACITY.is_power_of_two() && TX_OFFSET + BYTES <= RX_OFFSET);
const _: () = assert!(RX_OFFSET + BYTES <= SHM_BYTES);

/// A view is not ownership. Callers must uphold the SPSC/mapping lifetime
/// contract on every unsafe access, including copies of this view.
#[derive(Clone, Copy)]
pub struct SharedRing<const SLOTS: usize, const RECORD: usize>(usize);
pub type Ring = SharedRing<CAPACITY, STRIDE>;
#[derive(Clone, Copy)]
pub struct Span {
    sequence: u32,
    address: usize,
    count: usize,
}
impl Span {
    pub fn address(self) -> usize {
        self.address
    }
    pub fn count(self) -> usize {
        self.count
    }
}
impl<const SLOTS: usize, const RECORD: usize> SharedRing<SLOTS, RECORD> {
    /// The mapping must be coherent, writable, 64-byte aligned and remain
    /// valid for BYTES bytes until both endpoints have stopped using it.
    pub unsafe fn at(address: usize) -> Result<Self, RequestError> {
        if !SLOTS.is_power_of_two()
            || SLOTS > u32::MAX as usize / 2
            || RECORD < 4
            || address == 0
            || address & 63 != 0
            || SLOTS
                .checked_mul(RECORD)
                .and_then(|n| n.checked_add(HEADER))
                .and_then(|n| address.checked_add(n))
                .is_none()
        {
            return Err(RequestError::InvalidArgument);
        }
        Ok(Self(address))
    }
    /// Only during negotiation, before either endpoint accesses the ring.
    pub unsafe fn initialize(self) {
        ptr::write(self.0 as *mut AtomicU32, AtomicU32::new(0));
        ptr::write((self.0 + 64) as *mut AtomicU32, AtomicU32::new(0));
    }
    unsafe fn producer(self) -> &'static AtomicU32 {
        &*(self.0 as *const AtomicU32)
    }
    unsafe fn consumer(self) -> &'static AtomicU32 {
        &*((self.0 + 64) as *const AtomicU32)
    }
    fn span(self, sequence: u32, available: usize) -> Span {
        let slot = sequence as usize & (SLOTS - 1);
        Span {
            sequence,
            address: self.0 + HEADER + slot * RECORD,
            count: available.min(SLOTS - slot),
        }
    }
    /// Producer-only. Returned storage may be filled, but is not visible to
    /// the consumer until produce(). Do not reserve another span meanwhile.
    pub unsafe fn writable(self) -> Result<Span, RequestError> {
        let p = self.producer().load(Ordering::Relaxed);
        let c = self.consumer().load(Ordering::Acquire);
        let used = p.wrapping_sub(c) as usize;
        if used > SLOTS {
            return Err(RequestError::Protocol);
        }
        Ok(self.span(p, SLOTS - used))
    }
    /// Consumer-only. Read/copy packets before consume(); no slot reference
    /// may outlive reclamation. The producer may refill it immediately.
    pub unsafe fn readable(self) -> Result<Span, RequestError> {
        let c = self.consumer().load(Ordering::Relaxed);
        let p = self.producer().load(Ordering::Acquire);
        let used = p.wrapping_sub(c) as usize;
        if used > SLOTS {
            return Err(RequestError::Protocol);
        }
        Ok(self.span(c, used))
    }
    pub unsafe fn produce(self, span: Span, count: usize) -> Result<(), RequestError> {
        if count > span.count
            || self.producer().load(Ordering::Relaxed) != span.sequence
            || self.span(span.sequence, span.count).address != span.address
        {
            return Err(RequestError::Protocol);
        }
        self.producer()
            .store(span.sequence.wrapping_add(count as u32), Ordering::Release);
        Ok(())
    }
    pub unsafe fn consume(self, span: Span, count: usize) -> Result<(), RequestError> {
        if count > span.count
            || self.consumer().load(Ordering::Relaxed) != span.sequence
            || self.span(span.sequence, span.count).address != span.address
        {
            return Err(RequestError::Protocol);
        }
        self.consumer()
            .store(span.sequence.wrapping_add(count as u32), Ordering::Release);
        Ok(())
    }
    /// Consumer-only, at a negotiated quiescent boundary (reload/link/port).
    pub unsafe fn discard(self) -> Result<(), RequestError> {
        let c = self.consumer().load(Ordering::Relaxed);
        let p = self.producer().load(Ordering::Acquire);
        if p.wrapping_sub(c) as usize > SLOTS {
            return Err(RequestError::Protocol);
        }
        self.consumer().store(p, Ordering::Release);
        Ok(())
    }
    pub unsafe fn length(span: Span, index: usize) -> Result<usize, RequestError> {
        if index >= span.count {
            return Err(RequestError::InvalidArgument);
        }
        let n = u32::from_le(ptr::read_unaligned(
            (span.address + index * RECORD) as *const u32,
        )) as usize;
        if !(14..=1536).contains(&n) {
            return Err(RequestError::Protocol);
        }
        Ok(n)
    }
}
