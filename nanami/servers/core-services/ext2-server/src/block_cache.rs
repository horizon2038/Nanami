//! Bounded, indexed block cache. Dirty entries are never evicted or replayed
//! after an uncertain device error; successful barriers make them evictable.
use alloc::{collections::BTreeMap, vec, vec::Vec};
use core::num::NonZeroU32;

#[path = "cache_payload.rs"]
mod cache_payload;
use cache_payload::Payload;

#[path = "compact_blocks.rs"]
mod compact_blocks;
use compact_blocks::CompactBlocks;
#[path = "periodic_writes.rs"]
mod periodic_writes;
pub(super) use periodic_writes::StagedWrites;
use nanami_runtime::{RequestError, Word};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BlockKind {
    Data,
    Metadata,
}

#[derive(Clone, Copy)]
pub(super) struct PeriodicFence {
    pub kind: BlockKind,
    // Metadata from the same snapshot still needs submission after this fence.
    pub follow: bool,
}

/// A bounded set of block images. The writeback passes and the optional
/// comparison with clean metadata have independent limits. The current
/// dirty row keeps the block in the cache index. Only the writeback walk
/// can see an old version.
#[derive(Default)]
struct SavedBlocks {
    // Sorted by disk block for the ordered writeback pass.
    offsets: Vec<(usize, usize)>,
    bytes: Vec<u8>,
}

impl SavedBlocks {
    fn get(&self, block: usize, size: usize) -> Option<&[u8]> {
        let at = self.offsets.binary_search_by_key(&block, |&(key, _)| key).ok()?;
        let offset = self.offsets[at].1;
        Some(&self.bytes[offset..offset + size])
    }

    fn preserve(&mut self, block: usize, contents: &[u8], limit: usize) -> bool {
        let Err(at) = self.offsets.binary_search_by_key(&block, |&(key, _)| key) else {
            return true;
        };
        let offset = self.bytes.len();
        if contents.len() > limit.saturating_sub(offset)
            || self.offsets.try_reserve(1).is_err()
            || self.bytes.try_reserve(contents.len()).is_err()
        {
            return false;
        }
        self.bytes.extend_from_slice(contents);
        self.offsets.insert(at, (block, offset));
        true
    }

    fn clear(&mut self) {
        self.offsets.clear();
        self.bytes.clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct WritebackFailure {
    pub error: RequestError,
    pub kind: BlockKind,
    pub flush: bool,
    pub block: usize,
    pub blocks: usize,
}

// Dirty writes can leave just one I/O window for clean short reads.
// Let reused directory and inode blocks survive several passes of a
// streaming workload. A replacement always starts with ordinary credit.
const METADATA_CHANCES: u8 = 8;

#[derive(Clone, Copy, Default)]
struct Entry {
    block: Option<usize>,
    dirty: Option<BlockKind>,
    data_owner: Option<NonZeroU32>,
    submitted: bool,
    background: bool,
    chances: u8,
    summary: Summary,
}

impl Entry {
    fn touch(&mut self) {
        self.chances = self.chances.max(1);
    }
}

// Facts about exactly the bytes of this resident slot. Every store,
// including a dirty overwrite, installs a new entry with no summary.
#[derive(Clone, Copy, Default)]
enum Summary {
    #[default]
    None,
    Directory { bytes: usize, names: [u64; 4] },
    AllocatedPrefix(usize),
    Initialized { inode: u32, logical: usize, generation: u32 },
}

#[cfg(test)]
static NAME_HASH_BYTES: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

fn name_bits(name: &[u8]) -> [usize; 2] {
    #[cfg(test)]
    NAME_HASH_BYTES.fetch_add(name.len(), core::sync::atomic::Ordering::Relaxed);
    let mut hash = 0xcbf29ce484222325u64;
    for byte in name { hash = (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3); }
    [hash as usize & 255, (hash >> 32) as usize & 255]
}

/// One immutable lookup name. Hash only when a resident, extent-matching
/// summary needs it, then reuse the result for the rest of this request.
pub(super) struct DirectoryQuery<'a> {
    name: &'a [u8],
    bits: Option<[usize; 2]>,
}

impl<'a> DirectoryQuery<'a> {
    pub(super) fn new(name: &'a [u8]) -> Self {
        Self { name, bits: None }
    }

    fn bits(&mut self) -> [usize; 2] {
        if let Some(bits) = self.bits {
            return bits;
        }
        let bits = name_bits(self.name);
        self.bits = Some(bits);
        bits
    }
}

pub(super) struct BlockCache {
    compact: CompactBlocks,
    index: BTreeMap<usize, usize>,
    hints: [u16; 256],
    #[cfg(test)]
    tree_lookup: bool,
    #[cfg(test)]
    lookup_calls: usize,
    #[cfg(test)]
    range_copies: usize,
    #[cfg(test)]
    store_copies: usize,
    #[cfg(test)]
    pub(super) directory_scans: usize,
    entries: Vec<Entry>,
    data: Payload,
    writeback_slots: usize,
    reserve_limit: usize,
    scratch_backup: Vec<u8>,
    saved_metadata: SavedBlocks,
    clean_metadata: SavedBlocks,
    block_size: usize,
    // Both CLOCK rings use one index. An overwrite of a cached block
    // stays in its original slot, regardless of which ring admitted it.
    io_slots: usize,
    short_slots: usize,
    // Extra capacity for retaining clean data. Never increases the dirty limit.
    clean_slots: usize,
    hand: usize,
    bulk_hand: usize,
    dirty_count: usize,
    // Hint only. Check every candidate again before submitting a write.
    sequential_writes: core::ops::Range<usize>,
    write_generation: usize,
    // Collisions invalidate extra proofs. No generation may wrap to a live value.
    inode_generations: [u32; 64],
    error: Option<WritebackFailure>,
}

const INLINE_READ_BLOCKS: usize = 64;
const MISSING_SLOT: usize = usize::MAX;

enum ReadSlots {
    Inline { slots: [usize; INLINE_READ_BLOCKS], count: usize },
    Large(Vec<usize>),
}

/// Request-local residency only. Device reads may fill separate scratch but
/// must not mutate this cache until finish_read has consumed the plan.
pub(super) struct ReadPlan {
    block: usize,
    slots: ReadSlots,
}

impl ReadPlan {
    fn slots(&self) -> &[usize] {
        match &self.slots {
            ReadSlots::Inline { slots, count } => &slots[..*count],
            ReadSlots::Large(slots) => slots,
        }
    }

    #[cfg(not(test))]
    pub(super) fn cached_blocks(&self) -> usize {
        self.slots().iter().filter(|&&slot| slot != MISSING_SLOT).count()
    }

    pub(super) fn missing_runs(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let slots = self.slots();
        let mut next = 0;
        core::iter::from_fn(move || {
            while next < slots.len() && slots[next] != MISSING_SLOT { next += 1; }
            let first = next;
            while next < slots.len() && slots[next] == MISSING_SLOT { next += 1; }
            (first < next).then_some((first, next - first))
        })
    }
}

impl BlockCache {
    /// Preserve transfer size, inode prefetch and the streaming threshold
    /// independently of how much extra space was available at mount.
    pub(super) fn io_budget_bytes(&self) -> usize { self.io_slots * self.block_size }

