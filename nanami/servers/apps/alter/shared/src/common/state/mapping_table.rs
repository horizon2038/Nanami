//! Lazy, compact VMA metadata. Runtime owns the allocation; process snapshots
//! borrow it, and CLONE_VM aliases share its active length as well as its entries.
use super::{ProcessMapping, Word};
use alloc::vec::Vec;
use core::{
    alloc::Layout,
    cell::Cell,
    ops::Deref,
    sync::atomic::{AtomicUsize, Ordering},
};
#[path = "mapping_address_index.rs"]
mod address_index;
use address_index::AddressIndex;

// Never reuse a cache generation, including when a table allocation is reused
// after exec. Exhaustion returns zero, which disables cached views safely.
static NEXT_GENERATION: AtomicUsize = AtomicUsize::new(1);
#[cfg(test)]
std::thread_local! {
    static ENTRY_MOVES: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    static ACCESS_ENTRY_VISITS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    static RETAIN_ENTRY_VISITS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}
fn next_generation() -> Word {
    NEXT_GENERATION
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
            next.checked_add(1)
        })
        .unwrap_or(0)
}

const MASK_BITS: usize = Word::BITS as usize;
const INITIAL_CAPACITY: usize = MASK_BITS;
const ACCESS_PROOF_SLOTS: usize = 8;

#[derive(Clone, Copy)]
struct AccessProof { generation: Word, base: Word, end: Word }
impl AccessProof {
    const EMPTY: Self = Self { generation: 0, base: 0, end: 0 };
}

// A placement hint, never a proof of backing, coverage or write permission.
// Learn from one successfully faulted mapping. Re-sample after at most three
// adjacent allocations so a phase change cannot turn off demand allocation.
#[derive(Clone, Copy, Default)]
pub struct AnonymousWrites {
    base: Word,
    bytes: Word,
    touched: u16,
    eager: u8,
}

impl AnonymousWrites {
    const CLUSTER: Word = nanami_uapi::os::OS_PRIVATE_WRITE_CLUSTER_PAGES * 4096;

    pub fn populate(self) -> bool { self.eager != 0 }

    fn next(self, base: Word, bytes: Word, prot: Word) -> Self {
        // Only ordinary RW zero-COW candidates below the huge page size.
        if prot != 3 || !(128 * 4096..2 * 1024 * 1024).contains(&bytes) {
            return Self::default();
        }
        let mut next = Self { base, bytes, ..Self::default() };
        if self.bytes == bytes && self.base.checked_add(bytes) == Some(base) {
            let clusters = (base - 1) / Self::CLUSTER - self.base / Self::CLUSTER + 1;
            // An unaligned prefix may already be writable. Require at least
            // three distinct clusters and allow at most one without a fault.
            let hits = self.touched.count_ones() as usize;
            next.eager = if hits >= 3 && hits + 1 >= clusters { 3 } else { self.eager.saturating_sub(1) };
        }
        next
    }

    fn record(&mut self, page: Word) {
        if !self.populate() && page.wrapping_sub(self.base) < self.bytes {
            let bit = page / Self::CLUSTER - self.base / Self::CLUSTER;
            if bit < u16::BITS as usize { self.touched |= 1 << bit; }
        }
    }
}

fn data_charge(mapping: ProcessMapping) -> u128 {
    if mapping.prot & 2 != 0 && !mapping.data_exempt { mapping.size as u128 } else { 0 }
}

// One-page anonymous RW mappings often alternate between untouched
// reservations and bursts of immediate use. This is a placement hint only.
#[derive(Clone, Copy, Default)]
pub(super) struct SinglePageFaults {
    pending: Option<Word>,
    interval: u8,
    remaining: u8,
    edits: u8,
}

// Keep independent cursors for disjoint leaves or reservations. A cursor
// is a placement hint, never proof that any part of a VMA is unbacked.
const FIRST_TOUCH_SLOTS: usize = 4;

#[derive(Clone, Copy, PartialEq)]
enum Proposal { Read, WriteLeaf, WritePage }

#[derive(Clone, Copy)]
struct FirstTouch {
    // Each split inherits the original bounds. Replacing any part of the
    // reservation retires its remaining proposals, including skipped leaves.
    reservation: [Word; 2],
    next: Word,
    end: Word,
    after_read: bool,
    before_read: bool,
}

impl FirstTouch {
    fn disjoint(self, base: Word, end: Word) -> bool {
        self.reservation[1] <= base || self.reservation[0] >= end
    }
}

