//! Reuse the first run in a retired render leaf **off** the active
//! page walk. A directory entry is the unit of publication. This is
//! private to an idle RCS address space, never the firmware or scanout.
use super::{put, Table, Word, ENTRIES, ENTRY, PAGE};

// Short writes are cheaper than replacing an upper-level entry.
// Compare with render_binding_latency on the target cache hierarchy.
const MIN_PAGES: Word = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Run {
    physical: Word,
    first: u16,
    count: u16,
}

impl Run {
    fn erase(self, local: Word, empty: u64) {
        let base = local + self.first as Word * ENTRY;
        clear(base, self.count as Word, empty);
    }
}

fn clear(base: Word, count: Word, empty: u64) {
    for index in 0..count {
        put(base, index, empty);
    }
    crate::cache::flush_lines(base, count * ENTRY);
}

#[derive(Default, Clone, Copy)]
pub(super) enum Image {
    #[default]
    Ordinary,
    // Installed in an empty leaf. Other mappings may coexist with it.
    First(Run),
    // Only the fallback PDE. Software still reserves the parent slot.
    Detached(Run),
}

impl Table {
    fn link(&self, value: u64) {
        debug_assert_ne!(self.parent_entry, 0);
        put(self.parent_entry, 0, value);
        crate::cache::flush_lines(self.parent_entry, ENTRY);
    }

    pub(super) fn clear_detached(&self) {
        if let Image::Detached(old) = self.image {
            old.erase(self.local, self.empty);
        }
    }

    pub(super) fn install(
        &mut self,
        base: Word,
        count: Word,
        physical: Word,
        pat: u64,
        render: bool,
    ) {
        let first = (base - self.local) / ENTRY;
        debug_assert!(count != 0 && first + count <= ENTRIES);
        let run = Run {
            physical,
            first: first as u16,
            count: count as u16,
        };
        let detached = match self.image {
            Image::Detached(old) => Some(old),
            _ => None,
        };
        // A different span could otherwise expose an old prefix or tail.
        // A changed physical range of the same length is overwritten in full.
        if let Some(old) = detached {
            if old.first != run.first || old.count != run.count {
                old.erase(self.local, self.empty);
            }
        }
        // map() has already ruled out any overlap. A neighbor cannot
        // change the first run, even if it fills the rest of this leaf.
        if !matches!(self.image, Image::First(_)) {
            self.image = if render && count >= MIN_PAGES && self.slots.iter().all(|&s| s == 0) {
                Image::First(run)
            } else {
                Image::Ordinary
            };
        }
        for (slot, bits) in self.masks(base, count) {
            self.slots[slot] |= bits;
        }
        if detached != Some(run) {
            for index in 0..count {
                put(base, index, (physical + index * PAGE) as u64 | pat | 3);
            }
            crate::cache::flush_lines(base, count * ENTRY);
        }
        if detached.is_some() {
            // There is no running descriptor. The Edit fence publishes
            // both the leaf and the restored link before the next post.
            self.link(self.physical as u64 | 3);
        }
    }

    pub(super) fn remove(&mut self, base: Word, count: Word) {
        if matches!(self.image, Image::Detached(_)) {
            return;
        }
        for (slot, bits) in self.masks(base, count) {
            self.slots[slot] &= !bits;
        }
        if let Image::First(run) = self.image {
            let start = self.local + run.first as Word * ENTRY;
            let pages = run.count as Word;
            if start == base && pages == count && self.slots.iter().all(|&s| s == 0) {
                self.link(self.parent_empty);
                self.image = Image::Detached(run);
                return;
            }
            // Any overlap that cannot detach the entire leaf invalidates
            // the cached span. Disjoint removals still clear their PTEs.
            if base < start + pages * ENTRY && start < base + count * ENTRY {
                self.image = Image::Ordinary;
            }
        }
        clear(base, count, self.empty);
    }
}
