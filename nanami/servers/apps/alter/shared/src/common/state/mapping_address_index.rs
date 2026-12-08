//! Optional address order, separate from legacy first-match entry order.
use super::{ProcessMapping, Word};
use alloc::vec::Vec;

const MIN_ENTRIES: usize = 128;
#[cfg(test)]
static PROBES: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
pub(super) fn record_probes(count: usize) {
    if option_env!("NANAMI_VMA_BENCH_NO_COUNTS") != Some("1") { PROBES.fetch_add(count, core::sync::atomic::Ordering::Relaxed); }
}
#[cfg(test)]
pub(super) fn take_probes() -> usize {
    PROBES.swap(0, core::sync::atomic::Ordering::Relaxed)
}
#[derive(Clone, Copy)]
struct Key {
    base: Word,
    slot: usize,
}

pub(super) struct AddressIndex {
    order: Vec<Key>,
    // Invalid entries plus overlapping adjacent pairs in base order. Keeping
    // this count lets removal restore the fast path without a complete rescan.
    bad: usize,
}

fn invalid(mapping: ProcessMapping) -> usize {
    usize::from(
        mapping.base == 0 || mapping.size == 0 || mapping.base.checked_add(mapping.size).is_none(),
    )
}
fn overlaps(left: ProcessMapping, right: ProcessMapping) -> usize {
    usize::from(
        left.base
            .checked_add(left.size)
            .is_some_and(|end| end > right.base),
    )
}

#[cfg(not(test))]
fn record_query(indexed: bool, entries: usize) {
    if option_env!("NANAMI_VMA_ADDRESS_DIAG") != Some("1") || entries < MIN_ENTRIES {
        return;
    }
    use core::sync::atomic::{AtomicUsize, Ordering};
    static QUERIES: AtomicUsize = AtomicUsize::new(0);
    static INDEXED: AtomicUsize = AtomicUsize::new(0);
    let queries = QUERIES.fetch_add(1, Ordering::Relaxed) + 1;
    let fast = INDEXED.fetch_add(usize::from(indexed), Ordering::Relaxed) + usize::from(indexed);
    if queries >= 4096 && queries.is_power_of_two() {
        nanami_runtime::println!(
            "[vma.address] large-queries={} indexed={} entries={}",
            queries,
            fast,
            entries
        );
    }
}

impl AddressIndex {
    pub(super) fn new() -> Self {
        Self {
            order: Vec::new(),
            bad: 0,
        }
    }

    /// Optional metadata only. Failure disables acceleration, never a mapping.
    pub(super) fn prepare(&mut self, entries: &[ProcessMapping], capacity: usize, required: usize) {
        if required.max(entries.len()) < MIN_ENTRIES && self.order.capacity() == 0 {
            return;
        }
        if self.order.capacity() < capacity
            && self
                .order
                .try_reserve_exact(capacity - self.order.len())
                .is_err()
        {
            self.order.clear();
            self.bad = 0;
            return;
        }
        if self.order.len() != entries.len() {
            self.rebuild(entries);
        }
    }

    fn rebuild(&mut self, entries: &[ProcessMapping]) {
        self.order.clear();
        self.bad = 0;
        if entries.len() > self.order.capacity() {
            return;
        }
        self.order
            .extend(entries.iter().enumerate().map(|(slot, mapping)| Key {
                base: mapping.base,
                slot,
            }));
        self.order.sort_unstable_by_key(|key| (key.base, key.slot));
        self.bad = entries.iter().copied().map(invalid).sum::<usize>()
            + self
                .order
                .windows(2)
                .map(|pair| overlaps(entries[pair[0].slot], entries[pair[1].slot]))
                .sum::<usize>();
    }

    pub(super) fn initialize_from(&mut self, source: &Self, entries: &[ProcessMapping]) {
        if entries.len() > self.order.capacity() {
            return;
        }
        if source.order.len() == entries.len() {
            self.order.clear();
            self.order.extend_from_slice(&source.order);
            self.bad = source.bad;
        } else {
            self.rebuild(entries);
        }
    }