struct Storage {
    // The active prefix owns virtual bytes, regardless of resident backing.
    // A wide sum also permits exact removal of overlapping legacy entries.
    data_bytes: u128,
    anonymous_writes: Cell<AnonymousWrites>,
    single_page_faults: Cell<SinglePageFaults>,
    addresses: AddressIndex,
    generation: Cell<Word>,
    layout_generation: Word,
    // Placement hint shared by CLONE_VM peers. Retain reservation history
    // after unmap: Alpha may still have a 4K table at an otherwise empty VA.
    reservation_cursor: Cell<Word>,
    // Ranges still eligible for first-touch proposals.
    first_touch_layout: Cell<Word>,
    first_touch: [Cell<Option<FirstTouch>>; FIRST_TOUCH_SLOTS],
    // Exact entry positions lacking each Linux R/W/X permission. Shared with
    // CLONE_VM aliases and maintained with the active prefix, never guest state.
    denied: Vec<[Word; 3]>,
    // Query-plan hint only: a sparse denial bitmap is cheaper than a binary
    // address search and can yield broader interval proofs. Never authority.
    denied_counts: [usize; 3],
    // A small supervisor-only working set of intervals free of denied VMAs.
    // Alternating stack/heap/DSO buffers must not evict each other's proofs.
    // Shared aliases see the same never-reused mutation generation. This
    // skips only VMA preflight: backing/lease/Alpha checks still run normally.
    access_proofs: [[Cell<AccessProof>; ACCESS_PROOF_SLOTS]; 3],
    access_next: [Cell<usize>; 3],
    // Sorted, unique page addresses belong to the VM, never inherited by
    // a private fork. Removing any subrange requires no allocation.
    locked: Vec<Word>,
    entries: Vec<ProcessMapping>,
}

impl Storage {
    fn changed_layout(&mut self) {
        self.anonymous_writes.set(AnonymousWrites::default());
        // Drop the outstanding sample by default. Only a completed edit
        // confined to a disjoint range can restore it.
        if self.single_page_faults.get().pending.is_some() {
            self.single_page_faults.set(SinglePageFaults::default());
        }
        // This also expires all first-touch positions. Only a known
        // disjoint edit can carry them forward to the new generation.
        let generation = next_generation();
        self.layout_generation = generation;
        self.generation.set(generation);
    }
}

#[derive(Clone, Copy)]
pub struct MappingTable {
    address: Word,
}

impl MappingTable {
    pub const EMPTY: Self = Self { address: 0 };

    pub fn data_bytes(&self) -> u128 {
        if self.address == 0 { return 0; }
        unsafe { (*(self.address as *const Storage)).data_bytes }
    }

    /// Like Linux may_expand_vm, a zero soft data limit allows mappings
    /// up to the hard limit. A reduction never revokes existing pages.
    pub fn within_data_limit(&self, [soft, hard]: [Word; 2], additional: Word) -> bool {
        let limit = if soft == 0 { hard } else { soft };
        limit == Word::MAX || self.data_bytes() + additional as u128 <= limit as u128
    }

    pub fn permits_data_growth(&self, limit: [Word; 2], growth: Word) -> bool {
        growth == 0 || self.within_data_limit(limit, growth)
    }

    /// Count only pages getting a new data charge. On the common path
    /// there is room even if every page is new, so no VMA walk is needed.
    pub fn permits_data_range(&self, limit: [Word; 2], base: Word, size: Word, replace: bool) -> bool {
        if self.permits_data_growth(limit, size) { return true; }
        let Some(end) = base.checked_add(size) else { return false; };
        let mut growth = size;
        self.any_checked_overlap(base, end, |mapping| {
            // A fixed private mmap replaces any prior shared or stack
            // exemption. In contrast, mprotect keeps the old VMA class.
            if data_charge(mapping) != 0 || (!replace && mapping.data_exempt) {
                let covered = end.min(mapping.base + mapping.size) - base.max(mapping.base);
                growth = growth.saturating_sub(covered);
            }
            false
        });
        self.permits_data_growth(limit, growth)
    }

    pub fn has_page_lock(&self, base: Word, end: Word) -> bool {
        if self.address == 0 || base >= end { return false; }
        let pages = unsafe { &(*(self.address as *const Storage)).locked };
        pages.get(pages.partition_point(|&p| p < (base & !4095))).is_some_and(|&p| p < end)
    }

    /// Called by the VM owner after coverage and backing validation.
    /// mprotect can split VMAs without changing the locked page set.
    pub fn set_page_lock(&mut self, base: Word, end: Word, lock: bool) -> bool {
        if self.address == 0 || base >= end || (base | end) & 4095 != 0 { return false; }
        let pages = unsafe { &mut (*(self.address as *mut Storage)).locked };
        if !lock && pages.is_empty() { return true; }
        let first = pages.partition_point(|&p| p < base);
        let last = pages.partition_point(|&p| p < end);
        if lock {
            let additional = (end - base) / 4096 - (last - first);
            if additional != 0 {
                if pages.try_reserve(additional).is_err() { return false; }
                let old = pages.len();
                pages.resize(old + additional, 0);
                pages.copy_within(last..old, last + additional);
                for (slot, page) in pages[first..last + additional].iter_mut()
                    .zip((base..end).step_by(4096)) { *slot = page; }
            }
        } else {
            pages.drain(first..last);
        }
        true
    }

    /// Some(None) is an indexed hole; None retains legacy first-match/error
    /// semantics for overlapping, malformed, small or low-memory tables.
    pub(super) fn indexed_at(&self, address: Word) -> Option<Option<(usize, ProcessMapping)>> {
        self.indexed_start(address).map(|found| found.map(|(_, slot, mapping)| (slot, mapping)))
    }

