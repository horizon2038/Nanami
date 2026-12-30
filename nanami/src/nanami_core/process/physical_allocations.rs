//! Recycled metadata keeps process/reference index churn and heap traffic bounded.
use super::{PhysicalPageReference, ProcessPhysicalAllocation};
use alloc::vec::Vec;
#[path = "physical_page_counts.rs"]
mod page_counts;
use page_counts::PageCounts;

const PAGE_WORD_COUNTS: bool = match option_env!("NANAMI_PFN_WORD_COUNTS") {
    Some(value) => value.len() != 1 || value.as_bytes()[0] != b'0',
    None => true,
};

/// Collect a request-local snapshot from newest-first ownership records.
/// A failed hint keeps incremental growth. It never limits the number of rows.
pub(super) fn page_snapshot<T>(
    rows: impl Iterator<Item = T>, capacity: usize, address: impl Fn(&T) -> usize,
) -> Vec<T> {
    let mut pages = Vec::new();
    let _ = pages.try_reserve_exact(capacity);
    let mut descending = true;
    let mut previous = None;
    for row in rows {
        let va = address(&row);
        if previous.is_some_and(|prev| prev <= va) { descending = false; }
        previous = Some(va);
        pages.push(row);
    }
    // Strict descending order proves uniqueness. Stable sorting on any
    // other order preserves the newest record at a duplicated address.
    if descending {
        pages.reverse();
    } else {
        pages.sort_by_key(&address);
        pages.dedup_by_key(|row| address(row));
    }
    pages
}

#[derive(Default)]
pub(super) struct PhysicalAllocations {
    active: Index<usize>,
    deferred: Index<usize>,
    references: ReferenceCounts,
    lookup: core::cell::RefCell<AllocationLookup>,
    // A hint for when to build the optional index, never a cached result.
    page_probe_work: core::cell::Cell<(usize, usize)>,
    // One hole proved by a full walk of BOTH active and deferred backing.
    // Splitting extents, swapping backing at the same VA, deferring or
    // deleting records cannot fill it. Insertion and rebinding can.
    vacant: core::cell::Cell<Option<VacantRange>>,
    nodes: Nodes,
    free: Option<usize>,
    #[cfg(test)]
    range_visits: core::cell::Cell<usize>,
    #[cfg(test)]
    point_visits: core::cell::Cell<usize>,
    #[cfg(test)]
    unlink_visits: core::cell::Cell<usize>,
}

#[derive(Clone, Copy)]
struct VacantRange {
    owner: usize,
    start: usize,
    end: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AllocationState {
    Active,
    Deferred,
}

// Vec node indices cannot reach usize::MAX. Encode index+1 so the empty
// link uses the NonZero niche rather than a second machine-word discriminant.
// This is private metadata, never a capability descriptor or wire value.
#[derive(Clone, Copy)]
struct Link(Option<core::num::NonZeroUsize>);

impl Link {
    fn new(index: Option<usize>) -> Self {
        Self(index.map(|index| {
            core::num::NonZeroUsize::new(index.checked_add(1).expect("node index overflow"))
                .expect("nonzero node link")
        }))
    }

    fn get(self) -> Option<usize> { self.0.map(|index| index.get() - 1) }
}

// Request-local snapshot. Changes to links, including bucket chains,
// are always applied to the stored slot by index.
#[derive(Clone)]
struct Node {
    allocation: ProcessPhysicalAllocation,
    next: Link,
    previous: Link,
    lookup_next: Link,
    owner: usize,
    state: AllocationState,
    // Set only by the post-UNMAP transition. Prepared CoW replacements,
    // failed publications and teardown records also use the deferred chain.
    unmapped: bool,
    // Inclusive bounds of one-page VAs in this active suffix at insertion.
    // Active chains only gain nodes at the head. Unlink/retirement can leave
    // these bounds conservatively wide; backing replacement preserves VA.
    // Deferred-chain links need not preserve bounds and are never queried.
    pages: PageBounds,
}

#[path = "allocation_nodes.rs"]
mod allocation_nodes;
use allocation_nodes::Nodes;
#[cfg(test)]
use allocation_nodes::{Slot, NODES_PER_CHUNK};

// Activate optional buckets only after an expensive ownership walk. This is
// a work threshold, not a limit on process mappings or physical allocations.
const LOOKUP_SCAN_THRESHOLD: usize = 1024;
// Amortize indexing over repeated page searches for a medium-sized owner.
const PAGE_PROBE_WORK_THRESHOLD: usize = 4 * LOOKUP_SCAN_THRESHOLD;
// Bound request-local probe work, not ownership, mapping or result counts.
const SMALL_INDEXED_RANGE_PAGES: usize = 64;
const EXTENT_HINTS: usize = 256;

/// Intrusive exact-key buckets are separate from the ownership chains. Looking
/// up each page of a large image must not repeatedly scan all its other pages.
/// Partitioned growth bounds temporary bucket allocations; node slots stay
/// stable and recycled nodes are unlinked before reuse. Hash hits still compare
/// the complete owner, state, VA and extent size, never just a fingerprint.
#[derive(Default)]
struct AllocationLookup {
    owners: Index<usize>,
    // Include deferred records conservatively. A page-grid query must not
    // silently omit an unaligned record accepted by the original range walk.
    unaligned: Index<usize>,
    // Count both states. A partial list of extents cannot prove absence.
    extents: Index<usize>,
    // Multi-page records are rare in a renderer with hundreds of thousands
    // of individual pages. Bound optional storage and removal work even
    // when a workload consists entirely of extents.
    extent_nodes: Vec<usize>,
    partitions: [LookupPartition; REFERENCE_PARTITIONS],
    #[cfg(test)]
    fail_growth: bool,
    #[cfg(test)]
    insert_probes: usize,
}

#[derive(Default)]
struct LookupPartition {
    buckets: Vec<Link>,
    len: usize,
}

impl AllocationLookup {
    fn hash(pid: usize, base: usize, pages: usize) -> usize {
        // Neighbouring pages are usually installed and looked up together.
        // Hash the group into one partition, then permute the low bucket
        // bits with the lane. Sparse owners using only lane zero still get
        // all the hash bits. Keep byte offsets for unaligned records.
        const LANES: usize = 64 / core::mem::size_of::<Link>();
        const MASK: usize = (LANES - 1) * super::USER_PAGE_SIZE;
        let lane = (base & MASK) / super::USER_PAGE_SIZE;
        mix((pid as u64).wrapping_mul(0x9e3779b97f4a7c15)
            ^ ((base & !MASK) as u64).rotate_left(17) ^ (pages as u64).rotate_left(41)) ^ lane
    }

    fn partition(hash: usize) -> usize {
        hash >> (usize::BITS - REFERENCE_PARTITION_BITS)
    }

    fn try_reserve(&mut self, nodes: &Nodes, partition: usize, extra: usize) -> Result<(), ()> {
        let table = &mut self.partitions[partition];
        let required = table.len.checked_add(extra).ok_or(())?.div_ceil(2);
        if required <= table.buckets.len() {
            return Ok(());
        }
        #[cfg(test)]
        if self.fail_growth {
            self.fail_growth = false;
            return Err(());
        }
        let capacity = required.checked_next_power_of_two().ok_or(())?.max(16);
        let mut buckets = Vec::new();
        buckets.try_reserve_exact(capacity).map_err(|_| ())?;
        buckets.resize(capacity, Link::new(None));
        // No fallible operation follows allocation. Bucket order has no
        // semantic meaning: ambiguous duplicate keys use the ownership chain.
        for head in &table.buckets {
            let mut next = head.get();
            while let Some(index) = next {
                let node = nodes.read(index);
                next = node.lookup_next.get();
                let hash = Self::hash(node.owner, node.allocation.base_va, node.allocation.page_count);
                let bucket = hash & (capacity - 1);
                nodes[index].lookup_next.set(buckets[bucket]);
                buckets[bucket] = Link::new(Some(index));
            }
        }
        table.buckets = buckets;
        Ok(())
    }

    fn insert_raw(&mut self, nodes: &Nodes, index: usize) -> Result<(), ()> {
        let node = nodes.read(index);
        let hash = Self::hash(node.owner, node.allocation.base_va, node.allocation.page_count);
        let partition = Self::partition(hash);
        self.try_reserve(nodes, partition, 1)?;
        let table = &mut self.partitions[partition];
        let bucket = hash & (table.buckets.len() - 1);
        nodes[index].lookup_next.set(table.buckets[bucket]);
        table.buckets[bucket] = Link::new(Some(index));
        table.len += 1;
        if node.allocation.page_count != 1 && self.extent_nodes.len() < EXTENT_HINTS
            && self.extent_nodes.try_reserve(1).is_ok()
        {
            self.extent_nodes.push(index);
        }
        Ok(())
    }

    // Every listed slot belongs to an indexed active or deferred node.
    // Index removal unlinks it before reuse. A failed reservation or a
    // full list makes absence inconclusive until all extents are covered.
    fn extents_overlap(&self, nodes: &Nodes, pid: usize, start: usize, end: usize) -> Option<bool> {
        let Some(count) = self.extents.get(pid) else { return Some(false); };
        if count > self.extent_nodes.len() { return None; }
        let mut seen = 0;
        for &index in &self.extent_nodes {
            let node = nodes.read(index);
            if node.owner != pid { continue; }
            let Some(stop) = allocation_end(node.allocation) else { return Some(true); };
            if start < stop && node.allocation.base_va < end { return Some(true); }
            seen += 1;
        }
        (seen == count).then_some(false)
    }

    fn drop_owner(&mut self, nodes: &Nodes, pid: usize) {
        self.extent_nodes.retain(|&index| nodes.read(index).owner != pid);
        for table in &mut self.partitions {
            for bucket in 0..table.buckets.len() {
                let mut next = table.buckets[bucket].get();
                let mut previous: Option<usize> = None;
                while let Some(index) = next {
                    let following = nodes[index].lookup_next.get();
                    if nodes.read(index).owner == pid {
                        if let Some(previous) = previous { nodes[previous].lookup_next.set(following); }
                        else { table.buckets[bucket] = following; }
                        nodes[index].lookup_next.set(Link::new(None));
                        table.len -= 1;
                    } else { previous = Some(index); }
                    next = following.get();
                }
            }
        }
        self.owners.remove(pid);
        self.unaligned.remove(pid);
        self.extents.remove(pid);
    }

    // A missing or discarded index stays absent throughout a batch for
    // the same owner. Only index_owner can build it again.
    fn insert(&mut self, nodes: &Nodes, index: usize) -> bool {
        #[cfg(test)]
        { self.insert_probes += 1; }
        let node = nodes.read(index);
        let pid = node.owner;
        let Some(count) = self.owners.get(pid) else { return false; };
        if node_is_unaligned(&node) && self.unaligned.get(pid).is_none()
            && self.unaligned.try_reserve(1).is_err() {
            self.drop_owner(nodes, pid);
            return false;
        }
        if node.allocation.page_count != 1 && self.extents.get(pid).is_none()
            && self.extents.try_reserve(1).is_err()
        {
            self.drop_owner(nodes, pid);
            return false;
        }
        if self.insert_raw(nodes, index).is_err() {
            // Optional acceleration must not limit ownership or leak a
            // partially indexed owner after a failed bucket allocation.
            self.drop_owner(nodes, pid);
            return false;
        }
        self.owners.insert(pid, count + 1);
        if node_is_unaligned(&node) {
            self.unaligned.update(pid, |count| count.unwrap_or(0) + 1);
        }
        if node.allocation.page_count != 1 {
            self.extents.update(pid, |count| count.unwrap_or(0) + 1);
        }
        true
    }

    // Unlink just the bucket entry. A rekey of a single aligned page
    // preserves the owner count, extent count and alignment.
    fn remove_raw(&mut self, nodes: &Nodes, index: usize) {
        let node = nodes.read(index);
        let hash = Self::hash(node.owner, node.allocation.base_va, node.allocation.page_count);
        let table = &mut self.partitions[Self::partition(hash)];
        let bucket = hash & (table.buckets.len() - 1);
        let mut next = table.buckets[bucket].get();
        let mut previous: Option<usize> = None;
        while let Some(found) = next {
            let following = nodes[found].lookup_next.get();
            if found == index {
                if let Some(previous) = previous {
                    nodes[previous].lookup_next.set(following);
                } else {
                    table.buckets[bucket] = following;
                }
                nodes[index].lookup_next.set(Link::new(None));
                table.len -= 1;
                if node.allocation.page_count != 1 {
                    if let Some(i) = self.extent_nodes.iter().position(|&slot| slot == index) {
                        self.extent_nodes.swap_remove(i);
                    }
                }
                return;
            }
            previous = Some(found);
            next = following.get();
        }
        panic!("missing physical lookup record");
    }

    fn remove(&mut self, nodes: &Nodes, index: usize) {
        let node = nodes.read(index);
        let Some(count) = self.owners.get(node.owner) else { return; };
        self.remove_raw(nodes, index);
        if node_is_unaligned(&node) {
            let unaligned = self.unaligned.get(node.owner).unwrap();
            if unaligned == 1 { self.unaligned.remove(node.owner); }
            else { self.unaligned.insert(node.owner, unaligned - 1); }
        }
        if node.allocation.page_count != 1 {
            let extents = self.extents.get(node.owner).unwrap();
            if extents == 1 {
                self.extents.remove(node.owner);
            } else {
                self.extents.insert(node.owner, extents - 1);
            }
        }
        if count == 1 { self.owners.remove(node.owner); }
        else { self.owners.insert(node.owner, count - 1); }
    }
}

fn allocation_end(row: ProcessPhysicalAllocation) -> Option<usize> {
    row.page_count.checked_mul(super::USER_PAGE_SIZE)
        .and_then(|bytes| row.base_va.checked_add(bytes))
}

fn node_is_unaligned(node: &Node) -> bool {
    node.allocation.page_count == 1
        && node.allocation.base_va & (super::USER_PAGE_SIZE - 1) != 0
}

/// Request-local, allocation-free range plan over an already complete exact
/// index. Unique keys are preflighted before returning any records; duplicates
/// preserve the original newest-first chain and stable-dedup path instead.
/// The immutable ownership borrow prevents record changes during either pass.
/// Do not pin a RefCell borrow across yields: another read-only query may
/// activate/rehash an unrelated owner's optional index between two records.
struct IndexedPageWalk<'a> {
    allocations: &'a PhysicalAllocations,
    pid: usize,
    start: usize,
    remaining: usize,
}

impl Iterator for IndexedPageWalk<'_> {
    type Item = (usize, ProcessPhysicalAllocation);

    fn next(&mut self) -> Option<Self::Item> {
        let lookup = self.allocations.lookup.borrow();
        while self.remaining != 0 {
            self.remaining -= 1;
            let va = self.start + self.remaining * super::USER_PAGE_SIZE;
            let index = self.allocations.unique_position(&lookup,
                AllocationState::Active, self.pid, va, 1)
                .expect("unique range preflight under immutable borrow");
            if let Some(index) = index {
                return Some((index, self.allocations.nodes.read(index).allocation));
            }
        }
        None
    }
}

/// Two conservative intervals retain a large gap between an application's
/// low image/stack, growing mmap arena and high interpreter. They summarize
/// addresses only, never the presence, identity or ownership of a page.
#[derive(Clone, Copy)]
struct PageBounds {
    low: u32,
    high: u32,
    upper_low: u32,
    upper_high: u32,
}

impl PageBounds {
    const EMPTY: Self = Self { low: u32::MAX, high: 0, upper_low: u32::MAX, upper_high: 0 };

    // Preserve page resolution in the low 8 TiB. Use 32-page buckets above
    // that, saturating for addresses beyond the last bucket. This monotone
    // projection can only add candidates to a range probe. The ownership
    // chain still checks the exact byte address, including unaligned rows.
    #[inline]
    fn key(va: usize) -> u32 {
        const SPLIT: usize = 1 << 31;
        let page = va / super::USER_PAGE_SIZE;
        if page < SPLIT {
            page as u32
        } else {
            u32::try_from(SPLIT + (page - SPLIT) / 32).unwrap_or(u32::MAX)
        }
    }

    fn include(&mut self, va: usize) {
        let va = Self::key(va);
        if self.low > self.high {
            self.low = va; self.high = va;
        } else if self.upper_low > self.upper_high {
            if va < self.low {
                self.upper_low = self.low; self.upper_high = self.high;
                self.low = va; self.high = va;
            } else if va > self.high {
                self.upper_low = va; self.upper_high = va;
            }
        } else if va < self.low {
            if self.low - va > self.upper_low - self.high {
                self.upper_low = self.low;
                self.low = va; self.high = va;
            } else { self.low = va; }
        } else if va > self.upper_high {
            if va - self.upper_high > self.upper_low - self.high {
                self.high = self.upper_high;
                self.upper_low = va; self.upper_high = va;
            } else { self.upper_high = va; }
        } else if va > self.high && va < self.upper_low {
            if va - self.high <= self.upper_low - va { self.high = va; }
            else { self.upper_low = va; }
        }
    }

    fn intersects(self, start: usize, end: usize) -> bool {
        if start >= end { return false; }
        let first = Self::key(start);
        let last = Self::key(end - 1);
        (self.low <= self.high && self.low <= last && self.high >= first)
            || (self.upper_low <= self.upper_high && self.upper_low <= last && self.upper_high >= first)
    }
}

const REFERENCE_PARTITION_BITS: u32 = 4;
const REFERENCE_PARTITIONS: usize = 1 << REFERENCE_PARTITION_BITS;

/// Count active and deferred owners together without resizing the entire index.
/// High hash bits select a partition; its open-addressed index uses low bits.
#[derive(Default)]
struct ReferenceCounts {
    partitions: [Index<(usize, usize)>; REFERENCE_PARTITIONS],
    pages: PageCounts,
}

// Request-local location: valid only until this reference index is mutated.
struct ReferenceEntry {
    location: ReferenceLocation,
    count: usize,
}

enum ReferenceLocation {
    Extent { partition: usize, slot: usize },
    Page { word: usize, offset: usize },
}

impl ReferenceCounts {
    fn partition(key: (usize, usize)) -> usize {
        key.hash() >> (usize::BITS - REFERENCE_PARTITION_BITS)
    }

    fn get(&self, key: (usize, usize)) -> Option<usize> {
        if PAGE_WORD_COUNTS && key.1 == 1 { return self.pages.get(key.0); }
        self.partitions[Self::partition(key)].get(key)
    }

    #[cfg(test)]
    fn insert(&mut self, key: (usize, usize), count: usize) {
        if PAGE_WORD_COUNTS && key.1 == 1 { self.pages.insert(key.0, count); return; }
        self.partitions[Self::partition(key)].insert(key, count);
    }

    fn increment(&mut self, key: (usize, usize)) {
        if PAGE_WORD_COUNTS && key.1 == 1 { self.pages.increment(key.0); return; }
        self.partitions[Self::partition(key)].update(key, |count| count.unwrap_or(0) + 1);
    }

    fn remove(&mut self, key: (usize, usize)) -> Option<usize> {
        if PAGE_WORD_COUNTS && key.1 == 1 { return self.pages.remove(key.0); }
        self.partitions[Self::partition(key)].remove(key)
    }

    fn entry(&self, key: (usize, usize)) -> ReferenceEntry {
        if PAGE_WORD_COUNTS && key.1 == 1 {
            let (word, offset, count) = self.pages.entry(key.0);
            return ReferenceEntry { location: ReferenceLocation::Page { word, offset }, count };
        }
        let partition = Self::partition(key);
        let index = &self.partitions[partition];
        let slot = index.locate(key).expect("registered physical allocation");
        ReferenceEntry { location: ReferenceLocation::Extent { partition, slot }, count: index.slots[slot].unwrap().1 }
    }

    fn retire(&mut self, entry: ReferenceEntry) {
        match entry.location {
            ReferenceLocation::Page { word, offset } => self.pages.retire(word, offset, entry.count),
            ReferenceLocation::Extent { partition, slot } => {
                let index = &mut self.partitions[partition];
                if entry.count == 1 { index.remove_at(slot); }
                else { index.slots[slot].as_mut().unwrap().1 = entry.count - 1; }
            }
        }
    }
}

impl PhysicalAllocations {
    #[cfg(test)]
    pub(super) fn take_range_visits(&self) -> usize { self.range_visits.replace(0) }

    #[cfg(test)]
    pub(super) fn take_point_visits(&self) -> usize { self.point_visits.replace(0) }

    /// Canonicalize a uniquely owned extent before installing page aliases.
    /// Reserve all metadata first: an allocation failure must leave its single
    /// whole-extent reference intact. No physical memory is released here.
    pub(super) fn split_unique_extent(
        &mut self,
        pid: usize,
        allocation: ProcessPhysicalAllocation,
    ) -> Result<(), ()> {
        let pages = allocation.page_count;
        if pages == 0
            || allocation.base_va % super::USER_PAGE_SIZE != 0
            || pages
                .checked_mul(super::USER_PAGE_SIZE)
                .and_then(|bytes| allocation.base_va.checked_add(bytes))
                .is_none()
            || allocation.start_slot.checked_add(pages).is_none()
            || allocation.base_page.checked_add(pages).is_none()
            || self.find(AllocationState::Active, pid, allocation.base_va, pages)
                != Some(allocation)
            || self.count(allocation) != 1
        {
            return Err(());
        }
        if pages == 1 {
            return Ok(());
        }
        let mut additional = [0usize; REFERENCE_PARTITIONS];
        for offset in 0..pages {
            let key = (allocation.base_page + offset, 1);
            if self.references.get(key).is_some() {
                return Err(());
            }
            if !PAGE_WORD_COUNTS { additional[ReferenceCounts::partition(key)] += 1; }
        }
        self.nodes.try_reserve(pages - 1)?;
        self.nodes.prepare_reuse(self.free, pages - 1)?;
        if PAGE_WORD_COUNTS {
            self.references.pages.reserve_range(allocation.base_page, pages)?;
        } else {
            for (partition, count) in self.references.partitions.iter_mut().zip(additional) {
                partition.try_reserve(count)?;
            }
        }
        // The existing active PID index already has capacity for this owner.
        // Request-local PhysicalPageReference handles must not survive this
        // rewrite; callers collect their page references after canonicalizing.
        self.take(AllocationState::Active, pid, allocation.base_va, pages)
            .ok_or(())?;
        let nodes = &mut self.nodes;
        let free = &mut self.free;
        let references = &mut self.references;
        let lookup = self.lookup.get_mut();
        // All node/reference capacity was reserved before removing the extent.
        // Build the same newest-first chain without re-searching/publishing its
        // PID head for every page. No fallible work or external callback follows.
        self.active.update(pid, |mut head| {
            let mut indexed = true;
            for offset in 0..pages {
                let page = ProcessPhysicalAllocation {
                    base_va: allocation.base_va + offset * super::USER_PAGE_SIZE,
                    start_slot: allocation.start_slot + offset,
                    base_page: allocation.base_page + offset,
                    page_count: 1,
                    owns_frame_cap: allocation.owns_frame_cap,
                };
                references.increment(Self::key(page));
                let index = Self::push_node(nodes, free, AllocationState::Active, pid, page, head);
                if indexed { indexed = lookup.insert(nodes, index); }
                head = Some(index);
            }
            head.unwrap()
        });
        Ok(())
    }

    /// Move this owner's complete active chain without changing references or
    /// allocating replacement records. Deferred tails may already own aliases.
    pub(super) fn defer_all(&mut self, pid: usize) {
        let Some(head) = self.active.remove(pid) else {
            return;
        };
        let mut tail = head;
        self.nodes[tail].state = AllocationState::Deferred;
        while let Some(next) = self.nodes[tail].next.get() {
            tail = next;
            self.nodes[tail].state = AllocationState::Deferred;
        }
        self.nodes[tail].next = Link::new(self.deferred.get(pid));
        if let Some(next) = self.nodes[tail].next.get() {
            self.nodes[next].previous = Link::new(Some(tail));
        }
        self.deferred.insert(pid, head);
    }

    pub(super) fn page_references(
        &self,
        pid: usize,
        start: usize,
        end: usize,
    ) -> Vec<PhysicalPageReference> {
        self.page_references_reserved(pid, start, end, 0)
    }

    pub(super) fn page_references_reserved(
        &self, pid: usize, start: usize, end: usize, capacity: usize,
    ) -> Vec<PhysicalPageReference> {
        page_snapshot(self.page_reference_walk(pid, start, end), capacity,
            |reference| reference.allocation.base_va)
    }

