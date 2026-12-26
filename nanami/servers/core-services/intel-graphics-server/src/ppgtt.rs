//! A private four-level Gen8+ PPGTT. Only owned surfaces are mapped; no client
//! command or GPU pointer can escape to firmware mappings in the global GGTT.
extern crate alloc;
use alloc::vec::Vec;
use nanami_runtime::{RequestError, Word};
const PAGE: Word = 4096;
const ENTRY: Word = core::mem::size_of::<u64>();
const ENTRIES: Word = PAGE / ENTRY;
const LEAF_SIZE: Word = PAGE * ENTRIES;
const VA_SIZE: Word = 1 << 48;
// Unmapping a private DMA extent defers physical reclamation in Alpha.
// Bound the high-water mark and reuse empty tables for repeated binds.
const MAX_TABLES: usize = 256;
struct Table {
    region: Word,
    local: Word,
    physical: Word,
    // The CPU is the sole writer of the VM. Keep its occupancy
    // outside DMA so validation never has to reload flushed PTEs.
    slots: [u64; ENTRIES / 64],
}

#[derive(Default)]
struct Level {
    bound: Vec<Table>,
    spare: Vec<(Word, Word)>,
}

impl Level {
    fn lookup(&self, region: Word) -> Result<usize, usize> {
        self.bound
            .binary_search_by_key(&region, |table| table.region)
    }

    fn prepare(
        &mut self,
        parents: &mut [Table],
        first: Word,
        last: Word,
    ) -> Result<(), RequestError> {
        if last - first >= MAX_TABLES {
            return Err(RequestError::Unsupported);
        }
        let start = self.bound.partition_point(|table| table.region < first);
        let end = self.bound.partition_point(|table| table.region <= last);
        let missing = last - first + 1 - (end - start);
        if missing > self.spare.len() {
            self.recycle(parents, first, last)?;
        }
        if missing > MAX_TABLES - self.bound.len() {
            return Err(RequestError::Unsupported);
        }
        self.bound
            .try_reserve(missing)
            .map_err(|_| RequestError::Unsupported)
    }

    // Called bottom-up, only when the requested range would otherwise
    // need new DMA. A warm rebind never scans or detaches a table.
    #[cold]
    fn recycle(
        &mut self,
        parents: &mut [Table],
        first: Word,
        last: Word,
    ) -> Result<(), RequestError> {
        self.spare
            .try_reserve(self.bound.len())
            .map_err(|_| RequestError::Unsupported)?;
        let old = self.spare.len();
        let mut status = Ok(());
        self.bound.retain(|table| {
            if table.slots.iter().any(|&bits| bits != 0) || (first..=last).contains(&table.region) {
                return true;
            }
            // Every installed child pins its parent. Detach the old
            // path before the same DMA page can be linked elsewhere.
            let region = table.region / ENTRIES;
            let Ok(index) = parents.binary_search_by_key(&region, |p| p.region) else {
                status = Err(RequestError::Protocol);
                return true;
            };
            let parent = &mut parents[index];
            let slot = table.region % ENTRIES;
            put(parent.local, slot, 0);
            parent.slots[slot / 64] &= !(1u64 << (slot % 64));
            crate::cache::flush_lines(parent.local + slot * ENTRY, ENTRY);
            self.spare.push((table.physical, table.local));
            false
        });
        if old != self.spare.len() {
            crate::cache::finish_flush();
        }
        status
    }

    fn ensure(&mut self, parent: &mut Table, region: Word) -> Result<&mut Table, RequestError> {
        let index = match self.lookup(region) {
            Ok(index) => index,
            Err(index) => {
                let (physical, local) = match self.spare.pop() {
                    Some(pair) => pair,
                    None => {
                        let pair = dma(PAGE)?;
                        crate::cache::flush(pair.1, PAGE);
                        pair
                    }
                };
                let slot = region % ENTRIES;
                put(parent.local, slot, physical as u64 | 3);
                parent.slots[slot / 64] |= 1u64 << (slot % 64);
                crate::cache::flush(parent.local + slot * ENTRY, ENTRY);
                self.bound.insert(
                    index,
                    Table {
                        region,
                        local,
                        physical,
                        slots: [0; ENTRIES / 64],
                    },
                );
                index
            }
        };
        Ok(&mut self.bound[index])
    }

    fn within(&mut self, start: Word, end: Word) -> &mut [Table] {
        let first = self.bound.partition_point(|t| t.region < start / LEAF_SIZE);
        let last = self
            .bound
            .partition_point(|t| t.region <= (end - 1) / LEAF_SIZE);
        &mut self.bound[first..last]
    }
}

impl Table {
    // Both endpoints are inclusive in the masks. A span is nonempty
    // and confined to a single 512-entry page.
    fn masks(&self, base: Word, count: Word) -> impl Iterator<Item = (usize, u64)> {
        let first = (base - self.local) / ENTRY;
        let last = first + count - 1;
        (first / 64..=last / 64).map(move |i| {
            let low = first.saturating_sub(i * 64);
            let high = (last - i * 64).min(63);
            (i, (u64::MAX << low) & (u64::MAX >> (63 - high)))
        })
    }
    // The caller restricts this walk to intersecting leaf tables.
    fn span(&self, start: Word, end: Word) -> (Word, Word, Word) {
        let base = self.region * LEAF_SIZE;
        let address = start.max(base);
        let count = (end.min(base + LEAF_SIZE) - address) / PAGE;
        (
            self.local + (address - base) / PAGE * ENTRY,
            count,
            address - start,
        )
    }
}