    /// Exact fragment capacity for an edit of a validated disjoint table.
    /// Count only intersecting entries; the address index has already proved
    /// that every other entry is nonempty, nonoverflowing and nonoverlapping.
    /// None leaves malformed, overlapping and unindexed tables to the ordered
    /// legacy scan. No query result or borrowed storage survives this call.
    pub(super) fn indexed_edit_capacity(&self, base: Word, end: Word, protection: bool) -> Option<usize> {
        if self.address == 0 || base >= end {
            return None;
        }
        let storage = unsafe { &*(self.address as *const Storage) };
        let mut overlaps = 0;
        let mut fragments = 0;
        let mut kinds = 0u8;
        storage.addresses.any_checked_overlap(&storage.entries, base, end, &mut |mapping| {
            overlaps += 1;
            fragments += usize::from(mapping.base < base)
                + usize::from(mapping.base + mapping.size > end);
            kinds |= 1 << (u8::from(mapping.anonymous) + 2 * u8::from(mapping.data_exempt));
            false
        })?;
        let replacement = if !protection { 0 } else if kinds.count_ones() > 1 { overlaps } else { 1 };
        Some(storage.entries.len() - overlaps + fragments + replacement)
    }

    pub(super) fn indexed_start(&self, address: Word) -> Option<Option<(usize, usize, ProcessMapping)>> {
        if self.address == 0 { return Some(None); }
        let storage = unsafe { &*(self.address as *const Storage) };
        storage.addresses.at(&storage.entries, address)
    }

    pub(super) fn indexed_after(&self, position: usize, address: Word) -> Option<Option<(usize, ProcessMapping)>> {
        if self.address == 0 { return Some(None); }
        let storage = unsafe { &*(self.address as *const Storage) };
        storage.addresses.after(&storage.entries, position, address)
    }

    pub(super) fn lookup_address(&self, address: Word) -> Option<ProcessMapping> {
        if let Some(found) = self.indexed_at(address) { return found.map(|(_, mapping)| mapping); }
        let found = self.iter().copied().enumerate().find(|(_, mapping)| mapping.base != 0
            && address >= mapping.base && address - mapping.base < mapping.size);
        #[cfg(test)]
        address_index::record_probes(found.map_or(self.len(), |(slot, _)| slot + 1));
        found.map(|(_, mapping)| mapping)
    }

    pub(super) fn next_address(&self, address: Word, end: Word) -> Option<ProcessMapping> {
        if self.address == 0 { return None; }
        let storage = unsafe { &*(self.address as *const Storage) };
        if let Some(found) = storage.addresses.next(&storage.entries, address, end) { return found; }
        #[cfg(test)]
        address_index::record_probes(self.len());
        self.iter().copied().filter(|mapping| mapping.base != 0 && mapping.base < end
            && mapping.base.saturating_add(mapping.size) > address).min_by_key(|mapping| mapping.base)
    }

    #[cfg(test)]
    pub fn take_address_probes() -> usize { address_index::take_probes() }

    /// Only a negative indexed result may bypass legacy insertion-order
    /// coalescing. Inclusive touch at either end can trigger its expansion.
    pub(super) fn indexed_merge_needed(
        &self, base: Word, end: Word, entry: ProcessMapping,
    ) -> Option<bool> {
        if option_env!("NANAMI_INDEXED_VMA_INSERT") == Some("0")
            || self.address == 0 || base == 0 || base >= end
        {
            return None;
        }
        let storage = unsafe { &*(self.address as *const Storage) };
        let needed = storage.addresses.any_checked_overlap(
            &storage.entries, base - 1, end.saturating_add(1),
            &mut |mapping| mapping.prot == entry.prot && mapping.anonymous == entry.anonymous
                && mapping.data_exempt == entry.data_exempt,
        );
        #[cfg(not(test))]
        Self::record_insert_query(needed, storage.entries.len());
        needed
    }

    #[cfg(not(test))]
    fn record_insert_query(needed: Option<bool>, entries: usize) {
        if option_env!("NANAMI_VMA_INSERT_DIAG") == Some("1") {
            static CALLS: AtomicUsize = AtomicUsize::new(0);
            static SKIPS: AtomicUsize = AtomicUsize::new(0);
            static POSITIVES: AtomicUsize = AtomicUsize::new(0);
            let calls = CALLS.fetch_add(1, Ordering::Relaxed) + 1;
            let skips = SKIPS.fetch_add(usize::from(needed == Some(false)), Ordering::Relaxed)
                + usize::from(needed == Some(false));
            let positives = POSITIVES.fetch_add(usize::from(needed == Some(true)), Ordering::Relaxed)
                + usize::from(needed == Some(true));
            if calls >= 1024 && calls.is_power_of_two() {
                nanami_runtime::println!("[vma.insert] calls={} no-merge={} merge={} unindexed={} entries={}",
                    calls, skips, positives, calls - skips - positives, entries);
            }
        }
    }