    pub(super) fn pushed(&mut self, entries: &[ProcessMapping], mapping: ProcessMapping) {
        if self.order.len() != entries.len() || self.order.capacity() <= entries.len() {
            self.order.clear();
            self.bad = 0;
            return;
        }
        let position = self.order.partition_point(|key| key.base <= mapping.base);
        let left = position
            .checked_sub(1)
            .map(|at| entries[self.order[at].slot]);
        let right = self.order.get(position).map(|key| entries[key.slot]);
        if let (Some(left), Some(right)) = (left, right) {
            self.bad -= overlaps(left, right);
        }
        self.bad += invalid(mapping);
        if let Some(left) = left {
            self.bad += overlaps(left, mapping);
        }
        if let Some(right) = right {
            self.bad += overlaps(mapping, right);
        }
        self.order.insert(
            position,
            Key {
                base: mapping.base,
                slot: entries.len(),
            },
        );
    }

    pub(super) fn removed(&mut self, entries: &[ProcessMapping], slot: usize) {
        if self.order.len() != entries.len() {
            self.order.clear();
            self.bad = 0;
            return;
        }
        let mapping = entries[slot];
        let position = self
            .order
            .binary_search_by_key(&(mapping.base, slot), |key| (key.base, key.slot))
            .unwrap();
        let left = position
            .checked_sub(1)
            .map(|at| entries[self.order[at].slot]);
        let right = self.order.get(position + 1).map(|key| entries[key.slot]);
        self.bad -= invalid(mapping);
        if let Some(left) = left {
            self.bad -= overlaps(left, mapping);
        }
        if let Some(right) = right {
            self.bad -= overlaps(mapping, right);
        }
        if let (Some(left), Some(right)) = (left, right) {
            self.bad += overlaps(left, right);
        }
        self.order.remove(position);
        for key in &mut self.order {
            if key.slot > slot {
                key.slot -= 1;
            }
        }
    }

    pub(super) fn disjoint(&self, entries: &[ProcessMapping]) -> bool {
        self.order.capacity() != 0 && self.order.len() == entries.len() && self.bad == 0
    }

    /// Fast stable compaction for a disjoint table. Bases stay sorted while
    /// slots are rewritten; removal sentinels are filtered once at the end.
    pub(super) fn compact_slot(&mut self, base: Word, old: usize, new: usize) {
        let position = self.order.partition_point(|key| key.base < base);
        debug_assert!(self.order[position].base == base && self.order[position].slot == old);
        self.order[position].slot = new;
    }
    pub(super) fn compacted(&mut self, entries: &[ProcessMapping], fast: bool) {
        if fast {
            self.order.retain(|key| key.slot != usize::MAX);
        } else {
            self.rebuild(entries);
        }
    }
    pub(super) fn clear(&mut self) {
        self.order.clear();
        self.bad = 0;
    }

    pub(super) fn at(
        &self,
        entries: &[ProcessMapping],
        address: Word,
    ) -> Option<Option<(usize, usize, ProcessMapping)>> {
        let indexed = self.disjoint(entries);
        #[cfg(not(test))]
        record_query(indexed, entries.len());
        if !indexed {
            return None;
        }
        #[cfg(test)]
        let mut probes = 0;
        let position = self.order.partition_point(|key| {
            #[cfg(test)]
            {
                probes += 1;
            }
            key.base <= address
        });
        #[cfg(test)]
        record_probes(probes);
        Some(position.checked_sub(1).and_then(|at| {
            let slot = self.order[at].slot;
            let mapping = entries[slot];
            (address - mapping.base < mapping.size).then_some((at + 1, slot, mapping))
        }))
    }

    pub(super) fn after(
        &self,
        entries: &[ProcessMapping],
        position: usize,
        address: Word,
    ) -> Option<Option<(usize, ProcessMapping)>> {
        let indexed = self.disjoint(entries);
        #[cfg(not(test))]
        record_query(indexed, entries.len());
        if !indexed {
            return None;
        }
        #[cfg(test)]
        record_probes(usize::from(position < self.order.len()));
        Some(self.order.get(position).and_then(|key| {
            let mapping = entries[key.slot];
            (address >= mapping.base && address - mapping.base < mapping.size)
                .then_some((key.slot, mapping))
        }))
    }

