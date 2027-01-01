//! A private four-level Gen8+ PPGTT. Only owned surfaces are mapped; no client
//! command or GPU pointer can escape to firmware mappings in the global GGTT.
//! An unbound render address can only read the VM's own zero page.
extern crate alloc;
#[path = "ppgtt/leaf.rs"]
mod leaf;
use alloc::vec::Vec;
use nanami_runtime::{RequestError, Word};
use nanami_uapi::intel_graphics::{Generation, Platform};
const PAGE: Word = 4096;
const ENTRY: Word = core::mem::size_of::<u64>();
const ENTRIES: Word = PAGE / ENTRY;
pub(crate) const LEAF_SIZE: Word = PAGE * ENTRIES;
// Short writes are cheaper than replacing an upper-level entry.
// Compare with render_binding_latency on the target cache hierarchy.
pub(crate) const MIN_REUSE_BYTES: Word = 128 * PAGE;
const VA_SIZE: Word = 1 << 48;
// Unmapping a private DMA extent defers physical reclamation in Alpha.
// Bound the high-water mark and reuse empty tables for repeated binds.
const MAX_TABLES: usize = 256;
// Each leaf covers 2 MiB. Allow 2 GiB of virtual coverage for
// up to 1664 MiB of resident buffers, including split binds.
// Upper levels and the independent blitter keep their original quotas.
const MAX_RENDER_LEAVES: usize = 1024;
const PAT_WB_LLC: u64 = 3 | (1 << 2);

/// The blitter and renderer share the GT-wide private page attribute
/// table. Modifying it requires exclusive ownership before first submit.
pub fn pat(regs: &mut impl crate::gen9::Registers, retired_gt: bool) -> Result<u64, RequestError> {
    let low = regs.read(0x40e0);
    let high = regs.read(0x40e4);
    if low == u32::MAX || high == u32::MAX {
        return Err(RequestError::Protocol);
    }
    let entries = low as u64 | ((high as u64) << 32);
    for index in 0..8 {
        if (entries >> (index * 8)) & 15 == PAT_WB_LLC {
            // PPGTT PAT index: PAT bit 7, PCD bit 4, PWT bit 3.
            return Ok(((index & 4) << 5) | ((index & 2) << 3) | ((index & 1) << 3));
        }
    }
    if retired_gt {
        // A full acknowledged firmware-GT retirement gives us ownership of
        // every command context. Its reset/default PAT may be all WB (0x03).
        // Reserve entry 7 for WB/LLC PPGTT leaves BEFORE submitting anything.
        // This is not allowed on the path that merely borrows vacant GGTT
        // entries: other inherited contexts could still use the same index.
        let next = (high & 0x00ff_ffff) | ((PAT_WB_LLC as u32) << 24);
        regs.write(0x40e4, next);
        if regs.read(0x40e4) != next {
            regs.write(0x40e4, high);
            return Err(RequestError::Protocol);
        }
        nanami_runtime::println!(
            "[intel-graphics] owned GT private PAT entry 7 initialized WB/LLC"
        );
        return Ok(0x98); // PAT=1, PCD=1, PWT=1: index 7
    }
    nanami_runtime::println!(
        "[intel-graphics] no WB/LLC policy in private PAT={:#x}",
        entries
    );
    Err(RequestError::Unsupported)
}

struct Table {
    region: Word,
    // The software occupancy of the parent pins this DMA address even
    // while a retired leaf is disconnected from the page walk.
    parent_entry: Word,
    // Replacing a child or a leaf translation must leave the same
    // hardware-visible fallback as a never-populated path.
    parent_empty: u64,
    empty: u64,
    image: leaf::Image,
    local: Word,
    physical: Word,
    // The CPU is the sole writer of the VM. Keep its occupancy
    // outside DMA so validation never has to reload flushed PTEs.
    slots: [u64; ENTRIES / 64],
}