    /// A writeback can interrupt a store while its payload lives in scratch.
    /// Use a larger device window only if we can restore every touched byte.
    /// Keep CLOCK geometry, streaming policy and dirty growth independent.
    pub(super) fn reserve_transfer(&mut self, bytes: usize) -> usize {
        let old = self.scratch_backup.len();
        if bytes > old && self.scratch_backup.try_reserve_exact(bytes - old).is_ok() {
            self.scratch_backup.resize(bytes, 0);
        }
        self.scratch_backup.len()
    }

    fn bulk_start(&self) -> usize {
        // Extra read and writeback slots belong to the short ring. Let
        // streaming reads use up to half the original cache while idle.
        let extra = self.clean_slots + self.writeback_slots;
        let base = self.entries.len() - extra;
        let pressure = self.dirty_count.saturating_sub(self.writeback_slots);
        extra + self.short_slots.min(base.div_ceil(2).max(pressure + self.io_slots))
    }

    /// Speculation should not immediately evict the beginning of its own run.
    pub(super) fn read_ahead_bytes(&self) -> usize {
        (self.entries.len() - self.bulk_start()) * self.block_size
    }

    pub(super) fn payload_bytes(&self) -> usize { self.data.base.len() + self.data.extra_bytes() }

    pub(super) fn reserve_compact_blocks(&mut self, count: usize) -> usize {
        self.compact.reserve(count)
    }

    pub(super) fn restore_compact(&self, block: usize, target: &mut [u8]) -> bool {
        target.len() == self.block_size && self.compact.restore(block, target)
    }

    // Grow both allocations before changing lengths. A failed attempt leaves
    // the original payload and replacement policy intact for a smaller retry.
    fn reserve_storage(&mut self, slots: usize) -> bool {
        let Some(bytes) = slots.checked_mul(self.block_size) else { return false };
        self.entries.try_reserve_exact(slots).is_ok() && self.data.base.try_reserve_exact(bytes).is_ok()
    }

    /// Optionally isolate short reads and metadata from large sequential
    /// fills. Keep room for the entire dirty budget in the first ring,
    /// even when an overwrite pins an entry in the second ring.
    pub(super) fn reserve_short_reads(&mut self, bytes: usize, clean_bytes: usize) {
        let slots = bytes / self.block_size;
        if slots < self.io_slots || self.entries.len() != self.io_slots {
            return;
        }
        let extra = clean_bytes / self.block_size;
        if extra > 0 && slots.checked_add(extra).is_some_and(|total| self.reserve_storage(total)) {
            self.clean_slots = extra;
        } else if !self.reserve_storage(slots) {
            return;
        }
        self.entries.resize(self.io_slots + slots + self.clean_slots, Entry::default());
        self.data.base.resize(self.entries.len() * self.block_size, 0);
        // A cyclic read just larger than one window otherwise evicts its
        // own beginning on every pass. Give bulk reads a second window
        // only when two full windows remain for short reads and writes.
        self.short_slots = if slots >= 3 * self.io_slots { slots - self.io_slots } else { slots };
        self.bulk_hand = self.short_slots + self.clean_slots;
    }

    /// Only full-size mounts can spend additional heap on dirty bursts.
    /// The writeback limit replaces the old allowance, so even a full burst
    /// leaves the original cache capacity available to clean readers.
    pub(super) fn enable_writeback_reserve(&mut self, bytes: usize) {
        if self.clean_slots != 0 {
            self.reserve_limit = bytes / self.block_size;
        }
    }

    /// Growth is safe during writeback. Cache plans use slot numbers, the
    /// payload stays in place, and in-flight commands own a separate window.
    /// Publish a whole chunk or retain the old policy on failure.
    pub(super) fn grow_writeback(&mut self) -> bool {
        let Some(slots) = self.io_slots.checked_mul(8) else { return false };
        if slots > self.reserve_limit.saturating_sub(self.writeback_slots) {
            return false;
        }
        let Some(bytes) = slots.checked_mul(self.block_size) else { return false };
        if self.payload_bytes().checked_add(bytes).is_none()
            || self.entries.try_reserve_exact(slots).is_err()
            || !self.data.append_chunk(bytes)
        {
            self.reserve_limit = 0;
            return false;
        }
        self.entries.resize(self.entries.len() + slots, Entry::default());
        self.writeback_slots += slots;
        true
    }

    pub(super) fn write_generation(&self) -> usize {
        self.write_generation
    }

    /// Device I/O borrows the cache immutably. Every resident block stays
    /// available for the final copy, including unflushed dirty data.
    pub(super) fn read_gaps(&self, blocks: core::ops::Range<usize>)
        -> impl Iterator<Item = core::ops::Range<usize>> + '_ {
        let mut next = blocks.start;
        let end = blocks.end;
        let mut cached = self.index.range(blocks);
        core::iter::from_fn(move || {
            for (&block, _) in cached.by_ref() {
                let start = next;
                next = block + 1;
                if start < block { return Some(start..block); }
            }
            if next < end {
                let start = next;
                next = end;
                return Some(start..end);
            }
            None
        })
    }

    /// Copy a streamed run once all its gaps have been read into scratch.
    /// The cache index is still current. Leave the cold stream out of it.
    pub(super) fn finish_streamed_read(
        &mut self, blocks: core::ops::Range<usize>, scratch: &[u8], offset: usize,
        target: &mut [u8],
    ) -> bool {
        let Some(capacity) = blocks.len().checked_mul(self.block_size) else { return false; };
        let Some(end) = offset.checked_add(target.len()) else { return false; };
        if offset >= self.block_size || end > capacity || scratch.len() < capacity {
            return false;
        }
        if target.is_empty() { return true; }
        let first = blocks.start;
        let mut copied = offset;
        let mut copies = 0;
        let mut cached_blocks = 0;
        let mut entries = self.index.range(blocks).peekable();
        while let Some((&block, &slot)) = entries.next() {
            let begin = (block - first) * self.block_size;
            if begin >= end { break; }
            // The immutable range walk keeps slot identities stable. Join
            // only adjacent file blocks held in adjacent cache slots, and
            // stop at the last block intersecting the requested output.
            let mut run = 1;
            while let Some(&(&next_block, &next_slot)) = entries.peek() {
                if next_block != block + run || next_slot != slot + run
                    || (next_block - first) * self.block_size >= end {
                    break;
                }
                entries.next();
                run += 1;
            }
            if copied < begin {
                target[copied - offset..begin - offset].copy_from_slice(&scratch[copied..begin]);
                copies += 1;
            }
            let start = copied.max(begin);
            let finish = (begin + run * self.block_size).min(end);
            let source = slot * self.block_size + (start - begin);
            self.data.copy_out(source, &mut target[start - offset..finish - offset]);
            for entry in &mut self.entries[slot..slot + run] { entry.touch(); }
            copies += 1;
            cached_blocks += run;
            copied = finish;
        }
        if copied < end {
            target[copied - offset..].copy_from_slice(&scratch[copied..end]);
            copies += 1;
        }
        #[cfg(test)]
        { self.range_copies += copies; }
        #[cfg(not(test))]
        if cached_blocks > 1 && option_env!("NANAMI_STREAMED_CACHE_COPY_DIAG") == Some("1") {
            use core::sync::atomic::{AtomicUsize, Ordering};
            static REPORTS: AtomicUsize = AtomicUsize::new(0);
            if REPORTS.fetch_add(1, Ordering::Relaxed) < 16 {
                nanami_runtime::println!("[ext2.stream-copy] bytes={} cached-blocks={} copies={}",
                    target.len(), cached_blocks, copies);
            }
        }
        // Used only for opt-in diagnostics in a production build.
        #[cfg(test)]
        let _ = cached_blocks;
        true
    }

