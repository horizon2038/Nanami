//! Validated slot hints across alternating PIDs. They never own a process
//! reference, and stale/reused slots are checked before every hit.
extern crate alloc;
use self::alloc::vec::Vec;
use core::cell::{Cell, RefCell};

pub struct ProcessIndex {
    inline: [Cell<usize>; 16],
    expanded: RefCell<Vec<Cell<usize>>>,
}

impl ProcessIndex {
    pub const fn new() -> Self {
        Self {
            inline: [const { Cell::new(usize::MAX) }; 16],
            expanded: RefCell::new(Vec::new()),
        }
    }

    #[inline]
    pub fn find<T>(
        &self,
        entries: &[T],
        pid: usize,
        mut identity: impl FnMut(&T) -> Option<usize>,
    ) -> Option<usize> {
        // A validated hit needs neither growth arithmetic nor a mutable table
        // borrow. Capacity follows misses, not every access to a growing task
        // array. No borrowed process or table storage escapes this lookup.
        let cached = {
            let expanded = self.expanded.borrow();
            let slots = if expanded.is_empty() { &self.inline[..] } else { &expanded[..] };
            slots[pid & (slots.len() - 1)].get()
        };
        if entries.get(cached).is_some_and(|entry| identity(entry) == Some(pid)) {
            return Some(cached);
        }
        self.find_uncached(entries, pid, identity)
    }

    #[inline(never)]
    fn find_uncached<T>(
        &self,
        entries: &[T],
        pid: usize,
        mut identity: impl FnMut(&T) -> Option<usize>,
    ) -> Option<usize> {
        // Collisions, removed rows and recycled slots keep the exact linear
        // fallback. Failed queries do not allocate or displace a valid hint.
        let index = entries.iter().position(|entry| identity(entry) == Some(pid))?;
        let mut expanded = self.expanded.borrow_mut();
        if entries.len() > self.inline.len() {
            if let Some(target) = entries.len().checked_mul(4).and_then(usize::checked_next_power_of_two) {
                let old = expanded.len();
                if old < target && expanded.try_reserve_exact(target - old).is_ok() {
                    // Hint invalidation is harmless: every subsequent hit still
                    // checks the complete live identity, including slot reuse.
                    expanded.resize_with(target, || Cell::new(usize::MAX));
                }
            }
        }
        let slots = if expanded.is_empty() { &self.inline[..] } else { &expanded[..] };
        // Both the inline length and every successful expansion are powers
        // of two. The full identity check above, not this mask, proves a hit.
        slots[pid & (slots.len() - 1)].set(index);
        Some(index)
    }

    #[cfg(test)]
    pub fn expanded_slots(&self) -> usize {
        self.expanded.borrow().len()
    }
}