pub struct PageTables {
    root: Table,
    pdpts: Level,
    directories: Level,
    leaves: Level,
    pat: u64,
}
fn put(base: Word, index: Word, value: u64) {
    unsafe {
        core::ptr::write_volatile((base as *mut u64).add(index), value);
    }
}
pub fn dma(bytes: Word) -> Result<(Word, Word), RequestError> {
    let (physical, local) = nanami_runtime::request_dma(bytes)?;
    if physical & 4095 != 0
        || local & 4095 != 0
        || local == 0
        || physical
            .checked_add(bytes)
            .is_none_or(|end| end > (1usize << 39))
    {
        return Err(RequestError::Unsupported);
    }
    unsafe {
        core::ptr::write_bytes(local as *mut u8, 0, bytes);
    }
    Ok((physical, local))
}
impl PageTables {
    pub fn new(pat: u64) -> Result<Self, RequestError> {
        let (root, local) = dma(PAGE)?;
        crate::cache::flush(local, PAGE);
        Ok(Self {
            root: Table {
                region: 0,
                physical: root,
                local,
                slots: [0; ENTRIES / 64],
            },
            pdpts: Level::default(),
            directories: Level::default(),
            leaves: Level::default(),
            pat,
        })
    }
    pub fn root(&self) -> Word {
        self.root.physical
    }

    // GPU virtual addresses here are unsigned offsets in the four-level
    // page tables. Packet encoders handle their own address-width rules.
    fn end(gpu: Word, bytes: Word) -> Option<Word> {
        if bytes == 0 || (gpu | bytes) & (PAGE - 1) != 0 {
            return None;
        }
        gpu.checked_add(bytes).filter(|end| *end <= VA_SIZE)
    }

    pub fn map(&mut self, gpu: Word, physical: Word, bytes: Word) -> Result<(), RequestError> {
        self.edit().map(gpu, physical, bytes)
    }

    pub fn unmap(&mut self, gpu: Word, bytes: Word) {
        self.edit().unmap(gpu, bytes);
    }

    pub fn edit(&mut self) -> Edit<'_> {
        Edit {
            tables: self,
            dirty: false,
        }
    }
}

// The caller holds exclusive access to an idle VM. All leaf writes,
// including rollback on early return, must be visible before the next
// descriptor can reference this root. New branches still synchronize
// child initialization before installing a parent entry.
pub struct Edit<'a> {
    tables: &'a mut PageTables,
    dirty: bool,
}

impl Drop for Edit<'_> {
    fn drop(&mut self) {
        if self.dirty {
            crate::cache::finish_flush();
        }
    }
}

impl Edit<'_> {
    pub fn map(&mut self, gpu: Word, physical: Word, bytes: Word) -> Result<(), RequestError> {
        let end = PageTables::end(gpu, bytes).ok_or(RequestError::InvalidArgument)?;
        if physical & (PAGE - 1) != 0
            || physical
                .checked_add(bytes)
                .is_none_or(|end| end > (1usize << 39))
        {
            return Err(RequestError::InvalidArgument);
        }
        // Validate the whole range before consuming DMA memory. A failure
        // during allocation can leave reusable empty branches, never a
        // partially bound object.
        for leaf in self.tables.leaves.within(gpu, end) {
            let (base, count, _) = leaf.span(gpu, end);
            if leaf
                .masks(base, count)
                .any(|(slot, bits)| leaf.slots[slot] & bits != 0)
            {
                return Err(RequestError::Protocol);
            }
        }
        let first = gpu / LEAF_SIZE;
        let last = (end - 1) / LEAF_SIZE;
        self.tables
            .leaves
            .prepare(&mut self.tables.directories.bound, first, last)?;
        self.tables.directories.prepare(
            &mut self.tables.pdpts.bound,
            gpu >> 30,
            (end - 1) >> 30,
        )?;
        self.tables.pdpts.prepare(
            core::slice::from_mut(&mut self.tables.root),
            gpu >> 39,
            (end - 1) >> 39,
        )?;
        for region in first..=last {
            if self.tables.leaves.lookup(region).is_err() {
                let pdpt = self
                    .tables
                    .pdpts
                    .ensure(&mut self.tables.root, region >> 18)?;
                let directory = self.tables.directories.ensure(pdpt, region >> 9)?;
                self.tables.leaves.ensure(directory, region)?;
            }
        }

        // A single writeback per consecutive span, including unaligned
        // first/last cache lines, before the engine can consume the VM.
        for leaf in self.tables.leaves.within(gpu, end) {
            let (base, count, offset) = leaf.span(gpu, end);
            for (slot, bits) in leaf.masks(base, count) {
                leaf.slots[slot] |= bits;
            }
            for index in 0..count {
                put(
                    base,
                    index,
                    (physical + offset + index * PAGE) as u64 | self.tables.pat | 3,
                );
            }
            crate::cache::flush_lines(base, count * ENTRY);
            self.dirty = true;
        }
        Ok(())
    }

    pub fn unmap(&mut self, gpu: Word, bytes: Word) {
        let Some(end) = PageTables::end(gpu, bytes) else {
            return;
        };
        for leaf in self.tables.leaves.within(gpu, end) {
            let (base, count, _) = leaf.span(gpu, end);
            for (slot, bits) in leaf.masks(base, count) {
                leaf.slots[slot] &= !bits;
            }
            for index in 0..count {
                put(base, index, 0);
            }
            crate::cache::flush_lines(base, count * ENTRY);
            self.dirty = true;
        }
    }
}