    /// Active records, borrowed only for this metadata walk. The indexed path
    /// returns unique descending VAs; ambiguous keys retain newest chain order.
    /// Consumers must not infer VA order or uniqueness without checking it.
    pub(super) fn page_reference_walk(
        &self, pid: usize, start: usize, end: usize,
    ) -> impl Iterator<Item = PhysicalPageReference> + '_ {
        let mut indexed = if option_env!("NANAMI_INDEXED_PAGE_RANGES") == Some("0") {
            None
        } else { self.indexed_page_walk(pid, start, end) };
        let mut linear = self.page_nodes_in_range(pid, start, end);
        core::iter::from_fn(move || {
            if let Some(walk) = &mut indexed { walk.next() }
            else { linear.next() }
        })
            .map(move |(index, allocation)| PhysicalPageReference { allocation, owner: pid, index })
    }

    pub(super) fn replace_backing(
        &mut self,
        reference: PhysicalPageReference,
        replacement: ProcessPhysicalAllocation,
    ) -> Option<bool> {
        let old = self.nodes.get(reference.index)?.allocation;
        let head = self.deferred.get(reference.owner)?;
        if old != reference.allocation
            || self.nodes.read(head).allocation != replacement
            || old.base_va != replacement.base_va
            || old.page_count != 1
            || replacement.page_count != 1
        {
            return None;
        }
        // Swap list ownership, then retire the old backing's now-head deferred
        // record. Both physical reference totals remain correct throughout.
        self.nodes[reference.index].set_backing(replacement);
        self.nodes[head].set_backing(old);
        self.take(AllocationState::Deferred, reference.owner, old.base_va, 1)
            .map(|(_, last)| last)
    }

    fn heads(&self, state: AllocationState) -> &Index<usize> {
        match state {
            AllocationState::Active => &self.active,
            AllocationState::Deferred => &self.deferred,
        }
    }

    fn heads_mut(&mut self, state: AllocationState) -> &mut Index<usize> {
        match state {
            AllocationState::Active => &mut self.active,
            AllocationState::Deferred => &mut self.deferred,
        }
    }

    pub(super) fn insert(
        &mut self,
        state: AllocationState,
        pid: usize,
        allocation: ProcessPhysicalAllocation,
    ) {
        self.insert_many(state, pid, core::iter::once(allocation));
    }

    pub(super) fn insert_many(
        &mut self,
        state: AllocationState,
        pid: usize,
        mut allocations: impl Iterator<Item = ProcessPhysicalAllocation>,
    ) {
        let Some(first) = allocations.next() else { return; };
        self.invalidate_vacancy(pid);
        let heads = match state {
            AllocationState::Active => &mut self.active,
            AllocationState::Deferred => &mut self.deferred,
        };
        let references = &mut self.references;
        let nodes = &mut self.nodes;
        let free = &mut self.free;
        let lookup = self.lookup.get_mut();
        // The head remains borrowed while the disjoint references and nodes
        // change. Preserve per-page reference counts and prepend order.
        heads.update(pid, |previous| {
            references.increment(Self::key(first));
            let mut head = Self::push_node(nodes, free, state, pid, first, previous);
            let mut indexed = lookup.insert(nodes, head);
            for allocation in allocations {
                references.increment(Self::key(allocation));
                head = Self::push_node(nodes, free, state, pid, allocation, Some(head));
                if indexed { indexed = lookup.insert(nodes, head); }
            }
            head
        });
    }

    fn push_node(
        nodes: &mut Nodes, free: &mut Option<usize>, state: AllocationState, pid: usize,
        allocation: ProcessPhysicalAllocation, previous: Option<usize>,
    ) -> usize {
        let mut node = Node { allocation, next: Link::new(previous), previous: Link::new(None), pages: PageBounds::EMPTY,
            lookup_next: Link::new(None), owner: pid, state, unmapped: false };
        if matches!(state, AllocationState::Active) {
            if let Some(next) = previous { node.pages = nodes[next].pages; }
            if allocation.page_count == 1 { node.pages.include(allocation.base_va); }
        }
        let index = if let Some(index) = *free {
            *free = nodes[index].next.get();
            nodes.replace(index, node);
            index
        } else {
            nodes.push(node);
            nodes.len() - 1
        };
        if let Some(previous) = previous {
            nodes[previous].previous = Link::new(Some(index));
        }
        index
    }

    pub(super) fn for_pid(
        &self,
        state: AllocationState,
        pid: usize,
    ) -> impl Iterator<Item = ProcessPhysicalAllocation> + '_ {
        let mut next = self.heads(state).get(pid);
        core::iter::from_fn(move || {
            let node = self.nodes.read(next?);
            next = node.next.get();
            Some(node.allocation)
        })
    }

    /// Complete ownership, not just page-table records. Small page-grid queries
    /// reuse the optional exact-key index without allocating a copied snapshot.
    /// Unaligned pages and incomplete extent lists require a full walk. Remember the
    /// surrounding gap only after both lists have been checked to the end.
    /// This lets consecutive device-page grants share one RAM absence check.
    pub(super) fn ownership_overlaps(&self, pid: usize, start: usize, end: usize) -> bool {
        if start < end && self.vacant.get().is_some_and(|gap|
            gap.owner == pid && gap.start <= start && end <= gap.end)
        {
            return false;
        }
        if let Some(overlaps) = self.indexed_ownership_overlap(pid, start, end) {
            return overlaps;
        }
        let mut inspected = 0;
        let mut gap = VacantRange { owner: pid, start: 0, end: usize::MAX };
        for state in [AllocationState::Active, AllocationState::Deferred] {
            for allocation in self.for_pid(state, pid) {
                #[cfg(test)]
                self.range_visits.set(self.range_visits.get() + 1);
                let Some(stop) = allocation_end(allocation) else { return true; };
                if stop <= start {
                    gap.start = gap.start.max(stop);
                } else if allocation.base_va >= end {
                    gap.end = gap.end.min(allocation.base_va);
                } else {
                    return true;
                }
                inspected += 1;
                if inspected == LOOKUP_SCAN_THRESHOLD && self.index_owner(pid) {
                    if let Some(overlaps) = self.indexed_ownership_overlap(pid, start, end) {
                        return overlaps;
                    }
                }
            }
        }
        if start < end && inspected >= LOOKUP_SCAN_THRESHOLD {
            self.vacant.set(Some(gap));
        }
        false
    }

    fn invalidate_vacancy(&mut self, pid: usize) {
        if self.vacant.get().is_some_and(|gap| gap.owner == pid) {
            self.vacant.set(None);
        }
    }

    fn indexed_ownership_overlap(&self, pid: usize, start: usize, end: usize) -> Option<bool> {
        if start >= end || (start | end) & (super::USER_PAGE_SIZE - 1) != 0 {
            return None;
        }
        let count = (end - start) / super::USER_PAGE_SIZE;
        // A large first touch also checks retained ownership. Bound work
        // to the 512 requested pages once the owner outgrows that range.
        if count > 512 { return None; }
        let lookup = self.lookup.borrow();
        let rows = lookup.owners.get(pid)?;
        if count > SMALL_INDEXED_RANGE_PAGES && count > rows / 2 { return None; }
        if lookup.unaligned.get(pid).is_some() { return None; }
        if lookup.extents_overlap(&self.nodes, pid, start, end)? { return Some(true); }
        for offset in 0..count {
            let va = start + offset * super::USER_PAGE_SIZE;
            for state in [AllocationState::Active, AllocationState::Deferred] {
                match self.unique_position(&lookup, state, pid, va, 1) {
                    Ok(None) => {}
                    // Duplicate keys are occupied too, never an empty proof.
                    Ok(Some(_)) | Err(()) => return Some(true),
                }
            }
        }
        Some(false)
    }

    pub(super) fn note_snapshot_fault(&mut self, page: usize) {
        if PAGE_WORD_COUNTS { self.references.pages.note_fault(page); }
    }

    pub(super) fn snapshot_word_touched(&self, first: usize) -> bool {
        PAGE_WORD_COUNTS && self.references.pages.touched_word(first)
    }

    pub(super) fn snapshot_word_repeated(&self, first: usize) -> bool {
        PAGE_WORD_COUNTS && self.references.pages.repeated_word(first)
    }

    pub(super) fn count(&self, allocation: ProcessPhysicalAllocation) -> usize {
        self.references.get(Self::key(allocation)).unwrap_or(0)
    }

    fn page_nodes_in_range(
        &self, pid: usize, start: usize, end: usize,
    ) -> impl Iterator<Item = (usize, ProcessPhysicalAllocation)> + '_ {
        let mut next = if start < end { self.active.get(pid) } else { None };
        core::iter::from_fn(move || loop {
            let index = next?;
            let node = self.nodes.read(index);
            #[cfg(test)]
            self.range_visits.set(self.range_visits.get() + 1);
            if !node.pages.intersects(start, end) {
                next = None;
                return None;
            }
            next = node.next.get();
            let allocation = node.allocation;
            if allocation.page_count == 1 && allocation.base_va >= start && allocation.base_va < end {
                return Some((index, allocation));
            }
        })
    }

    pub(super) fn pages_in_range(
        &self, pid: usize, start: usize, end: usize,
    ) -> impl Iterator<Item = ProcessPhysicalAllocation> + '_ {
        self.page_nodes_in_range(pid, start, end).map(|(_, allocation)| allocation)
    }

    /// Snapshot RAM whose final references all belong to this retirement stage.
    /// Do not decrement ownership before the caller has released the resource.
    pub(super) fn releasable(
        &self,
        state: AllocationState,
        pid: usize,
    ) -> Vec<ProcessPhysicalAllocation> {
        let mut ready = Vec::new();
        let mut aliases = Vec::new();
        for allocation in self.for_pid(state, pid) {
            if self.count(allocation) == 1 {
                ready.push(allocation);
            } else {
                aliases.push(allocation);
            }
        }
        // Ordinary private pages never allocate this second buffer or sort.
        // Group aliases only on the exceptional shared-physical-range path.
        aliases.sort_unstable_by_key(|allocation| {
            (
                Self::key(*allocation),
                allocation.base_va,
                allocation.start_slot,
            )
        });
        for group in aliases.chunk_by(|a, b| Self::key(*a) == Self::key(*b)) {
            // Every alias already had count != 1 in the immutable pass above.
            // A singleton therefore cannot contain all remaining references;
            // only multi-alias groups need another exact count lookup.
            if group.len() > 1 && group.len() == self.count(group[0]) {
                ready.push(group[0]);
            }
        }
        ready
    }

    fn index_owner(&self, pid: usize) -> bool {
        let mut lookup = self.lookup.borrow_mut();
        if lookup.owners.get(pid).is_some() { return true; }
        if lookup.owners.try_reserve(1).is_err() { return false; }
        if lookup.unaligned.try_reserve(1).is_err() { return false; }
        if lookup.extents.try_reserve(1).is_err() { return false; }
        let mut additional = [0usize; REFERENCE_PARTITIONS];
        let mut count = 0;
        let mut unaligned = 0;
        let mut extents = 0;
        for state in [AllocationState::Active, AllocationState::Deferred] {
            for allocation in self.for_pid(state, pid) {
                let hash = AllocationLookup::hash(pid, allocation.base_va, allocation.page_count);
                additional[AllocationLookup::partition(hash)] += 1;
                count += 1;
                if allocation.page_count == 1
                    && allocation.base_va & (super::USER_PAGE_SIZE - 1) != 0
                { unaligned += 1; }
                if allocation.page_count != 1 {
                    extents += 1;
                }
                #[cfg(test)]
                self.point_visits.set(self.point_visits.get() + 1);
            }
        }
        if count == 0 { return true; }
        for (partition, additional) in additional.into_iter().enumerate() {
            if lookup.try_reserve(&self.nodes, partition, additional).is_err() { return false; }
        }
        // Storage needed for exact keys is reserved before publishing links.
        // Extent hints are best effort and can be discarded independently.
        // Both ownership states stay indexed across deferral/backing changes.
        for state in [AllocationState::Active, AllocationState::Deferred] {
            let mut next = self.heads(state).get(pid);
            while let Some(index) = next {
                lookup.insert_raw(&self.nodes, index).expect("reserved lookup capacity");
                #[cfg(test)]
                self.point_visits.set(self.point_visits.get() + 1);
                next = self.nodes[index].next.get();
            }
        }
        lookup.owners.insert(pid, count);
        if unaligned != 0 { lookup.unaligned.insert(pid, unaligned); }
        if extents != 0 { lookup.extents.insert(pid, extents); }
        true
    }

    pub(super) fn find(&self, state: AllocationState, pid: usize, base: usize, pages: usize)
        -> Option<ProcessPhysicalAllocation> {
        if self.lookup.borrow().owners.get(pid).is_some() {
            return self.find_indexed(state, pid, base, pages);
        }
        let mut next = self.heads(state).get(pid);
        let mut inspected = 0;
        let mut result = None;
        while let Some(index) = next {
            let node = self.nodes.read(index);
            #[cfg(test)]
            self.point_visits.set(self.point_visits.get() + 1);
            inspected += 1;
            if node.allocation.base_va == base && node.allocation.page_count == pages {
                result = Some(node.allocation);
                break;
            }
            next = node.next.get();
            if inspected == LOOKUP_SCAN_THRESHOLD && next.is_some() && self.index_owner(pid) {
                return self.find_indexed(state, pid, base, pages);
            }
        }
        // Probing all pages of a split DMA grant can walk the same owner
        // quadratically without ever crossing the single-walk threshold.
        // Charge long active page hits as well as misses on untouched RAM.
        // Switching owners or reusing a PID can only change when we index.
        if state == AllocationState::Active && pages == 1
            && inspected > SMALL_INDEXED_RANGE_PAGES && inspected <= LOOKUP_SCAN_THRESHOLD
        {
            let (owner, work) = self.page_probe_work.get();
            let work = if owner == pid { work + inspected } else { inspected };
            if work >= PAGE_PROBE_WORK_THRESHOLD {
                self.page_probe_work.set((pid, 0));
                // The completed walk is authoritative even if allocation fails.
                self.index_owner(pid);
            } else {
                self.page_probe_work.set((pid, work));
            }
        }
        result
    }

    fn find_indexed(
        &self,
        state: AllocationState,
        pid: usize,
        base_va: usize,
        page_count: usize,
    ) -> Option<ProcessPhysicalAllocation> {
        match self.find_unique(state, pid, base_va, page_count) {
            Ok(found) => found,
            // Overlapping duplicate keys keep newest-in-chain semantics,
            // including bulk deferral and bucket rehashes.
            Err(()) => self.for_pid(state, pid).find(|allocation| {
                #[cfg(test)]
                self.point_visits.set(self.point_visits.get() + 1);
                allocation.base_va == base_va && allocation.page_count == page_count
            }),
        }
    }

    /// Decline ambiguous keys without silently dropping duplicate references.
    fn find_unique(
        &self, state: AllocationState, pid: usize, base_va: usize, page_count: usize,
    ) -> Result<Option<ProcessPhysicalAllocation>, ()> {
        let lookup = self.lookup.borrow();
        self.find_unique_in(&lookup, state, pid, base_va, page_count)
    }

    /// Prefer exact probes only when the bounded query is small relative to
    /// the owner. Large/sparse address spans must not enumerate a huge hole.
    fn indexed_page_walk(&self, pid: usize, start: usize, end: usize)
        -> Option<IndexedPageWalk<'_>> {
        if start & (super::USER_PAGE_SIZE - 1) != 0 { return None; }
        let count = end.checked_sub(start)?.checked_add(super::USER_PAGE_SIZE - 1)?
            / super::USER_PAGE_SIZE;
        let lookup = self.lookup.borrow();
        let rows = lookup.owners.get(pid)?;
        if rows < LOOKUP_SCAN_THRESHOLD || lookup.unaligned.get(pid).is_some()
            || count > (rows / 4).max(SMALL_INDEXED_RANGE_PAGES).min(65536)
        { return None; }
        // The conservative suffix bounds can prove an entirely disjoint range
        // without probing individual empty addresses.
        let count = if self.active.get(pid).is_none_or(|head|
            !self.nodes[head].pages.intersects(start, end)) { 0 } else { count };
        for offset in 0..count {
            let va = start.checked_add(offset.checked_mul(super::USER_PAGE_SIZE)?)?;
            self.unique_position(&lookup, AllocationState::Active, pid, va, 1).ok()?;
        }
        Some(IndexedPageWalk { allocations: self, pid, start, remaining: count })
    }

    /// Large anonymous faults prepend freshly backed pages. If the newest
    /// references cover the entire query in descending order, the remaining
    /// suffix bounds can prove there are no duplicates or other pages to
    /// collect. Abort on the first unrelated record, even for sparse spans.
    pub(super) fn recent_page_snapshot(
        &self, pid: usize, start: usize, end: usize,
    ) -> Option<Vec<ProcessPhysicalAllocation>> {
        let bytes = end.checked_sub(start)?;
        if bytes <= SMALL_INDEXED_RANGE_PAGES * super::USER_PAGE_SIZE
            || bytes > 512 * super::USER_PAGE_SIZE
            || (start | end) % super::USER_PAGE_SIZE != 0
        { return None; }
        let mut next = self.active.get(pid);
        let mut previous = end;
        let mut pages = Vec::new();
        while let Some(index) = next {
            let node = self.nodes.read(index);
            if !node.pages.intersects(start, end) { break; }
            let page = node.allocation;
            if !Self::page_in_range(page, start, previous) { return None; }
            if pages.is_empty() && page.base_va == end - super::USER_PAGE_SIZE {
                pages.try_reserve_exact(bytes / super::USER_PAGE_SIZE).ok()?;
            }
            pages.try_reserve(1).ok()?;
            pages.push(page);
            previous = page.base_va;
            next = node.next.get();
        }
        pages.reverse();
        Some(pages)
    }

    /// Collect an address-ordered snapshot without scanning unrelated records.
    /// No new persistent index is built. Ambiguity, excessive query cost or an
    /// optional output allocation failure retains the original complete walk.
    pub(super) fn small_indexed_pages(
        &self, pid: usize, start: usize, end: usize, limit: usize,
    ) -> Option<Vec<ProcessPhysicalAllocation>> {
        // The comparison switch retains the previously existing <=64-page
        // shortcut; only the newly extended query paths are disabled.
        if option_env!("NANAMI_INDEXED_PAGE_RANGES") == Some("0")
            && end.checked_sub(start)?.checked_add(super::USER_PAGE_SIZE - 1)?
                / super::USER_PAGE_SIZE > SMALL_INDEXED_RANGE_PAGES { return None; }
        let walk = self.indexed_page_walk(pid, start, end)?;
        let capacity = walk.remaining.min(limit);
        let mut pages = Vec::new();
        for (_, page) in walk {
            if pages.len() == capacity { return None; }
            if pages.is_empty() { pages.try_reserve_exact(capacity).ok()?; }
            pages.push(page);
        }
        pages.reverse();
        Some(pages)
    }

    fn find_unique_in(
        &self, lookup: &AllocationLookup, state: AllocationState,
        pid: usize, base_va: usize, page_count: usize,
    ) -> Result<Option<ProcessPhysicalAllocation>, ()> {
        self.unique_position(lookup, state, pid, base_va, page_count)
            .map(|index| index.map(|index| self.nodes.read(index).allocation))
    }

    fn unique_position(
        &self, lookup: &AllocationLookup, state: AllocationState,
        pid: usize, base_va: usize, page_count: usize,
    ) -> Result<Option<usize>, ()> {
        let hash = AllocationLookup::hash(pid, base_va, page_count);
        let table = &lookup.partitions[AllocationLookup::partition(hash)];
        if table.buckets.is_empty() {
            return Ok(None);
        }
        let mut next = table.buckets[hash & (table.buckets.len() - 1)].get();
        let mut found = None;
        while let Some(index) = next {
            let node = self.nodes.read(index);
            #[cfg(test)]
            self.point_visits.set(self.point_visits.get() + 1);
            next = node.lookup_next.get();
            if node.owner == pid && node.state == state
                && node.allocation.base_va == base_va && node.allocation.page_count == page_count
            {
                if found.is_some() {
                    return Err(());
                }
                found = Some(index);
            }
        }
        Ok(found)
    }

    pub(super) fn take(
        &mut self,
        state: AllocationState,
        pid: usize,
        base_va: usize,
        page_count: usize,
    ) -> Option<(ProcessPhysicalAllocation, bool)> {
        let index = self.detach(state, pid, base_va, page_count, false)?;
        Some(self.recycle(index))
    }

    #[cfg(test)]
    fn take_unique_deferred(
        &mut self, pid: usize, base_va: usize, page_count: usize,
    ) -> Option<ProcessPhysicalAllocation> {
        self.take_unique_deferred_with_state(pid, base_va, page_count).map(|(a, _)| a)
    }

    pub(super) fn take_unique_deferred_with_state(
        &mut self, pid: usize, base_va: usize, page_count: usize,
    ) -> Option<(ProcessPhysicalAllocation, bool)> {
        let index = self.detach(AllocationState::Deferred, pid, base_va, page_count, true)?;
        let unmapped = self.nodes[index].unmapped;
        Some((self.recycle(index).0, unmapped))
    }

    /// Whole releases prepend the pages in increasing address order. Check
    /// only the newest run and leave a partial or shared run untouched.
    pub(super) fn rebind_unmapped_pool_run<T>(
        &mut self, pid: usize, pages: usize, base: usize, slot: usize,
        ready: impl FnOnce(usize) -> Option<T>,
    ) -> Option<(usize, T)> {
        let head = self.deferred.get(pid)?;
        let first = self.nodes.read(head).allocation;
        if pages == 0 || first.page_count != 1 || first.owns_frame_cap { return None; }
        let backing = ready(first.base_page)?;
        if (base | first.base_va) % super::USER_PAGE_SIZE != 0 { return None; }
        base.checked_add(pages.checked_mul(super::USER_PAGE_SIZE)?)?;
        slot.checked_add(pages)?;
        if PAGE_WORD_COUNTS && !self.references.pages.exclusive_words(first.base_page, pages) {
            return None;
        }
        let mut next = Some(head);
        for i in 0..pages {
            let node = self.nodes.read(next?);
            let allocation = node.allocation;
            if !node.unmapped || node.owner != pid || node.state != AllocationState::Deferred
                || allocation.owns_frame_cap || allocation.page_count != 1
                || allocation.base_page != first.base_page.checked_add(i)?
                || allocation.start_slot != first.start_slot.checked_add(i)?
                || allocation.base_va != first.base_va.checked_add(i.checked_mul(super::USER_PAGE_SIZE)?)?
                || (!PAGE_WORD_COUNTS && self.count(allocation) != 1)
            {
                return None;
            }
            self.nodes.prepare_edit(next?).ok()?;
            next = node.next.get();
        }
        if self.active.get(pid).is_none() { self.active.try_reserve(1).ok()?; }
        self.invalidate_vacancy(pid);
        // Move the nodes to the active list in the same order as a fresh
        // insertion. Physical references stay live throughout the transfer.
        // Only the optional VA index needs rekeying. It can drop its own
        // acceleration on allocation failure without affecting ownership.
        if let Some(rest) = next {
            self.nodes[rest].previous = Link::new(None);
            self.deferred.insert(pid, rest);
        } else {
            self.deferred.remove(pid);
        }
        let mut current = Some(head);
        let mut active = self.active.get(pid);
        let mut bounds = active.map_or(PageBounds::EMPTY, |i| self.nodes[i].pages);
        let lookup = self.lookup.get_mut();
        let mut indexed = lookup.owners.get(pid).is_some();
        for i in 0..pages {
            let index = current.unwrap();
            if indexed { lookup.remove_raw(&self.nodes, index); }
            if let Some(old) = active { self.nodes[old].previous = Link::new(Some(index)); }
            let node = &mut self.nodes[index];
            current = node.next.get();
            node.previous = Link::new(None);
            node.next = Link::new(active);
            node.state = AllocationState::Active;
            node.unmapped = false;
            let va = base + i * super::USER_PAGE_SIZE;
            bounds.include(va);
            node.pages = bounds;
            self.nodes.rebind(index, va, slot + i);
            if indexed && lookup.insert_raw(&self.nodes, index).is_err() {
                lookup.drop_owner(&self.nodes, pid);
                indexed = false;
            }
            active = Some(index);
        }
        self.active.insert(pid, active.unwrap());
        Some((first.start_slot, backing))
    }

    /// Keep both list position and RAM reference until release succeeds.
    pub(super) fn try_take<E>(
        &mut self, state: AllocationState, pid: usize, base: usize, pages: usize,
        release: impl FnOnce(ProcessPhysicalAllocation, bool) -> Result<(), E>,
    ) -> Result<Option<ProcessPhysicalAllocation>, E> {
        let Some(index) = self.position(state, pid, base, pages) else { return Ok(None); };
        let allocation = self.nodes.read(index).allocation;
        let reference = self.references.entry(Self::key(allocation));
        release(allocation, reference.count == 1)?;
        self.unlink(index);
        self.recycle_reference(index, reference);
        Ok(Some(allocation))
    }

    /// A deferred entry alone is insufficient. Exec and failed cleanup can
    /// retain RAM without an acknowledged unmap. Drop only this exact pool
    /// page, preserving its slot and reference if the allocator refuses it.
    pub(super) fn retire_unmapped_page<E>(
        &mut self, pid: usize, base: usize, free: impl FnOnce(usize) -> Result<(), E>,
    ) -> Result<Option<usize>, E> {
        let Some(i) = self.position(AllocationState::Deferred, pid, base, 1) else {
            return Ok(None);
        };
        let page = self.nodes.read(i).allocation;
        if !self.nodes[i].unmapped || page.owns_frame_cap { return Ok(None); }
        let reference = self.references.entry(Self::key(page));
        if reference.count == 1 { free(page.base_page)?; }
        self.unlink(i);
        self.recycle_reference(i, reference);
        Ok(Some(page.start_slot))
    }

    /// Reserve deferred-owner storage without changing links or RAM references.
    pub(super) fn prepare_deferral(&mut self, pid: usize) -> Result<(), ()> {
        if self.deferred.get(pid).is_none() { self.deferred.try_reserve(1)?; }
        Ok(())
    }

    /// Change list ownership only after reserving a potentially new PID entry.
    pub(super) fn defer(
        &mut self,
        pid: usize,
        base_va: usize,
        page_count: usize,
    ) -> Option<ProcessPhysicalAllocation> {
        let index = self.position(AllocationState::Active, pid, base_va, page_count)?;
        self.prepare_deferral(pid).ok()?;
        self.unlink(index);
        self.prepend_deferred(pid, index);
        Some(self.nodes.read(index).allocation)
    }

    fn prepend_deferred(&mut self, pid: usize, index: usize) {
        self.nodes[index].next = Link::new(self.deferred.get(pid));
        self.nodes[index].previous = Link::new(None);
        if let Some(next) = self.nodes[index].next.get() {
            self.nodes[next].previous = Link::new(Some(index));
        }
        self.nodes[index].state = AllocationState::Deferred;
        self.nodes[index].unmapped = true;
        self.deferred.insert(pid, index);
    }

    // The complete exact-key index identifies a current ownership record, not
    // merely an address fingerprint. Check both live links before using a
    // position for constant-time unlink. Ambiguous keys retain chain order.
    fn linked(&self, index: usize) -> bool {
        let node = self.nodes.read(index);
        let previous = if let Some(previous) = node.previous.get() {
            let previous = self.nodes.read(previous);
            previous.owner == node.owner && previous.state == node.state
                && previous.next.get() == Some(index)
        } else { self.heads(node.state).get(node.owner) == Some(index) };
        previous && node.next.get().is_none_or(|next| {
            let next = self.nodes.read(next);
            next.owner == node.owner && next.state == node.state
                && next.previous.get() == Some(index)
        })
    }

    /// Preflight a snapshot without walking the unrelated owner prefix.
    /// Keep the first small batch of stable node positions on the stack. Larger
    /// snapshots reuse current exact-key lookup during commit, but only when
    /// they are small relative to an already indexed owner. Neither path adds
    /// allocations. Strictly increasing VAs prevent selecting a node twice;
    /// every allocation field and both live links must agree before callbacks.
    /// Reverse order remains the caller's scalar fallback order, independent
    /// of insertion order in the ownership chain.
    fn indexed_page_positions(
        &self, pid: usize, start: usize, end: usize, pages: &[ProcessPhysicalAllocation],
    ) -> Option<[usize; SMALL_INDEXED_RANGE_PAGES]> {
        let lookup = self.lookup.borrow();
        let rows = lookup.owners.get(pid)?;
        if pages.len() > SMALL_INDEXED_RANGE_PAGES
            && (rows < LOOKUP_SCAN_THRESHOLD || pages.len() > (rows / 4).min(65536))
        {
            return None;
        }
        let mut positions = [0; SMALL_INDEXED_RANGE_PAGES];
        let mut previous = None;
        for (offset, &page) in pages.iter().enumerate() {
            if !Self::page_in_range(page, start, end)
                || previous.is_some_and(|va| va >= page.base_va) { return None; }
            let index = self.unique_position(&lookup, AllocationState::Active, pid, page.base_va, 1)
                .ok()??;
            if self.nodes.read(index).allocation != page || !self.linked(index) { return None; }
            if offset < positions.len() { positions[offset] = index; }
            previous = Some(page.base_va);
        }
        Some(positions)
    }

    /// Preserve reverse-snapshot deferral order without searching the same
    /// newer prefix once per page. Indexed unique snapshots need not follow
    /// list order; the unindexed/ambiguous fallback retains its prefix proof.
    /// Decline changed allocation fields before mutation. References stay live.
    pub(super) fn try_defer_pages(
        &mut self, pid: usize, start: usize, end: usize,
        pages: &[ProcessPhysicalAllocation],
    ) -> bool {
        if pages.is_empty() { return true; }
        // A matching list prefix provides the exact references in removal
        // order. Recheck after the UNMAP fence, before changing either list.
        let mut next = self.active.get(pid);
        let prefix = pages.len() > SMALL_INDEXED_RANGE_PAGES && pages.len() <= 512
            && pages.iter().rev().all(|&page| {
                let Some(index) = next else { return false; };
                let node = self.nodes.read(index);
                next = node.next.get();
                node.allocation == page && Self::page_in_range(page, start, end)
            });
        if let Some(positions) = (!prefix).then(||
            self.indexed_page_positions(pid, start, end, pages)).flatten() {
            if self.deferred.get(pid).is_none() && self.deferred.try_reserve(1).is_err() {
                return false;
            }
            for (offset, page) in pages.iter().enumerate().rev() {
                // Nodes do not move or gain new owners during this exclusive
                // mutation. Resolve the uncached suffix against current links;
                // never retain a bucket/owner-index slot across a mutation.
                let index = positions.get(offset).copied().unwrap_or_else(||
                    self.position(AllocationState::Active, pid, page.base_va, 1)
                        .expect("preflighted page remains active"));
                self.unlink(index);
                self.prepend_deferred(pid, index);
            }
            return true;
        }
        if !prefix && !self.page_prefix_matches(pid, start, end, pages) { return false; }
        let selected = |allocation| Self::page_in_range(allocation, start, end);
        // The only potentially new PID-index entry is reserved before edits.
        if self.deferred.get(pid).is_none() && self.deferred.try_reserve(1).is_err() {
            return false;
        }
        let mut head = self.active.get(pid);
        let mut next = head;
        let mut previous: Option<usize> = None;
        let mut deferred = self.deferred.get(pid);
        let mut remaining = pages.len();
        while let Some(index) = next {
            let node = self.nodes.read(index);
            if selected(node.allocation) {
                if let Some(previous) = previous {
                    self.nodes[previous].next = Link::new(node.next.get());
                } else {
                    head = node.next.get();
                }
                if let Some(next) = node.next.get() {
                    self.nodes[next].previous = Link::new(previous);
                }
                self.nodes[index].next = Link::new(deferred);
                self.nodes[index].previous = Link::new(None);
                if let Some(deferred) = deferred {
                    self.nodes[deferred].previous = Link::new(Some(index));
                }
                self.nodes[index].state = AllocationState::Deferred;
                self.nodes[index].unmapped = true;
                deferred = Some(index);
                remaining -= 1;
                if remaining == 0 { break; }
            } else {
                previous = Some(index);
            }
            next = node.next.get();
        }
        if let Some(head) = head {
            self.active.insert(pid, head);
        } else {
            self.active.remove(pid);
        }
        self.deferred.insert(pid, deferred.unwrap());
        true
    }

    fn page_in_range(allocation: ProcessPhysicalAllocation, start: usize, end: usize) -> bool {
        allocation.page_count == 1 && allocation.base_va >= start
            && allocation.base_va < end
            && (allocation.base_va - start) % super::USER_PAGE_SIZE == 0
    }

    fn page_prefix_matches(
        &self, pid: usize, start: usize, end: usize,
        pages: &[ProcessPhysicalAllocation],
    ) -> bool {
        if pages.is_empty() { return true; }
        let mut remaining = pages.len();
        let mut next = self.active.get(pid);
        while let Some(index) = next {
            let node = self.nodes.read(index);
            #[cfg(test)]
            self.unlink_visits.set(self.unlink_visits.get() + 1);
            if Self::page_in_range(node.allocation, start, end) {
                if node.allocation != pages[remaining - 1] { return false; }
                remaining -= 1;
                if remaining == 0 { break; }
            }
            next = node.next.get();
        }
        remaining == 0
    }

    /// Invoke fallible release before unlinking each reference. Failure keeps
    /// that record and suffix live; only the successful scalar-order prefix is
    /// recycled. A declined preflight invokes no callbacks and changes nothing.
    pub(super) fn try_retire_pages<E>(
        &mut self, pid: usize, start: usize, end: usize,
        pages: &[ProcessPhysicalAllocation],
        mut release: impl FnMut(ProcessPhysicalAllocation, bool) -> Result<(), E>,
    ) -> Result<bool, E> {
        if pages.is_empty() { return Ok(true); }
        if let Some(positions) = self.indexed_page_positions(pid, start, end, pages) {
            for (offset, page) in pages.iter().enumerate().rev() {
                let index = positions.get(offset).copied().unwrap_or_else(||
                    self.position(AllocationState::Active, pid, page.base_va, 1)
                        .expect("preflighted page remains active"));
                let allocation = self.nodes.read(index).allocation;
                let reference = self.references.entry(Self::key(allocation));
                release(allocation, reference.count == 1)?;
                self.unlink(index);
                self.recycle_reference(index, reference);
            }
            return Ok(true);
        }
        if !self.page_prefix_matches(pid, start, end, pages) { return Ok(false); }
        let Some(head_slot) = self.active.locate(pid) else { return Ok(false); };
        let mut next = Some(self.active.slots[head_slot].unwrap().1);
        // Only this PID's head value changes during the walk. Nodes and RAM
        // references have separate indexes; no head-table resize can occur.
        // Removing the final node ends the walk, so its slot is never reused
        // after backward-shift deletion relocates other PIDs.
        let mut previous: Option<usize> = None;
        let mut remaining = pages.len();
        while let Some(index) = next {
            let node = self.nodes.read(index);
            if Self::page_in_range(node.allocation, start, end) {
                let reference = self.references.entry(Self::key(node.allocation));
                release(node.allocation, reference.count == 1)?;
                if let Some(previous) = previous {
                    self.nodes[previous].next = Link::new(node.next.get());
                } else if let Some(head) = node.next.get() {
                    self.active.slots[head_slot].as_mut().unwrap().1 = head;
                } else {
                    self.active.remove_at(head_slot);
                }
                if let Some(next) = node.next.get() {
                    self.nodes[next].previous = Link::new(previous);
                }
                self.recycle_reference(index, reference);
                remaining -= 1;
                if remaining == 0 { break; }
            } else {
                previous = Some(index);
            }
            next = node.next.get();
        }
        Ok(true)
    }

    fn detach(
        &mut self,
        state: AllocationState,
        pid: usize,
        base_va: usize,
        page_count: usize,
        require_unique: bool,
    ) -> Option<usize> {
        let index = self.position(state, pid, base_va, page_count)?;
        if require_unique && self.count(self.nodes.read(index).allocation) != 1 {
            return None;
        }
        self.unlink(index);
        Some(index)
    }

    fn position(&self, state: AllocationState, pid: usize, base_va: usize, page_count: usize)
        -> Option<usize> {
        let mut next = self.heads(state).get(pid);
        // Most scalar retirement removes the newest record. Keep that case
        // free of a bucket search, even when this owner has an active index.
        if let Some(head) = next {
            let allocation = self.nodes.read(head).allocation;
            if allocation.base_va == base_va && allocation.page_count == page_count {
                return Some(head);
            }
        }
        if self.lookup.borrow().owners.get(pid).is_some() {
            match self.unique_position(&self.lookup.borrow(), state, pid, base_va, page_count) {
                Ok(None) => return None,
                Ok(Some(index)) if self.linked(index) => return Some(index),
                _ => {}
            }
        }
        let mut inspected = 0;
        while let Some(index) = next {
            let node = self.nodes.read(index);
            #[cfg(test)]
            self.unlink_visits.set(self.unlink_visits.get() + 1);
            if node.allocation.base_va == base_va && node.allocation.page_count == page_count {
                return Some(index);
            }
            next = node.next.get();
            inspected += 1;
            if inspected == LOOKUP_SCAN_THRESHOLD && next.is_some() && self.index_owner(pid) {
                match self.unique_position(&self.lookup.borrow(), state, pid, base_va, page_count) {
                    Ok(None) => return None,
                    Ok(Some(index)) if self.linked(index) => return Some(index),
                    _ => {}
                }
            }
        }
        None
    }

    fn unlink(&mut self, index: usize) {
        let node = self.nodes.read(index);
        let (previous, next, owner, state) = (node.previous.get(), node.next, node.owner, node.state);
        if let Some(previous) = previous {
            self.nodes[previous].next = next;
        } else if let Some(head) = next.get() {
            self.heads_mut(state).insert(owner, head);
        } else {
            self.heads_mut(state).remove(owner);
        }
        if let Some(next) = next.get() {
            self.nodes[next].previous = Link::new(previous);
        }
        self.nodes[index].previous = Link::new(None);
        self.nodes[index].next = Link::new(None);
    }

    pub(super) fn remove_pid(
        &mut self,
        state: AllocationState,
        pid: usize,
        mut removed: impl FnMut(ProcessPhysicalAllocation, bool),
    ) {
        let mut next = self.heads_mut(state).remove(pid);
        while let Some(index) = next {
            next = self.nodes[index].next.get();
            let (allocation, last) = self.recycle(index);
            removed(allocation, last);
        }
    }

    fn key(allocation: ProcessPhysicalAllocation) -> (usize, usize) {
        (allocation.base_page, allocation.page_count)
    }

    /// Walk only this owner's deferred chain. A failed release leaves its
    /// reference linked and counted. Earlier successful releases stay committed.
    pub(super) fn reclaim_unmapped_pool<E>(
        &mut self, pid: usize,
        mut release: impl FnMut(ProcessPhysicalAllocation, bool) -> Result<bool, E>,
    ) -> Result<(), E> {
        let mut next = self.deferred.get(pid);
        while let Some(index) = next {
            let node = self.nodes.read(index);
            next = node.next.get();
            let allocation = node.allocation;
            if !node.unmapped || allocation.owns_frame_cap { continue; }
            let reference = self.references.entry(Self::key(allocation));
            let enough = release(allocation, reference.count == 1)?;
            self.unlink(index);
            self.recycle_reference(index, reference);
            if enough { break; }
        }
        Ok(())
    }

    /// Retire successful references once, retaining the failed record and suffix.
    pub(super) fn try_remove_pid<E>(
        &mut self,
        state: AllocationState,
        pid: usize,
        mut release: impl FnMut(ProcessPhysicalAllocation, bool) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut next = self.heads_mut(state).remove(pid);
        if next.is_none() { return Ok(()); }

        // The callback cannot re-enter this exclusively borrowed table. Buckets
        // and PFN counts must be current for the next alias, but no one reads
        // this PID's summary counts until we publish the surviving suffix.
        let lookup = self.lookup.get_mut();
        let indexed = lookup.owners.get(pid).is_some();
        let (mut removed, mut unaligned, mut extents) = (0, 0, 0);
        let mut result = Ok(());
        while let Some(index) = next {
            let node = self.nodes.read(index);
            let reference = self.references.entry(Self::key(node.allocation));
            if let Err(error) = release(node.allocation, reference.count == 1) {
                result = Err(error);
                break;
            }

            next = node.next.get();
            self.references.retire(reference);
            if indexed {
                lookup.remove_raw(&self.nodes, index);
                removed += 1;
                unaligned += usize::from(node_is_unaligned(&node));
                extents += usize::from(node.allocation.page_count != 1);
            }
            self.nodes.push_free(index, &mut self.free);
        }
        // Both active and deferred chains contribute to these counters.
        // Commit just the successful prefix, including on a failed release.
        lookup.owners.subtract(pid, removed);
        lookup.unaligned.subtract(pid, unaligned);
        lookup.extents.subtract(pid, extents);
        if let Some(index) = next {
            self.nodes[index].previous = Link::new(None);
            self.heads_mut(state).insert(pid, index);
        }
        result
    }

    fn recycle(&mut self, index: usize) -> (ProcessPhysicalAllocation, bool) {
        let reference = self.references.entry(Self::key(self.nodes.read(index).allocation));
        self.recycle_reference(index, reference)
    }

    // The release callback cannot access this exclusively borrowed index. Reuse
    // its pre-release location/count, but commit only after release succeeds.
    // PID head updates touch separate indexes. Each next alias obtains a fresh
    // location/count after the preceding deletion and any backward shifts.
    fn recycle_reference(&mut self, index: usize, reference: ReferenceEntry) -> (ProcessPhysicalAllocation, bool) {
        let allocation = self.nodes.read(index).allocation;
        let last = reference.count == 1;
        self.references.retire(reference);
        self.lookup.get_mut().remove(&self.nodes, index);
        self.nodes.push_free(index, &mut self.free);
        (allocation, last)
    }
}

