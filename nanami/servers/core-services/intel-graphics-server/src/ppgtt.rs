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
// request_dma has no release operation. Bound the per-VM high-water
// mark at each level, and reuse empty tables for repeated binds.
const MAX_TABLES: usize = 256;
struct Table {
    region: Word,
    local: Word,
}

#[derive(Default)]
struct Level(Vec<Table>);

impl Level {
    fn lookup(&self, region: Word) -> Result<usize, usize> {
        self.0.binary_search_by_key(&region, |table| table.region)
    }

    fn prepare(&mut self, first: Word, last: Word) -> Result<(), RequestError> {
        let start = self.0.partition_point(|table| table.region < first);
        let end = self.0.partition_point(|table| table.region <= last);
        let missing = last - first + 1 - (end - start);
        if missing > MAX_TABLES - self.0.len() {
            return Err(RequestError::Unsupported);
        }
        self.0
            .try_reserve(missing)
            .map_err(|_| RequestError::Unsupported)
    }

    fn ensure(&mut self, parent: Word, region: Word) -> Result<Word, RequestError> {
        match self.lookup(region) {
            Ok(index) => Ok(self.0[index].local),
            Err(index) => {
                let (physical, local) = dma(PAGE)?;
                crate::cache::flush(local, PAGE);
                let slot = region % ENTRIES;
                put(parent, slot, physical as u64 | 3);
                crate::cache::flush(parent + slot * ENTRY, ENTRY);
                self.0.insert(index, Table { region, local });
                Ok(local)
            }
        }
    }

    fn within(&self, start: Word, end: Word) -> &[Table] {
        let first = self.0.partition_point(|t| t.region < start / LEAF_SIZE);
        let last = self
            .0
            .partition_point(|t| t.region <= (end - 1) / LEAF_SIZE);
        &self.0[first..last]
    }
}

impl Table {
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
    root: Word,
    local: Word,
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
            root,
            local,
            pdpts: Level::default(),
            directories: Level::default(),
            leaves: Level::default(),
            pat,
        })
    }
    pub fn root(&self) -> Word {
        self.root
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
            for index in 0..count {
                if unsafe { core::ptr::read_volatile((base as *const u64).add(index)) } != 0 {
                    return Err(RequestError::Protocol);
                }
            }
        }
        let first = gpu / LEAF_SIZE;
        let last = (end - 1) / LEAF_SIZE;
        self.tables.leaves.prepare(first, last)?;
        self.tables
            .directories
            .prepare(gpu >> 30, (end - 1) >> 30)?;
        self.tables.pdpts.prepare(gpu >> 39, (end - 1) >> 39)?;
        for region in first..=last {
            if self.tables.leaves.lookup(region).is_err() {
                let pdpt = self.tables.pdpts.ensure(self.tables.local, region >> 18)?;
                let directory = self.tables.directories.ensure(pdpt, region >> 9)?;
                self.tables.leaves.ensure(directory, region)?;
            }
        }

        // A single writeback per consecutive span, including unaligned
        // first/last cache lines, before the engine can consume the VM.
        for leaf in self.tables.leaves.within(gpu, end) {
            let (base, count, offset) = leaf.span(gpu, end);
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
            for index in 0..count {
                put(base, index, 0);
            }
            crate::cache::flush_lines(base, count * ENTRY);
            self.dirty = true;
        }
    }
}
