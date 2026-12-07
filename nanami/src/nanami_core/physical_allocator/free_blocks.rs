//! Optional exact-position index over an order's dense free-block vector.
//!
//! Keep first-fit order and swap-removal unchanged. Slots store vector indices,
//! not a second copy of the block addresses. Sparse maps and device regions do
//! not allocate per-physical-page metadata. Failure only loses acceleration.
use alloc::vec::Vec;

pub(super) const MIN_BLOCKS: usize = 64;
const STOP_BLOCKS: usize = MIN_BLOCKS / 2;

pub(super) struct FreeBlockIndex {
    slots: Vec<usize>,
    next_attempt: usize,
}

impl FreeBlockIndex {
    pub(super) const fn new() -> Self {
        Self { slots: Vec::new(), next_attempt: MIN_BLOCKS }
    }

    pub(super) fn active(&self) -> bool { !self.slots.is_empty() }

    pub(super) fn reset_retry(&mut self) { self.next_attempt = MIN_BLOCKS; }

    fn hash(page: usize) -> usize {
        let mut value = page as u64;
        value ^= value >> 30;
        value = value.wrapping_mul(0xbf58476d1ce4e5b9);
        value ^= value >> 27;
        value = value.wrapping_mul(0x94d049bb133111eb);
        (value ^ (value >> 31)) as usize
    }

    fn locate(&self, pages: &[usize], page: usize) -> Result<usize, usize> {
        let mask = self.slots.len() - 1;
        let mut slot = Self::hash(page) & mask;
        loop {
            #[cfg(test)]
            super::BLOCK_PROBES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            let link = self.slots[slot];
            if link == 0 { return Err(slot); }
            if pages[link - 1] == page { return Ok(slot); }
            slot = (slot + 1) & mask;
        }
    }

    pub(super) fn find(&self, pages: &[usize], page: usize) -> Option<usize> {
        self.locate(pages, page).ok().map(|slot| self.slots[slot] - 1)
    }

    #[cfg(test)]
    pub(super) fn assert_consistent(&self, pages: &[usize]) {
        if !self.active() { return; }
        assert!(self.slots.len().is_power_of_two());
        assert!(pages.len() * 2 <= self.slots.len());
        let mut seen = alloc::vec![false; pages.len()];
        for &link in &self.slots {
            if link == 0 { continue; }
            assert!(link <= pages.len(), "stale free-block position");
            assert!(!seen[link - 1], "duplicate free-block position");
            seen[link - 1] = true;
        }
        assert!(seen.iter().all(|&present| present));
    }

    // Called before push. All old vector positions are still valid during
    // rehash; an allocation failure cannot reject the underlying page return.
    pub(super) fn prepare_push(&mut self, pages: &[usize], order: usize, page: usize) {
        if !self.active() && pages.len() < self.next_attempt { return; }
        let valid = 1usize.checked_shl(order as u32)
            .is_some_and(|count| page % count == 0 && page.checked_add(count).is_some());
        if !valid {
            self.slots.clear();
            self.next_attempt = pages.len().saturating_mul(2).max(MIN_BLOCKS);
            return;
        }
        let required = pages.len().checked_add(1).and_then(|len| len.checked_mul(2));
        if self.active() {
            if required.is_some_and(|len| len <= self.slots.len()) { return; }
        }
        if !self.rebuild(pages, order, required) {
            self.slots.clear();
            // Do not repeatedly try an optional allocation or invalid-list
            // reconstruction on every return while the pool is under pressure.
            self.next_attempt = pages.len().saturating_mul(2).max(MIN_BLOCKS);
        }
    }