    pub(super) fn plan_read(&self, block: usize, count: usize) -> Option<ReadPlan> {
        let end = block.checked_add(count)?;
        let mut cached = self.index.range(block..end);
        let (&first, &slot) = cached.next()?;
        let mut storage = if count <= INLINE_READ_BLOCKS {
            ReadSlots::Inline { slots: [MISSING_SLOT; INLINE_READ_BLOCKS], count }
        } else {
            ReadSlots::Large(vec![MISSING_SLOT; count])
        };
        let slots = match &mut storage {
            ReadSlots::Inline { slots, count } => &mut slots[..*count],
            ReadSlots::Large(slots) => slots,
        };
        slots[first - block] = slot;
        for (&number, &slot) in cached { slots[number - block] = slot; }
        Some(ReadPlan { block, slots: storage })
    }

    /// All missing runs have completed in scratch. Validate every cached
    /// identity before the first output store, then copy each requested byte
    /// once. Cache fills follow output, so they cannot evict a needed source.
    pub(super) fn finish_read(&mut self, plan: ReadPlan, scratch: &[u8], offset: usize, target: &mut [u8]) -> bool {
        let slots = plan.slots();
        let Some(capacity) = slots.len().checked_mul(self.block_size) else { return false; };
        if offset >= self.block_size || scratch.len() < capacity
            || offset.checked_add(target.len()).is_none_or(|end| end > capacity)
            || slots.iter().enumerate().any(|(index, &slot)|
                slot != MISSING_SLOT && self.entries.get(slot).is_none_or(|entry| entry.block != Some(plan.block + index)))
        { return false; }
        let mut copied = 0;
        let mut index = 0;
        while copied < target.len() {
            let slot = slots[index];
            let mut end = index + 1;
            while end < slots.len() && if slot == MISSING_SLOT {
                slots[end] == MISSING_SLOT
            } else { slots[end] == slot + end - index } { end += 1; }
            let start = if index == 0 { offset } else { 0 };
            let bytes = ((end - index) * self.block_size - start).min(target.len() - copied);
            let out = &mut target[copied..copied + bytes];
            if slot == MISSING_SLOT {
                let source = index * self.block_size + start;
                out.copy_from_slice(&scratch[source..source + bytes]);
            } else {
                for &slot in &slots[index..end] { self.entries[slot].touch(); }
                self.data.copy_out(slot * self.block_size + start, out);
            }
            copied += bytes;
            index = end;
        }
        for (first, count) in plan.missing_runs() {
            self.store_read_misses(plan.block + first,
                &scratch[first * self.block_size..(first + count) * self.block_size]);
        }
        true
    }

    #[cfg(test)]
    pub(super) fn take_name_hash_bytes() -> usize {
        NAME_HASH_BYTES.swap(0, core::sync::atomic::Ordering::Relaxed)
    }

    pub(super) fn new(block_size: usize, budget: usize, transfer_bytes: usize) -> Self {
        assert!(block_size != 0 && budget >= transfer_bytes && transfer_bytes >= block_size);
        let capacity = budget / block_size;
        Self {
            compact: CompactBlocks::default(),
            index: BTreeMap::new(),
            hints: [u16::MAX; 256],
            #[cfg(test)]
            tree_lookup: false,
            #[cfg(test)]
            lookup_calls: 0,
            #[cfg(test)]
            range_copies: 0,
            #[cfg(test)]
            store_copies: 0,
            #[cfg(test)]
            directory_scans: 0,
            entries: vec![Entry::default(); capacity],
            data: Payload::new(vec![0; capacity * block_size]),
            writeback_slots: 0,
            reserve_limit: 0,
            scratch_backup: vec![0; transfer_bytes],
            saved_metadata: SavedBlocks::default(),
            clean_metadata: SavedBlocks::default(),
            block_size,
            io_slots: capacity,
            short_slots: 0,
            clean_slots: 0,
            hand: 0,
            bulk_hand: 0,
            dirty_count: 0,
            sequential_writes: 0..0,
            write_generation: 1,
            inode_generations: [1; 64],
            error: None,
        }
    }

    pub(super) fn check_writable(&self) -> Result<(), RequestError> {
        self.error.map_or(Ok(()), |failure| Err(failure.error))
    }

    pub(super) fn failure(&self) -> Option<WritebackFailure> {
        self.error
    }

    pub(super) fn dirty_blocks(&self) -> usize {
        self.dirty_count
    }

    pub(super) fn is_dirty(&self) -> bool {
        self.dirty_count != 0
    }

    fn lookup(&mut self, block: usize) -> Option<usize> {
        #[cfg(test)]
        { self.lookup_calls += 1; }
        #[cfg(test)]
        if self.tree_lookup {
            return self.index.get(&block).copied();
        }
        let bucket = block % self.hints.len();
        let slot = self.hints[bucket] as usize;
        // Hints confer no residency: eviction/reuse must pass the current
        // full block identity check. The ordered index remains authoritative.
        if slot != u16::MAX as usize
            && self.entries.get(slot).is_some_and(|entry| entry.block == Some(block))
        {
            return Some(slot);
        }
        let slot = *self.index.get(&block)?;
        self.hints[bucket] = u16::try_from(slot).unwrap_or(u16::MAX);
        Some(slot)
    }

    #[cfg(test)]
    pub(super) fn take_lookup_calls(&mut self) -> usize {
        core::mem::take(&mut self.lookup_calls)
    }

    #[cfg(test)]
    pub(super) fn take_range_copies(&mut self) -> usize {
        core::mem::take(&mut self.range_copies)
    }

    #[cfg(test)]
    pub(super) fn take_store_copies(&mut self) -> usize {
        core::mem::take(&mut self.store_copies)
    }

    #[cfg(test)]
    pub(super) fn use_tree_lookup_for_test(&mut self) {
        self.tree_lookup = true;
    }

    #[cfg(test)]
    pub(super) fn assert_same_cache_for_test(&self, other: &Self) {
        assert_eq!(self.index, other.index);
        assert_eq!(self.data, other.data);
        assert_eq!(self.scratch_backup, other.scratch_backup);
        assert_eq!((self.hand, self.dirty_count), (other.hand, other.dirty_count));
        assert_eq!(self.error, other.error);
        for (a, b) in self.entries.iter().zip(&other.entries) {
            assert_eq!(a.data_owner, b.data_owner);
            assert_eq!((a.block, a.dirty.map(|k| k as u8), a.submitted, a.chances),
                (b.block, b.dirty.map(|k| k as u8), b.submitted, b.chances));
        }
    }

    /// Bound a speculative read by the first resident block and available
    /// clean storage. Never copy an older on-disk version over a dirty block.
    pub(super) fn cold_prefix(&self, block: usize, limit: usize) -> usize {
        let limit = limit.min(self.entries.len() - self.dirty_count);
        self.index.range(block..).next().map_or(limit, |(&next, _)| (next - block).min(limit))
    }

