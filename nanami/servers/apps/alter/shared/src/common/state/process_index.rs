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

    pub fn find<T>(
        &self,
        entries: &[T],
        pid: usize,
        mut identity: impl FnMut(&T) -> Option<usize>,
    ) -> Option<usize> {
        // Collisions only restore the linear lookup. Full current identity,
        // rather than the PID bucket or saved slot, proves every hit.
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
        let hint = &slots[pid % slots.len()];
        let cached = hint.get();
        if entries
            .get(cached)
            .is_some_and(|entry| identity(entry) == Some(pid))
        {
            return Some(cached);
        }
        let index = entries
            .iter()
            .position(|entry| identity(entry) == Some(pid))?;
        hint.set(index);
        Some(index)
    }
}