    /// Range predicates need not scan unrelated VMAs. Reuse the optional
    /// address index without allocating or retaining a mutation-sensitive
    /// iterator. The fallback preserves checked-end behavior even for malformed
    /// or overlapping tables. Predicates must not mutate this table or its
    /// aliases; their evaluation order is unspecified.
    pub fn any_checked_overlap(
        &self, address: Word, end: Word, mut matches: impl FnMut(ProcessMapping) -> bool,
    ) -> bool {
        if self.address == 0 {
            return false;
        }
        let storage = unsafe { &*(self.address as *const Storage) };
        if let Some(found) = storage.addresses.any_checked_overlap(
            &storage.entries, address, end, &mut matches,
        ) {
            return found;
        }
        storage.entries.iter().copied().any(|mapping| mapping.base < end
            && mapping.base.checked_add(mapping.size).is_some_and(|stop| address < stop)
            && matches(mapping))
    }

    fn write_history(&self) -> Option<&Cell<AnonymousWrites>> {
        (self.address != 0).then(|| unsafe { &(*(self.address as *const Storage)).anonymous_writes })
    }

    pub fn plan_anonymous(&self, base: Word, bytes: Word, prot: Word) -> AnonymousWrites {
        self.write_history().map(Cell::get).unwrap_or_default().next(base, bytes, prot)
    }

    pub fn published_anonymous(&self, plan: AnonymousWrites) {
        if let Some(cell) = self.write_history() { cell.set(plan); }
    }

    pub fn record_anonymous_write(&self, page: Word) {
        self.record_single_page_fault(page);
        if let Some(cell) = self.write_history() {
            let mut history = cell.get();
            history.record(page);
            cell.set(history);
        }
    }

    fn single_page_history(&self) -> Option<&Cell<SinglePageFaults>> {
        (self.address != 0).then(|| unsafe { &(*(self.address as *const Storage)).single_page_faults })
    }

    /// Count only ordinary single-page allocations. Sample again after
    /// at most 31 eager pages, even in a long stream of immediate accesses.
    pub fn take_single_page_prefault(&self) -> bool {
        let Some(cell) = self.single_page_history() else { return false; };
        let mut history = cell.get();
        if history.remaining == 0 { return false; }
        history.remaining -= 1;
        cell.set(history);
        true
    }

    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    pub fn pending_single_page(&self) -> Option<Word> {
        self.single_page_history()?.get().pending
    }

    pub fn remember_single_page(&self, base: Word) {
        if let Some(cell) = self.single_page_history() {
            let history = cell.get();
            if history.pending.is_none() {
                cell.set(SinglePageFaults { pending: Some(base), edits: 0, ..history });
            }
        }
    }

    /// Peers can insert and remove unrelated ranges before the sampling
    /// thread gets to run. Bound the delay so an idle reservation cannot
    /// prevent sampling new bursts indefinitely. This carries no PTE proof.
    pub(super) fn disjoint_sample(&self, base: Word, end: Word) -> Option<SinglePageFaults> {
        let mut sample = self.single_page_history()?.get();
        let page = sample.pending?;
        if sample.edits >= 16 || (base < page.saturating_add(4096) && page < end) {
            return None;
        }
        sample.edits += 1;
        Some(sample)
    }

    /// Advance only the cursors that were live before this completed edit.
    /// No need to copy the cursor array on every insert or removal.
    pub(super) fn restore_hints(
        &self, pending: Option<SinglePageFaults>, old_layout: Word, base: Word, end: Word,
    ) {
        if self.address == 0 { return; }
        let storage = unsafe { &*(self.address as *const Storage) };
        if let Some(sample) = pending { storage.single_page_faults.set(sample); }
        if old_layout == 0 || storage.first_touch_layout.get() != old_layout { return; }
        let mut retained = false;
        for slot in &storage.first_touch {
            if let Some(hint) = slot.get() {
                if hint.disjoint(base, end) {
                    retained = true;
                } else {
                    slot.set(None);
                }
            }
        }
        storage.first_touch_layout.set(if retained { storage.layout_generation } else { 0 });
    }

    /// Only a successful fault repair counts. CLONE_VM peers share this
    /// history. A fork initializes fresh storage with no outstanding sample.
    pub fn record_single_page_fault(&self, page: Word) {
        let Some(cell) = self.single_page_history() else { return; };
        let mut history = cell.get();
        if history.pending != Some(page) { return; }
        history.pending = None;
        history.interval = (history.interval.max(1) * 2).min(32);
        history.remaining = history.interval - 1;
        cell.set(history);
    }

    pub fn reservation_cursor(&self) -> Word {
        if self.address == 0 { return 0; }
        unsafe { (*(self.address as *const Storage)).reservation_cursor.get() }
    }

    pub fn remember_first_touch(&self, base: Word, end: Word) {
        if self.address != 0 && base < end {
            let storage = unsafe { &*(self.address as *const Storage) };
            let layout = storage.layout_generation;
            if layout == 0 { return; }
            let valid = storage.first_touch_layout.replace(layout) == layout;
            // Prefer the new reservation under pressure. Discard any old
            // overlapping hint even if an earlier slot was already empty.
            let mut carry = Some(FirstTouch {
                reservation: [base, end], next: base, end, after_read: false, before_read: false,
            });
            for slot in &storage.first_touch {
                if !valid || slot.get().is_some_and(|hint| !hint.disjoint(base, end)) {
                    slot.set(None);
                }
                if carry.is_some() { carry = slot.replace(carry); }
            }
        }
    }