    pub(super) fn dirty_metadata(&mut self, block: usize) -> bool {
        self.lookup(block).is_some_and(|slot| {
            let entry = &self.entries[slot];
            entry.dirty == Some(BlockKind::Metadata) && !entry.background && !entry.submitted
        })
    }

    pub(super) fn contains(&self, block: usize) -> bool {
        self.index.contains_key(&block)
    }

    /// Copy the resident prefix and locate the end of its following miss run.
    /// The caller supplies a validated whole-block range in separate scratch.
    /// Return block offsets (copied prefix, next resident block or range end).
    pub(super) fn load_prefix_and_gap(&mut self, block: usize, count: usize, target: &mut [u8]) -> (usize, usize) {
        debug_assert_eq!(target.len(), count * self.block_size);
        if count == 0 { return (0, 0); }
        if count == 1 { return (usize::from(self.load(block, target)), 1); }
        let end = block.checked_add(count).expect("validated block range");
        let mut entries = self.index.range(block..end).peekable();
        let mut copied = 0;
        while let Some((&number, &slot)) = entries.next() {
            if number != block + copied { return (copied, number - block); }
            let mut run = 1;
            while let Some(&(&next_block, &next_slot)) = entries.peek() {
                if next_block != number + run || next_slot != slot + run { break; }
                entries.next();
                run += 1;
            }
            let bytes = run * self.block_size;
            let source = slot * self.block_size;
            let output = copied * self.block_size;
            self.data.copy_out(source, &mut target[output..output + bytes]);
            for entry in &mut self.entries[slot..slot + run] { entry.touch(); }
            copied += run;
        }
        (copied, count)
    }

    pub(super) fn load(&mut self, block: usize, target: &mut [u8]) -> bool {
        let Some(slot) = self.lookup(block) else {
            return false;
        };
        self.entries[slot].touch();
        target.copy_from_slice(self.data.slice(slot * self.block_size, self.block_size));
        true
    }

    /// Borrow one complete cached record. The borrow prevents cache mutation
    /// until the consumer has decoded it; no view survives an eviction/write.
    pub(super) fn load_record<const N: usize>(
        &mut self, block: usize, offset: usize,
    ) -> Option<&[u8; N]> {
        self.record_with_chances(block, offset, 1)
    }

    pub(super) fn load_inode_record<const N: usize>(
        &mut self, block: usize, offset: usize,
    ) -> Option<&[u8; N]> {
        self.record_with_chances(block, offset, METADATA_CHANCES)
    }

    fn record_with_chances<const N: usize>(
        &mut self, block: usize, offset: usize, chances: u8,
    ) -> Option<&[u8; N]> {
        block.checked_add(1)?;
        let end = offset.checked_add(N).filter(|end| *end <= self.block_size)?;
        let slot = self.lookup(block)?;
        self.entries[slot].chances = self.entries[slot].chances.max(chances);
        let base = slot * self.block_size;
        self.data.slice(base + offset, end - offset).try_into().ok()
    }

    /// Request-local immutable bytes; cache mutation cannot outlive this borrow.
    pub(super) fn load_slice(&mut self, block: usize, offset: usize, bytes: usize) -> Option<&[u8]> {
        block.checked_add(1)?;
        let end = offset.checked_add(bytes).filter(|end| *end <= self.block_size)?;
        let slot = self.lookup(block)?;
        self.entries[slot].touch();
        let base = slot * self.block_size;
        Some(self.data.slice(base + offset, end - offset))
    }

    /// Return only a verified, still-resident zero-based prefix of set bits.
    pub(super) fn allocated_prefix(&mut self, block: usize) -> usize {
        let Some(slot) = self.lookup(block) else { return 0; };
        let entry = &mut self.entries[slot];
        if let Summary::AllocatedPrefix(bits) = entry.summary {
            entry.touch();
            bits
        } else {
            0
        }
    }

    pub(super) fn record_allocated_prefix(&mut self, block: usize, bits: usize) {
        if let Some(slot) = self.lookup(block) {
            self.entries[slot].summary = Summary::AllocatedPrefix(bits);
        }
    }

    pub(super) fn record_directory_name(names: &mut [u64; 4], name: &[u8]) {
        for bit in name_bits(name) { names[bit / 64] |= 1u64 << (bit % 64); }
    }

    /// A failed full scan can summarize this exact resident block version.
    /// Later absent names need no dirent scan. A possible match always uses
    /// the original parser, preserving duplicate-name and malformed-tail rules.
    pub(super) fn lookup_directory(
        &mut self, block: usize, bytes: usize, query: &mut DirectoryQuery<'_>,
        find: impl FnOnce(&[u8]) -> Result<Option<u32>, ()>,
        summarize: impl FnOnce(&[u8], &mut [u64; 4]) -> bool,
    ) -> Option<Result<Option<u32>, ()>> {
        block.checked_add(1)?;
        if bytes > self.block_size { return None; }
        let slot = self.lookup(block)?;
        let entry = &mut self.entries[slot];
        entry.chances = METADATA_CHANCES;
        if let Summary::Directory { bytes: covered, names } = &entry.summary {
            if *covered == bytes && query.bits().iter().any(|&bit|
                names[bit / 64] & (1u64 << (bit % 64)) == 0)
            {
                return Some(Ok(None));
            }
        }
        let data = self.data.slice(slot * self.block_size, bytes);
        #[cfg(test)]
        { self.directory_scans += 1; }
        let result = find(data);
        if result == Ok(None) && !matches!(entry.summary,
            Summary::Directory { bytes: covered, .. } if covered == bytes) {
            let mut names = [0; 4];
            if summarize(data, &mut names) {
                entry.summary = Summary::Directory { bytes, names };
            }
        }
        Some(result)
    }