#[derive(Default)]
struct Level {
    // Initial value of every entry in a newly allocated table at this level.
    empty: u64,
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
        limit: usize,
    ) -> Result<(), RequestError> {
        if last - first >= limit {
            return Err(RequestError::Unsupported);
        }
        let start = self.bound.partition_point(|table| table.region < first);
        let end = self.bound.partition_point(|table| table.region <= last);
        let missing = last - first + 1 - (end - start);
        if missing > self.spare.len() {
            self.recycle(parents, first, last)?;
        }
        if missing > limit - self.bound.len() {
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
            // A detached leaf can retain PTE bytes, unlike a plain
            // empty one. Return only clean pages to the spare list.
            table.clear_detached();
            put(parent.local, slot, parent.empty);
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
                        fill_empty(pair.1, self.empty);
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
                        parent_entry: parent.local + slot * ENTRY,
                        parent_empty: parent.empty,
                        empty: self.empty,
                        image: leaf::Image::Ordinary,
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

    fn within(&mut self, start: Word, end: Word, holes: &mut usize) -> &mut [Table] {
        let low = start / LEAF_SIZE;
        let high = (end - 1) / LEAF_SIZE;
        // Adjacent populated regions share the same number of holes
        // below them, in both bind and retirement order. Revalidate the
        // estimate on every lookup, including after insertion or recycling.
        let guess = low.saturating_sub(*holes);
        let first = if self.bound.get(guess).is_some_and(|t| t.region == low) {
            guess
        } else {
            let index = self.bound.partition_point(|t| t.region < low);
            *holes = low - index;
            index
        };
        let tail = &mut self.bound[first..];
        // Only a complete interval of unique sorted regions can reach
        // the last requested region at this exact index.
        let count = if tail.get(high - low).is_some_and(|t| t.region == high) {
            high - low + 1
        } else if low == high {
            0
        } else {
            tail.partition_point(|t| t.region <= high)
        };
        &mut tail[..count]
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
    // Applies only to render BOs referenced through this PPGTT. The
    // ring, context, page tables and every display mapping are separate.
    render: Option<Platform>,
}
fn put(base: Word, index: Word, value: u64) {
    unsafe {
        core::ptr::write_volatile((base as *mut u64).add(index), value);
    }
}
pub fn dma(bytes: Word) -> Result<(Word, Word), RequestError> {
    // GGTT and PPGTT entries both address individual 4 KiB pages.
    let (physical, local) = nanami_runtime::request_page_aligned_dma(bytes)?;
    if physical & 4095 != 0
        || local & 4095 != 0
        || local == 0
        || local.checked_add(bytes).is_none()
        || bytes > isize::MAX as Word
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

// dma() has already zeroed fresh table storage. A recycled page is
// always clean and stays at its original level in the same address space.
fn fill_empty(local: Word, value: u64) {
    if value != 0 {
        for index in 0..ENTRIES {
            put(local, index, value);
        }
    }
}

impl PageTables {
    pub fn new(pat: u64) -> Result<Self, RequestError> {
        Self::allocate(pat, None)
    }

    fn allocate(pat: u64, render: Option<Platform>) -> Result<Self, RequestError> {
        // Like i915 gen8_init_scratch, allow speculative GPU reads across
        // BO boundaries without a not-present fault. In addition to the
        // root, reserve a private zero page and three immutable tables.
        // The leaf PTE is present but *not* writable. Directory entries
        // point only to tables, never to data from any other producer.
        // BCS retains its sparse, non-present holes.
        let bytes = if render.is_some() { 5 * PAGE } else { PAGE };
        let (root, local) = dma(bytes)?;
        let mut empty = [0; 4];
        if render.is_some() {
            empty[0] = (root + PAGE) as u64 | pat | 1;
            for level in 1..4 {
                let offset = (level + 1) * PAGE;
                fill_empty(local + offset, empty[level - 1]);
                empty[level] = (root + offset) as u64 | 3;
            }
            fill_empty(local, empty[3]);
        }
        crate::cache::flush(local, bytes);
        Ok(Self {
            root: Table {
                region: 0,
                parent_entry: 0,
                parent_empty: 0,
                empty: empty[3],
                image: leaf::Image::Ordinary,
                physical: root,
                local,
                slots: [0; ENTRIES / 64],
            },
            pdpts: Level { empty: empty[2], ..Level::default() },
            directories: Level { empty: empty[1], ..Level::default() },
            leaves: Level { empty: empty[0], ..Level::default() },
            pat,
            render,
        })
    }
    /// Called by RCS after pat() has verified the WB/LLC entry. These
    /// integrated GTs snoop CPU caches for both reads and writes. Do
    /// not infer this from the generation number alone (e.g. Gen9 LP).
    /// See i915_pci.c and i915_gem_object_types.h, cache_coherent.
    pub fn for_render(pat: u64, platform: Platform) -> Result<Self, RequestError> {
        Self::allocate(pat, Some(platform))
    }

    pub fn render_snoops_cpu(&self) -> bool {
        match self.render {
            None => false,
            Some(Platform::Broadwell)
            | Some(Platform::Gen9(
                Generation::Skylake | Generation::KabyLake | Generation::CoffeeLake,
            )) => true,
        }
    }

    pub fn root(&self) -> Word {
        self.root.physical
    }

    /// Only the engine and cache policy carry over to a new VM.
    pub fn sibling(&self) -> Result<Self, RequestError> {
        Self::allocate(self.pat, self.render)
    }

    /// Consult only CPU bookkeeping on a stalled engine. Do not touch
    /// DMA, inspect any buffer or publish the faulting virtual address.
    pub fn bound(&self, gpu: Word) -> bool {
        let Ok(index) = self.leaves.lookup(gpu / LEAF_SIZE) else { return false; };
        let page = gpu / PAGE % ENTRIES;
        self.leaves.bound[index].slots[page / 64] & (1 << (page % 64)) != 0
    }

    pub fn vacant(&self) -> bool {
        self.leaves
            .bound
            .iter()
            .all(|leaf| leaf.slots.iter().all(|&bits| bits == 0))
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

    #[cold]
    fn populate(
        &mut self,
        gpu: Word,
        end: Word,
        first: Word,
        last: Word,
    ) -> Result<(), RequestError> {
        let leaves = if self.render.is_some() { MAX_RENDER_LEAVES } else { MAX_TABLES };
        self.leaves
            .prepare(&mut self.directories.bound, first, last, leaves)?;
        self.directories
            .prepare(&mut self.pdpts.bound, gpu >> 30, (end - 1) >> 30, MAX_TABLES)?;
        self.pdpts.prepare(
            core::slice::from_mut(&mut self.root),
            gpu >> 39,
            (end - 1) >> 39,
            MAX_TABLES,
        )?;
        for region in first..=last {
            if self.leaves.lookup(region).is_err() {
                let pdpt = self.pdpts.ensure(&mut self.root, region >> 18)?;
                let directory = self.directories.ensure(pdpt, region >> 9)?;
                self.leaves.ensure(directory, region)?;
            }
        }
        Ok(())
    }

    pub fn edit(&mut self) -> Edit<'_> {
        Edit {
            tables: self,
            dirty: false,
            changes: leaf::Changes::default(),
            holes: 0,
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
    changes: leaf::Changes,
    // Estimated count of absent regions below the next leaf.
    holes: usize,
}

impl Drop for Edit<'_> {
    fn drop(&mut self) {
        // Partial and failed edits may have consumed only one run of a
        // pair. Repair every such leaf while the VM is still idle. A full
        // bind/retire with both runs has nothing pending and skips the walk.
        if self.changes.staged != 0 {
            for leaf in &mut self.tables.leaves.bound {
                leaf.finish_staged(&mut self.changes);
            }
        }
        if self.dirty {
            self.changes.flush_link();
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
        let bound = self.tables.leaves.within(gpu, end, &mut self.holes);
        for leaf in bound.iter() {
            // Detached render leaves have no live translations.
            if matches!(leaf.image, leaf::Image::Detached(..)) {
                debug_assert!(leaf.slots.iter().all(|&s| s == 0));
                continue;
            }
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
        // A complete span of unique sorted leaves already has every
        // parent and all the DMA pages it needs, including detached
        // leaves. No insertion or new search is needed in this case.
        let leaves = if bound.len() == last - first + 1 {
            bound
        } else {
            // Population may recycle a directory page.
            self.changes.flush_link();
            self.tables.populate(gpu, end, first, last)?;
            self.tables.leaves.within(gpu, end, &mut self.holes)
        };

        // A single writeback per consecutive span, including unaligned
        // first/last cache lines, before the engine can consume the VM.
        for leaf in leaves {
            let (base, count, offset) = leaf.span(gpu, end);
            leaf.install(
                base,
                count,
                physical + offset,
                self.tables.pat,
                self.tables.render.is_some(),
                &mut self.changes,
            );
            self.dirty = true;
        }
        Ok(())
    }

    pub fn unmap(&mut self, gpu: Word, bytes: Word) {
        let Some(end) = PageTables::end(gpu, bytes) else {
            return;
        };
        for leaf in self.tables.leaves.within(gpu, end, &mut self.holes) {
            let (base, count, _) = leaf.span(gpu, end);
            leaf.remove(base, count, &mut self.changes);
            self.dirty = true;
        }
    }
}
