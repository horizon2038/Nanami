//! An independent, bounded snapshot for one writeback pass. The device
//! owns only the front run, but later runs must retain the same generation
//! while ext2 serves new requests.
use alloc::collections::VecDeque;
use nanami_runtime::Word;

#[derive(Clone, Copy)]
pub(crate) struct Run {
    pub first: usize,
    pub count: usize,
    pub offset: usize,
}

pub(crate) struct StagedWrites {
    address: Word,
    bytes: usize,
    pub runs: VecDeque<Run>,
}

impl StagedWrites {
    /// The provider maps this window exclusively for writeback. Refuse an
    /// overlap with ordinary I/O, even if the provider advertises one.
    pub fn new(address: Word, bytes: usize, scratch: Word, scratch_bytes: usize) -> Option<Self> {
        let end = address.checked_add(bytes)?;
        let scratch_end = scratch.checked_add(scratch_bytes)?;
        if address == 0
            || !(1024..=16 * 1024 * 1024).contains(&bytes)
            || (address < scratch_end && scratch < end)
        {
            return None;
        }
        Some(Self {
            address,
            bytes,
            runs: VecDeque::new(),
        })
    }

    /// Reserve the worst case (one extent per dirty block) before copying.
    /// Larger snapshots and allocation pressure use ordinary ordered writes.
    pub(super) fn prepare(
        &mut self,
        blocks: usize,
        block_size: usize,
    ) -> Option<(&mut [u8], &mut VecDeque<Run>)> {
        debug_assert!(self.runs.is_empty());
        if blocks > self.bytes / block_size {
            return None;
        }
        self.runs.try_reserve(blocks).ok()?;
        // No prior command remains in flight. No mutable borrow of the
        // mapping survives submission of the first ticket.
        let window =
            unsafe { core::slice::from_raw_parts_mut(self.address as *mut u8, self.bytes) };
        Some((window, &mut self.runs))
    }
}