    pub(super) fn next(
        &self,
        entries: &[ProcessMapping],
        address: Word,
        end: Word,
    ) -> Option<Option<ProcessMapping>> {
        let indexed = self.disjoint(entries);
        #[cfg(not(test))]
        record_query(indexed, entries.len());
        if !indexed {
            return None;
        }
        #[cfg(test)]
        let mut probes = 0;
        let position = self.order.partition_point(|key| {
            #[cfg(test)]
            {
                probes += 1;
            }
            key.base <= address
        });
        #[cfg(test)]
        record_probes(probes);
        let previous = position
            .checked_sub(1)
            .map(|at| entries[self.order[at].slot]);
        let mapping = if let Some(previous) =
            previous.filter(|mapping| address - mapping.base < mapping.size)
        {
            Some(previous)
        } else {
            self.order.get(position).map(|key| entries[key.slot])
        };
        Some(mapping.filter(|mapping| mapping.base < end && mapping.base + mapping.size > address))
    }

    /// Only the predecessor and intersecting successors can satisfy a range
    /// predicate. The caller retains its conservative scan for invalid tables.
    pub(super) fn any_checked_overlap(
        &self, entries: &[ProcessMapping], address: Word, end: Word,
        matches: &mut impl FnMut(ProcessMapping) -> bool,
    ) -> Option<bool> {
        if !self.disjoint(entries) {
            return None;
        }
        let position = self.order.partition_point(|key| {
            #[cfg(test)]
            record_probes(1);
            key.base <= address
        });
        for key in &self.order[position.saturating_sub(1)..] {
            #[cfg(test)]
            record_probes(1);
            let mapping = entries[key.slot];
            if mapping.base >= end {
                break;
            }
            // disjoint() proves nonoverflowing, nonempty extents.
            if address < mapping.base + mapping.size && matches(mapping) {
                return Some(true);
            }
        }
        Some(false)
    }

    /// A permission proof contained in the predecessor/gap and intersecting
    /// successors. Do not scan unrelated denied VMAs to enlarge a cold proof.
    /// Holes remain eligible for Alpha's authoritative backing check; this
    /// proves only that no tracked VMA denies the requested logical rights.
    pub(super) fn access_interval(
        &self, entries: &[ProcessMapping], base: Word, end: Word, permission: Word,
        inspected: &mut usize,
    ) -> Option<Result<(Word, Word), ()>> {
        if !self.disjoint(entries) || base >= end {
            return None;
        }
        if permission == 0 {
            return Some(Ok((0, Word::MAX)));
        }
        let position = self.order.partition_point(|key| {
            #[cfg(test)]
            record_probes(1);
            key.base <= base
        });
        let mut first = position;
        let mut lower = 0;
        if let Some(previous) = position.checked_sub(1) {
            let mapping = entries[self.order[previous].slot];
            // disjoint() proves nonempty, nonoverflowing and ordered ranges.
            let stop = mapping.base + mapping.size;
            if base < stop {
                first = previous;
                lower = mapping.base;
            } else {
                lower = stop;
            }
        }
        for key in &self.order[first..] {
            #[cfg(test)]
            record_probes(1);
            *inspected += 1;
            let mapping = entries[key.slot];
            if mapping.base >= end {
                return Some(Ok((lower, mapping.base)));
            }
            if mapping.prot & permission != permission {
                return Some(Err(()));
            }
            let stop = mapping.base + mapping.size;
            if end <= stop {
                return Some(Ok((lower, stop)));
            }
        }
        Some(Ok((lower, Word::MAX)))
    }

    /// Search only successors that can conflict with this reservation. An
    /// address ordinal is local to this immutable query, never retained across
    /// VMA mutation. None means unavailable; Some(None) means no fitting hole.
    pub(super) fn gap(
        &self, entries: &[ProcessMapping], mut base: Word, bytes: Word,
        limit: Word, alignment: Word,
    ) -> Option<Option<Word>> {
        if !self.disjoint(entries) || !alignment.is_power_of_two()
            || base & (alignment - 1) != 0
        {
            return None;
        }
        Some((|| {
            let mut end = base.checked_add(bytes).filter(|end| *end <= limit)?;
            let position = self.order.partition_point(|key| {
                #[cfg(test)]
                record_probes(1);
                key.base <= base
            });
            // Only the immediate predecessor can extend over the starting
            // address: the index is usable only for disjoint, valid ranges.
            for key in &self.order[position.saturating_sub(1)..] {
                #[cfg(test)]
                record_probes(1);
                let mapping = entries[key.slot];
                let stop = mapping.base + mapping.size;
                if stop <= base {
                    continue;
                }
                if mapping.base >= end {
                    break;
                }
                base = stop.checked_add(alignment - 1)? & !(alignment - 1);
                end = base.checked_add(bytes).filter(|end| *end <= limit)?;
            }
            Some(base)
        })())
    }
}
