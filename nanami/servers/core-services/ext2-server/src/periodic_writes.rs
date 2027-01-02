//! An independent, bounded snapshot for one writeback pass. The device
//! owns only the front run, but later runs must retain the same generation
//! while ext2 serves new requests.
use super::{BlockCache, BlockKind, SavedBlocks};
use alloc::collections::VecDeque;
use nanami_runtime::{RequestError, Word};

#[derive(Clone, Copy)]
pub(crate) struct Run {
    pub first: usize,
    pub count: usize,
    // None pins the original in the cache until an earlier ticket releases space.
    pub offset: Option<usize>,
}

pub(crate) struct StagedWrites {
    address: Word,
    bytes: usize,
    pub runs: VecDeque<Run>,
    replaced: SavedBlocks,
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
            replaced: SavedBlocks::default(),
        })
    }

    /// Reserve the worst case (one extent per dirty block) before copying.
    /// Allocate only descriptors for large snapshots, never a second full
    /// cache. Allocation pressure still falls back to ordered writes.
    pub(super) fn prepare(
        &mut self,
        blocks: usize,
        block_size: usize,
    ) -> Option<(&mut [u8], &mut VecDeque<Run>)> {
        debug_assert!(self.runs.is_empty());
        if self.bytes < block_size {
            return None;
        }
        self.runs.try_reserve(blocks).ok()?;
        // No prior command remains in flight. No mutable borrow of the
        // mapping survives submission of the first ticket.
        let window =
            unsafe { core::slice::from_raw_parts_mut(self.address as *mut u8, self.bytes) };
        Some((window, &mut self.runs))
    }

    /// Runs are sorted by disk block, with all staged runs before the
    /// deferred suffix. Preserve only the first version of an overlapping
    /// row. If the bounded reserve fills, drain before the store instead.
    pub fn preserve(&mut self, cache: &BlockCache, first: usize, count: usize) -> bool {
        let Some(end) = first.checked_add(count) else {
            return false;
        };
        let at = self
            .runs
            .partition_point(|run| run.offset.is_some() || run.first + run.count <= first);
        let size = cache.block_size;
        let limit = self.bytes.min(1024 * 1024);
        for run in self.runs.range(at..) {
            if run.first >= end {
                break;
            }
            for block in run.first.max(first)..end.min(run.first + run.count) {
                // Metadata replaced during the earlier data phase already
                // has an immutable copy until its own barrier completes.
                if self.replaced.get(block, size).is_some()
                    || cache.saved_metadata.get(block, size).is_some()
                {
                    continue;
                }
                let Some(&slot) = cache.index.get(&block) else {
                    return false;
                };
                let row = &cache.entries[slot];
                if !row.background
                    || !row.submitted
                    || !self
                        .replaced
                        .preserve(block, cache.data.slice(slot * size, size), limit)
                {
                    return false;
                }
            }
        }
        true
    }

    /// Called before submission, only after the preceding ticket has been
    /// collected. By the first deferred extent the whole window is reusable.
    pub fn front(
        &mut self,
        cache: &BlockCache,
        kind: BlockKind,
    ) -> Result<Option<(usize, usize, usize)>, RequestError> {
        let Some(run) = self.runs.front_mut() else {
            self.replaced.clear();
            return Ok(None);
        };
        if let Some(offset) = run.offset {
            return Ok(Some((run.first, run.count, offset)));
        }
        let size = cache.block_size;
        let bytes = run.count * size;
        if bytes > self.bytes {
            return Err(RequestError::Protocol);
        }
        let window = unsafe { core::slice::from_raw_parts_mut(self.address as *mut u8, bytes) };
        let mut rows = cache.index.range(run.first..run.first + run.count);
        for (i, output) in window.chunks_exact_mut(size).enumerate() {
            let Some((&block, &slot)) = rows.next() else {
                return Err(RequestError::Protocol);
            };
            if block != run.first + i {
                return Err(RequestError::Protocol);
            }
            let original = match kind {
                BlockKind::Data => None,
                BlockKind::Metadata => cache.saved_metadata.get(block, size),
            };
            if let Some(saved) = original.or_else(|| self.replaced.get(block, size)) {
                output.copy_from_slice(saved);
                continue;
            }
            let row = &cache.entries[slot];
            if !row.background || !row.submitted || row.dirty != Some(kind) {
                return Err(RequestError::Protocol);
            }
            output.copy_from_slice(cache.data.slice(slot * size, size));
        }
        run.offset = Some(0);
        Ok(Some((run.first, run.count, 0)))
    }
}