trait Key: Copy + Eq {
    fn hash(self) -> usize;
}
fn mix(mut value: u64) -> usize {
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58476d1ce4e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d049bb133111eb);
    (value ^ (value >> 31)) as usize
}
impl Key for usize {
    fn hash(self) -> usize {
        mix(self as u64)
    }
}
impl Key for (usize, usize) {
    fn hash(self) -> usize {
        mix((self.0 as u64).wrapping_add((self.1 as u64).wrapping_mul(0x9e3779b97f4a7c15)))
    }
}

// At most half full. Backward-shift deletion leaves no tombstones, so repeated
// PID/range reuse does not lengthen probes or allocate replacement tree nodes.
// Growth is geometric; all ordinary insert/remove operations reuse storage.
#[derive(Default)]
struct Index<K> {
    slots: Vec<Option<(K, usize)>>,
    len: usize,
}
#[cfg(test)]
static INDEX_SLOT_READS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

impl Index<usize> {
    fn subtract(&mut self, pid: usize, removed: usize) {
        if removed == 0 { return; }
        let slot = self.locate(pid).expect("indexed owner count");
        let count = &mut self.slots[slot].as_mut().unwrap().1;
        *count = count.checked_sub(removed).expect("owner count underflow");
        if *count == 0 { self.remove_at(slot); }
    }
}

impl<K: Key> Index<K> {
    fn try_reserve(&mut self, additional: usize) -> Result<(), ()> {
        let required = self
            .len
            .checked_add(additional)
            .and_then(|len| len.checked_mul(2))
            .ok_or(())?;
        if required <= self.slots.len() {
            return Ok(());
        }
        let capacity = required.checked_next_power_of_two().ok_or(())?.max(16);
        let mut slots = Vec::new();
        slots.try_reserve_exact(capacity).map_err(|_| ())?;
        slots.resize(capacity, None);
        let old = core::mem::replace(&mut self.slots, slots);
        self.len = 0;
        for (key, value) in old.into_iter().flatten() {
            self.insert(key, value);
        }
        Ok(())
    }

    fn locate(&self, key: K) -> Option<usize> {
        self.locate_or_vacant(key).ok()
    }

    // Return the first empty slot together with a miss. Until mutation, it is
    // also the insertion location; no second walk through a collision cluster.
    fn locate_or_vacant(&self, key: K) -> Result<usize, usize> {
        if self.slots.is_empty() {
            return Err(0);
        }
        let mask = self.slots.len() - 1;
        let mut index = key.hash() & mask;
        loop {
            #[cfg(test)]
            INDEX_SLOT_READS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            match self.slots[index] {
                Some((found, _)) if found == key => return Ok(index),
                Some(_) => index = (index + 1) & mask,
                None => return Err(index),
            }
        }
    }
    fn get(&self, key: K) -> Option<usize> {
        self.locate(key).map(|index| self.slots[index].unwrap().1)
    }
    fn insert(&mut self, key: K, value: usize) {
        self.update(key, |_| value);
    }

    // Resolve once for read-modify-write as well as plain replacement. The
    // callback runs before any resize, preserving the original value/error
    // ordering. No slot reference survives a table mutation.
    fn update(&mut self, key: K, update: impl FnOnce(Option<usize>) -> usize) {
        let vacant = match self.locate_or_vacant(key) {
            Ok(index) => {
                let value = update(Some(self.slots[index].unwrap().1));
                self.slots[index] = Some((key, value));
                return;
            }
            Err(index) => index,
        };
        let value = update(None);
        let index = if (self.len + 1) * 2 > self.slots.len() {
            let capacity = self.slots.len().saturating_mul(2).max(16);
            let old = core::mem::replace(&mut self.slots, alloc::vec![None; capacity]);
            self.len = 0;
            for (key, value) in old.into_iter().flatten() {
                self.insert(key, value);
            }
            // Growth changes every slot's location; re-resolve only then.
            self.locate_or_vacant(key).expect_err("new index key after growth")
        } else { vacant };
        self.slots[index] = Some((key, value));
        self.len += 1;
    }
    fn remove(&mut self, key: K) -> Option<usize> {
        let hole = self.locate(key)?;
        Some(self.remove_at(hole))
    }