    pub fn take_first_touch(&self, base: Word, leaf_size: Word) -> bool {
        self.take_extent(base, leaf_size, Proposal::WriteLeaf).is_some()
    }

    /// Keep the actual leaf size when requesting a single page, so a
    /// writer skipping pages does not use up a slot for each skipped gap.
    pub fn take_write_page(&self, page: Word, leaf_size: Word) -> bool {
        self.take_extent(page, leaf_size, Proposal::WritePage).is_some()
    }

    /// An isolated read proposes one page. Adjacent reads can propose the
    /// rest of the leaf in either direction. Alpha still checks for backing.
    pub fn take_read_extent(&self, page: Word, leaf_size: Word) -> Option<core::ops::Range<Word>> {
        self.take_extent(page, leaf_size, Proposal::Read)
    }

    fn take_extent(&self, page: Word, leaf_size: Word, proposal: Proposal) -> Option<core::ops::Range<Word>> {
        if self.address == 0 || leaf_size < 4096 || !leaf_size.is_power_of_two()
            || page & 4095 != 0 { return None; }
        let leaf = page & !(leaf_size - 1);
        if proposal == Proposal::WriteLeaf && page != leaf { return None; }
        let read = proposal == Proposal::Read;
        let point = proposal == Proposal::WritePage;
        let storage = unsafe { &*(self.address as *const Storage) };
        if storage.layout_generation == 0 || storage.first_touch_layout.get() != storage.layout_generation {
            return None;
        }
        let slots = &storage.first_touch;
        let (slot, hint) = slots.iter().find_map(|slot| {
            let hint = slot.get()?;
            (hint.next <= page && page < hint.end).then_some((slot, hint))
        })?;
        let tail = leaf_size - (page - leaf);
        if hint.end - page < 4096 { return None; }
        let forward = hint.after_read && page == hint.next && tail <= hint.end - page;
        let reverse = read && hint.before_read && hint.end - page == 4096 && hint.next <= leaf;
        // A previous high-end access cut this leaf short. Retain the
        // lower pages on a descending stride. Discard the skipped gap
        // instead of evicting another stream. Only consecutive reads
        // qualify for a prefix or tail spanning more than one page.
        if (read || point) && !reverse && hint.next <= leaf
            && hint.end < hint.reservation[1] && hint.end - page < tail
        {
            slot.set((hint.next < page).then_some(FirstTouch {
                end: page, before_read: read, ..hint
            }));
            return Some(page..page + 4096);
        }
        let start = if reverse { leaf } else { page };
        let len = if point || (read && (reverse || !forward)) { 4096 } else { tail };
        if len > hint.end - page { return None; }

        // Consume before requesting backing, including on a lost reply.
        let next = page + len;
        slot.set((next < hint.end).then_some(FirstTouch { next, after_read: read, ..hint }));
        // A first page at the high edge leaves a candidate immediately
        // below it. A descending pair of reads consumes only that prefix.
        // A random interior access still skips the rest of its lower leaf.
        let before_read = reverse || (read && tail == 4096 && hint.next <= leaf);
        let end = if before_read || (point && tail == 4096) { start } else { leaf };
        if hint.next < end {
            if let Some(free) = slots.iter().find(|slot| slot.get().is_none()) {
                free.set(Some(FirstTouch { end, before_read, ..hint }));
            }
        }
        Some(start..next)
    }

    /// Optional acceleration only; callers keep their existing unordered
    /// scanner for small/overlapping/malformed or allocation-failed tables.
    pub fn indexed_gap(&self, base: Word, bytes: Word, limit: Word, alignment: Word)
        -> Option<Option<Word>>
    {
        if option_env!("NANAMI_INDEXED_GAPS") == Some("0") {
            return None;
        }
        if !alignment.is_power_of_two() || base & (alignment - 1) != 0 {
            return None;
        }
        if self.address == 0 {
            return Some(base.checked_add(bytes).filter(|end| *end <= limit).map(|_| base));
        }
        let storage = unsafe { &*(self.address as *const Storage) };
        storage.addresses.gap(&storage.entries, base, bytes, limit, alignment)
    }

    /// Only a hint for finding a new hole, never evidence that it is free.
    /// Call after successful VMA publication; do not allocate just for a hint.
    pub fn advance_reservation_cursor(&self, end: Word) {
        if self.address != 0 {
            let cursor = unsafe { &(*(self.address as *const Storage)).reservation_cursor };
            cursor.set(cursor.get().max(end));
        }
    }