    /// Copy a fully cached byte range without staging it through block scratch.
    /// A miss leaves the destination untouched, including a cached prefix.
    pub(super) fn load_range(&mut self, block: usize, offset: usize, target: &mut [u8]) -> bool {
        if offset >= self.block_size {
            return false;
        }
        if target.is_empty() {
            return true;
        }
        let Some(bytes) = offset.checked_add(target.len()) else {
            return false;
        };
        let count = bytes.div_ceil(self.block_size);
        let Some(end) = block.checked_add(count) else {
            return false;
        };
        if count == 1 {
            let Some(slot) = self.lookup(block) else { return false; };
            let start = slot * self.block_size + offset;
            #[cfg(test)]
            { self.range_copies += 1; }
            target.copy_from_slice(self.data.slice(start, target.len()));
            self.entries[slot].touch();
            return true;
        }
        // One request-local slot list covers a normal 64-KiB device transfer
        // even with 1-KiB ext2 blocks. The exclusive borrow keeps slots stable.
        // Larger ranges retain the unbounded two-pass path below.
        const RANGE_SLOTS: usize = 64;
        if count <= RANGE_SLOTS {
            let mut slots = [0usize; RANGE_SLOTS];
            let mut present = 0;
            for (&number, &slot) in self.index.range(block..end) {
                if number != block + present { return false; }
                slots[present] = slot;
                present += 1;
            }
            if present != count { return false; }
            let mut copied = 0;
            let mut index = 0;
            while index < count {
                let slot = slots[index];
                let mut end = index + 1;
                while end < count && slots[end] == slots[end - 1] + 1 {
                    end += 1;
                }
                let start = if index == 0 { offset } else { 0 };
                let len = ((end - index) * self.block_size - start).min(target.len() - copied);
                let source = slot * self.block_size + start;
                #[cfg(test)]
                { self.range_copies += 1; }
                self.data.copy_out(source, &mut target[copied..copied + len]);
                for &slot in &slots[index..end] { self.entries[slot].touch(); }
                copied += len;
                index = end;
            }
            return true;
        }
        // Unique integer keys covering an interval of this length imply that
        // every block is present. Check before touching the caller's output.
        if self.index.range(block..end).count() != count {
            return false;
        }
        let mut copied = 0;
        let mut copies = 0;
        let mut entries = self.index.range(block..end).peekable();
        while let Some((&number, &slot)) = entries.next() {
            let mut run = 1;
            while let Some(&(&next_block, &next_slot)) = entries.peek() {
                if next_block != number + run || next_slot != slot + run { break; }
                entries.next();
                run += 1;
            }
            let start = if number == block { offset } else { 0 };
            let len = (run * self.block_size - start).min(target.len() - copied);
            let source = slot * self.block_size + start;
            self.data.copy_out(source, &mut target[copied..copied + len]);
            for entry in &mut self.entries[slot..slot + run] { entry.touch(); }
            copied += len;
            copies += 1;
        }
        #[cfg(test)]
        { self.range_copies += copies; }
        #[cfg(not(test))]
        if option_env!("NANAMI_LARGE_CACHE_READ_DIAG") == Some("1") {
            use core::sync::atomic::{AtomicUsize, Ordering};
            static REPORTS: AtomicUsize = AtomicUsize::new(0);
            if REPORTS.fetch_add(1, Ordering::Relaxed) < 16 {
                nanami_runtime::println!("[ext2.cache-range] bytes={} blocks={} copies={}", target.len(), count, copies);
            }
        }
        true
    }

    pub(super) fn has_room_for(&self, block: usize, count: usize) -> bool {
        let end = block + count;
        // Keep the original empty-range behavior (including release-mode
        // wrapping inputs); production callers have already validated the run.
        if end <= block {
            return true;
        }
        // Keep the original one/two-window allowance on small caches. On
        // larger ones, batch writes in the existing short ring while leaving
        // one I/O window available for clean reads. Charge dirty overwrites
        // in the bulk ring too, so a new store always has an evictable slot.
        let minimum = self.short_slots.clamp(self.io_slots, 2 * self.io_slots);
        let limit = self.short_slots.saturating_sub(self.io_slots).max(minimum);
        let available = limit.max(self.writeback_slots) - self.dirty_count;
        if count <= available {
            return true;
        }
        let needed = count - available;
        self.index.range(block..end)
            .filter(|(_, slot)| self.entries[**slot].dirty.is_some())
            .take(needed)
            .count() == needed
    }

    // CLOCK second-chance eviction. Reads can bypass a completely dirty cache;
    // writes reserve room (with writeback if necessary) before calling store.
    #[cfg(test)]
    pub(super) fn store(&mut self, block: usize, source: &[u8], dirty: Option<BlockKind>) {
        self.store_tagged(block, source, dirty, None);
    }

    fn advance_write_generation(&mut self) {
        if (cfg!(test) || option_env!("NANAMI_EXT2_ASYNC_CHANNEL") == Some("1"))
            && self.write_generation != 0
        {
            self.write_generation = self.write_generation.checked_add(1).unwrap_or(0);
        }
    }

    pub(super) fn retire_inode(&mut self, inode: u32) {
        let generation = &mut self.inode_generations[inode as usize % self.inode_generations.len()];
        if *generation != 0 {
            *generation = generation.checked_add(1).unwrap_or(0);
        }
    }

    /// Initialize a newly allocated file block after normal write admission.
    /// Truncation may return the same physical block to the same file offset.
    /// Only a clean resident image can prove all bytes are already durable.
    /// A different kind of store or eviction always destroys this proof.
    pub(super) fn store_initialized(
        &mut self, block: usize, inode: u32, logical: usize, source: &[u8],
    ) {
        assert_eq!(source.len(), self.block_size);
        let resident = self.lookup(block);
        let generation = self.inode_generations[inode as usize % self.inode_generations.len()];
        if let Some(slot) = resident {
            let entry = &mut self.entries[slot];
            if generation != 0 && inode != 0 && entry.dirty.is_none()
                && !entry.submitted && !entry.background
                && matches!(entry.summary, Summary::Initialized {
                    inode: i, logical: l, generation: g,
                } if (i, l, g) == (inode, logical, generation))
                && self.data.slice(slot * self.block_size, self.block_size) == source
            {
                entry.touch();
                self.advance_write_generation();
                return;
            }
        }
        // Newly allocated data must precede its metadata, including after
        // an identical store to a row still awaiting its original fence.
        let slot = self.claim_store_slot(block, Some(BlockKind::Data), None, resident, false, None)
            .expect("reserved dirty slot");
        self.copy_store_extent(slot, source);
        self.entries[slot].summary = Summary::Initialized { inode, logical, generation };
    }

    pub(super) fn store_tagged(
        &mut self,
        block: usize,
        source: &[u8],
        dirty: Option<BlockKind>,
        data_owner: Option<NonZeroU32>,
    ) {
        let resident = self.lookup(block);
        self.store_resolved(block, source, dirty, data_owner, resident);
    }

    /// Only for the missing run just returned by load_prefix_and_gap. The
    /// synchronous device read cannot mutate this cache, and earlier stores
    /// in that run insert distinct blocks. No pending write can exist here.
    pub(super) fn store_read_miss(&mut self, block: usize, source: &[u8]) {
        debug_assert!(!self.index.contains_key(&block));
        self.store_resolved(block, source, None, None, None);
    }

    /// A just-read missing run in separate device scratch. Reserve each slot
    /// with the same CLOCK operations as scalar fills, then copy consecutive
    /// source/slot extents together. Eviction skips compacting any slot
    /// whose new contents have yet to be copied.
    pub(super) fn store_read_misses(&mut self, block: usize, source: &[u8]) {
        self.store_run(block, source, None);
    }

    /// The caller has reserved room for these existing file blocks. Use the
    /// same cache metadata updates as scalar writes, including cancellation
    /// of an older writeback selection for each overwritten entry.
    pub(super) fn store_overwrites(&mut self, block: usize, source: &[u8], inode: NonZeroU32) {
        self.store_run(block, source, Some(inode));
    }