    fn remove_at(&mut self, mut hole: usize) -> usize {
        let (_, value) = self.slots[hole].take().unwrap();
        self.len -= 1;
        let mask = self.slots.len() - 1;
        let mut scan = (hole + 1) & mask;
        while let Some((key, _)) = self.slots[scan] {
            let ideal = key.hash() & mask;
            if (scan.wrapping_sub(ideal) & mask) >= (scan.wrapping_sub(hole) & mask) {
                self.slots[hole] = self.slots[scan].take();
                hole = scan;
            }
            scan = (scan + 1) & mask;
        }
        value
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn page_chunks_share_keys_without_sharing_backing_or_recycled_state() {
        use super::*;
        let owner = usize::MAX - 3;
        let n = NODES_PER_CHUNK;
        for backwards in [false, true] {
            let mut a = PhysicalAllocations::default();
            let page = |i: usize| ProcessPhysicalAllocation {
                base_va: usize::MAX - (if backwards { i } else { n - i - 1 }) * 4096 - 4095,
                base_page: 0x12340 + i % 79,
                start_slot: usize::MAX - i,
                page_count: 1,
                owns_frame_cap: i % 2 != 0,
            };
            a.insert_many(AllocationState::Active, owner, (0..n).map(page));
            assert_eq!(a.nodes.explicit_keys(), 0);
            assert!(a.nodes.storage_bytes() <= n * 66);
            assert!(a.index_owner(owner));
            let mut expected: Vec<_> = (0..n).rev().map(page).collect();
            assert!(a.for_pid(AllocationState::Active, owner).eq(expected.iter().copied()));
            let old = page(27);
            let replacement = ProcessPhysicalAllocation {
                owns_frame_cap: !old.owns_frame_cap, base_page: 999, start_slot: 72, ..old
            };
            a.insert(AllocationState::Deferred, owner, replacement);
            let reference = PhysicalPageReference { allocation: old, owner, index: 27 };
            assert_eq!(a.replace_backing(reference, replacement), Some(false));
            expected[n - 28] = replacement;
            assert!(a.for_pid(AllocationState::Active, owner).eq(expected.iter().copied()));
            assert_eq!(a.nodes.explicit_keys(), 1);
            assert!(a.take(AllocationState::Active, owner, page(73).base_va, 1).is_some());
            expected.remove(n - 74);
            let different = ProcessPhysicalAllocation { base_va: 13, page_count: 5, ..old };
            a.insert(AllocationState::Active, 4, different);
            assert_eq!(a.nodes.explicit_keys(), n + 1);
            assert!(a.find(AllocationState::Active, 4, 13, 5) == Some(different));
            assert!(a.for_pid(AllocationState::Active, owner).eq(expected.iter().copied()));
            for p in expected {
                assert!(a.find(AllocationState::Active, owner, p.base_va, 1) == Some(p));
            }
        }
    }

    #[test]
    fn split_reuses_an_entire_compact_free_list_before_growing_the_tail() {
        use super::*;
        let n = NODES_PER_CHUNK;
        let mut a = PhysicalAllocations::default();
        let extent = sample(0x1000000, 0x10000, n + 9);
        a.insert_many(Active, 1, (0..n).map(|i| sample(i * 4096, i, 1)));
        a.insert(Active, 2, extent);
        assert!(a.index_owner(2));
        a.remove_pid(Active, 1, |_, last| assert!(last));
        assert_eq!(a.nodes.explicit_keys(), 1);
        a.split_unique_extent(2, extent).unwrap();
        assert_eq!(a.nodes.len(), extent.page_count);
        assert_eq!(a.nodes.explicit_keys(), extent.page_count - n);
        for i in 0..extent.page_count {
            let va = extent.base_va + i * 4096;
            let page = a.find(Active, 2, va, 1).unwrap();
            assert!(page == sample(va, extent.base_page + i, 1));
            assert_eq!(a.count(page), 1);
        }
        assert_lookup_integrity(&a, &[1, 2]);
    }

    #[test]
    fn recycled_runs_retain_compact_keys_across_new_addresses_and_owners() {
        use super::*;
        let n = NODES_PER_CHUNK;
        let mut a = PhysicalAllocations::default();
        for round in 0..4 {
            let first = 1000 + round * n;
            let owner = round + 3;
            let base = round * 0x800000;
            a.insert_many(Active, owner, (0..n).map(|i| sample(base + i * 4096, first + i, 1)));
            assert_eq!(a.nodes.len(), n);
            assert_eq!(a.nodes.explicit_keys(), 0);
            assert!(a.index_owner(owner));
            assert_lookup_integrity(&a, &[owner]);
            a.remove_pid(Active, owner, |row, last| {
                assert_eq!(row.base_page, first + (row.base_va - base) / 4096);
                assert!(last);
            });
        }
    }

    #[test]
    fn page_numbers_fit_in_the_slot_even_for_sparse_or_duplicate_keys() {
        let n = NODES_PER_CHUNK;
        let top = usize::MAX & !4095;
        let mut a = PhysicalAllocations::default();
        let page = |i: usize| sample(top - (i % 47) * 32768, i, 1);
        a.insert_many(Active, 9, (0..n).map(page));
        assert_eq!(a.nodes.explicit_keys(), 0);
        assert!(a.index_owner(9));
        assert!(a.for_pid(Active, 9).eq((0..n).rev().map(page)));
        for i in 0..n {
            assert!(a.nodes.read(i).allocation == page(i));
        }
        // An index hit on a duplicate must still return the newest.
        let last = page(n - 1);
        assert!(a.find(Active, 9, last.base_va, 1) == Some(last));
        assert!(a.take(Active, 9, last.base_va, 1) == Some((last, true)));
        assert!(a.find(Active, 9, last.base_va, 1) == Some(page(n - 48)));
        // Reuse one slot at the same low page number and a different
        // high address. Live neighbours must keep the original prefix.
        let other = sample(last.base_va ^ (1usize << 44), n + 1, 1);
        a.insert(Active, 9, other);
        assert_eq!(a.nodes.explicit_keys(), n);
        assert!(a.find(Active, 9, last.base_va, 1) == Some(page(n - 48)));
        assert!(a.find(Active, 9, other.base_va, 1) == Some(other));
        assert_lookup_integrity(&a, &[9]);
    }

    #[test]
    fn page_keys_preserve_full_width_mixed_extents_unaligned_addresses_and_wrap() {
        use super::*;
        for case in 0..5 {
            let mut a = PhysicalAllocations::default();
            let n = NODES_PER_CHUNK;
            for i in 0..n {
                let base = match case {
                    0 if i == 4 => i + (1usize << 32),
                    1 if i == 8 => i - 1,
                    2 => i.wrapping_sub(2),
                    _ => i,
                };
                let owner = if case == 3 && i == 7 { 2 } else { 1 };
                let pages = if case == 4 && i == 7 { 2 } else { 1 };
                let va = base.wrapping_mul(4096) + usize::from(case == 1 && i == 8);
                a.insert(AllocationState::Active, owner, sample(va, i, pages));
            }
            assert_eq!(a.nodes.explicit_keys(), n);
        }
    }

    #[test]
    fn worker_reclaim_needs_ack_and_preserves_live_references() {
        use super::*;
        let page = ProcessPhysicalAllocation { base_va: 4096, base_page: 501,
            start_slot: 17, page_count: 1, owns_frame_cap: false };
        let mut a = PhysicalAllocations::default();
        let never = |_| -> Result<(), ()> { panic!("released live frame") };
        a.insert(AllocationState::Deferred, 1, page);
        assert_eq!(a.retire_unmapped_page(1, 4096, never), Ok(None));
        a.insert(AllocationState::Active, 2, page);
        assert_eq!(a.retire_unmapped_page(2, 4096, never), Ok(None));
        a.defer(2, 4096, 1).unwrap();
        assert_eq!(a.retire_unmapped_page(2, 4096, never), Ok(Some(17)));
        assert!(a.ownership_overlaps(1, 4096, 8192));
        let mut b = PhysicalAllocations::default();
        b.insert(AllocationState::Active, 3, page);
        b.defer(3, 4096, 1).unwrap();
        assert_eq!(b.retire_unmapped_page(3, 4096, |_| Err(())), Err(()));
        assert!(b.ownership_overlaps(3, 4096, 8192));
        assert_eq!(b.retire_unmapped_page(3, 4096, |frame| {
            assert_eq!(frame, 501);
            Ok::<_, ()>(())
        }), Ok(Some(17)));
        assert!(!b.ownership_overlaps(3, 4096, 8192));
        assert_eq!(b.retire_unmapped_page(3, 4096, never), Ok(None));
    }

    #[test]
    fn unmapped_pool_run_preflights_the_entire_deferred_prefix() {
        use super::*;
        let page = |i: usize| ProcessPhysicalAllocation {
            base_va: 0x400000 + i * 4096, base_page: 512 + i,
            start_slot: 1024 + i, page_count: 1, owns_frame_cap: false,
        };
        for case in 0..6 {
            let mut a = PhysicalAllocations::default();
            let mut pages: Vec<_> = (0..512).map(page).collect();
            match case {
                0 => pages[511].owns_frame_cap = true,
                1 => pages[511].start_slot += 1,
                2 => pages[511].base_page += 1,
                3 => a.insert(AllocationState::Active, 2, page(511)),
                4 => pages[511].base_va += 4096,
                _ => {}
            }
            a.insert(AllocationState::Deferred, 1, page(800));
            a.insert_many(AllocationState::Active, 1, pages.iter().copied());
            for entry in pages.iter().rev() {
                assert!(a.defer(1, entry.base_va, 1).is_some());
            }
            assert!(a.index_owner(1));
            let before: Vec<_> = a.for_pid(AllocationState::Deferred, 1).collect();
            assert!(a.rebind_unmapped_pool_run(1, 512, 0xc00000, 2048, |_| None::<usize>).is_none());
            assert!(a.rebind_unmapped_pool_run(1, 513, 0xc00000, 2048, Some).is_none());
            assert!(a.for_pid(AllocationState::Deferred, 1).eq(before.iter().copied()));
            if case < 5 {
                assert!(a.rebind_unmapped_pool_run(1, 512, 0xc00000, 2048, Some).is_none());
                assert!(a.for_pid(AllocationState::Deferred, 1).eq(before));
                assert_eq!(a.count(pages[511]), if case == 3 { 2 } else { 1 });
            } else {
                assert_eq!(a.rebind_unmapped_pool_run(1, 512, 0xc00000, 2048, Some), Some((1024, 512)));
                for (i, entry) in pages.into_iter().enumerate() {
                    assert_eq!(a.count(entry), 1);
                    assert!(a.position(AllocationState::Deferred, 1, entry.base_va, 1).is_none());
                    let va = 0xc00000 + i * 4096;
                    let index = a.position(AllocationState::Active, 1, va, 1).unwrap();
                    assert!(a.nodes.read(index).allocation == ProcessPhysicalAllocation {
                        base_va: va, start_slot: 2048 + i, ..entry
                    });
                    assert!(a.linked(index));
                }
                assert_lookup_integrity(&a, &[1]);
                // Deferred ownership alone does not certify a completed UNMAP.
                assert!(a.rebind_unmapped_pool_run(1, 1, 0xc00000, 2048, Some).is_none());
                assert!(a.take(AllocationState::Deferred, 1, page(800).base_va, 1).unwrap().1);
            }
        }
    }

    #[test]
    fn rebind_keeps_all_references_when_the_optional_index_cannot_grow() {
        use super::*;
        let page = |i| ProcessPhysicalAllocation {
            base_va: 0x400000 + i * 4096, start_slot: 1024 + i,
            base_page: 512 + i, page_count: 1, owns_frame_cap: false,
        };
        let mut a = PhysicalAllocations::default();
        a.insert_many(AllocationState::Active, 1, (0..512).map(page));
        let mut base = 0x400000;
        assert!(a.index_owner(1));
        a.lookup.get_mut().fail_growth = true;
        for _ in 0..32 {
            let rows = a.recent_page_snapshot(1, base, base + 512 * 4096).unwrap();
            assert!(a.try_defer_pages(1, base, base + 512 * 4096, &rows));
            base += 512 * 4096;
            assert!(a.rebind_unmapped_pool_run(1, 512, base, 1024, Some).is_some());
            assert_lookup_integrity(&a, &[1]);
            if a.lookup.borrow().owners.get(1).is_none() { break; }
        }
        assert!(!a.lookup.borrow().fail_growth);
        assert!(a.lookup.borrow().owners.get(1).is_none());
        assert!(a.index_owner(1));
        assert_lookup_integrity(&a, &[1]);
        for i in 0..512 {
            let index = a.position(AllocationState::Active, 1, base + i * 4096, 1).unwrap();
            assert_eq!(a.nodes.read(index).allocation.base_page, 512 + i);
            assert_eq!(a.count(page(i)), 1);
        }
    }

    #[test]
    fn repeated_shared_process_retirement_reuses_all_ownership_storage() {
        use super::*;
        let mut allocations = PhysicalAllocations::default();
        let pages = 512;
        let page = |offset| ProcessPhysicalAllocation {
            base_va: 0x10000000 + offset * 4096, start_slot: offset,
            base_page: 0x10000 + offset, page_count: 1, owns_frame_cap: false,
        };
        allocations.insert_many(AllocationState::Active, 1, (0..pages).map(page));
        let mut capacity = 0;
        for pid in 2..=602 {
            allocations.insert_many(AllocationState::Active, pid, (0..pages).map(page));
            assert_eq!(allocations.nodes.len(), pages * 2);
            if pid == 2 {
                capacity = allocations.nodes.capacity();
            }
            assert_eq!(allocations.nodes.capacity(), capacity);
            assert_eq!(allocations.count(page(0)), 2);
            allocations.remove_pid(AllocationState::Active, pid, |_, last| assert!(!last));
            assert_eq!(allocations.count(page(0)), 1);
            assert!(allocations.active.get(pid).is_none());
        }
        allocations.remove_pid(AllocationState::Active, 1, |_, last| assert!(last));
        assert_eq!(allocations.references.partitions.iter().map(|index| index.len).sum::<usize>(), 0);
        assert_eq!(allocations.references.pages.entries().count(), 0);
        assert_eq!(allocations.nodes.len(), pages * 2);
    }

    #[test]
    fn extent_split_matches_scalar_registration_with_reserved_metadata_and_recycled_nodes() {
        use super::*;
        use core::sync::atomic::Ordering::Relaxed;
        fn fixture(pages:usize,peers:bool)->(PhysicalAllocations,ProcessPhysicalAllocation) {
            let mut a=PhysicalAllocations::default();
            if peers { a.insert(AllocationState::Active,1,sample(4096,4000,1)); }
            let mut extent=sample(0x200000,7000,pages); extent.owns_frame_cap=peers;
            a.insert(AllocationState::Active,1,extent);
            if peers {
                a.insert(AllocationState::Active,1,sample(0x50000000,5000,1));
                a.insert(AllocationState::Active,2,sample(0x60000000,6000,1));
                a.insert(AllocationState::Deferred,99,sample(0x70000000,900000,1));
                a.remove_pid(AllocationState::Deferred,99,|_,_|{});
            }
            (a,extent)
        }
        fn scalar(a:&mut PhysicalAllocations,extent:ProcessPhysicalAllocation) {
            let mut additional=[0;REFERENCE_PARTITIONS];
            for offset in 0..extent.page_count { additional[ReferenceCounts::partition((extent.base_page+offset,1))]+=1; }
            a.nodes.try_reserve(extent.page_count-1).unwrap();
            if PAGE_WORD_COUNTS {
                a.references.pages.reserve_range(extent.base_page, extent.page_count).unwrap();
            } else {
                for (partition,count) in a.references.partitions.iter_mut().zip(additional) { partition.try_reserve(count).unwrap(); }
            }
            a.take(AllocationState::Active,1,extent.base_va,extent.page_count).unwrap();
            for offset in 0..extent.page_count {
                a.insert(AllocationState::Active,1,ProcessPhysicalAllocation {
                    base_va:extent.base_va+offset*4096,start_slot:extent.start_slot+offset,
                    base_page:extent.base_page+offset,page_count:1,owns_frame_cap:extent.owns_frame_cap,
                });
            }
        }
        for pages in [2,3,64,1024] {
            for peers in [false,true] {
                let (mut a,extent)=fixture(pages,peers); let (mut old,_)=fixture(pages,peers);
                INDEX_SLOT_READS.store(0,Relaxed);
                a.split_unique_extent(1,extent).unwrap();
                let reads=INDEX_SLOT_READS.swap(0,Relaxed);
                scalar(&mut old,extent);
                assert_eq!(a.active.slots,old.active.slots); assert_eq!(a.deferred.slots,old.deferred.slots);
                assert_eq!((a.active.len,a.deferred.len,a.free),(old.active.len,old.deferred.len,old.free));
                assert_eq!(a.nodes.len(),old.nodes.len());
                for (a,b) in a.nodes.iter().zip(old.nodes.iter()) {
                    assert!(a.allocation==b.allocation); assert_eq!(a.next.get(),b.next.get());
                    assert_eq!([a.pages.low,a.pages.high,a.pages.upper_low,a.pages.upper_high],
                        [b.pages.low,b.pages.high,b.pages.upper_low,b.pages.upper_high]);
                }
                for p in 0..REFERENCE_PARTITIONS {
                    assert_eq!(a.references.partitions[p].slots,old.references.partitions[p].slots);
                    assert_eq!(a.references.partitions[p].len,old.references.partitions[p].len);
                }
                assert_eq!(reference_values(&a.references), reference_values(&old.references));
                for offset in 0..pages {
                    let page=a.find(AllocationState::Active,1,extent.base_va+offset*4096,1).unwrap();
                    assert_eq!(page.base_page,extent.base_page+offset);
                    assert_eq!(page.start_slot,extent.start_slot+offset);
                    assert_eq!(page.owns_frame_cap,extent.owns_frame_cap);
                    assert_eq!(a.count(page),1);
                }
                println!("SPLIT-EXTENT-HEAD pages={pages} peers-and-free={peers} probe-reads={reads}");
            }
        }
    }

    #[test]
    fn singleton_aliases_skip_repeated_counts_without_changing_releasable_groups() {
        use super::*;
        use core::sync::atomic::Ordering::Relaxed;
        fn old(a:&PhysicalAllocations,state:AllocationState,pid:usize)->Vec<ProcessPhysicalAllocation> {
            let mut ready=Vec::new(); let mut aliases=Vec::new();
            for allocation in a.for_pid(state,pid) {
                if a.count(allocation)==1 { ready.push(allocation); } else { aliases.push(allocation); }
            }
            aliases.sort_unstable_by_key(|a|(PhysicalAllocations::key(*a),a.base_va,a.start_slot));
            for group in aliases.chunk_by(|a,b|PhysicalAllocations::key(*a)==PhysicalAllocations::key(*b)) {
                if group.len()==a.count(group[0]) { ready.push(group[0]); }
            }
            ready
        }
        for state in [AllocationState::Active,AllocationState::Deferred] {
            let mut a=PhysicalAllocations::default();
            for page in 0..4096 {
                a.insert(state,1,sample((page+1)*4096,10000+page,1));
                a.insert(state,2,sample((page+1)*4096,10000+page,1));
            }
            INDEX_SLOT_READS.store(0,Relaxed);
            let _=a.heads(state).get(1);
            let common=INDEX_SLOT_READS.swap(0,Relaxed);
            INDEX_SLOT_READS.store(0,Relaxed);
            let expected=old(&a,state,1);
            let before=INDEX_SLOT_READS.swap(0,Relaxed);
            let actual=a.releasable(state,1);
            let after=INDEX_SLOT_READS.swap(0,Relaxed);
            assert!(actual==expected && actual.is_empty());
            if PAGE_WORD_COUNTS {
                // The two word hints can retain a boundary word between the
                // reverse ownership walk and the ascending alias-group walk.
                assert!(after <= before && before - common <= (after - common) * 2 + 4);
            } else { assert_eq!(before-common,(after-common)*2); }
            println!("RELEASABLE-SINGLETON active={} pages=4096 old-probe-reads={before} new-probe-reads={after} common-pid-probes={common}",matches!(state,AllocationState::Active));
            // Complete groups in this stage remain releasable; groups with
            // an outside reference remain held. Keep original result ordering.
            for (pid,va,physical) in [(1,0x20000000,50000),(1,0x20001000,50000),
                (1,0x30000000,60000),(1,0x30001000,60000),(2,0x30000000,60000),
                (1,0x40000000,70000)] {
                a.insert(state,pid,sample(va,physical,1));
            }
            // Also preserve the old rejection of an inconsistent zero count.
            a.references.insert((10000,1),0);
            for pid in [1,2,99] {
                let actual=a.releasable(state,pid); let expected=old(&a,state,pid);
                assert!(actual==expected);
                if pid==1 {
                    assert!(actual.iter().any(|p|p.base_page==50000));
                    assert!(actual.iter().any(|p|p.base_page==70000));
                    assert!(!actual.iter().any(|p|p.base_page==60000));
                }
            }
        }
    }

    #[test]
    fn retirement_reuses_stable_head_slot_and_preserves_failure_prefixes_and_other_pids() {
        use super::*;
        use core::sync::atomic::Ordering::Relaxed;
        fn old_retire<E>(a: &mut PhysicalAllocations,pid:usize,start:usize,end:usize,pages:&[ProcessPhysicalAllocation],
            mut release:impl FnMut(ProcessPhysicalAllocation,bool)->Result<(),E>) -> Result<bool,E> {
            if pages.is_empty() { return Ok(true); }
            if !a.page_prefix_matches(pid,start,end,pages) { return Ok(false); }
            let mut next=a.active.get(pid); let mut previous:Option<usize>=None; let mut remaining=pages.len();
            while let Some(index)=next {
                let node=a.nodes.read(index);
                if PhysicalAllocations::page_in_range(node.allocation,start,end) {
                    let reference=a.references.entry(PhysicalAllocations::key(node.allocation));
                    release(node.allocation,reference.count==1)?;
                    if let Some(previous)=previous { a.nodes[previous].next=Link::new(node.next.get()); }
                    else if let Some(head)=node.next.get() { a.active.insert(pid,head); }
                    else { a.active.remove(pid); }
                    if let Some(next)=node.next.get() { a.nodes[next].previous=Link::new(previous); }
                    a.recycle_reference(index,reference); remaining-=1;
                    if remaining==0 { break; }
                } else { previous=Some(index); }
                next=node.next.get();
            }
            Ok(true)
        }
        fn fixture(count:usize,others:bool)->(PhysicalAllocations,Vec<ProcessPhysicalAllocation>) {
            let mut a=PhysicalAllocations::default(); let mut pages=Vec::new();
            for page in 0..count {
                let allocation=sample((page+1)*4096,10000+page,1);
                a.insert(AllocationState::Active,1,allocation); pages.push(allocation);
            }
            if others {
                for pid in 2..64 { a.insert(AllocationState::Active,pid,sample(pid*4096,20000+pid,1)); }
                // Unselected newer head and an alias retained in deferred state.
                a.insert(AllocationState::Active,1,sample(0x70000000,90000,2));
                a.insert(AllocationState::Deferred,1,sample(0x80000000,10063,1));
            }
            (a,pages)
        }
        fn same(a:&PhysicalAllocations,b:&PhysicalAllocations) {
            assert_eq!(a.active.slots,b.active.slots); assert_eq!(a.deferred.slots,b.deferred.slots);
            assert_eq!((a.active.len,a.deferred.len,a.free),(b.active.len,b.deferred.len,b.free));
            assert_eq!(a.nodes.len(),b.nodes.len());
            for (a,b) in a.nodes.iter().zip(b.nodes.iter()) {
                assert!(a.allocation==b.allocation); assert_eq!(a.next.get(),b.next.get());
                assert_eq!(a.previous.get(),b.previous.get());
                assert_eq!([a.pages.low,a.pages.high,a.pages.upper_low,a.pages.upper_high],
                    [b.pages.low,b.pages.high,b.pages.upper_low,b.pages.upper_high]);
            }
            for p in 0..REFERENCE_PARTITIONS { assert_eq!(a.references.partitions[p].slots,b.references.partitions[p].slots); }
            assert_eq!(reference_values(&a.references), reference_values(&b.references));
        }
        let (mut a,pages)=fixture(4096,false); let (mut old,_)=fixture(4096,false);
        INDEX_SLOT_READS.store(0,Relaxed);
        assert_eq!(old_retire(&mut old,1,4096,4097*4096,&pages,|_,_|Ok::<(),()>(())),Ok(true));
        let before=INDEX_SLOT_READS.swap(0,Relaxed);
        assert_eq!(a.try_retire_pages(1,4096,4097*4096,&pages,|_,_|Ok::<(),()>(())),Ok(true));
        let after=INDEX_SLOT_READS.swap(0,Relaxed);
        assert_eq!(before-after,4096); same(&a,&old);
        println!("RETIREMENT-HEAD-SLOT pages=4096 old-probe-reads={before} new-probe-reads={after} removed-head-lookups=4096");
        for (others,keep_unselected) in [(false,false),(true,false),(true,true)] {
            for fail in [0,31,127,usize::MAX] {
                let (mut a,pages)=fixture(128,others); let (mut old,_)=fixture(128,others);
                if others && !keep_unselected {
                    assert!(a.take(AllocationState::Active,1,0x70000000,2)
                        ==old.take(AllocationState::Active,1,0x70000000,2));
                }
                let mut seen=Vec::new(); let mut previous=Vec::new();
                let expected=old_retire(&mut old,1,4096,129*4096,&pages,|allocation,last| {
                    previous.push((allocation,last)); if previous.len()-1==fail { Err(51) } else { Ok(()) }
                });
                let actual=a.try_retire_pages(1,4096,129*4096,&pages,|allocation,last| {
                    seen.push((allocation,last)); if seen.len()-1==fail { Err(51) } else { Ok(()) }
                });
                assert_eq!(actual,expected); assert!(seen==previous); same(&a,&old);
            }
        }
    }

    #[test]
    fn head_updates_reuse_pid_lookup_and_preserve_node_chains_bounds_and_recycling() {
        use super::*;
        use core::sync::atomic::Ordering::Relaxed;
        fn old_insert(a: &mut PhysicalAllocations, state: AllocationState, pid: usize, allocation: ProcessPhysicalAllocation) {
            a.references.increment(PhysicalAllocations::key(allocation));
            let mut node=Node { allocation,next:Link::new(a.heads(state).get(pid)),previous:Link::new(None),pages:PageBounds::EMPTY,
                lookup_next:Link::new(None),owner:pid,state,unmapped:false };
            if matches!(state,AllocationState::Active) {
                if let Some(next)=node.next.get() { node.pages=a.nodes[next].pages; }
                if allocation.page_count==1 { node.pages.include(allocation.base_va); }
            }
            let index=if let Some(free)=a.free {
                a.free=a.nodes[free].next.get(); a.nodes.replace(free,node); free
            } else { a.nodes.push(node); a.nodes.len()-1 };
            if let Some(next)=a.nodes[index].next.get() { a.nodes[next].previous=Link::new(Some(index)); }
            a.lookup.get_mut().insert(&a.nodes,index);
            a.heads_mut(state).insert(pid,index);
        }
        fn same(a: &PhysicalAllocations,b: &PhysicalAllocations) {
            assert_eq!(a.active.slots,b.active.slots); assert_eq!(a.deferred.slots,b.deferred.slots);
            assert_eq!((a.active.len,a.deferred.len,a.free),(b.active.len,b.deferred.len,b.free));
            assert_eq!(a.nodes.len(),b.nodes.len());
            for (a,b) in a.nodes.iter().zip(b.nodes.iter()) {
                assert!(a.allocation==b.allocation); assert_eq!(a.next.get(),b.next.get());
                assert_eq!(a.previous.get(),b.previous.get());
                assert_eq!([a.pages.low,a.pages.high,a.pages.upper_low,a.pages.upper_high],
                    [b.pages.low,b.pages.high,b.pages.upper_low,b.pages.upper_high]);
            }
            for p in 0..REFERENCE_PARTITIONS {
                assert_eq!(a.references.partitions[p].slots,b.references.partitions[p].slots);
                assert_eq!(a.references.partitions[p].len,b.references.partitions[p].len);
            }
            assert_eq!(reference_values(&a.references), reference_values(&b.references));
        }
        let pids: Vec<_>=(0..usize::MAX).filter(|pid|pid.hash()&63==15).take(16).collect();
        for state in [AllocationState::Active,AllocationState::Deferred] {
            let mut a=PhysicalAllocations::default(); let mut old=PhysicalAllocations::default();
            a.heads_mut(state).try_reserve(32).unwrap(); old.heads_mut(state).try_reserve(32).unwrap();
            a.references.insert((700,1),0); old.references.insert((700,1),0);
            for pass in 0..2 {
                INDEX_SLOT_READS.store(0,Relaxed);
                for (i,&pid) in pids.iter().enumerate() { old_insert(&mut old,state,pid,sample((i+1+pass*16)*4096,700,1)); }
                let before=INDEX_SLOT_READS.swap(0,Relaxed);
                for (i,&pid) in pids.iter().enumerate() { a.insert(state,pid,sample((i+1+pass*16)*4096,700,1)); }
                let after=INDEX_SLOT_READS.swap(0,Relaxed);
                let expected = if PAGE_WORD_COUNTS { (272,136) } else { (288,152) };
                assert_eq!((before,after),expected); same(&a,&old);
                println!("HEAD-UPDATE active={} pass={pass} colliding-pids=16 old-probe-reads={before} new-probe-reads={after}",matches!(state,AllocationState::Active));
            }
            for turn in 0..1000 {
                let pid=(turn*17)%67;
                if turn%9==0 {
                    a.remove_pid(state,pid,|_,_|{}); old.remove_pid(state,pid,|_,_|{});
                } else {
                    let allocation=sample((turn%97)*4096,(turn*7)%101,1+turn%3);
                    a.insert(state,pid,allocation); old_insert(&mut old,state,pid,allocation);
                }
                same(&a,&old);
            }
        }
    }

    #[test]
    fn reference_buffer_hints_and_reverse_path_preserve_original_stable_selection() {
        use super::*;
        for order in [vec![], vec![1, 2, 3, 4, 5], vec![5, 4, 3, 2, 1], vec![2, 5, 1, 2, 4, 3, 5]] {
            let mut allocations = PhysicalAllocations::default();
            for (index, &va) in order.iter().enumerate() {
                let mut allocation = sample(va * 4096, 100 + index, 1);
                allocation.owns_frame_cap = index % 2 == 0;
                allocations.insert(AllocationState::Active, 1, allocation);
            }
            let mut original: Vec<_> = allocations.page_reference_walk(1, 0, usize::MAX).collect();
            original.sort_by_key(|r| r.allocation.base_va);
            original.dedup_by_key(|r| r.allocation.base_va);
            // The overflowing capacity hint must decline without limiting
            // collection. Sparse/duplicate rows keep exact newest handles.
            for capacity in [0, 1, 16, usize::MAX] {
                let actual = allocations.page_references_reserved(1, 0, usize::MAX, capacity);
                assert_eq!(actual.len(), original.len());
                for (actual, original) in actual.iter().zip(&original) {
                    assert!(actual.allocation == original.allocation);
                    assert_eq!((actual.owner, actual.index), (original.owner, original.index));
                }
            }
        }
    }

    #[test]
    fn compact_links_preserve_zero_and_large_indices_in_one_word() {
        use super::Link;
        assert_eq!(core::mem::size_of::<Link>(), core::mem::size_of::<usize>());
        for index in [None, Some(0), Some(1), Some(511), Some(usize::MAX - 1)] {
            assert_eq!(Link::new(index).get(), index);
        }
        // An actual Vec node can never have this index; reject rather than
        // silently encode it as the empty link.
        assert!(std::panic::catch_unwind(|| Link::new(Some(usize::MAX))).is_err());
    }

    #[test]
    fn compact_nodes_recover_cap_flag_overhead_and_preserve_it_through_reuse() {
        use super::*;
        struct OldNode {
            _allocation: ProcessPhysicalAllocation,
            _next: Option<usize>,
            _previous: Link,
            _pages: PageBounds,
            _lookup_next: core::cell::Cell<Link>,
            _owner: usize,
            _state: AllocationState,
        }
        assert_eq!(core::mem::size_of::<OldNode>() - core::mem::size_of::<Node>(), core::mem::size_of::<usize>());
        assert_eq!(core::mem::size_of::<PageBounds>(), 16);
        if usize::BITS == 64 { assert_eq!(core::mem::size_of::<Slot>(), 64); }
        let mut allocations = PhysicalAllocations::default();
        for page in 0..513 {
            let mut allocation = sample((page + 1) * 4096, 100 + page % 17, 1);
            allocation.owns_frame_cap = page % 2 == 0;
            allocations.insert(AllocationState::Active, 1, allocation);
        }
        allocations.defer_all(1);
        let rows: Vec<_> = allocations.for_pid(AllocationState::Deferred, 1).collect();
        assert_eq!(rows.len(), 513);
        for (offset, row) in rows.iter().enumerate() {
            assert_eq!(row.base_va, (513 - offset) * 4096);
            assert_eq!(row.owns_frame_cap, (512 - offset) % 2 == 0);
        }
        let mut last_references = 0;
        allocations.remove_pid(AllocationState::Deferred, 1, |_, last| {
            last_references += usize::from(last);
        });
        assert_eq!(last_references, 17);
        let capacity = allocations.nodes.capacity();
        for turn in 0..1024 {
            let mut allocation = sample(4096, 8000 + turn, 1);
            allocation.owns_frame_cap = turn % 2 == 0;
            allocations.insert(AllocationState::Active, 2, allocation);
            assert_eq!(allocations.for_pid(AllocationState::Active, 2).next().unwrap().owns_frame_cap, allocation.owns_frame_cap);
            allocations.remove_pid(AllocationState::Active, 2, |row, last| {
                assert!(row == allocation);
                assert!(last);
            });
        }
        assert_eq!(allocations.nodes.len(), 513);
        assert_eq!(allocations.nodes.capacity(), capacity);
        let bytes = allocations.nodes.storage_bytes();
        assert!(bytes < capacity * core::mem::size_of::<Node>());
        println!("OWNERSHIP-LINK old-node={} page-slot={} capacity={capacity} saved-bytes={}",
            core::mem::size_of::<OldNode>(), core::mem::size_of::<Slot>(),
            capacity * core::mem::size_of::<OldNode>() - bytes);
    }

    use super::*;
    use AllocationState::Active;

    fn assert_lookup_integrity(a: &PhysicalAllocations, pids: &[usize]) {
        let lookup = a.lookup.borrow();
        let mut indexed = alloc::vec![false; a.nodes.len()];
        let mut counts = alloc::vec![0; pids.len()];
        for (partition, table) in lookup.partitions.iter().enumerate() {
            let mut count = 0;
            for (bucket, head) in table.buckets.iter().enumerate() {
                let mut next = head.get();
                while let Some(index) = next {
                    assert!(!indexed[index], "duplicate or cyclic lookup node");
                    indexed[index] = true;
                    let node = a.nodes.read(index);
                    counts[pids.iter().position(|&pid| pid == node.owner).unwrap()] += 1;
                    let hash = AllocationLookup::hash(node.owner, node.allocation.base_va, node.allocation.page_count);
                    assert_eq!(AllocationLookup::partition(hash), partition);
                    assert_eq!(hash & (table.buckets.len() - 1), bucket);
                    count += 1;
                    next = node.lookup_next.get();
                }
            }
            assert_eq!(count, table.len);
        }
        let mut extents = lookup.extent_nodes.clone();
        assert!(extents.len() <= EXTENT_HINTS);
        extents.sort_unstable();
        for (i, &index) in extents.iter().enumerate() {
            assert!(indexed[index] && a.nodes.read(index).allocation.page_count != 1);
            assert!(i == 0 || extents[i - 1] != index);
        }
        let mut live = alloc::vec![false; a.nodes.len()];
        for (position, &pid) in pids.iter().enumerate() {
            assert_eq!(lookup.owners.get(pid).unwrap_or(0), counts[position]);
            let unaligned = [Active, AllocationState::Deferred].into_iter()
                .flat_map(|state| a.for_pid(state, pid))
                .filter(|allocation| allocation.page_count == 1
                    && allocation.base_va & (super::super::USER_PAGE_SIZE - 1) != 0).count();
            let expected = if lookup.owners.get(pid).is_some() { unaligned } else { 0 };
            assert_eq!(lookup.unaligned.get(pid).unwrap_or(0), expected);
            let extents = [Active, AllocationState::Deferred].into_iter()
                .flat_map(|state| a.for_pid(state, pid))
                .filter(|allocation| allocation.page_count != 1).count();
            let expected_extents = if lookup.owners.get(pid).is_some() { extents } else { 0 };
            assert_eq!(lookup.extents.get(pid).unwrap_or(0), expected_extents);
            for state in [Active, AllocationState::Deferred] {
                let mut next = a.heads(state).get(pid);
                let mut previous = None;
                while let Some(index) = next {
                    assert!(!live[index]);
                    live[index] = true;
                    assert_eq!(a.nodes.read(index).owner, pid);
                    assert!(a.nodes[index].state == state);
                    assert_eq!(a.nodes[index].previous.get(), previous);
                    assert!(a.linked(index));
                    assert_eq!(indexed[index], lookup.owners.get(pid).is_some());
                    previous = Some(index);
                    next = a.nodes[index].next.get();
                }
            }
        }
        for index in 0..a.nodes.len() {
            assert!(!indexed[index] || live[index], "indexed recycled node");
        }
        let mut next = a.free;
        while let Some(index) = next {
            assert!(!live[index], "duplicate or cyclic free node");
            assert!(a.nodes[index].previous.get().is_none());
            live[index] = true;
            next = a.nodes[index].next.get();
        }
        assert!(live.into_iter().all(|present| present));
    }

    #[test]
    fn failed_optional_growth_drops_only_its_owner_without_losing_references() {
        let mut a = PhysicalAllocations::default();
        for pid in [1, 2] {
            a.insert_many(Active, pid, (0..256).map(|page| sample(page * 4096, pid * 10000 + page, 1)));
            assert!(a.index_owner(pid));
        }
        a.lookup.get_mut().fail_growth = true;
        a.insert_many(Active, 1, (256..2304).map(|page| sample(page * 4096, 10000 + page, 1)));
        assert!(!a.lookup.borrow().fail_growth);
        assert!(a.lookup.borrow().owners.get(1).is_none());
        assert_eq!(a.lookup.borrow().owners.get(2), Some(256));
        assert_lookup_integrity(&a, &[1, 2]);
        assert_eq!(a.find(Active, 1, 0, 1).unwrap().base_page, 10000);
        assert_eq!(a.find(Active, 2, 0, 1).unwrap().base_page, 20000);
        assert_lookup_integrity(&a, &[1, 2]);
        a.remove_pid(Active, 1, |_, last| assert!(last));
        a.remove_pid(Active, 2, |_, last| assert!(last));
        assert_lookup_integrity(&a, &[1, 2]);
        assert_eq!(a.lookup.borrow().owners.len, 0);
    }

    #[test]
    fn indexed_unlink_avoids_unrelated_prefix_walks_and_keeps_exact_reference_lifetime() {
        let mut a = PhysicalAllocations::default();
        let count = 16384;
        for page in 0..count {
            let row = sample((page + 1) * 4096, 100000 + page, 1);
            a.insert(Active, 1, row);
            if page % 2 == 0 { a.insert(Active, 2, row); }
        }
        // The first deep unlink builds the optional complete index, including
        // its real construction work. Later views reuse it without scanning
        // the newer unrelated ownership prefix.
        a.take_point_visits();
        a.unlink_visits.set(0);
        assert!(a.take(Active, 1, 4096, 1).is_some());
        assert_eq!(a.unlink_visits.replace(0), LOOKUP_SCAN_THRESHOLD);
        let construction = a.take_point_visits();
        assert!(construction >= count * 2);
        let mut scalar_visits = 0;
        for page in 1..65 {
            let va = (page + 1) * 4096;
            scalar_visits += a.for_pid(Active, 1).position(|row| row.base_va == va).unwrap() + 1;
            let row = a.find(Active, 1, va, 1).unwrap();
            let before = a.count(row);
            assert!(a.try_take(Active, 1, va, 1, |found, last| {
                assert!(found == row);
                assert_eq!(last, before == 1);
                Err::<(), _>(7)
            }) == Err(7));
            assert_eq!(a.count(row), before);
            assert!(a.find(Active, 1, va, 1) == Some(row));
            assert!(a.try_take(Active, 1, va, 1, |found, last| {
                assert!(found == row);
                assert_eq!(last, before == 1);
                Ok::<(), ()>(())
            }).unwrap() == Some(row));
            assert_eq!(a.count(row), before - 1);
        }
        assert_eq!(a.unlink_visits.get(), 0);
        let probes = a.take_point_visits();
        assert!(probes < scalar_visits / 64);
        assert_lookup_integrity(&a, &[1, 2]);
        println!("INDEXED-UNLINK owner-rows={count} queries=64 old-prefix-visits={scalar_visits} new-prefix-visits=0 bucket-probes={probes} first-build-probes={construction}");
    }

    #[test]
    fn indexed_page_batches_match_reverse_scalar_order_for_shuffled_chains_and_failure_prefixes() {
        fn fixture() -> PhysicalAllocations {
            let mut a = PhysicalAllocations::default();
            // Odd multiplier permutes a power-of-two range. Chain order is
            // deliberately unrelated to VA order and includes outside aliases.
            for offset in 0..4096 {
                let va = (offset * 337 % 4096 + 1) * 4096;
                let row = sample(va, 100000 + va / 4096 % 31, 1);
                a.insert(Active, 1, row);
                if offset % 2 == 0 { a.insert(Active, 2, row); }
            }
            a.insert(AllocationState::Deferred, 1, sample(0x9000000, 100000, 1));
            a
        }
        for length in [1, 16, 64, 65, 127, 512, 1024] {
            for failure in [0, 7, 63, 64, length - 1, usize::MAX] {
                let mut scalar = fixture();
                let mut batch = fixture();
                assert!(batch.index_owner(1));
                let pages: Vec<_> = (0..length).map(|offset| {
                    scalar.find(Active, 1, (offset * 3 + 1) * 4096, 1).unwrap()
                }).collect();
                let mut expected = Vec::new();
                for (offset, page) in pages.iter().rev().enumerate() {
                    expected.push((page.base_va, scalar.count(*page) == 1));
                    if offset == failure { break; }
                    assert!(scalar.take(Active, 1, page.base_va, 1).unwrap().0 == *page);
                }
                let mut observed = Vec::new();
                let result = batch.try_retire_pages(1, 4096, 4097 * 4096, &pages, |page, last| {
                    let offset = observed.len();
                    observed.push((page.base_va, last));
                    if offset == failure { Err(17) } else { Ok(()) }
                });
                assert_eq!(result, if failure < length { Err(17) } else { Ok(true) });
                assert_eq!(observed, expected);
                assert_eq!(batch.unlink_visits.get(), 0);
                for pid in [1, 2] {
                    for state in [Active, AllocationState::Deferred] {
                        assert!(batch.for_pid(state, pid).eq(scalar.for_pid(state, pid)));
                    }
                }
                assert_eq!(batch.free, scalar.free);
                assert_eq!(reference_slots(&batch), reference_slots(&scalar));
                assert_lookup_integrity(&batch, &[1, 2]);
            }
            let mut scalar = fixture();
            let mut batch = fixture();
            assert!(batch.index_owner(1));
            let pages: Vec<_> = (0..length).map(|offset| {
                scalar.find(Active, 1, (offset * 3 + 1) * 4096, 1).unwrap()
            }).collect();
            for page in pages.iter().rev() { scalar.defer(1, page.base_va, 1).unwrap(); }
            assert!(batch.try_defer_pages(1, 4096, 4097 * 4096, &pages));
            assert_eq!(batch.unlink_visits.get(), 0);
            for state in [Active, AllocationState::Deferred] {
                assert!(batch.for_pid(state, 1).eq(scalar.for_pid(state, 1)));
            }
            assert_eq!(reference_slots(&batch), reference_slots(&scalar));
            assert_lookup_integrity(&batch, &[1, 2]);
            // Both chains can be joined, partly retired, restored after an
            // error, then reused with another PID without stale backlinks.
            batch.defer_all(1);
            let mut released = 0;
            assert_eq!(batch.try_remove_pid(AllocationState::Deferred, 1, |_, _| {
                released += 1;
                if released == 19 { Err(9) } else { Ok(()) }
            }), Err(9));
            assert_lookup_integrity(&batch, &[1, 2]);
            batch.remove_pid(AllocationState::Deferred, 1, |_, _| {});
            for offset in 0..100 { batch.insert(Active, 3, sample(offset * 4096, 200000 + offset, 1)); }
            assert_lookup_integrity(&batch, &[1, 2, 3]);
        }
    }

    #[test]
    fn indexed_snapshots_decline_ambiguous_stale_reordered_and_outside_records_without_edits() {
        for length in [2, 65, 257] {
            for change in 0..8 {
                let mut a = PhysicalAllocations::default();
                for offset in 0..2048 { a.insert(Active, 1, sample((offset + 1) * 4096, 10000 + offset, 1)); }
                assert!(a.index_owner(1));
                let mut pages: Vec<_> = (0..length).map(|offset|
                    a.find(Active, 1, (offset * 3 + 1) * 4096, 1).unwrap()).collect();
                match change {
                    0 => pages[0].start_slot += 1,
                    1 => pages[0].base_page += 1,
                    2 => pages[0].owns_frame_cap = false,
                    3 => pages[0].page_count = 2,
                    4 => pages.swap(0, 1),
                    5 => pages[1] = pages[0],
                    6 => { a.insert(Active, 1, sample(4096, 99000, 1)); }
                    _ => pages[0].base_va = 0,
                }
                let before = a.for_pid(Active, 1).collect::<Vec<_>>();
                let references = reference_slots(&a);
                assert!(a.indexed_page_positions(1, 4096, 2049 * 4096, &pages).is_none());
                assert_eq!(a.try_retire_pages(1, 4096, 2049 * 4096, &pages, |_, _| {
                    panic!("declined snapshot must not release")
                }), Ok::<_, ()>(false));
                assert!(!a.try_defer_pages(1, 4096, 2049 * 4096, &pages));
                assert!(a.for_pid(Active, 1).eq(before));
                assert_eq!(reference_slots(&a), references);
                assert_lookup_integrity(&a, &[1]);
            }
        }
    }

    #[test]
    fn large_indexed_snapshots_skip_unrelated_prefix_without_growing_optional_storage() {
        for length in [65, 128, 513, 1024] {
            for defer in [false, true] {
                let mut a = PhysicalAllocations::default();
                for offset in 0..8192 {
                    a.insert(Active, 1, sample((offset + 1) * 4096, 10000 + offset, 1));
                }
                let pages: Vec<_> = (0..length).map(|offset|
                    sample((offset + 1) * 4096, 10000 + offset, 1)).collect();
                let end = (length + 1) * 4096;
                a.unlink_visits.set(0);
                assert!(a.page_prefix_matches(1, 4096, end, &pages));
                let old_prefix = a.unlink_visits.replace(0);
                assert_eq!(old_prefix, 8192);
                assert!(a.index_owner(1));
                let capacities: Vec<_> = a.lookup.borrow().partitions.iter()
                    .map(|part| part.buckets.capacity()).collect();
                a.lookup.get_mut().fail_growth = true;
                a.point_visits.set(0);
                let mut callbacks = 0;
                if defer {
                    assert!(a.try_defer_pages(1, 4096, end, &pages));
                    assert!(a.for_pid(AllocationState::Deferred, 1).eq(pages.iter().copied()));
                } else {
                    assert_eq!(a.try_retire_pages(1, 4096, end, &pages, |page, last| {
                        assert!(page == pages[length - callbacks - 1]);
                        assert!(last);
                        callbacks += 1;
                        Ok::<(), ()>(())
                    }), Ok(true));
                    assert_eq!(callbacks, length);
                }
                assert_eq!(a.unlink_visits.get(), 0);
                assert_eq!(a.for_pid(Active, 1).count(), 8192 - length);
                assert!(a.lookup.borrow().fail_growth);
                assert_eq!(capacities, a.lookup.borrow().partitions.iter()
                    .map(|part| part.buckets.capacity()).collect::<Vec<_>>());
                println!("LARGE-PAGE-RETIRE pages={length} defer={defer} old-preflight-nodes={old_prefix} new-chain-nodes=0 bucket-probes={}",
                    a.point_visits.get());
                assert_lookup_integrity(&a, &[1]);
            }
        }
    }

    #[test]
    fn large_page_snapshot_cost_guard_keeps_whole_owner_and_unindexed_walks() {
        for count in [65, 513, 1024, 4096] {
            let mut a = PhysicalAllocations::default();
            let pages: Vec<_> = (0..count).map(|offset|
                sample((offset + 1) * 4096, 10000 + offset, 1)).collect();
            for &page in &pages { a.insert(Active, 1, page); }
            let end = (count + 1) * 4096;
            assert!(a.indexed_page_positions(1, 4096, end, &pages).is_none());
            assert!(a.index_owner(1));
            assert!(a.indexed_page_positions(1, 4096, end, &pages).is_none());
            if count == 4096 {
                assert!(a.indexed_page_positions(1, 4096, end, &pages[..1024]).is_some());
                assert!(a.indexed_page_positions(1, 4096, end, &pages[..1025]).is_none());
            }
            let mut callbacks = 0;
            assert_eq!(a.try_retire_pages(1, 4096, end, &pages, |page, last| {
                assert!(page == pages[count - callbacks - 1]);
                assert!(last);
                callbacks += 1;
                Ok::<(), ()>(())
            }), Ok(true));
            assert_eq!(callbacks, count);
            assert!(a.for_pid(Active, 1).next().is_none());
            assert_lookup_integrity(&a, &[1]);
        }
    }

    #[test]
    fn failed_unlink_index_activation_keeps_the_record_and_recovers_on_a_later_request() {
        let mut a = PhysicalAllocations::default();
        for offset in 0..2048 { a.insert(Active, 1, sample((offset + 1) * 4096, 10000 + offset, 1)); }
        let before = a.for_pid(Active, 1).collect::<Vec<_>>();
        let references = reference_slots(&a);
        a.lookup.get_mut().fail_growth = true;
        assert!(a.try_take(Active, 1, 4096, 1, |_, last| {
            assert!(last);
            Err::<(), _>(19)
        }) == Err(19));
        assert!(!a.lookup.borrow().fail_growth);
        assert!(a.lookup.borrow().owners.get(1).is_none());
        assert!(a.for_pid(Active, 1).eq(before));
        assert_eq!(reference_slots(&a), references);
        assert_lookup_integrity(&a, &[1]);
        assert!(a.try_take(Active, 1, 4096, 1, |_, last| {
            assert!(last);
            Ok::<(), ()>(())
        }).unwrap().is_some());
        assert!(a.lookup.borrow().owners.get(1).is_some());
        assert_lookup_integrity(&a, &[1]);
    }

    #[test]
    fn head_unlink_and_small_owners_do_not_allocate_optional_buckets() {
        for rows in [1, 16, 64, 512] {
            let mut a = PhysicalAllocations::default();
            for offset in 0..rows { a.insert(Active, 1, sample(offset * 4096, 10000 + offset, 1)); }
            loop {
                let head = a.for_pid(Active, 1).next();
                let Some(head) = head else { break; };
                assert!(a.take(Active, 1, head.base_va, 1).unwrap().0 == head);
            }
            assert_eq!(a.unlink_visits.get(), 0);
            assert_eq!(a.lookup.borrow().owners.len, 0);
            assert!(a.lookup.borrow().partitions.iter().all(|partition| partition.buckets.is_empty()));
            assert_lookup_integrity(&a, &[1]);
        }
    }

    #[test]
    fn long_active_page_hits_survive_optional_index_failure_and_retry() {
        let mut a = PhysicalAllocations::default();
        let first = sample(0, 1, 1);
        for i in 0..512 { a.insert(Active, 1, sample(i * 4096, i + 1, 1)); }
        a.lookup.get_mut().fail_growth = true;
        for _ in 0..PAGE_PROBE_WORK_THRESHOLD / 512 {
            assert!(a.find(Active, 1, 0, 1) == Some(first));
            assert!(a.lookup.borrow().owners.get(1).is_none());
        }
        assert!(!a.lookup.borrow().fail_growth);
        assert_lookup_integrity(&a, &[1]);
        for _ in 0..PAGE_PROBE_WORK_THRESHOLD / 512 {
            assert!(a.find(Active, 1, 0, 1) == Some(first));
        }
        assert!(a.lookup.borrow().owners.get(1).is_some());
        assert_lookup_integrity(&a, &[1]);
        assert!(a.defer(1, 0, 1) == Some(first));
        assert!(a.find(Active, 1, 0, 1).is_none());
        assert!(a.find(AllocationState::Deferred, 1, 0, 1) == Some(first));
    }

    #[test]
    fn repeated_page_misses_amortize_indexing_without_caching_absence() {
        let mut a = PhysicalAllocations::default();
        let missing = 0x800000;
        for i in 0..512 { a.insert(Active, 1, sample(i * 4096, i + 1, 1)); }
        for _ in 1..PAGE_PROBE_WORK_THRESHOLD / 512 {
            assert!(a.find(Active, 1, missing, 1).is_none());
            assert!(a.lookup.borrow().owners.get(1).is_none());
        }
        a.lookup.get_mut().fail_growth = true;
        assert!(a.find(Active, 1, missing, 1).is_none());
        assert!(!a.lookup.borrow().fail_growth);
        assert_lookup_integrity(&a, &[1]);
        a.take_point_visits();
        for i in 0..256 {
            assert!(a.find(Active, 1, missing + i * 4096, 1).is_none());
        }
        let visits = a.take_point_visits();
        assert!(visits < 8192);
        {
            let lookup = a.lookup.borrow();
            let buckets: usize = lookup.partitions.iter().map(|p| p.buckets.capacity()).sum();
            let slots = lookup.owners.slots.capacity() + lookup.unaligned.slots.capacity()
                + lookup.extents.slots.capacity();
            let bytes = buckets * core::mem::size_of::<Link>()
                + slots * core::mem::size_of::<Option<(usize, usize)>>()
                + lookup.extent_nodes.capacity() * core::mem::size_of::<usize>();
            println!("PAGE-MISSES rows=512 queries=256 visits={visits} index-capacity-bytes={bytes}");
        }
        let page = sample(missing, 8888, 1);
        a.insert(Active, 1, page);
        assert!(a.find(Active, 1, missing, 1) == Some(page));
        assert!(a.defer(1, missing, 1) == Some(page));
        assert!(a.find(Active, 1, missing, 1).is_none());
        assert!(a.find(AllocationState::Deferred, 1, missing, 1) == Some(page));
        assert_lookup_integrity(&a, &[1]);
    }

    #[test]
    fn adaptive_point_lookup_reduces_large_image_work_without_small_owner_buckets() {
        let mut small = PhysicalAllocations::default();
        for page in 0..64 { small.insert(Active, 1, sample(page * 4096, 1000 + page, 1)); }
        assert!(small.find(Active, 1, 0, 1).is_some());
        assert!(small.find(Active, 1, 0, 2).is_none());
        assert!(small.lookup.borrow().owners.len == 0);
        assert_eq!(core::mem::size_of::<Slot>(), 64);
        let pages = 16384;
        let mut a = PhysicalAllocations::default();
        for page in 0..pages {
            for pid in [1, 2] { a.insert(Active, pid, sample(0x200000 + page * 4096, 100000 + page, 1)); }
        }
        a.take_point_visits();
        for page in 0..pages {
            for pid in [1, 2] {
                let va = 0x200000 + page * 4096;
                assert_eq!(a.find(Active, pid, va, 1).unwrap().base_page, 100000 + page);
                assert!(a.find(Active, pid, va, 2).is_none());
                assert!(a.find(AllocationState::Deferred, pid, va, 1).is_none());
                assert!(a.find(Active, pid + 10, va, 1).is_none());
            }
        }
        let visits = a.take_point_visits();
        // Includes index construction, not only warmed lookups.
        assert!(visits < pages * 256, "{visits} allocation inspections");
        // Interleaved owners always use explicit keys. Include every key
        // and the chunk array when checking even this storage cost.
        let bytes = a.nodes.storage_bytes();
        assert!(bytes < a.nodes.len() * core::mem::size_of::<Node>());
        println!("ADAPTIVE-OWNERSHIP-LOOKUP owners=2 pages={pages} queries={} old-positive-visits={} new-total-visits={visits} storage-bytes={bytes}",
            pages * 8, pages * (pages + 1));
    }

    #[test]
    fn warmed_point_lookups_follow_duplicate_order_deferral_recycling_and_failed_release() {
        let mut a = PhysicalAllocations::default();
        let mut random = 17u64;
        for turn in 0..2000 {
            for pid in [1, 2] {
                assert!(a.index_owner(pid));
            }
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let pid = 1 + (random >> 32) as usize % 2;
            let state = if random & 1 == 0 { Active } else { AllocationState::Deferred };
            let va = ((random >> 15) as usize % 16) * 4096;
            let pages = 1 + (random >> 20) as usize % 3;
            match turn % 12 {
                0..=4 => a.insert(state, pid, sample(va, 100 + turn % 64, pages)),
                5 => { a.take(state, pid, va, pages); }
                6 => { a.defer(pid, va, pages); }
                7 => a.defer_all(pid),
                8 => {
                    let mut calls = 0;
                    let _ = a.try_remove_pid(state, pid, |_, _| {
                        calls += 1;
                        if calls == 3 { Err(7) } else { Ok(()) }
                    });
                }
                9 => { let _ = a.try_take(state, pid, va, pages, |_, _| Err::<(), _>(7)); }
                10 => {
                    if let Some(reference) = a.page_references(pid, 0, usize::MAX).first().copied() {
                        let replacement = sample(reference.allocation.base_va, 100000 + turn, 1);
                        a.insert(AllocationState::Deferred, pid, replacement);
                        assert!(a.replace_backing(reference, replacement).is_some());
                    }
                }
                _ => a.remove_pid(state, pid, |_, _| {}),
            }
            for pid in [1, 2] {
                for state in [Active, AllocationState::Deferred] {
                    for page in 0..17 {
                        for pages in 0..4 {
                            let expected = a.for_pid(state, pid)
                                .find(|p| p.base_va == page * 4096 && p.page_count == pages);
                            assert!(a.find(state, pid, page * 4096, pages) == expected);
                        }
                    }
                }
            }
            assert_lookup_integrity(&a, &[1, 2]);
        }
    }

    #[test]
    fn indexed_range_snapshots_recheck_live_backing_state_and_recycled_nodes() {
        let mut a = PhysicalAllocations::default();
        let base = 0x400000;
        a.insert_many(Active, 1, (0..2048).map(|offset| sample(base + offset * 4096, 10000 + offset, 1)));
        assert!(a.index_owner(1));
        let reference = a.page_references(1, base, base + 4096)[0];
        let replacement = sample(base, 80000, 1);
        a.insert(AllocationState::Deferred, 1, replacement);
        assert!(a.replace_backing(reference, replacement).is_some());
        let pages = a.small_indexed_pages(1, base, base + 4096, 1).unwrap();
        assert_eq!(pages[0].base_page, 80000);
        a.defer_all(1);
        assert!(a.small_indexed_pages(1, base, base + 4096, 1).unwrap().is_empty());
        a.take(AllocationState::Deferred, 1, base, 1).unwrap();
        a.insert(Active, 1, sample(base, 90000, 1));
        let pages = a.small_indexed_pages(1, base, base + 4096, 1).unwrap();
        assert_eq!(pages[0].base_page, 90000);
        assert_eq!(a.count(pages[0]), 1);
        assert_lookup_integrity(&a, &[1]);
    }

    #[test]
    fn indexed_owners_retire_without_reusing_stale_records() {
        let mut a = PhysicalAllocations::default();
        for pid in 1..=9 {
            a.insert_many(Active, pid, (0..2048).map(|page| sample(page * 4096, 10000 * pid + page, 1)));
        }
        for _ in 0..3 {
            for pid in 1..=9 {
                assert_eq!(a.find(Active, pid, 0, 1).unwrap().base_page, 10000 * pid);
                assert!(a.find(Active, pid, 0, 2).is_none());
            }
        }
        a.remove_pid(Active, 9, |_, _| {});
        a.insert(Active, 9, sample(0, 999999, 1));
        assert_eq!(a.find(Active, 9, 0, 1).unwrap().base_page, 999999);
        assert!(a.find(Active, 9, 4096, 1).is_none());
    }

    #[test]
    fn warmed_lookups_expire_across_extent_split_and_partial_bulk_retirement() {
        for fail_at in [0, 3, 128] {
            let mut a = PhysicalAllocations::default();
            let extent = sample(0x400000, 100000, 128);
            a.insert(Active, 1, extent);
            assert!(a.index_owner(1));
            assert!(a.split_unique_extent(1, extent).is_ok());
            assert!(a.find(Active, 1, extent.base_va, 128).is_none());
            for page in 0..128 {
                assert_eq!(a.find(Active, 1, extent.base_va + page * 4096, 1).unwrap().base_page,
                    extent.base_page + page);
            }
            let start = extent.base_va;
            let end = start + 128 * 4096;
            let pages: Vec<_> = a.page_references(1, start, end).iter().map(|r| r.allocation).collect();
            assert!(a.index_owner(1));
            let mut calls = 0;
            let _ = a.try_retire_pages(1, start, end, &pages, |_, _| {
                if calls == fail_at { return Err(7); }
                calls += 1;
                Ok(())
            });
            for page in 0..128 {
                let va = start + page * 4096;
                let expected = a.for_pid(Active, 1).find(|p| p.base_va == va && p.page_count == 1);
                assert!(a.find(Active, 1, va, 1) == expected);
            }
            let remaining: Vec<_> = a.page_references(1, start, end).iter().map(|r| r.allocation).collect();
            assert!(a.index_owner(1));
            assert!(a.try_defer_pages(1, start, end, &remaining));
            for state in [Active, AllocationState::Deferred] {
                for page in 0..128 {
                    let va = start + page * 4096;
                    let expected = a.for_pid(state, 1).find(|p| p.base_va == va && p.page_count == 1);
                    assert!(a.find(state, 1, va, 1) == expected);
                }
            }
        }
    }

    fn assert_range_oracle(a: &PhysicalAllocations) {
        for pid in [1, 2, 999] {
            for (start, end) in [(0, 1), (0, usize::MAX), (4096, 8192),
                (8193, 65537), (65536, 131072), (0x10000000, 0x10200000),
                (usize::MAX - 8192, usize::MAX), (4096, 4096), (8192, 1)] {
                let expected: Vec<_> = a.for_pid(Active, pid).filter(|p|
                    p.page_count == 1 && p.base_va >= start && p.base_va < end)
                    .map(fields).collect();
                let actual: Vec<_> = a.pages_in_range(pid, start, end).map(fields).collect();
                assert_eq!(actual, expected, "owner={pid} range={start}..{end}");
                let mut expected = Vec::new();
                let mut next = a.active.get(pid);
                while let Some(index) = next {
                    let node = a.nodes.read(index);
                    if node.allocation.page_count == 1 && node.allocation.base_va >= start
                        && node.allocation.base_va < end {
                        expected.push((node.allocation.base_va, fields(node.allocation), index));
                    }
                    next = node.next.get();
                }
                expected.sort_by_key(|row| row.0);
                expected.dedup_by_key(|row| row.0);
                let actual: Vec<_> = a.page_references(pid, start, end).into_iter().map(|p| {
                    assert_eq!(p.owner, pid); (p.allocation.base_va, fields(p.allocation), p.index)
                }).collect();
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn indexed_ranges_visit_requested_keys_instead_of_the_unrelated_owner_prefix() {
        let mut a = PhysicalAllocations::default();
        for page in 0..20000 {
            a.insert(Active, 1, sample(0x10000000 + page * 4096, page + 1, 1));
        }
        assert!(a.index_owner(1));
        for count in [1, 16, 65, 256, 1024, 4096] {
            let start = 0x10000000 + 4096;
            let end = start + count * 4096;
            a.take_range_visits();
            a.take_point_visits();
            let actual = a.page_references(1, start, end);
            assert_eq!(actual.len(), count);
            for (offset, reference) in actual.iter().enumerate() {
                assert_eq!(reference.allocation.base_va, start + offset * 4096);
                assert_eq!(reference.allocation.base_page, offset + 2);
                assert!(a.nodes.read(reference.index).allocation == reference.allocation);
                assert_eq!(a.count(reference.allocation), 1);
            }
            if option_env!("NANAMI_INDEXED_PAGE_RANGES") != Some("0") {
                assert_eq!(a.take_range_visits(), 0);
                assert!(a.take_point_visits() < count * 32);
                assert!(a.indexed_page_walk(1, start, end).is_some());
            }
        }
        assert!(a.indexed_page_walk(1, 0, usize::MAX).is_none());
        assert!(a.indexed_page_walk(1, 0x10000000, 0x10000000 + 8192 * 4096).is_none());
        assert_range_oracle(&a);
    }

    #[test]
    fn indexed_range_preflight_preserves_duplicates_unaligned_records_and_recycled_nodes() {
        let mut a = PhysicalAllocations::default();
        for page in 0..4096 { a.insert(Active, 1, sample(page * 4096, page + 1, 1)); }
        assert!(a.index_owner(1));
        let start = 4096;
        let end = start + 256 * 4096;
        let older = a.find(Active, 1, start, 1).unwrap();
        a.insert(Active, 1, sample(start, 80000, 1));
        assert!(a.indexed_page_walk(1, start, end).is_none());
        assert_eq!(a.page_references(1, start, end)[0].allocation.base_page, 80000);
        assert_range_oracle(&a);
        a.take(Active, 1, start, 1).unwrap();
        assert!(a.page_references(1, start, end)[0].allocation == older);
        a.insert(Active, 1, sample(start + 1, 90000, 1));
        assert!(a.indexed_page_walk(1, start, end).is_none());
        assert_eq!(a.page_references(1, start, end).len(), 257);
        a.defer(1, start + 1, 1).unwrap();
        // Deferred unaligned records conservatively keep the shortcut disabled.
        assert!(a.indexed_page_walk(1, start, end).is_none());
        a.take(AllocationState::Deferred, 1, start + 1, 1).unwrap();
        a.insert(Active, 2, sample(start + 1, 90001, 1));
        if option_env!("NANAMI_INDEXED_PAGE_RANGES") != Some("0") {
            assert!(a.indexed_page_walk(1, start, end).is_some());
        }
        for page in 1..=32 { a.defer(1, page * 4096, 1).unwrap(); }
        assert_eq!(a.page_references(1, start, end).len(), 224);
        assert_range_oracle(&a);
        a.remove_pid(Active, 1, |_, _| {});
        a.remove_pid(AllocationState::Deferred, 1, |_, _| {});
        assert!(a.lookup.borrow().owners.get(1).is_none());
        assert!(a.lookup.borrow().unaligned.get(1).is_none());
        assert_range_oracle(&a);
    }

    #[test]
    fn indexed_range_iterator_allows_unrelated_read_only_queries_to_activate_an_index() {
        let mut a = PhysicalAllocations::default();
        for pid in [1, 2] {
            for page in 0..4096 { a.insert(Active, pid, sample(page * 4096, page + pid * 8192, 1)); }
        }
        assert!(a.index_owner(1));
        let mut walk = a.page_reference_walk(1, 4096, 257 * 4096);
        assert_eq!(walk.next().unwrap().allocation.base_va, 256 * 4096);
        assert!(a.lookup.borrow().owners.get(2).is_none());
        assert!(a.find(Active, 2, 0, 1).is_some());
        assert!(a.lookup.borrow().owners.get(2).is_some());
        assert_eq!(walk.count(), 255);
        assert_lookup_integrity(&a, &[1, 2]);
    }

    #[test]
    fn adjacent_pages_share_a_bucket_group_without_sharing_a_key() {
        const LANES: usize = 64 / core::mem::size_of::<Link>();
        for pid in [1, 23, usize::MAX] {
            for base in [0, 0x1000_0000, usize::MAX & !(LANES * 4096 - 1)] {
                let first = AllocationLookup::hash(pid, base, 1);
                let mut seen = 0usize;
                for page in 0..LANES {
                    let key = AllocationLookup::hash(pid, base + page * 4096, 1);
                    assert_eq!(key / LANES, first / LANES);
                    seen |= 1 << (key % LANES);
                }
                assert_eq!(seen, (1 << LANES) - 1);
            }
        }
    }

    #[test]
    #[ignore = "opt-in host timing of indexed ownership walks across a large working set"]
    fn indexed_snapshot_working_set() {
        use std::{hint::black_box, time::Instant};
        const PAGES: usize = 32 * 1024;
        const START: usize = 0x1000_0000;
        const OWNERS: usize = 4;
        let mut a = PhysicalAllocations::default();
        let begin = Instant::now();
        for pid in 1..=OWNERS {
            for page in 0..PAGES {
                a.insert(Active, pid, sample(START + page * 4096, page + 1, 1));
            }
            assert!(a.index_owner(pid));
        }
        println!("build ns={}", begin.elapsed().as_nanos());
        // Visit every aligned cluster in a different order from insertion.
        // Check point and range costs separately, including the 64-page
        // window used to populate deferred snapshot mappings.
        for span in [1, 64, 512] {
            let count = PAGES / span;
            let mut sum = 0usize;
            a.take_point_visits();
            let begin = Instant::now();
            for turn in 0..count {
                let start = START + ((turn * 157) % count) * span * 4096;
                for pid in 1..=OWNERS {
                    let start = black_box(start);
                    if span == 1 {
                        sum += a.find(Active, pid, start, 1).unwrap().base_page;
                    } else {
                        for row in a.page_reference_walk(pid, start, start + span * 4096) {
                            sum += row.allocation.base_page;
                        }
                    }
                }
            }
            println!("span={span} ns={} probes={}", begin.elapsed().as_nanos(), a.take_point_visits());
            assert_eq!(sum, OWNERS * (PAGES * (PAGES + 1) / 2));
        }
    }

    #[test]
    #[ignore = "opt-in host metadata microbenchmark, not native or hardware latency"]
    fn indexed_range_query_benchmark() {
        use std::{hint::black_box, time::Instant};
        let mut a = PhysicalAllocations::default();
        for page in 0..32768 {
            a.insert(Active, 1, sample(0x10000000 + page * 4096, page + 1, 1));
        }
        assert!(a.index_owner(1));
        for count in [16, 256, 1024] {
            let start = 0x10000000 + 4096;
            let end = start + count * 4096;
            let begin = Instant::now();
            let mut checksum = 0;
            a.take_range_visits();
            a.take_point_visits();
            for _ in 0..1000 {
                for reference in a.page_reference_walk(1, black_box(start), black_box(end)) {
                    checksum ^= black_box(reference.allocation.base_page);
                }
            }
            println!("range-benchmark enabled={} pages={} queries=1000 elapsed-ns={} chain-visits={} key-visits={} checksum={}",
                option_env!("NANAMI_INDEXED_PAGE_RANGES") != Some("0"), count,
                begin.elapsed().as_nanos(), a.take_range_visits(), a.take_point_visits(), checksum);
        }
    }

    #[test]
    fn suffix_bounds_skip_disjoint_twenty_thousand_page_ownership_walks() {
        let mut a = PhysicalAllocations::default();
        for i in 1..=20000 { a.insert(Active, 1, sample(i * 4096, i, 1)); }
        for (start, end) in [(0, 1), (20001 * 4096, 30000 * 4096)] {
            a.range_visits.set(0);
            assert_eq!(a.pages_in_range(1, start, end).count(), 0);
            assert_eq!(a.range_visits.get(), 1);
        }
        a.range_visits.set(0);
        let pages: Vec<_> = a.pages_in_range(1, 19985 * 4096, 20001 * 4096).collect();
        assert_eq!(pages.len(), 16);
        assert_eq!(a.range_visits.get(), 17);
        assert_range_oracle(&a);
    }

    #[test]
    fn suffix_bounds_keep_mmap_gap_between_real_image_stack_and_interpreter_addresses() {
        let mut a = PhysicalAllocations::default();
        for (va, physical) in [(0x400000, 50001), (0x0403f000, 50002), (0x60000000, 50003)] {
            a.insert(Active, 1, sample(va, physical, 1));
        }
        let base = 0x10000000;
        for i in 0..20000 { a.insert(Active, 1, sample(base + i * 4096, i + 1, 1)); }
        a.range_visits.set(0);
        assert_eq!(a.pages_in_range(1, base + 20000 * 4096, base + 20016 * 4096).count(), 0);
        assert_eq!(a.range_visits.get(), 1);
        a.range_visits.set(0);
        assert_eq!(a.pages_in_range(1, base + 19984 * 4096, base + 20000 * 4096).count(), 16);
        assert_eq!(a.range_visits.get(), 17);
        assert_range_oracle(&a);
    }

    #[test]
    fn two_band_bounds_never_exclude_an_inserted_address_when_the_gap_moves() {
        for sequence in [vec![0, usize::MAX, 1, usize::MAX - 1, 500, 100, 200, 300],
            vec![500, 501, 502, 1000, 0, 250, 750, 751, 1, usize::MAX]] {
            let mut bounds = PageBounds::EMPTY;
            let mut points = Vec::new();
            for va in sequence {
                points.push(va); bounds.include(va);
                for &point in &points {
                    let point = PageBounds::key(point);
                    assert!((bounds.low <= point && point <= bounds.high)
                        || (bounds.upper_low <= point && point <= bounds.upper_high));
                }
            }
        }
        let mut bounds = PageBounds::EMPTY;
        for va in [4096, 8192, 0x0403f000, 0x60000000, 0x10000000, 0x10001000] {
            bounds.include(va);
        }
        assert!(!bounds.intersects(0x10002000, 0x10010000));
        assert!(bounds.intersects(0x60000000, 0x60001000));
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn compact_bounds_keep_exact_half_open_queries_across_bucket_transitions() {
        let split = (1usize << 31) * super::super::USER_PAGE_SIZE;
        let last = split + (split - 1) * 32;
        let points = [0, 1, 4095, 4096, split - 1, split, split + 1, split + 4096,
            split + 131071, split + 131072, last - 1, last, last + 1, usize::MAX - 1];
        let mut a = PhysicalAllocations::default();
        for (i, &va) in points.iter().enumerate() {
            a.insert(Active, 1, sample(va, i + 1, 1));
        }
        for start in points {
            for end in points.into_iter().chain([start + 1, usize::MAX]) {
                let expected: Vec<_> = points.iter().copied().rev()
                    .filter(|&va| va >= start && va < end).collect();
                let actual: Vec<_> = a.pages_in_range(1, start, end).map(|a| a.base_va).collect();
                assert_eq!(actual, expected, "{start:#x}..{end:#x}");
            }
        }
    }

    #[test]
    fn suffix_bounds_follow_mixed_unlinks_owner_reuse_and_failed_retirement() {
        let mut a = PhysicalAllocations::default();
        let mut random = 0x51a7e9usize;
        for step in 0..2000 {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            let pid = 1 + ((random >> 16) & 1);
            let va = ((random >> 8) % 32) * 4096 + usize::from(step % 13 == 0);
            match step % 11 {
                0..=4 => a.insert(Active, pid, sample(va, step + 100, 1 + usize::from(step % 7 == 0))),
                5 => { a.defer(pid, va, 1); }
                6 => { a.take(Active, pid, va, 1); }
                7 => { a.take_unique_deferred(pid, va, 1); }
                8 => {
                    let mut calls = 0;
                    let _: Result<(), ()> = a.try_remove_pid(Active, pid, |_, _| {
                        calls += 1; if calls == 2 { Err(()) } else { Ok(()) }
                    });
                }
                9 => { a.defer_all(pid); }
                _ => { a.remove_pid(AllocationState::Deferred, pid, |_, _| {}); }
            }
            assert_range_oracle(&a);
        }
        a.insert(Active, 1, sample(usize::MAX, 99999, 1));
        a.insert(Active, 1, sample(usize::MAX - 4096, 99998, 1));
        assert_range_oracle(&a);
    }

    #[test]
    fn suffix_bounds_preserve_split_replacement_batch_deferral_and_error_prefix() {
        let (mut a, pages) = retirement_fixture();
        let mut calls = 0;
        assert_eq!(a.try_retire_pages(1, 4096, 514 * 4096, &pages, |_, _| {
            calls += 1; if calls == 11 { Err(()) } else { Ok(()) }
        }), Err(()));
        assert_range_oracle(&a);
        let remaining: Vec<_> = a.page_references(1, 4096, 514 * 4096)
            .into_iter().map(|p| p.allocation).collect();
        assert!(a.try_defer_pages(1, 4096, 514 * 4096, &remaining));
        assert_range_oracle(&a);
        let extent = sample(4096, 50000, 32);
        a.insert(Active, 1, extent);
        a.split_unique_extent(1, extent).unwrap();
        assert_range_oracle(&a);
        let reference = a.page_references(1, 4096, 8192)[0];
        let replacement = sample(4096, 60000, 1);
        a.insert(AllocationState::Deferred, 1, replacement);
        assert!(a.replace_backing(reference, replacement).is_some());
        assert_range_oracle(&a);
    }

    fn reference_slots(allocations: &PhysicalAllocations) -> Vec<Option<((usize, usize), usize)>> {
        let mut rows: Vec<_> = allocations
            .references
            .partitions
            .iter()
            .flat_map(|index| index.slots.iter().copied())
            .collect();
        let mut pages: Vec<_> = allocations.references.pages.entries().collect();
        pages.sort_unstable_by_key(|entry| entry.0);
        rows.extend(pages.into_iter().map(|(page, count)| Some(((page, 1), count))));
        rows
    }

    fn reference_values(references: &ReferenceCounts) -> alloc::collections::BTreeMap<(usize, usize), usize> {
        references.partitions.iter().flat_map(|index| index.slots.iter().flatten().copied())
            .chain(references.pages.entries().map(|(page, count)| ((page, 1), count))).collect()
    }

    fn reference_count(allocations: &PhysicalAllocations) -> usize {
        allocations
            .references
            .partitions
            .iter()
            .map(|index| index.len)
            .sum::<usize>() + allocations.references.pages.entries().count()
    }
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    struct Colliding(usize);
    impl Key for Colliding {
        fn hash(self) -> usize {
            15
        }
    }

    #[test]
    fn reference_increment_uses_one_probe_and_matches_get_insert_through_growth_and_removal() {
        use core::sync::atomic::Ordering::Relaxed;
        let mut keys=Vec::new();
        for page in 0..usize::MAX {
            // Exercise the legacy extent index's exact collision/probe
            // invariant independently of the new single-page representation.
            let key=(page,2);
            if ReferenceCounts::partition(key)==0 && key.hash()&63==15 { keys.push(key); }
            if keys.len()==16 { break; }
        }
        let mut old=ReferenceCounts::default(); let mut current=ReferenceCounts::default();
        old.partitions[0].try_reserve(32).unwrap(); current.partitions[0].try_reserve(32).unwrap();
        for pass in 0..2 {
            INDEX_SLOT_READS.store(0,Relaxed);
            for &key in &keys { let value=old.get(key).unwrap_or(0); old.insert(key,value+1); }
            let before=INDEX_SLOT_READS.swap(0,Relaxed);
            for &key in &keys { current.increment(key); }
            let after=INDEX_SLOT_READS.swap(0,Relaxed);
            assert_eq!((before,after),(272,136));
            for &key in &keys { assert_eq!(current.get(key),Some(pass+1)); }
            println!("REFERENCE-UPDATE pass={pass} colliding-keys=16 old-slot-reads={before} new-slot-reads={after}");
        }
        for turn in 0..3000 {
            let key=((turn*73)%257,1+turn%5);
            if turn%3==0 { assert_eq!(current.remove(key),old.remove(key)); }
            else { let count=old.get(key).unwrap_or(0); old.insert(key,count+1); current.increment(key); }
            for partition in 0..REFERENCE_PARTITIONS {
                assert_eq!(current.partitions[partition].len,old.partitions[partition].len);
                assert!(current.partitions[partition].slots==old.partitions[partition].slots);
            }
            assert_eq!(reference_values(&current), reference_values(&old));
        }
        for key in keys {
            while current.get(key).is_some() {
                let entry=current.entry(key);
                let count=old.get(key).unwrap();
                current.retire(entry);
                if count==1 { old.remove(key); } else { old.insert(key,count-1); }
                assert_eq!(current.get(key),old.get(key));
            }
        }
    }

    #[test]
    fn insertion_reuses_the_probed_vacancy_and_matches_previous_growth_and_churn() {
        use core::sync::atomic::Ordering::Relaxed;
        fn old_insert(index: &mut Index<Colliding>, key: Colliding, value: usize) {
            if let Some(slot) = index.locate(key) { index.slots[slot]=Some((key,value)); return; }
            if (index.len+1)*2>index.slots.len() {
                let capacity=index.slots.len().saturating_mul(2).max(16);
                let old=core::mem::replace(&mut index.slots,alloc::vec![None;capacity]);
                index.len=0;
                for (key,value) in old.into_iter().flatten() { old_insert(index,key,value); }
            }
            let mask=index.slots.len()-1;
            let mut slot=key.hash()&mask;
            loop {
                INDEX_SLOT_READS.fetch_add(1,Relaxed);
                if index.slots[slot].is_none() { break; }
                slot=(slot+1)&mask;
            }
            index.slots[slot]=Some((key,value)); index.len+=1;
        }
        let mut current=Index::<Colliding>::default();
        let mut old=Index::<Colliding>::default();
        current.try_reserve(32).unwrap(); old.try_reserve(32).unwrap();
        INDEX_SLOT_READS.store(0,Relaxed);
        for key in 0..16 { old_insert(&mut old,Colliding(key),key); }
        let before=INDEX_SLOT_READS.swap(0,Relaxed);
        for key in 0..16 { current.insert(Colliding(key),key); }
        let after=INDEX_SLOT_READS.swap(0,Relaxed);
        assert_eq!((before,after),(272,136));
        assert!(current.slots==old.slots);
        println!("PHYSICAL-INDEX-VACANCY colliding-inserts=16 old-slot-reads={before} new-slot-reads={after}");
        for turn in 0..3000 {
            let key=Colliding((turn*73)%257);
            if turn%3==0 { assert_eq!(current.remove(key),old.remove(key)); }
            else { current.insert(key,turn); old_insert(&mut old,key,turn); }
            assert_eq!(current.len,old.len); assert!(current.slots==old.slots);
        }
        for key in 0..257 { assert_eq!(current.get(Colliding(key)),old.get(Colliding(key))); }
        let capacity=current.slots.capacity();
        let keys: Vec<_> = current.slots.iter().flatten().map(|&(key,_)|key).collect();
        for key in keys { current.insert(key,0); old_insert(&mut old,key,0); }
        assert_eq!(current.slots.capacity(),capacity);
        assert!(current.slots==old.slots);
    }

    #[test]
    fn collision_clusters_wrap_delete_and_reinsert_without_tombstones() {
        let mut index = Index::<Colliding>::default();
        for key in 0..256 {
            index.insert(Colliding(key), key + 1000);
        }
        for key in (0..256).step_by(3) {
            assert_eq!(index.remove(Colliding(key)), Some(key + 1000));
        }
        for key in 0..256 {
            assert_eq!(
                index.get(Colliding(key)),
                (key % 3 != 0).then_some(key + 1000)
            );
        }
        for key in 0..256 {
            index.insert(Colliding(key), key + 2000);
        }
        for key in (0..256).rev() {
            assert_eq!(index.remove(Colliding(key)), Some(key + 2000));
        }
        assert_eq!(index.len, 0);
        assert!(index.slots.iter().all(Option::is_none));
    }

    #[test]
    fn repeated_pid_and_range_churn_reuses_all_metadata_storage() {
        let mut allocations = PhysicalAllocations::default();
        for iteration in 0..10000 {
            let value = ProcessPhysicalAllocation {
                base_va: 4096,
                start_slot: 1,
                base_page: iteration + 1,
                page_count: 1,
                owns_frame_cap: true,
            };
            allocations.insert(Active, iteration + 1, value);
            assert_eq!(allocations.count(value), 1);
            allocations.remove_pid(Active, iteration + 1, |_, last| assert!(last));
            assert_eq!(allocations.nodes.len(), 1);
            assert_eq!(allocations.active.slots.len(), 16);
            assert!(reference_slots(&allocations).len() <= 16 * 16);
            assert_eq!(reference_count(&allocations), 0);
        }
    }

    #[test]
    fn randomized_index_matches_ordered_map() {
        let mut index = Index::<usize>::default();
        let mut reference = alloc::collections::BTreeMap::new();
        let mut seed = 73u64;
        for step in 0..30000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let key = (seed >> 19) as usize % 4096;
            if seed % 3 == 0 {
                assert_eq!(index.remove(key), reference.remove(&key));
            } else {
                index.insert(key, step);
                reference.insert(key, step);
            }
            assert_eq!(index.len, reference.len());
            assert_eq!(index.get(key), reference.get(&key).copied());
        }
        for key in 0..4096 {
            assert_eq!(index.get(key), reference.get(&key).copied());
        }
    }

    fn sample(va: usize, physical: usize, pages: usize) -> ProcessPhysicalAllocation {
        ProcessPhysicalAllocation {
            base_va: va,
            start_slot: physical + 1,
            base_page: physical,
            page_count: pages,
            owns_frame_cap: true,
        }
    }

    #[test]
    fn indexed_pages_beside_extents_preserve_active_deferred_and_reused_slots() {
        use AllocationState::Deferred;
        const P: usize = super::super::USER_PAGE_SIZE;
        let mut a = PhysicalAllocations::default();
        a.insert_many(Active, 1, (0..8192).map(|i| sample(i * P, i + 1, 1)));
        let base = 32768 * P;
        let left = base - 512 * P;
        let right = base + 512 * P;
        a.insert(Active, 1, sample(left, 10000, 512));
        a.insert(Deferred, 1, sample(right, 20000, 512));
        a.insert(Deferred, 2, sample(base, 30000, 512));
        assert!(a.index_owner(1) && a.index_owner(2));
        a.take_range_visits();
        for i in 0..128 {
            let va = base + i * P;
            assert!(!a.ownership_overlaps(1, va, va + P));
            a.insert(Active, 1, sample(va, 40000 + i, 1));
            assert!(a.ownership_overlaps(1, va, va + P));
        }
        assert!(a.ownership_overlaps(1, base - P, base));
        assert!(a.ownership_overlaps(1, right, right + P));
        assert!(a.ownership_overlaps(2, base, base + P));
        assert_eq!(a.take_range_visits(), 0);
        assert!(a.defer(1, left, 512).is_some());
        assert!(a.ownership_overlaps(1, left + P, left + 2 * P));
        assert!(a.take(Deferred, 1, left, 512).is_some());
        a.insert(Active, 2, sample(left, 50000, 2));
        assert!(!a.ownership_overlaps(1, left, left + P));
        assert!(a.ownership_overlaps(2, left, left + P));
        assert_lookup_integrity(&a, &[1, 2]);
    }

    #[test]
    fn incomplete_extent_index_cannot_prove_an_address_is_unused() {
        use AllocationState::Deferred;
        const P: usize = super::super::USER_PAGE_SIZE;
        let mut a = PhysicalAllocations::default();
        let gap = 0x4000_0000;
        a.insert_many(Active, 1, (0..EXTENT_HINTS).map(|i| sample(i * 2 * P, 1 + i * 2, 2)));
        assert!(a.index_owner(1));
        a.insert(Deferred, 2, sample(gap + 1, 30000, 2));
        a.insert_many(Active, 2, (0..4096).map(|i| sample(i * P, 50000 + i, 1)));
        assert!(a.index_owner(2));
        assert!(a.ownership_overlaps(2, gap + 2 * P, gap + 3 * P));
        assert!(a.take_range_visits() >= 4096);
        a.remove_pid(Active, 1, |_, _| {});
        a.insert(Active, 2, sample(gap + 10 * P, 70000, 2));
        assert!(a.ownership_overlaps(2, gap + 2 * P, gap + 3 * P));
        assert!(a.take(Deferred, 2, gap + 1, 2).is_some());
        assert!(!a.ownership_overlaps(2, gap, gap + 3 * P));
        a.insert(Deferred, 2, sample(usize::MAX - P, 80000, 2));
        assert!(a.ownership_overlaps(2, gap, gap + P));
        assert_lookup_integrity(&a, &[1, 2]);
    }

    #[test]
    fn extent_index_tracks_partial_release_and_owner_eviction() {
        const P: usize = super::super::USER_PAGE_SIZE;
        let mut a = PhysicalAllocations::default();
        for pid in [1, 2] {
            a.insert(Active, pid, sample(P, 100 * pid, 2));
            a.insert(Active, pid, sample(4 * P, 100 * pid + 10, 2));
            assert!(a.index_owner(pid));
        }
        assert!(a.try_remove_pid(Active, 1, |row, _| {
            if row.base_va == P { Err(()) } else { Ok(()) }
        }).is_err());
        assert_lookup_integrity(&a, &[1, 2]);
        assert_eq!(a.indexed_ownership_overlap(1, 4 * P, 5 * P), Some(false));
        assert_eq!(a.indexed_ownership_overlap(1, 2 * P, 3 * P), Some(true));
        a.lookup.get_mut().drop_owner(&a.nodes, 1);
        assert_lookup_integrity(&a, &[1, 2]);
        assert!(a.indexed_ownership_overlap(1, P, 2 * P).is_none());
        assert!(a.ownership_overlaps(1, P, 2 * P));
        assert_eq!(a.indexed_ownership_overlap(2, 4 * P, 5 * P), Some(true));
        assert!(a.index_owner(1));
        assert_lookup_integrity(&a, &[1, 2]);
    }

    #[test]
    fn indexed_absence_includes_deferred_owners_and_never_copies_the_whole_chain() {
        let mut allocations = PhysicalAllocations::default();
        for page in 0..8192 {
            allocations.insert(Active, 1, sample((page + 1) * 4096, page + 10000, 1));
        }
        let base = 0x8000000;
        assert!(!allocations.ownership_overlaps(1, base, base + 8 * 4096));
        assert!(allocations.lookup.borrow().owners.get(1).is_some());
        allocations.take_range_visits();
        allocations.take_point_visits();
        for query in 0..64 {
            let start = base + query * 8 * 4096;
            assert!(!allocations.ownership_overlaps(1, start, start + 8 * 4096));
        }
        assert_eq!(allocations.take_range_visits(), 0);
        assert!(allocations.take_point_visits() < 8192);
        allocations.insert(Active, 1, sample(base + 4096, 30000, 1));
        assert!(allocations.ownership_overlaps(1, base, base + 8 * 4096));
        assert!(allocations.defer(1, base + 4096, 1).is_some());
        assert!(allocations.ownership_overlaps(1, base, base + 8 * 4096));
        assert!(allocations.take(AllocationState::Deferred, 1, base + 4096, 1).is_some());
        assert!(!allocations.ownership_overlaps(1, base, base + 8 * 4096));
        assert_lookup_integrity(&allocations, &[1]);
    }

    #[test]
    fn ownership_hole_between_active_and_deferred_extents_spans_consecutive_device_pages() {
        use AllocationState::Deferred;
        const PAGE: usize = 4096;
        let start = 0x8000000;
        let end = start + 469 * PAGE;
        let mut a = PhysicalAllocations::default();
        a.insert_many(Active, 1, (0..LOOKUP_SCAN_THRESHOLD).map(|i|
            sample((i + 1) * PAGE, 10000 + i, 1)));
        a.insert(Active, 1, sample(start - 3 * PAGE, 20000, 3));
        a.insert(Deferred, 1, sample(end + 1, 30000, 2));
        // Keep the fallback coverage with an unaligned one-page record.
        a.insert(Active, 1, sample(PAGE + 1, 31000, 1));
        assert!(!a.ownership_overlaps(1, start, start + PAGE));
        assert_eq!(a.take_range_visits(), LOOKUP_SCAN_THRESHOLD + 3);
        for va in (start..end).step_by(PAGE) {
            assert!(!a.ownership_overlaps(1, va, va + PAGE));
        }
        assert_eq!(a.take_range_visits(), 0);
        assert!(a.ownership_overlaps(1, start - 1, start + PAGE));
        assert!(!a.ownership_overlaps(1, end - PAGE, end + 1));
        assert!(a.ownership_overlaps(1, end - PAGE, end + 2));
        a.insert(Active, 2, sample(start, 40000, 1));
        assert!(a.ownership_overlaps(2, start, start + PAGE));
        assert!(!a.ownership_overlaps(1, start, start + PAGE));
        a.insert_many(Deferred, 1, [sample(end + 4 * PAGE, 50000, 1),
            sample(start + 1, 60000, 1)].into_iter());
        assert!(a.ownership_overlaps(1, start, start + PAGE));
        assert!(!a.ownership_overlaps(1, end - PAGE, end));
        a.insert(Active, 1, sample(end - PAGE, 70000, 1));
        assert!(a.ownership_overlaps(1, end - PAGE, end));
        assert!(!a.ownership_overlaps(1, start + 2 * PAGE, start + 3 * PAGE));
        a.insert(Deferred, 1, sample(usize::MAX - PAGE, 80000, 2));
        assert!(a.ownership_overlaps(1, start + 2 * PAGE, start + 3 * PAGE));
    }

    #[test]
    fn rebinding_pool_pages_invalidates_previous_ownership_absence() {
        let mut a = PhysicalAllocations::default();
        let base = 0x8000000;
        a.insert(Active, 1, sample(0, 100, 2));
        a.insert_many(Active, 1, (0..LOOKUP_SCAN_THRESHOLD).map(|i|
            sample((i + 2) * 4096, 10000 + i, 1)));
        let old = 0x4000000;
        let pages = (0..64).map(|i| ProcessPhysicalAllocation {
            owns_frame_cap: false, ..sample(old + i * 4096, 65536 + i, 1)
        });
        a.insert_many(Active, 1, pages);
        for i in (0..64).rev() {
            a.defer(1, old + i * 4096, 1).unwrap();
        }
        // A range wider than the exact probes still caches a vacant interval.
        assert!(!a.ownership_overlaps(1, base, base + 513 * 4096));
        assert!(a.vacant.get().is_some());
        assert!(a.rebind_unmapped_pool_run(1, 64, base, 2048, Some).is_some());
        assert!(a.ownership_overlaps(1, base, base + 4096));
        assert!(!a.ownership_overlaps(1, old, old + 4096));
    }

    #[test]
    fn ownership_probes_keep_extents_unaligned_pages_and_malformed_ranges_occupied() {
        let base = 0x8000000;
        for row in [sample(base - 4096, 90000, 3), sample(base - 1, 90000, 1),
            sample(usize::MAX & !4095, 90000, 4)]
        {
            let mut allocations = PhysicalAllocations::default();
            allocations.insert(Active, 1, row);
            assert!(allocations.index_owner(1));
            let expected = if row.page_count == 1 { None } else { Some(true) };
            assert_eq!(allocations.indexed_ownership_overlap(1, base, base + 4096), expected);
            assert!(allocations.ownership_overlaps(1, base, base + 4096));
            allocations.defer(1, row.base_va, row.page_count).unwrap();
            assert!(allocations.ownership_overlaps(1, base, base + 4096));
            assert_lookup_integrity(&allocations, &[1]);
            allocations.take(AllocationState::Deferred, 1, row.base_va, row.page_count).unwrap();
            assert!(!allocations.ownership_overlaps(1, base, base + 4096));
            assert_lookup_integrity(&allocations, &[1]);
        }
    }

    #[test]
    fn ownership_queries_match_full_walk_through_indexed_mutations_and_duplicate_keys() {
        fn reference(a: &PhysicalAllocations, pid: usize, start: usize, end: usize) -> bool {
            [Active, AllocationState::Deferred].into_iter().any(|state|
                a.for_pid(state, pid).any(|row| row.page_count.checked_mul(super::super::USER_PAGE_SIZE)
                    .and_then(|bytes| row.base_va.checked_add(bytes))
                    .is_none_or(|stop| row.base_va < end && start < stop)))
        }
        let mut allocations = PhysicalAllocations::default();
        let mut seed = 0x839ab2e6u64;
        for turn in 0..2048 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let pid = 1 + (seed as usize >> 8) % 3;
            let base = (1 + (seed as usize >> 16) % 128) * 4096;
            match turn % 5 {
                0 | 1 => allocations.insert(Active, pid,
                    sample(base, 10000 + turn, if turn % 13 == 0 { 3 } else { 1 })),
                2 => { allocations.defer(pid, base, 1); }
                3 => { allocations.take(Active, pid, base, 1); }
                _ => { allocations.take(AllocationState::Deferred, pid, base, 1); }
            }
            assert!(allocations.index_owner(pid));
            for owner in 1..=3 {
                for delta in [0, 4096, 8 * 4096] {
                    let start = base + delta;
                    let end = start + 8 * 4096;
                    assert_eq!(allocations.ownership_overlaps(owner, start, end),
                        reference(&allocations, owner, start, end));
                }
            }
            if turn % 64 == 0 {
                assert_lookup_integrity(&allocations, &[1, 2, 3]);
            }
        }
        assert_lookup_integrity(&allocations, &[1, 2, 3]);
    }

    fn retirement_fixture() -> (PhysicalAllocations, Vec<ProcessPhysicalAllocation>) {
        let mut a = PhysicalAllocations::default();
        let pages: Vec<_> = (1..=513).map(|i| sample(i * 4096, 1000 + i, 1)).collect();
        for (i, &page) in pages.iter().enumerate() {
            a.insert(Active, 1, page);
            if i % 2 == 0 { a.insert(Active, 2, page); }
        }
        for i in 0..512 { a.insert(Active, 1, sample(0x10000000 + i * 4096, 5000 + i, 1)); }
        (a, pages)
    }

    #[test]
    fn batched_retirement_matches_scalar_callbacks_reference_counts_and_remaining_lists() {
        let (mut scalar, pages) = retirement_fixture();
        let (mut batch, _) = retirement_fixture();
        let mut expected = Vec::new();
        for &page in pages.iter().rev() {
            expected.push((page.base_va, scalar.count(page) == 1));
            scalar.take(Active, 1, page.base_va, 1).unwrap();
        }
        let mut actual = Vec::new();
        let result: Result<bool, ()> = batch.try_retire_pages(1, 4096, 514 * 4096, &pages, |page, last| {
            actual.push((page.base_va, last)); Ok(())
        });
        assert_eq!(result, Ok(true)); assert_eq!(actual, expected);
        for pid in [1, 2] {
            assert!(batch.for_pid(Active, pid).collect::<Vec<_>>() == scalar.for_pid(Active, pid).collect::<Vec<_>>());
        }
        assert_eq!(batch.free, scalar.free);
        for page in pages { assert_eq!(batch.count(page), scalar.count(page)); }
    }

    #[test]
    fn batched_retirement_failure_preserves_the_same_scalar_prefix_and_suffix() {
        for fail in [0, 1, 256, 512] {
            let (mut scalar, pages) = retirement_fixture();
            let (mut batch, _) = retirement_fixture();
            let mut expected = Vec::new();
            for (i, &page) in pages.iter().rev().enumerate() {
                expected.push((page.base_va, scalar.count(page) == 1));
                if i == fail { break; }
                scalar.take(Active, 1, page.base_va, 1).unwrap();
            }
            let mut actual = Vec::new();
            let result = batch.try_retire_pages(1, 4096, 514 * 4096, &pages, |page, last| {
                let i = actual.len(); actual.push((page.base_va, last));
                if i == fail { Err(17) } else { Ok(()) }
            });
            assert_eq!(result, Err(17)); assert_eq!(actual, expected);
            for pid in [1, 2] {
                assert!(batch.for_pid(Active, pid).collect::<Vec<_>>() == scalar.for_pid(Active, pid).collect::<Vec<_>>());
            }
            assert_eq!(batch.free, scalar.free);
            for page in pages { assert_eq!(batch.count(page), scalar.count(page)); }
        }
    }

    #[test]
    fn declined_retirement_never_invokes_release_or_changes_ownership() {
        let (mut a, mut pages) = retirement_fixture();
        pages[512].base_page += 1;
        let before = a.for_pid(Active, 1).collect::<Vec<_>>();
        let references = reference_slots(&a);
        let result: Result<bool, ()> = a.try_retire_pages(1, 4096, 514 * 4096, &pages, |_, _| panic!("declined"));
        assert_eq!(result, Ok(false));
        assert!(a.for_pid(Active, 1).collect::<Vec<_>>() == before);
        assert_eq!(reference_slots(&a), references); assert!(a.free.is_none());
    }

    #[test]
    fn retiring_two_aliases_observes_the_last_reference_only_after_the_first_commit() {
        let mut a = PhysicalAllocations::default();
        let low = sample(4096, 100, 1); let high = sample(8192, 100, 1);
        for page in [low, high] { a.insert(Active, 1, page); }
        let mut observed = Vec::new();
        let result: Result<bool, ()> = a.try_retire_pages(1, 4096, 12288, &[low, high], |page, last| {
            observed.push((page.base_va, last)); Ok(())
        });
        assert_eq!(result, Ok(true)); assert_eq!(observed, [(8192, false), (4096, true)]);
        assert_eq!(a.count(low), 0); assert!(a.for_pid(Active, 1).next().is_none());
        // Reuse the recycled nodes, then fail at the final owner. The active
        // head must already reflect the first successful unlink when returning.
        for page in [low, high] { a.insert(Active, 1, page); }
        observed.clear();
        let result = a.try_retire_pages(1, 4096, 12288, &[low, high], |page, last| {
            observed.push((page.base_va, last));
            if last { Err(19) } else { Ok(()) }
        });
        assert_eq!(result, Err(19)); assert_eq!(observed, [(8192, false), (4096, true)]);
        assert_eq!(a.count(low), 1);
        assert!(a.for_pid(Active, 1).collect::<Vec<_>>() == [low]);
    }

    #[test]
    fn indexed_owner_retirement_publishes_only_successful_rows_on_every_failure() {
        use AllocationState::Deferred;
        for (state, retained) in [(Active, Deferred), (Deferred, Active)] {
            for failed in 0..=40 {
                let mut a = PhysicalAllocations::default();
                let mut rows = Vec::new();
                for i in 0..40 {
                    // Repeated PFNs, misaligned pages and multi-page extents
                    // mixed with rows that survive in the other chain.
                    let allocation = match i % 4 {
                        0 => sample(i * 16384, 100, 1),
                        1 => sample(i * 16384 + 3, 200 + i, 1),
                        2 => sample(i * 16384, 300 + 2 * i, 2),
                        _ => sample(i * 16384, 500 + i, 1),
                    };
                    a.insert(state, 1, allocation);
                    if i < 4 { a.insert(retained, 1, allocation); }
                    if i % 3 == 0 { a.insert(Active, 2, allocation); }
                    rows.push(allocation);
                }
                assert!(a.index_owner(1) && a.index_owner(2));
                let mut seen = 0;
                let result = a.try_remove_pid(state, 1, |allocation, last| {
                    let i = 39 - seen;
                    assert!(allocation == rows[i]);
                    assert_eq!(last, i >= 4 && i % 3 != 0 && i % 4 != 0);
                    if seen == failed { return Err(seen); }
                    seen += 1;
                    Ok(())
                });
                assert_eq!(result, if failed == 40 { Ok(()) } else { Err(failed) });
                assert_eq!(seen, failed);
                assert_lookup_integrity(&a, &[1, 2]);
                assert!(a.for_pid(state, 1).eq(rows.iter().rev().skip(failed).copied()));
                for row in &rows {
                    let refs = [(state, 1), (retained, 1), (Active, 2)].into_iter()
                        .flat_map(|(s, pid)| a.for_pid(s, pid))
                        .filter(|other| PhysicalAllocations::key(*other) == PhysicalAllocations::key(*row)).count();
                    assert_eq!(a.count(*row), refs);
                }
                a.try_remove_pid(state, 1, |_, _| Ok::<_, ()>(())).unwrap();
                assert_lookup_integrity(&a, &[1, 2]);
                a.try_remove_pid(retained, 1, |_, _| Ok::<_, ()>(())).unwrap();
                assert!(a.lookup.borrow().owners.get(1).is_none());
                for row in &rows { a.insert(state, 1, *row); }
                assert!(a.index_owner(1));
                assert_lookup_integrity(&a, &[1, 2]);
            }
        }
    }

    #[test]
    fn owner_retirement_matches_scalar_alias_counts_and_failure_prefix_in_both_states() {
        for state in [Active, AllocationState::Deferred] {
            for fail in [0, 1, 128, 256, 257] {
                let fixture = || {
                    let mut a = PhysicalAllocations::default();
                    for i in 0..257 {
                        let page = sample((i + 1) * 4096, 1000 + i % 31, 1);
                        a.insert(state, 1, page);
                        if i % 17 == 0 { a.insert(Active, 2, page); }
                    }
                    a
                };
                let mut scalar = fixture();
                let mut batch = fixture();
                let pages = scalar.for_pid(state, 1).collect::<Vec<_>>();
                let mut expected = Vec::new();
                for (i, &page) in pages.iter().enumerate() {
                    expected.push((page, scalar.count(page) == 1));
                    if i == fail { break; }
                    scalar.take(state, 1, page.base_va, 1).unwrap();
                }
                let mut observed = Vec::new();
                let result = batch.try_remove_pid(state, 1, |page, last| {
                    let i = observed.len();
                    observed.push((page, last));
                    if i == fail { Err(23) } else { Ok(()) }
                });
                assert_eq!(result, if fail == 257 { Ok(()) } else { Err(23) });
                assert!(observed == expected);
                for owner_state in [Active, AllocationState::Deferred] {
                    for pid in [1, 2] {
                        assert!(batch.for_pid(owner_state, pid).collect::<Vec<_>>() ==
                            scalar.for_pid(owner_state, pid).collect::<Vec<_>>());
                    }
                }
                for page in pages { assert_eq!(batch.count(page), scalar.count(page)); }
                assert_eq!(batch.free, scalar.free);
                // A failed suffix remains usable on a later successful retry.
                let retry: Result<(), ()> = batch.try_remove_pid(state, 1, |_, _| Ok(()));
                assert_eq!(retry, Ok(()));
                assert!(batch.for_pid(state, 1).next().is_none());
                for page in batch.for_pid(Active, 2) { assert!(batch.count(page) > 0); }
            }
        }
    }

    #[test]
    fn recent_snapshot_proves_the_end_of_sparse_and_dense_prefixes() {
        let base = 0x400000;
        let end = base + 512 * 4096;
        for stride in [1, 2, 64, 512] {
            let mut a = PhysicalAllocations::default();
            a.insert(Active, 1, sample(0x1000, 1, 1));
            let pages: Vec<_> = (0..512).step_by(stride)
                .map(|i| sample(base + 4096 * i, 10000 + i, 1)).collect();
            a.insert_many(Active, 1, pages.iter().copied());
            assert!(a.index_owner(1));
            assert!(a.recent_page_snapshot(1, base, end).unwrap() == pages);
            assert!(a.try_defer_pages(1, base, end, &pages));
            assert!(a.for_pid(AllocationState::Deferred, 1).eq(pages.iter().copied()));
            assert!(a.recent_page_snapshot(1, base, end).unwrap().is_empty());
            assert_lookup_integrity(&a, &[1]);
        }
        for stray in [base, base + 7, base + 2 * 4096, end] {
            let mut a = PhysicalAllocations::default();
            a.insert(Active, 1, sample(base, 45, 1));
            a.insert(Active, 1, sample(stray, 46, 1));
            a.insert(Active, 1, sample(base + 4096, 47, 1));
            assert!(a.recent_page_snapshot(1, base, end).is_none());
            assert_eq!(a.for_pid(Active, 1).count(), 3);
        }
    }

    #[test]
    fn batch_deferral_matches_scalar_order_behind_a_large_newer_prefix() {
        fn fixture() -> (PhysicalAllocations, Vec<ProcessPhysicalAllocation>) {
            let mut a = PhysicalAllocations::default();
            a.insert(AllocationState::Deferred, 1, sample(0x9000000, 99999, 1));
            a.insert(Active, 1, sample(0x8000000, 99998, 1));
            let pages: Vec<_> = (0..513).map(|i| sample((i + 1) * 4096, 10000 + i, 1)).collect();
            for &page in &pages {
                a.insert(Active, 1, page);
                a.insert(Active, 2, page);
            }
            for i in 0..512 { a.insert(Active, 1, sample(0x10000000 + i * 4096, 20000 + i, 1)); }
            (a, pages)
        }
        let (mut scalar, pages) = fixture();
        let (mut batch, _) = fixture();
        let nodes = batch.nodes.len(); let free = batch.free;
        for page in pages.iter().rev() { scalar.defer(1, page.base_va, 1).unwrap(); }
        assert!(batch.try_defer_pages(1, 4096, 514 * 4096, &pages));
        for pid in [1, 2] {
            assert!(batch.for_pid(Active, pid).collect::<Vec<_>>() == scalar.for_pid(Active, pid).collect::<Vec<_>>());
            assert!(batch.for_pid(AllocationState::Deferred, pid).collect::<Vec<_>>() == scalar.for_pid(AllocationState::Deferred, pid).collect::<Vec<_>>());
        }
        for page in pages { assert_eq!(batch.count(page), 2); assert_eq!(batch.count(page), scalar.count(page)); }
        assert_eq!(batch.nodes.len(), nodes); assert_eq!(batch.free, free);
    }

    #[test]
    fn batch_deferral_declines_changed_order_or_fields_without_mutation() {
        for changed in [false, true] {
            let mut a = PhysicalAllocations::default();
            let mut pages: Vec<_> = (1..=3).map(|i| sample(i * 4096, 100 + i, 1)).collect();
            let order = if changed { [0, 1, 2] } else { [0, 2, 1] };
            for index in order { a.insert(Active, 1, pages[index]); }
            if changed { pages[2].start_slot += 1; }
            let before = a.for_pid(Active, 1).collect::<Vec<_>>();
            let references = reference_slots(&a);
            assert!(!a.try_defer_pages(1, 4096, 4 * 4096, &pages));
            assert!(a.for_pid(Active, 1).collect::<Vec<_>>() == before);
            assert!(a.for_pid(AllocationState::Deferred, 1).next().is_none());
            assert_eq!(reference_slots(&a), references);
        }
    }

    #[test]
    fn batch_deferral_stops_at_the_snapshot_prefix_and_keeps_older_duplicates() {
        let mut a = PhysicalAllocations::default();
        let older = sample(4096, 100, 1); let newest = sample(4096, 101, 1);
        let high = sample(8192, 102, 1);
        for page in [older, newest, high] { a.insert(Active, 1, page); }
        assert!(a.try_defer_pages(1, 4096, 12288, &[newest, high]));
        assert!(a.for_pid(Active, 1).collect::<Vec<_>>() == [older]);
        assert!(a.for_pid(AllocationState::Deferred, 1).collect::<Vec<_>>() == [newest, high]);
        for page in [older, newest, high] { assert_eq!(a.count(page), 1); }
    }

    #[test]
    fn batch_deferral_preserves_interleaved_nonpages_and_sparse_holes() {
        let mut a = PhysicalAllocations::default();
        let low = sample(4096, 100, 1); let high = sample(12288, 101, 1);
        let whole = sample(8192, 200, 2); let unaligned = sample(8193, 300, 1);
        for page in [low, whole, high, unaligned] { a.insert(Active, 1, page); }
        assert!(a.try_defer_pages(1, 4096, 16384, &[low, high]));
        assert!(a.for_pid(Active, 1).collect::<Vec<_>>() == [unaligned, whole]);
        assert!(a.for_pid(AllocationState::Deferred, 1).collect::<Vec<_>>() == [low, high]);
    }

    fn scalar_owner_insert(a: &mut PhysicalAllocations, state: AllocationState,
        pid: usize, rows: &[ProcessPhysicalAllocation]) {
        if rows.is_empty() { return; }
        let heads = match state {
            AllocationState::Active => &mut a.active,
            AllocationState::Deferred => &mut a.deferred,
        };
        let lookup = a.lookup.get_mut();
        heads.update(pid, |mut head| {
            for &row in rows {
                a.references.increment(PhysicalAllocations::key(row));
                let index = PhysicalAllocations::push_node(&mut a.nodes, &mut a.free,
                    state, pid, row, head);
                lookup.insert(&a.nodes, index);
                head = Some(index);
            }
            head.unwrap()
        });
    }

    #[test]
    fn owner_insert_batch_matches_scalar_order_counts_duplicates_and_recycled_nodes() {
        for indexed in [false, true] {
            for state in [AllocationState::Active, AllocationState::Deferred] {
                for length in [0, 1, 64, 257, 4096] {
                    let fixture = || {
                        let mut a = PhysicalAllocations::default();
                        for owner in [1, 2] {
                            for page in 0..64 {
                                a.insert(Active, owner, sample((page + 1) * 4096, 10000 + page, 1));
                            }
                            if indexed { assert!(a.index_owner(owner)); }
                        }
                        for page in 16..32 { a.take(Active, 1, (page + 1) * 4096, 1).unwrap(); }
                        a
                    };
                    let mut actual = fixture();
                    let mut scalar = fixture();
                    let rows: Vec<_> = (0..length).map(|page| {
                        let mut row = sample((page % 1024 + 1) * 4096, 10000 + page % 41,
                            if page % 5 == 0 { 2 } else { 1 });
                        if page % 7 == 0 { row.base_va += 1; }
                        row.owns_frame_cap = page % 3 == 0;
                        row
                    }).collect();
                    actual.lookup.get_mut().insert_probes = 0;
                    actual.insert_many(state, 1, rows.iter().copied());
                    assert_eq!(actual.lookup.borrow().insert_probes,
                        if indexed { length } else { length.min(1) });
                    scalar_owner_insert(&mut scalar, state, 1, &rows);
                    for owner in [1, 2] {
                        for state in [Active, AllocationState::Deferred] {
                            assert!(actual.for_pid(state, owner).eq(scalar.for_pid(state, owner)));
                        }
                    }
                    assert_eq!(reference_values(&actual.references), reference_values(&scalar.references));
                    assert_lookup_integrity(&actual, &[1, 2]);
                    assert_lookup_integrity(&scalar, &[1, 2]);
                    for row in rows.iter().rev().take(67) {
                        assert!(actual.find(state, 1, row.base_va, row.page_count)
                            == scalar.find(state, 1, row.base_va, row.page_count));
                        assert!(actual.take(state, 1, row.base_va, row.page_count)
                            == scalar.take(state, 1, row.base_va, row.page_count));
                    }
                    assert_eq!(reference_values(&actual.references), reference_values(&scalar.references));
                    assert_lookup_integrity(&actual, &[1, 2]);
                }
            }
        }
    }

    #[test]
    fn owner_insert_batch_drops_only_failed_optional_index_and_keeps_every_reference() {
        for unaligned in [false, true] {
            let fixture = || {
                let mut a = PhysicalAllocations::default();
                for owner in [1, 2] {
                    for page in 0..64 {
                        a.insert(Active, owner, sample((page + 1) * 4096, 10000 + page, 1));
                    }
                    assert!(a.index_owner(owner));
                }
                a.lookup.get_mut().fail_growth = true;
                a
            };
            let mut actual = fixture();
            let mut scalar = fixture();
            let rows: Vec<_> = (0..4096).map(|page| sample((page + 65) * 4096
                + usize::from(unaligned && page % 7 == 0), 20000 + page % 127, 1)).collect();
            actual.lookup.get_mut().insert_probes = 0;
            actual.insert_many(Active, 1, rows.iter().copied());
            assert!(actual.lookup.borrow().insert_probes < rows.len());
            scalar_owner_insert(&mut scalar, Active, 1, &rows);
            assert!(!actual.lookup.borrow().fail_growth);
            assert!(actual.lookup.borrow().owners.get(1).is_none());
            assert!(actual.lookup.borrow().owners.get(2).is_some());
            for owner in [1, 2] {
                assert!(actual.for_pid(Active, owner).eq(scalar.for_pid(Active, owner)));
            }
            assert_eq!(reference_values(&actual.references), reference_values(&scalar.references));
            assert_lookup_integrity(&actual, &[1, 2]);
            assert!(actual.index_owner(1));
            assert_lookup_integrity(&actual, &[1, 2]);
        }
    }

    #[test]
    fn splitting_unique_extent_preserves_every_page_without_releasing_backing() {
        for pages in [1, 2, 512] {
            let mut allocations = PhysicalAllocations::default();
            let original = sample(4096, 100, pages);
            let neighbor = sample(4096 * (pages + 1), 100 + pages, 1);
            allocations.insert(Active, 1, neighbor);
            allocations.insert(Active, 1, original);
            allocations.lookup.get_mut().insert_probes = 0;
            allocations.split_unique_extent(1, original).unwrap();
            assert_eq!(allocations.lookup.borrow().insert_probes, usize::from(pages > 1));
            let references = allocations.page_references(1, 4096, 4096 * (pages + 1));
            assert_eq!(references.len(), pages);
            for (offset, reference) in references.iter().enumerate() {
                let page = reference.allocation;
                assert_eq!(
                    fields(page),
                    [
                        4096 + offset * 4096,
                        original.start_slot + offset,
                        100 + offset,
                        1
                    ]
                );
                assert_eq!(allocations.count(page), 1);
            }
            assert_eq!(
                allocations.find(Active, 1, neighbor.base_va, 1).map(fields),
                Some(fields(neighbor))
            );
            // A peer's one-page reference prevents source-first final release.
            allocations.insert(Active, 2, references[0].allocation);
            assert!(!allocations.take(Active, 1, 4096, 1).unwrap().1);
            assert!(allocations.take(Active, 2, 4096, 1).unwrap().1);
        }
    }

    #[test]
    fn splitting_rejects_shared_deferred_mismatched_and_overflowed_extents() {
        for invalid in 0..9 {
            let mut allocations = PhysicalAllocations::default();
            let original = sample(4096, 100, 2);
            allocations.insert(Active, 1, original);
            let mut requested = original;
            let mut owner = 1;
            match invalid {
                0 => allocations.insert(Active, 2, original),
                1 => {
                    allocations.defer(1, original.base_va, 2).unwrap();
                }
                2 => owner = 2,
                3 => requested.start_slot += 1,
                4 => requested.base_va += 1,
                5 => requested.page_count = 0,
                6 => requested.page_count = usize::MAX,
                7 => requested.base_page = usize::MAX,
                _ => allocations.insert(Active, 2, sample(8192, 101, 1)),
            }
            let refs = reference_slots(&allocations);
            let nodes = allocations.nodes.len();
            assert!(allocations.split_unique_extent(owner, requested).is_err());
            assert_eq!(reference_slots(&allocations), refs);
            assert_eq!(allocations.nodes.len(), nodes);
            assert_eq!(
                allocations.count(original),
                if invalid == 0 { 2 } else { 1 }
            );
        }
    }

    #[test]
    fn impossible_index_reservation_leaves_existing_references_unchanged() {
        let mut index = Index::<usize>::default();
        index.insert(7, 11);
        let before = index.slots.clone();
        assert!(index.try_reserve(usize::MAX).is_err());
        assert_eq!(index.slots, before);
        assert_eq!(index.len, 1);
    }

    #[test]
    fn deferring_moves_the_existing_node_without_changing_physical_references() {
        let mut allocations = PhysicalAllocations::default();
        let value = sample(4096, 100, 1);
        allocations.insert(Active, 1, value);
        allocations.insert(Active, 2, value);
        let references = reference_slots(&allocations);
        let nodes = allocations.nodes.len();
        let free = allocations.free;

        assert_eq!(
            allocations.defer(1, 4096, 1).map(fields),
            Some(fields(value))
        );
        assert!(allocations.find(Active, 1, 4096, 1).is_none());
        assert_eq!(allocations.count(value), 2);
        assert_eq!(reference_slots(&allocations), references);
        assert_eq!(allocations.nodes.len(), nodes);
        assert_eq!(allocations.free, free);
        assert!(allocations.take_unique_deferred(1, 4096, 1).is_none());
        assert_eq!(reference_slots(&allocations), references);
        assert_eq!(allocations.nodes.len(), nodes);
        assert_eq!(allocations.free, free);

        assert_eq!(
            allocations.take(Active, 2, 4096, 1).map(|v| v.1),
            Some(false)
        );
        assert_eq!(
            allocations.take_unique_deferred(1, 4096, 1).map(fields),
            Some(fields(value))
        );
        assert_eq!(allocations.count(value), 0);
        assert_eq!(reference_count(&allocations), 0);
    }

    #[test]
    fn deferring_all_preserves_existing_tail_and_reference_index() {
        let mut allocations = PhysicalAllocations::default();
        let first = sample(4096, 100, 1);
        let second = sample(8192, 101, 1);
        let tail = sample(12288, 100, 1);
        allocations.insert(Active, 1, tail);
        allocations.defer(1, tail.base_va, 1).unwrap();
        allocations.insert(Active, 1, first);
        allocations.insert(Active, 1, second);
        allocations.insert(Active, 2, first);
        let references = reference_slots(&allocations);
        let nodes = allocations.nodes.len();
        let free = allocations.free;

        for _ in 0..2 {
            allocations.defer_all(1);
            assert!(allocations.for_pid(Active, 1).next().is_none());
            assert_eq!(
                allocations
                    .for_pid(AllocationState::Deferred, 1)
                    .map(fields)
                    .collect::<Vec<_>>(),
                [fields(second), fields(first), fields(tail)]
            );
            assert_eq!(allocations.count(first), 3);
            assert_eq!(allocations.count(second), 1);
            assert_eq!(reference_slots(&allocations), references);
            assert_eq!(allocations.nodes.len(), nodes);
            assert_eq!(allocations.free, free);
        }
        allocations.defer_all(999);
        assert_eq!(reference_slots(&allocations), references);
        allocations.remove_pid(AllocationState::Deferred, 1, |value, last| {
            assert_eq!(last, value.base_page == second.base_page);
        });
        assert_eq!(allocations.count(first), 1);
        assert_eq!(allocations.count(second), 0);
        allocations.remove_pid(Active, 2, |_, last| assert!(last));
        assert_eq!(reference_count(&allocations), 0);
    }

    #[test]
    fn active_and_deferred_churn_share_one_recycled_node_pool() {
        let mut allocations = PhysicalAllocations::default();
        for iteration in 0..10000 {
            let value = sample(4096, iteration + 100, 1);
            allocations.insert(Active, iteration + 1, value);
            allocations.insert(Active, iteration + 2, value);
            assert!(allocations.defer(iteration + 1, 4096, 1).is_some());
            assert!(allocations
                .take_unique_deferred(iteration + 1, 4096, 1)
                .is_none());
            allocations.remove_pid(Active, iteration + 2, |_, last| assert!(!last));
            assert!(allocations
                .take_unique_deferred(iteration + 1, 4096, 1)
                .is_some());
            assert_eq!(allocations.nodes.len(), 2);
            assert_eq!(allocations.active.len, 0);
            assert_eq!(allocations.deferred.len, 0);
            assert_eq!(reference_count(&allocations), 0);
            assert_eq!(allocations.active.slots.len(), 16);
            assert_eq!(allocations.deferred.slots.len(), 16);
            assert!(reference_slots(&allocations).len() <= 16 * 16);
        }
    }

    #[test]
    fn large_reference_sets_do_not_require_a_single_multi_mib_index_allocation() {
        let mut references = ReferenceCounts::default();
        for page in 1..=65537 {
            references.insert((page, 1), 1);
        }
        let slot_bytes = core::mem::size_of::<Option<((usize, usize), usize)>>();
        let total_bytes: usize = references
            .partitions
            .iter()
            .map(|index| index.slots.len() * slot_bytes)
            .sum::<usize>() + references.pages.bytes();
        let largest_bytes = references
            .partitions
            .iter()
            .map(|index| index.slots.len() * slot_bytes)
            .max()
            .unwrap().max(references.pages.largest_allocation());
        assert_eq!(
            references
                .partitions
                .iter()
                .map(|index| index.len)
                .sum::<usize>() + references.pages.entries().count(),
            65537
        );
        assert!(total_bytes < 8 * 1024 * 1024);
        assert!(largest_bytes <= 512 * 1024);
        for page in (1..=65537).rev() {
            assert_eq!(references.get((page, 1)), Some(1));
            assert_eq!(references.remove((page, 1)), Some(1));
            assert_eq!(references.get((page, 1)), None);
        }
        assert!(references.partitions.iter().all(|index| index.len == 0));
        assert_eq!(references.pages.indexed_words(), 0);
    }

    fn fields(value: ProcessPhysicalAllocation) -> [usize; 4] {
        [
            value.base_va,
            value.start_slot,
            value.base_page,
            value.page_count,
        ]
    }

    #[test]
    fn mixed_extent_sizes_remain_pid_local_exact_and_newest_first() {
        let mut allocations = PhysicalAllocations::default();
        let one = sample(4096, 100, 1);
        let two = sample(4096, 200, 2);
        let four = sample(4096, 300, 4);
        let newer_four = sample(4096, 400, 4);
        allocations.insert(Active, 1, one);
        allocations.insert(Active, 2, four);
        assert!(allocations.find(Active, 1, 4096, 4).is_none());
        assert!(allocations.take(Active, 1, 4096, 4).is_none());
        assert_eq!(
            allocations.find(Active, 1, 4096, 1).map(fields),
            Some(fields(one))
        );
        allocations.insert(Active, 1, two);
        allocations.insert(Active, 1, four);
        allocations.insert(Active, 1, newer_four);
        assert_eq!(
            allocations.take(Active, 1, 4096, 4).map(|v| fields(v.0)),
            Some(fields(newer_four))
        );
        assert_eq!(
            allocations.take(Active, 1, 4096, 2).map(|v| fields(v.0)),
            Some(fields(two))
        );
        assert_eq!(
            allocations
                .take(Active, 1, 4096, 4)
                .map(|v| (fields(v.0), v.1)),
            Some((fields(four), false))
        );
        assert!(allocations.find(Active, 1, 4096, 4).is_none());
        assert!(allocations.take(Active, 1, 4096, 4).is_none());
        assert_eq!(
            allocations.find(Active, 2, 4096, 4).map(fields),
            Some(fields(four))
        );
        assert_eq!(
            allocations.take(Active, 2, 4096, 4).map(|v| v.1),
            Some(true)
        );
        assert_eq!(
            allocations.take(Active, 1, 4096, 1).map(|v| fields(v.0)),
            Some(fields(one))
        );
        allocations.insert(Active, 1, four);
        assert_eq!(
            allocations.find(Active, 1, 4096, 4).map(fields),
            Some(fields(four))
        );
    }

    #[test]
    fn mixed_size_owner_churn_matches_an_independent_reference_model() {
        let mut allocations = PhysicalAllocations::default();
        let mut model: Vec<(usize, ProcessPhysicalAllocation)> = Vec::new();
        let mut random = 0x123456789abcdefu64;
        for step in 0..20000 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let pid = (random >> 32) as usize % 7;
            let va = ((random >> 24) as usize % 16) * 4096;
            let pages = [0, 1, 2, 5, 16][(random >> 20) as usize % 5];
            match step % 5 {
                0..=2 => {
                    let value = sample(va, (random >> 40) as usize % 32, pages);
                    allocations.insert(Active, pid, value);
                    model.push((pid, value));
                }
                3 => {
                    let expected = model
                        .iter()
                        .rposition(|&(owner, value)| {
                            owner == pid && value.base_va == va && value.page_count == pages
                        })
                        .map(|index| {
                            let (_, value) = model.remove(index);
                            let last = !model.iter().any(|&(_, other)| {
                                other.base_page == value.base_page
                                    && other.page_count == value.page_count
                            });
                            (fields(value), last)
                        });
                    assert_eq!(
                        allocations
                            .take(Active, pid, va, pages)
                            .map(|v| (fields(v.0), v.1)),
                        expected
                    );
                }
                _ => {
                    let mut expected = Vec::new();
                    while let Some(index) = model.iter().rposition(|&(owner, _)| owner == pid) {
                        let (_, value) = model.remove(index);
                        let last = !model.iter().any(|&(_, other)| {
                            other.base_page == value.base_page
                                && other.page_count == value.page_count
                        });
                        expected.push((fields(value), last));
                    }
                    let mut actual = Vec::new();
                    allocations.remove_pid(Active, pid, |value, last| {
                        actual.push((fields(value), last))
                    });
                    assert_eq!(actual, expected);
                }
            }
            for pid in 0..7 {
                let expected: Vec<_> = model
                    .iter()
                    .rev()
                    .filter(|&&(owner, _)| owner == pid)
                    .map(|&(_, value)| fields(value))
                    .collect();
                assert_eq!(
                    allocations
                        .for_pid(Active, pid)
                        .map(fields)
                        .collect::<Vec<_>>(),
                    expected
                );
                for value in expected {
                    let newest = model
                        .iter()
                        .rev()
                        .find(|&&(owner, other)| {
                            owner == pid
                                && other.base_va == value[0]
                                && other.page_count == value[3]
                        })
                        .unwrap()
                        .1;
                    assert_eq!(
                        allocations
                            .find(Active, pid, value[0], value[3])
                            .map(fields),
                        Some(fields(newest))
                    );
                }
            }
        }
    }
}