    pub(super) fn access_allowed(&self, base: Word, end: Word, permission: Word) -> bool {
        if permission & !7 != 0 {
            return self.iter().all(|mapping| {
                mapping.base == 0 || mapping.base >= end
                    || mapping.base.saturating_add(mapping.size) <= base
                    || mapping.prot & permission == permission
            });
        }
        if self.address == 0 {
            return true;
        }
        let storage = unsafe { &*(self.address as *const Storage) };
        let generation = storage.generation.get();
        if base < end && generation != 0 && (0..3).all(|bit| {
            if permission & (1 << bit) == 0 { return true; }
            storage.access_proofs[bit].iter().any(|entry| {
                let proof = entry.get();
                proof.generation == generation && proof.base <= base && end <= proof.end
            })
        }) {
            #[cfg(not(test))]
            Self::record_access(true, 0);
            return true;
        }
        let mut allowed_base = 0;
        let mut allowed_end = Word::MAX;
        let mut inspected = 0;
        let denial_work = (0..3).filter(|bit| permission & (1 << bit) != 0)
            .fold(0usize, |sum, bit| sum.saturating_add(storage.denied_counts[bit]));
        let indexed = if option_env!("NANAMI_INDEXED_ACCESS") == Some("0") || denial_work <= 8 {
            None
        } else {
            storage.addresses.access_interval(&storage.entries, base, end, permission, &mut inspected)
        };
        #[cfg(test)]
        if option_env!("NANAMI_VMA_BENCH_NO_COUNTS") != Some("1") { ACCESS_ENTRY_VISITS.set(ACCESS_ENTRY_VISITS.get() + inspected); }
        if let Some(proof) = indexed {
            match proof {
                Ok((lower, upper)) => { allowed_base = lower; allowed_end = upper; }
                Err(()) => {
                    #[cfg(not(test))]
                    Self::record_access(false, inspected);
                    return false;
                }
            }
        } else {
            for word in 0..storage.entries.len().div_ceil(MASK_BITS) {
                let mut candidates = 0;
                for bit in 0..3 {
                    if permission & (1 << bit) != 0 {
                        candidates |= storage.denied[word][bit];
                    }
                }
                while candidates != 0 {
                    let index = word * MASK_BITS + candidates.trailing_zeros() as usize;
                    candidates &= candidates - 1;
                    // Denied bits refer only to entries in the initialized prefix.
                    let mapping = storage.entries[index];
                    #[cfg(test)]
                    if option_env!("NANAMI_VMA_BENCH_NO_COUNTS") != Some("1") { ACCESS_ENTRY_VISITS.set(ACCESS_ENTRY_VISITS.get() + 1); }
                    #[cfg(not(test))]
                    if option_env!("NANAMI_ACCESS_CACHE_DIAG") == Some("1") { inspected += 1; }
                    let stop = mapping.base.saturating_add(mapping.size);
                    if mapping.base < end && stop > base {
                        #[cfg(not(test))]
                        Self::record_access(false, inspected);
                        return false;
                    }
                    if stop <= base { allowed_base = allowed_base.max(stop); }
                    if mapping.base >= end { allowed_end = allowed_end.min(mapping.base); }
                }
            }
        }
        if base < end && generation != 0 {
            let proof = AccessProof { generation, base: allowed_base, end: allowed_end };
            for bit in 0..3 {
                if permission & (1 << bit) != 0 {
                    let next = storage.access_next[bit].get();
                    storage.access_proofs[bit][next].set(proof);
                    storage.access_next[bit].set((next + 1) % ACCESS_PROOF_SLOTS);
                }
            }
        }
        #[cfg(not(test))]
        Self::record_access(false, inspected);
        true
    }

    #[cfg(test)]
    pub fn take_access_entry_visits() -> usize { ACCESS_ENTRY_VISITS.replace(0) }

    #[cfg(not(test))]
    fn record_access(hit: bool, inspected: usize) {
        if option_env!("NANAMI_ACCESS_CACHE_DIAG") == Some("1") {
            static CALLS: AtomicUsize = AtomicUsize::new(0);
            static HITS: AtomicUsize = AtomicUsize::new(0);
            static INSPECTED: AtomicUsize = AtomicUsize::new(0);
            let calls = CALLS.fetch_add(1, Ordering::Relaxed) + 1;
            let hits = HITS.fetch_add(usize::from(hit), Ordering::Relaxed) + usize::from(hit);
            let visits = INSPECTED.fetch_add(inspected, Ordering::Relaxed) + inspected;
            if calls >= 1024 && calls.is_power_of_two() {
                nanami_runtime::println!("[vma.access] calls={} hits={} inspected={}", calls, hits, visits);
            }
        }
    }

    pub fn same_storage(self, other: Self) -> bool {
        self.address != 0 && self.address == other.address
    }

    pub fn generation(&self) -> Word {
        if self.address == 0 {
            return 0;
        }
        unsafe { (*(self.address as *const Storage)).generation.get() }
    }

    /// Tracks VMA identities and permissions shared by CLONE_VM peers.
    /// Ordinary COW and temporary guest-view invalidation keep this value.
    pub fn layout_generation(&self) -> Word {
        if self.address == 0 {
            return 0;
        }
        unsafe { (*(self.address as *const Storage)).layout_generation }
    }

    /// Also used when private backing changes without changing the VMA list.
    pub fn invalidate_views(&self) {
        if self.address != 0 {
            unsafe {
                (*(self.address as *const Storage))
                    .generation
                    .set(next_generation());
            }
        }
    }