    #[inline]
    fn store_run(&mut self, block: usize, source: &[u8], inode: Option<NonZeroU32>) {
        debug_assert_eq!(source.len() % self.block_size, 0);
        let bulk = inode.is_none() && source.len() >= 64 * 1024;
        let mut pending: Option<(usize, usize, usize)> = None;
        for index in 0..source.len() / self.block_size {
            let number = block + index;
            let (dirty, resident) = if inode.is_some() {
                (Some(BlockKind::Data), self.lookup(number))
            } else {
                debug_assert!(!self.index.contains_key(&number));
                (None, None)
            };
            let slot = self.claim_store_slot(number, dirty, inode, resident, bulk, pending);
            if let Some((first, start, count)) = pending {
                if slot == Some(first + count) {
                    pending = Some((first, start, count + 1));
                    continue;
                }
                // Flush before starting the next extent, including a wrap
                // that reused one of these slots under dirty-cache pressure.
                self.copy_store_extent(first, &source[start * self.block_size..(start + count) * self.block_size]);
            }
            // No victim means the entire selected ring is dirty. The rest
            // of this clean gap cannot gain a victim during this fill.
            let Some(slot) = slot else { return };
            pending = Some((slot, index, 1));
        }
        if let Some((first, start, count)) = pending {
            self.copy_store_extent(first, &source[start * self.block_size..(start + count) * self.block_size]);
        }
    }

    fn store_resolved(
        &mut self,
        block: usize,
        source: &[u8],
        dirty: Option<BlockKind>,
        data_owner: Option<NonZeroU32>,
        resident: Option<usize>,
    ) {
        if let Some(slot) = self.claim_store_slot(block, dirty, data_owner, resident, false, None) {
            assert_eq!(source.len(), self.block_size);
            self.copy_store_extent(slot, source);
        }
    }

    fn copy_store_extent(&mut self, slot: usize, source: &[u8]) {
        #[cfg(test)]
        { self.store_copies += 1; }
        let start = slot * self.block_size;
        self.data.copy_in(start, source);
    }

    fn claim_store_slot(
        &mut self,
        block: usize,
        dirty: Option<BlockKind>,
        data_owner: Option<NonZeroU32>,
        resident: Option<usize>,
        bulk: bool,
        pending: Option<(usize, usize, usize)>,
    ) -> Option<usize> {
        debug_assert!(data_owner.is_none() || dirty == Some(BlockKind::Data));
        let slot = if let Some(slot) = resident {
            // An uncached read must never replace a pending write.
            if dirty.is_none() && self.entries[slot].dirty.is_some() {
                return None;
            }
            slot
        } else {
            if self.dirty_count == self.entries.len() {
                assert!(dirty.is_none());
                return None;
            }
            let split = self.bulk_start();
            let (hand, start, end) = if split == 0 {
                (&mut self.hand, 0, self.entries.len())
            } else if bulk {
                (&mut self.bulk_hand, split, self.entries.len())
            } else {
                (&mut self.hand, 0, split)
            };
            // A change in the dirty count can put either CLOCK hand outside
            // its current ring, even when the last access was in the other.
            if *hand < start || *hand >= end {
                *hand = start;
            }
            // Prefer the first expired entry. If the entire ring gets a
            // second chance, take the least protected clean entry in hand
            // order. Limit work to one sweep even under dirty pressure.
            let mut chosen = None;
            let mut lowest = u8::MAX;
            for slot in (*hand..end).chain(start..*hand) {
                let entry = &mut self.entries[slot];
                if entry.dirty.is_some() {
                    continue;
                }
                if entry.chances < lowest {
                    lowest = entry.chances;
                    chosen = Some(slot);
                    if lowest == 0 {
                        break;
                    }
                }
                entry.chances -= 1;
            }
            let Some(slot) = chosen else {
                assert!(dirty.is_none());
                return None;
            };
            *hand = if slot + 1 == end { start } else { slot + 1 };
            // Drop a compact copy before installing this block by any
            // route, including a full overwrite or a batched read.
            self.compact.forget(block);
            if let Some(old) = self.entries[slot].block {
                // Under pressure a clean run may reuse a slot before its
                // pending copy. Those bytes still belong to an older block.
                if !pending.is_some_and(|(first, _, count)| (first..first + count).contains(&slot)) {
                    let start = slot * self.block_size;
                    self.compact.keep(old, self.data.slice(start, self.block_size));
                }
                self.index.remove(&old);
            }
            self.index.insert(block, slot);
            self.hints[block % self.hints.len()] = u16::try_from(slot).unwrap_or(u16::MAX);
            slot
        };
        let previous = self.entries[slot];
        if dirty == Some(BlockKind::Metadata) && resident.is_some() && previous.dirty.is_none() {
            // The resident image is still durable. Retain only the first
            // version, before bitmap, counter and inode edits in this epoch.
            // Running out of space falls back to ordinary ordered writeback.
            const LIMIT: usize = 64 * 1024;
            if self.clean_metadata.bytes.len() < LIMIT {
                let original = self.data.slice(slot * self.block_size, self.block_size);
                let _ = self.clean_metadata.preserve(block, original, LIMIT);
            }
        } else if previous.dirty == Some(BlockKind::Metadata) && dirty == Some(BlockKind::Data) {
            // After a role change, range writeback can send the data to
            // disk even before the next complete writeback pass.
            let offsets = &mut self.clean_metadata.offsets;
            if let Ok(i) = offsets.binary_search_by_key(&block, |&(key, _)| key) {
                offsets.remove(i);
            }
        }
        // Retagging an unpersisted allocation or a reused block cannot prove
        // that its former dependencies were written back.
        let data_owner = if previous.dirty.is_some() && previous.data_owner != data_owner {
            None
        } else {
            data_owner
        };
        if dirty == Some(BlockKind::Data) {
            if block != self.sequential_writes.end {
                self.sequential_writes.start = block;
            }
            self.sequential_writes.end = block.saturating_add(1);
        }
        if dirty.is_some() {
            self.dirty_count += usize::from(previous.dirty.is_none());
            self.advance_write_generation();
        }
        self.entries[slot] = Entry {
            block: Some(block),
            dirty,
            data_owner,
            submitted: false,
            background: false,
            chances: 1,
            summary: Summary::None,
        };
        Some(slot)
    }

    /// Submit only dirty data in this extent. Keep it dirty until ordered
    /// fsync barriers; unchanged submitted data does not need another write.
    pub(super) fn write_range(&mut self, port: Word, scratch: &mut [u8],
        device_blocks_per_block: usize, first: usize, blocks: usize) -> Result<(), RequestError>
    {
        self.check_writable()?;
        let end = first.checked_add(blocks).ok_or(RequestError::InvalidArgument)?;
        let capacity = scratch.len() / self.block_size;
        if capacity == 0 {
            return Err(RequestError::InvalidArgument);
        }
        let saved = self.dirty_count.min(capacity) * self.block_size;
        self.scratch_backup[..saved].copy_from_slice(&scratch[..saved]);
        let result = (|| {
            let mut start = 0;
            let mut count = 0;
            for (&block, &slot) in self.index.range(first..end) {
                let entry = &self.entries[slot];
                if entry.dirty != Some(BlockKind::Data) || entry.submitted {
                    continue;
                }
                if count != 0 && (block != start + count || count == capacity) {
                    self.write_run(port, start, count, BlockKind::Data, device_blocks_per_block)?;
                    count = 0;
                }
                if count == 0 {
                    start = block;
                }
                scratch[count * self.block_size..(count + 1) * self.block_size]
                    .copy_from_slice(self.data.slice(slot * self.block_size, self.block_size));
                count += 1;
            }
            if count != 0 {
                self.write_run(port, start, count, BlockKind::Data, device_blocks_per_block)?;
            }
            Ok(())
        })();
        scratch[..saved].copy_from_slice(&self.scratch_backup[..saved]);
        if let Err(failure) = result {
            self.error = Some(failure);
            return Err(failure.error);
        }
        for (_, &slot) in self.index.range(first..end) {
            if self.entries[slot].dirty == Some(BlockKind::Data) {
                self.entries[slot].submitted = true;
            }
        }
        Ok(())
    }