    fn rebuild(&mut self, pages: &[usize], order: usize, required: Option<usize>) -> bool {
        let Some(capacity) = required.and_then(|n| n.checked_next_power_of_two()) else {
            return false;
        };
        let Some(count) = 1usize.checked_shl(order as u32) else { return false; };
        let old = if !self.active() && self.slots.capacity() >= capacity {
            // A drained order can reuse its old buckets without allocating
            // during every small/large phase transition.
            self.slots.resize(capacity, 0);
            Vec::new()
        } else {
            let mut replacement = Vec::new();
            if replacement.try_reserve_exact(capacity).is_err() { return false; }
            replacement.resize(capacity, 0);
            core::mem::replace(&mut self.slots, replacement)
        };
        for (index, &page) in pages.iter().enumerate() {
            // Direct lookup of an aligned covering block is only equivalent
            // to the original walk for unique, valid blocks. Malformed legacy
            // inputs retain that walk, including its first-match/error order.
            if page % count != 0 || page.checked_add(count).is_none() {
                self.slots = old;
                return false;
            }
            match self.locate(pages, page) {
                Ok(_) => { self.slots = old; return false; }
                Err(slot) => { self.slots[slot] = index + 1; }
            }
        }
        true
    }

    pub(super) fn inserted(&mut self, pages: &[usize]) {
        if !self.active() { return; }
        let index = pages.len() - 1;
        let slot = self.locate(pages, pages[index]).expect_err("unique free block");
        self.slots[slot] = index + 1;
    }

    // Unlink while the dense vector is intact, then repair the moved last
    // entry before its swap_remove. No stale position survives a mutation.
    pub(super) fn removing(&mut self, pages: &[usize], index: usize) {
        if !self.active() {
            if pages.len() <= MIN_BLOCKS { self.next_attempt = MIN_BLOCKS; }
            return;
        }
        if pages.len() <= STOP_BLOCKS {
            // A few dense entries are cheaper than hashing. Hysteresis keeps
            // a list near the activation threshold from rebuilding each time.
            self.slots.clear();
            self.next_attempt = MIN_BLOCKS;
            return;
        }
        let mut hole = self.locate(pages, pages[index]).expect("indexed free block");
        self.slots[hole] = 0;
        let mask = self.slots.len() - 1;
        let mut scan = (hole + 1) & mask;
        while self.slots[scan] != 0 {
            let ideal = Self::hash(pages[self.slots[scan] - 1]) & mask;
            if (scan.wrapping_sub(ideal) & mask) >= (scan.wrapping_sub(hole) & mask) {
                self.slots[hole] = self.slots[scan];
                self.slots[scan] = 0;
                hole = scan;
            }
            scan = (scan + 1) & mask;
        }
        let last = pages.len() - 1;
        if index != last {
            let slot = self.locate(pages, pages[last]).expect("moved free block");
            self.slots[slot] = index + 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_swap_removal_repairs_wrapped_collision_clusters() {
        let mut pages = Vec::new();
        let mut index = FreeBlockIndex::new();
        let mut candidate = 0;
        while pages.len() < 80 {
            if FreeBlockIndex::hash(candidate) & 255 == 255 {
                index.prepare_push(&pages, 0, candidate);
                pages.push(candidate);
                index.inserted(&pages);
            }
            candidate += 1;
        }
        assert!(index.active());
        assert_eq!(index.slots.len(), 256);
        let removed: Vec<_> = pages.clone();
        for step in 0..80 {
            let position = match step % 3 {
                0 => 0,
                1 => pages.len() / 2,
                _ => pages.len() - 1,
            };
            index.removing(&pages, position);
            pages.swap_remove(position);
            if !index.active() { break; }
            for (position, &page) in pages.iter().enumerate() {
                assert_eq!(index.find(&pages, page), Some(position));
            }
            for &page in &removed {
                assert_eq!(index.find(&pages, page), pages.iter().position(|&p| p == page));
            }
        }
        assert_eq!(pages.len(), STOP_BLOCKS - 1);
        assert!(!index.active());
        for &page in &removed {
            if !pages.contains(&page) {
                index.prepare_push(&pages, 0, page);
                pages.push(page);
                index.inserted(&pages);
            }
        }
        assert!(index.active());
        index.assert_consistent(&pages);
    }
}