    pub(super) fn ensure(&mut self) -> bool {
        if self.address == 0 {
            let storage = unsafe { alloc::alloc::alloc(Layout::new::<Storage>()) }.cast::<Storage>();
            if storage.is_null() {
                return false;
            }
            // The shared header never moves when its buffers grow, so every
            // CLONE_VM alias observes the same entries, indices and length.
            let generation = next_generation();
            unsafe {
                storage.write(Storage {
                    data_bytes: 0,
                    anonymous_writes: Cell::new(AnonymousWrites::default()),
                    single_page_faults: Cell::new(SinglePageFaults::default()),
                    addresses: AddressIndex::new(),
                    generation: Cell::new(generation),
                    layout_generation: generation,
                    reservation_cursor: Cell::new(0),
                    first_touch_layout: Cell::new(0),
                    first_touch: [const { Cell::new(None) }; FIRST_TOUCH_SLOTS],
                    denied: Vec::new(),
                    denied_counts: [0; 3],
                    locked: Vec::new(),
                    entries: Vec::new(),
                    access_proofs: [const { [const { Cell::new(AccessProof::EMPTY) }; ACCESS_PROOF_SLOTS] }; 3],
                    access_next: [const { Cell::new(0) }; 3],
                });
            }
            self.address = storage as Word;
        }
        self.address != 0
    }

    pub(super) fn release(&mut self) {
        if self.address != 0 {
            unsafe {
                core::ptr::drop_in_place(self.address as *mut Storage);
                alloc::alloc::dealloc(self.address as *mut u8, Layout::new::<Storage>());
            }
            self.address = 0;
        }
    }

    pub(super) fn capacity(&self) -> usize {
        if self.address == 0 {
            return 0;
        }
        unsafe { (*(self.address as *const Storage)).entries.capacity() }
    }

    /// Preflight metadata before any PTE mutation. Like all table mutation,
    /// this is serialized by Runtime; callers must not retain entry slices.
    pub(super) fn reserve(&self, required: usize) -> bool {
        if self.address == 0 {
            return required == 0;
        }
        let storage = unsafe { &mut *(self.address as *mut Storage) };
        if required <= storage.entries.capacity() && required.div_ceil(MASK_BITS) <= storage.denied.len() {
            storage.addresses.prepare(&storage.entries, storage.entries.capacity(), required);
            return true;
        }
        let capacity = required.max(storage.entries.capacity().saturating_mul(2)).max(INITIAL_CAPACITY);
        let words = capacity.div_ceil(MASK_BITS);
        if storage.denied.try_reserve(words.saturating_sub(storage.denied.len())).is_err() {
            return false;
        }
        if storage.entries.try_reserve_exact(capacity - storage.entries.len()).is_err() {
            return false;
        }
        storage.denied.resize(words, [0; 3]);
        storage.addresses.prepare(&storage.entries, storage.entries.capacity(), required);
        true
    }

    // An allocated table may belong to CLONE_VM peers even when its active
    // prefix is empty. Only initialize fresh, independently owned fork state.
    pub(super) fn initialize_from(&mut self, source: Self) -> bool {
        if self.address != 0 {
            return false;
        }
        if source.is_empty() {
            return true;
        }
        if !self.ensure() {
            return false;
        }
        if !self.reserve(source.len()) {
            self.release();
            return false;
        }
        let entries = &*source;
        let storage = unsafe { &mut *(self.address as *mut Storage) };
        storage.entries.extend_from_slice(entries);
        let original = unsafe { &*(source.address as *const Storage) };
        storage.data_bytes = original.data_bytes;
        storage.addresses.initialize_from(&original.addresses, &storage.entries);
        storage.reservation_cursor.set(source.reservation_cursor());
        for (index, mapping) in entries.iter().enumerate() {
            for bit in 0..3 {
                if mapping.prot & (1 << bit) == 0 {
                    storage.denied[index / MASK_BITS][bit] |= 1 << (index % MASK_BITS);
                    storage.denied_counts[bit] += 1;
                }
            }
        }
        true
    }

    pub(super) fn push(&mut self, mapping: ProcessMapping) -> bool {
        if mapping.base == 0 || !self.ensure() {
            return false;
        }
        if !self.reserve(self.len() + 1) {
            return false;
        }
        let storage = unsafe { &mut *(self.address as *mut Storage) };
        let index = storage.entries.len();
        storage.addresses.pushed(&storage.entries, mapping);
        storage.entries.push(mapping);
        storage.data_bytes += data_charge(mapping);
        for bit in 0..3 {
            if mapping.prot & (1 << bit) == 0 {
                storage.denied[index / MASK_BITS][bit] |= 1 << (index % MASK_BITS);
                storage.denied_counts[bit] += 1;
            }
        }
        storage.changed_layout();
        true
    }