    pub(super) fn file_already_durable(&self, inode: NonZeroU32) -> Result<bool, RequestError> {
        self.check_writable()?;
        // Filesystem metadata can carry dependencies shared by several
        // files. Require proof that all pending writes are data overwrites
        // belonging to other files before skipping writeback.
        Ok(!self.is_dirty() || !self.entries.iter().any(|entry|
            entry.dirty.is_some() && entry.data_owner.is_none_or(|owner| owner == inode)
        ))
    }

    /// Start writing the oldest full window once a second one is dirty.
    /// Leave short bursts buffered. A submitted row is still dirty until
    /// the data barrier, and a store always clears its submission flag.
    pub(super) fn stage_stream(
        &mut self, staging: &mut StagedWrites, capacity: usize,
    ) -> Option<(usize, usize)> {
        let (window, _) = staging.prepare(0, self.block_size)?;
        let count = window.len().min(capacity) / self.block_size;
        if count == 0 || self.sequential_writes.len() < 2 * count {
            return None;
        }
        let first = self.sequential_writes.start;
        let end = first.checked_add(count)?;
        self.sequential_writes.start = end;
        let mut next = first;
        for (&block, &slot) in self.index.range(first..end) {
            let row = &self.entries[slot];
            if block != next || row.dirty != Some(BlockKind::Data) || row.background || row.submitted {
                return None;
            }
            let at = (block - first) * self.block_size;
            window[at..at + self.block_size]
                .copy_from_slice(self.data.slice(slot * self.block_size, self.block_size));
            next += 1;
        }
        if next != end { return None; }
        // These bytes are stable in the independent staging window. A
        // failed submission or completion latches an error before reuse.
        for (_, &slot) in self.index.range(first..end) {
            self.entries[slot].submitted = true;
        }
        Some((first, count))
    }

    /// Select up to one window of existing, already allocated blocks. Each
    /// new store clears the selection, even for the same block and owner.
    pub(super) fn prepare_background_write(
        &mut self, window: &mut [u8],
    ) -> Result<Option<(usize, usize)>, RequestError> {
        self.check_writable()?;
        if !self.is_dirty() || self.entries.iter().any(|entry| {
            entry.dirty.is_some() && entry.data_owner.is_none()
        }) {
            return Ok(None);
        }
        let capacity = window.len() / self.block_size;
        if capacity == 0 {
            return Err(RequestError::InvalidArgument);
        }
        let mut selected = 0;
        for &slot in self.index.values() {
            let entry = &mut self.entries[slot];
            if entry.dirty.is_none() {
                continue;
            }
            entry.background = true;
            selected += 1;
            if selected == capacity {
                break;
            }
        }
        Ok(Some(self.stage_background_run(window, 0)))
    }

    pub(super) fn stage_background_run(&self, window: &mut [u8], cursor: usize) -> (usize, usize) {
        let capacity = window.len() / self.block_size;
        let mut first = 0;
        let mut count = 0;
        for (&block, &slot) in self.index.range(cursor..) {
            let entry = self.entries[slot];
            if !entry.background || entry.submitted {
                continue;
            }
            if count != 0 && (block != first + count || count == capacity) {
                break;
            }
            if count == 0 {
                first = block;
            }
            let start = slot * self.block_size;
            window[count * self.block_size..(count + 1) * self.block_size]
                .copy_from_slice(self.data.slice(start, self.block_size));
            count += 1;
        }
        (first, count)
    }

    pub(super) fn complete_background_write(&mut self, first: usize, count: usize) {
        for (_, &slot) in self.index.range(first..first + count) {
            let entry = &mut self.entries[slot];
            if entry.background {
                entry.submitted = true;
            }
        }
    }

    pub(super) fn finish_background_write(&mut self, durable: bool) {
        for entry in &mut self.entries {
            // The data fence releases submitted data only. The selected
            // metadata remains pinned through its own write and fence.
            if durable && entry.dirty == Some(BlockKind::Metadata) && !entry.submitted {
                continue;
            }
            if core::mem::take(&mut entry.background) && durable && entry.submitted {
                entry.dirty = None;
                entry.data_owner = None;
                entry.submitted = false;
                self.dirty_count -= 1;
            }
        }
    }

    /// Called before any store in the run. If storage runs out, the caller
    /// can still drain the original generation before changing the cache.
    pub(super) fn preserve_pending_metadata(&mut self, first: usize, count: usize) -> bool {
        let Some(end) = first.checked_add(count) else { return false; };
        for (&block, &slot) in self.index.range(first..end) {
            let row = &self.entries[slot];
            if row.background && !row.submitted && row.dirty == Some(BlockKind::Metadata) {
                let start = slot * self.block_size;
                if !self.saved_metadata.preserve(
                    block, self.data.slice(start, self.block_size), self.scratch_backup.len(),
                ) {
                    return false;
                }
            }
        }
        true
    }

    pub(super) fn finish_periodic(&mut self, kind: BlockKind) {
        self.finish_background_write(true);
        if kind == BlockKind::Metadata {
            self.saved_metadata.clear();
        }
    }

    pub(super) fn fail_background_write(&mut self, failure: WritebackFailure) {
        self.error = Some(failure);
    }

    /// Called after checking for sticky errors and draining older I/O.
    /// Reverting a resident metadata block to its durable bytes within
    /// one epoch creates no device dependency. Consume the proof before
    /// selecting the new snapshot, never during its metadata continuation.
    fn retire_restored_metadata(&mut self) {
        let originals = &mut self.clean_metadata;
        if self.saved_metadata.offsets.is_empty() {
            for &(block, offset) in &originals.offsets {
                let Some(&slot) = self.index.get(&block) else { continue };
                let row = &mut self.entries[slot];
                if row.dirty == Some(BlockKind::Metadata) && !row.background && !row.submitted
                    && self.data.slice(slot * self.block_size, self.block_size)
                        == &originals.bytes[offset..offset + self.block_size]
                {
                    row.dirty = None;
                    self.dirty_count -= 1;
                }
            }
        }
        originals.clear();
    }

    pub(super) fn flush(&mut self, port: Word, scratch: &mut [u8], device_blocks_per_block: usize) -> Result<(), RequestError> {
        self.check_writable()?;
        self.retire_restored_metadata();
        if !self.is_dirty() {
            return Ok(());
        }
        self.with_writeback_scratch(scratch, |cache, buf| {
            cache.flush_dirty(port, buf, device_blocks_per_block)
        })?;
        for entry in &mut self.entries {
            entry.dirty = None;
            entry.data_owner = None;
            entry.submitted = false;
            entry.background = false;
        }
        self.dirty_count = 0;
        self.sequential_writes = 0..0;
        Ok(())
    }

