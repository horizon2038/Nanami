//! An independent, bounded snapshot for one writeback pass. The device
//! owns only the front run, but later runs must retain the same generation
//! while ext2 serves new requests.
use super::{BlockCache, BlockKind};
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
    /// deferred suffix. A cache hit or non-overlapping store stays local.
    pub fn needs_original(&self, first: usize, count: usize) -> bool {
        let at = self
            .runs
            .partition_point(|run| run.offset.is_some() || run.first + run.count <= first);
        self.runs
            .get(at)
            .is_some_and(|run| run.first < first.saturating_add(count))
    }

    /// Called before submission, only after the preceding ticket has been
    /// collected. By the first deferred extent the whole window is reusable.
    pub fn front(
        &mut self,
        cache: &BlockCache,
        kind: BlockKind,
    ) -> Result<Option<(usize, usize, usize)>, RequestError> {
        let Some(run) = self.runs.front_mut() else {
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
            // A metadata row could have been overwritten during the data
            // fence. Preserve the exact version selected for this pass.
            if kind == BlockKind::Metadata {
                let saved = &cache.saved_metadata;
                if let Ok(at) = saved.offsets.binary_search_by_key(&block, |&(b, _)| b) {
                    let pos = saved.offsets[at].1;
                    output.copy_from_slice(&saved.bytes[pos..pos + size]);
                    continue;
                }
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