    pub(super) fn remove(&mut self, index: usize) {
        let storage = unsafe { &mut *(self.address as *mut Storage) };
        let len = storage.entries.len();
        assert!(index < len);
        storage.addresses.removed(&storage.entries, index);
        #[cfg(test)]
        ENTRY_MOVES.set(ENTRY_MOVES.get() + len - index - 1);
        // Preserve the relative order of overlapping legacy metadata. Only the
        // active prefix moves; empty capacity is never scanned or copied.
        let removed = storage.entries.remove(index);
        storage.data_bytes -= data_charge(removed);
        let first = index / MASK_BITS;
        let lower = (1usize << (index % MASK_BITS)) - 1;
        for bit in 0..3 {
            if removed.prot & (1 << bit) == 0 { storage.denied_counts[bit] -= 1; }
            for word in first..len.div_ceil(MASK_BITS) {
                let keep = if word == first { lower } else { 0 };
                let carry = storage.denied.get(word + 1).map_or(0, |mask| mask[bit]) << (MASK_BITS - 1);
                let mask = &mut storage.denied[word][bit];
                *mask = (*mask & keep) | ((*mask >> 1) & !keep) | carry;
            }
        }
        storage.changed_layout();
    }

    #[cfg(test)]
    pub fn take_entry_moves() -> usize {
        ENTRY_MOVES.replace(0)
    }

    #[cfg(test)]
    pub fn take_retain_entry_visits() -> usize {
        RETAIN_ENTRY_VISITS.replace(0)
    }

    // Stable bulk removal for coalescing. The predicate does not dispatch or
    // borrow the table; each original entry is visited exactly once in order.
    pub(super) fn retain(&mut self, mut predicate: impl FnMut(ProcessMapping) -> bool) {
        let mut keep = |mapping| {
            #[cfg(test)]
            if option_env!("NANAMI_VMA_BENCH_NO_COUNTS") != Some("1") {
                RETAIN_ENTRY_VISITS.set(RETAIN_ENTRY_VISITS.get() + 1);
            }
            predicate(mapping)
        };
        // Keep the common zero/one removal case on the existing fast path.
        // After the first tail move, compact all further removals together.
        let Some(first) = (0..self.len()).find(|&index| !keep(self[index])) else { return; };
        self.remove(first);
        let storage = unsafe { &mut *(self.address as *mut Storage) };
        let indexed = storage.addresses.disjoint(&storage.entries);
        let mut write = first;
        for read in first..storage.entries.len() {
            let mapping = storage.entries[read];
            if keep(mapping) {
                if write != read {
                    if indexed { storage.addresses.compact_slot(mapping.base, read, write); }
                    storage.entries[write] = mapping;
                    #[cfg(test)]
                    ENTRY_MOVES.set(ENTRY_MOVES.get() + 1);
                }
                write += 1;
            } else {
                storage.data_bytes -= data_charge(mapping);
                if indexed { storage.addresses.compact_slot(mapping.base, read, usize::MAX); }
            }
        }
        if write == storage.entries.len() { return; }
        storage.entries.truncate(write);
        storage.addresses.compacted(&storage.entries, indexed);
        storage.denied.fill([0; 3]);
        storage.denied_counts = [0; 3];
        for index in 0..write {
            let mapping = storage.entries[index];
            for bit in 0..3 {
                if mapping.prot & (1 << bit) == 0 {
                    storage.denied[index / MASK_BITS][bit] |= 1 << (index % MASK_BITS);
                    storage.denied_counts[bit] += 1;
                }
            }
        }
        storage.changed_layout();
    }

    pub(super) fn clear(&mut self) {
        if self.address != 0 {
            unsafe {
                let storage = &mut *(self.address as *mut Storage);
                storage.locked.clear();
                storage.entries.clear();
                storage.data_bytes = 0;
                storage.single_page_faults.set(SinglePageFaults::default());
                storage.addresses.clear();
                storage.denied.fill([0; 3]);
                storage.denied_counts = [0; 3];
                // Clearing logical VMAs need not retire Alpha's leaf tables.
                // Only releasing this Storage discards its placement history.
                storage.changed_layout();
            }
        }
    }
}

impl Deref for MappingTable {
    type Target = [ProcessMapping];
    fn deref(&self) -> &Self::Target {
        if self.address == 0 {
            return &[];
        }
        let storage = unsafe { &*(self.address as *const Storage) };
        &storage.entries
    }
}

// Small coverage walks stay allocation-free. Larger tables need only one bit
// per VMA; allocation failure lets callers retain their ordinary linear walk.
const INLINE_MASK_WORDS: usize = 8;
pub(super) struct MappingMask {
    inline: [Word; INLINE_MASK_WORDS],
    extra: Vec<Word>,
}

impl MappingMask {
    pub(super) fn new(entries: usize, value: Word) -> Option<Self> {
        let words = entries.div_ceil(MASK_BITS).saturating_sub(INLINE_MASK_WORDS);
        let mut extra = Vec::new();
        extra.try_reserve_exact(words).ok()?;
        extra.resize(words, value);
        Some(Self { inline: [value; INLINE_MASK_WORDS], extra })
    }

    pub(super) fn word(&self, index: usize) -> Word {
        if index < INLINE_MASK_WORDS {
            self.inline[index]
        } else {
            self.extra[index - INLINE_MASK_WORDS]
        }
    }

    pub(super) fn word_mut(&mut self, index: usize) -> &mut Word {
        if index < INLINE_MASK_WORDS {
            &mut self.inline[index]
        } else {
            &mut self.extra[index - INLINE_MASK_WORDS]
        }
    }
}