    fn with_writeback_scratch<T>(
        &mut self,
        scratch: &mut [u8],
        submit: impl FnOnce(&Self, &mut [u8]) -> Result<T, WritebackFailure>,
    ) -> Result<T, RequestError> {
        // Pressure or a pending data fence can interrupt a store with metadata
        // or payload in the shared buffer. Preserve it even on failure.
        assert_eq!(self.scratch_backup.len(), scratch.len());
        // Every batch starts at scratch[0] and contains at most all dirty
        // blocks. The unused tail cannot be touched by either writeback pass.
        let bytes = self.dirty_count.min(scratch.len() / self.block_size) * self.block_size;
        self.scratch_backup[..bytes].copy_from_slice(&scratch[..bytes]);
        let result = submit(self, scratch);
        scratch[..bytes].copy_from_slice(&self.scratch_backup[..bytes]);
        result.map_err(|failure| {
            self.error = Some(failure);
            failure.error
        })
    }

    fn flush_dirty(&self, port: Word, scratch: &mut [u8], device_blocks_per_block: usize) -> Result<(), WritebackFailure> {
        // Persist data before publishing metadata. This is ordered writeback,
        // not a journal: interrupted metadata updates can still require fsck.
        for kind in [BlockKind::Data, BlockKind::Metadata] {
            let wrote = self.write_kind(port, scratch, device_blocks_per_block, kind, false)?;
            if wrote {
                nanami_client::block::block_device_flush(port).map_err(|error| WritebackFailure {
                    error,
                    kind,
                    flush: true,
                    block: 0,
                    blocks: 0,
                })?;
            }
        }
        Ok(())
    }

    /// Submit one class of dirty blocks using the same coalescing as fsync.
    /// An earlier range submission still requires a durability barrier.
    fn write_kind(
        &self, port: Word, scratch: &mut [u8], device_blocks_per_block: usize, kind: BlockKind,
        selected_only: bool,
    ) -> Result<bool, WritebackFailure> {
        self.gather_kind(scratch, scratch.len() / self.block_size, kind, selected_only,
            |first, count, _| {
                self.write_run(port, first, count, kind, device_blocks_per_block)?;
                Ok(Some(0)) // Each ordinary WRITE releases the same scratch.
            })
    }

    /// Emit each contiguous extent in disk order. The sink returns the byte
    /// offset for the next run, or None to keep its bytes pinned in cache.
    fn gather_kind(
        &self, output: &mut [u8], max_blocks: usize, kind: BlockKind, selected_only: bool,
        mut emit: impl FnMut(usize, usize, Option<usize>) -> Result<Option<usize>, WritebackFailure>,
    ) -> Result<bool, WritebackFailure> {
        let mut offset = Some(0);
        let mut first = 0;
        let mut count = 0;
        let mut wrote = false;
        let mut saved = self.saved_metadata.offsets.iter().copied().peekable();
        for (&block, &slot) in &self.index {
            let entry = &self.entries[slot];
            let old = if selected_only {
                saved.next_if(|&(key, _)| key == block)
            } else {
                None
            };
            let contents = if let Some((_, offset)) = old {
                &self.saved_metadata.bytes[offset..offset + self.block_size]
            } else {
                if entry.dirty != Some(kind) || (selected_only && !entry.background) {
                    continue;
                }
                if kind == BlockKind::Data && entry.submitted {
                    wrote = true;
                    continue;
                }
                self.data.slice(slot * self.block_size, self.block_size)
            };
            wrote = true;
            if count != 0 && (block != first + count || count == max_blocks) {
                offset = emit(first, count, offset)?;
                count = 0;
            }
            if count == 0 {
                first = block;
            }
            if let Some(offset) = offset {
                let start = offset + count * self.block_size;
                output[start..start + self.block_size].copy_from_slice(contents);
            }
            count += 1;
        }
        if selected_only && saved.peek().is_some() {
            return Err(WritebackFailure {
                error: RequestError::Protocol, kind, flush: false, block: saved.peek().unwrap().0, blocks: 1,
            });
        }
        if count != 0 {
            emit(first, count, offset)?;
        }
        Ok(wrote)
    }

    fn select_pass(
        first: BlockKind, mut write: impl FnMut(BlockKind) -> Result<bool, WritebackFailure>,
    ) -> Result<Option<BlockKind>, WritebackFailure> {
        if write(first)? {
            Ok(Some(first))
        } else if first == BlockKind::Data && write(BlockKind::Metadata)? {
            Ok(Some(BlockKind::Metadata))
        } else {
            Ok(None)
        }
    }

    /// Return the pending fence, if any. Dirty rows stay resident. Any store
    /// after submission clears that row's background mark, so completing an
    /// old fence cannot retire a newer generation of the same block.
    pub(super) fn submit_periodic(
        &mut self, port: Word, scratch: &mut [u8], ratio: usize, first: BlockKind,
        staging: Option<&mut StagedWrites>,
    ) -> Result<Option<PeriodicFence>, RequestError> {
        self.check_writable()?;
        if first == BlockKind::Data {
            self.sequential_writes = 0..0;
            self.retire_restored_metadata();
        }
        if !self.is_dirty() {
            return Ok(None);
        }
        // Only a continuation starts at metadata. Never publish newer
        // allocation metadata before the data it depends on is durable.
        let continuation = first == BlockKind::Metadata;
        let selected = if let Some((window, runs)) =
            staging.and_then(|w| w.prepare(self.dirty_count, self.block_size))
        {
            let capacity = window.len();
            let fits = self.dirty_count <= capacity / self.block_size;
            let maximum = scratch.len().min(capacity) / self.block_size;
            Self::select_pass(first, |kind| {
                self.gather_kind(window, maximum, kind, continuation, |first, count, offset| {
                    runs.push_back(periodic_writes::Run { first, count, offset });
                    // For oversized snapshots, reserve enough room for
                    // the next full command or defer the remaining runs.
                    Ok(offset.map(|n| n + count * self.block_size)
                        .filter(|&n| fits || n + maximum * self.block_size <= capacity))
                })
            }).map_err(|failure| {
                self.error = Some(failure);
                failure.error
            })?
        } else {
            self.with_writeback_scratch(scratch, |cache, buf| {
                Self::select_pass(first, |kind| cache.write_kind(port, buf, ratio, kind, continuation))
            })?
        };
        let Some(kind) = selected else { return Ok(None); };
        let mut follow = false;
        for entry in &mut self.entries {
            if continuation && !entry.background {
                continue;
            }
            debug_assert_eq!(entry.background, continuation);
            if entry.dirty == Some(kind) {
                entry.background = true;
                entry.submitted = true;
            } else if entry.dirty == Some(BlockKind::Metadata) {
                entry.background = true;
                follow = true;
            }
        }
        Ok(Some(PeriodicFence { kind, follow }))
    }

    fn write_run(
        &self, port: Word, block: usize, count: usize, kind: BlockKind, device_blocks_per_block: usize,
    ) -> Result<(), WritebackFailure> {
        nanami_client::block::block_device_write(port, block * device_blocks_per_block, count * device_blocks_per_block, 0)
            .and_then(|written| {
                if written == count * self.block_size {
                    Ok(())
                } else {
                    Err(RequestError::Protocol)
                }
            })
            .map_err(|error| WritebackFailure {
                error,
                kind,
                flush: false,
                block,
                blocks: count,
            })
    }
}
