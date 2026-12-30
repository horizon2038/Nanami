//! Reuse up to two runs in a retired render leaf **off** the active
//! page walk. A directory entry is the unit of publication. This is
//! private to an idle RCS address space, never the firmware or scanout.
use super::{put, Table, Word, ENTRIES, ENTRY, PAGE};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Run {
    // The 39-bit DMA limit leaves at most 27 bits in the page number.
    page: u32,
    first: u16,
    count: u16,
}

impl Run {
    fn covers(self, first: Word, count: Word) -> bool {
        self.first as Word == first && self.count as Word == count
    }

    fn overlaps(self, first: Word, count: Word) -> bool {
        let start = self.first as Word;
        first < start + self.count as Word && start < first + count
    }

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

// Four cache lines of PTEs. The long run already pays for the parent
// update. Keep short or isolated mappings on the in-place path.
const MIN_NEIGHBOR_PAGES: Word = 32;

#[derive(Default, Clone, Copy)]
pub(super) enum Image {
    #[default]
    Ordinary,
    // A long run installed first, plus at most one large neighbor.
    // Other disjoint mappings may coexist with these two.
    Live(Run, Option<Run>),
    // Only the fallback PDE. Software still reserves the parent slot.
    Detached(Run, Option<Run>),
    // The first run is live and the second is unbound. Leave the
    // parent detached until the second run is rebound or erased.
    Staged(Run, Run),
}

// A sorted bind (or reverse retirement) touches consecutive links in
// the directory above the leaf tables. Keep the last written entry on
// the current cache line until the walk changes lines or the edit ends.
// The table bytes change immediately and the VM is idle for this edit.
#[derive(Default)]
pub(super) struct Changes {
    pub(super) staged: usize,
    link: Option<Word>,
}

impl Changes {
    pub(super) fn flush_link(&mut self) {
        if let Some(entry) = self.link.take() {
            crate::cache::flush_lines(entry, ENTRY);
        }
    }
}

impl Table {
    fn link(&self, value: u64, changes: &mut Changes) {
        debug_assert_ne!(self.parent_entry, 0);
        if changes
            .link
            .is_some_and(|old| old / 64 != self.parent_entry / 64)
        {
            changes.flush_link();
        }
        put(self.parent_entry, 0, value);
        changes.link = Some(self.parent_entry);
    }

    pub(super) fn clear_detached(&self) {
        if let Image::Detached(first, other) = self.image {
            first.erase(self.local, self.empty);
            if let Some(other) = other {
                other.erase(self.local, self.empty);
            }
        }
    }

    pub(super) fn finish_staged(&mut self, changes: &mut Changes) {
        if let Image::Staged(first, other) = self.image {
            other.erase(self.local, self.empty);
            self.image = Image::Live(first, None);
            self.link(self.physical as u64 | 3, changes);
        }
    }

    pub(super) fn install(
        &mut self,
        base: Word,
        count: Word,
        physical: Word,
        pat: u64,
        render: bool,
        changes: &mut Changes,
    ) {
        let first = (base - self.local) / ENTRY;
        debug_assert!(count != 0 && first + count <= ENTRIES);
        let run = Run {
            page: (physical / PAGE) as u32,
            first: first as u16,
            count: count as u16,
        };
        let detached = match self.image {
            Image::Detached(a, Some(b)) if a == run => {
                // The first run alone cannot certify its neighbor.
                self.image = Image::Staged(a, b);
                changes.staged += 1;
                Some(a)
            }
            Image::Detached(old, other) => {
                if let Some(other) = other {
                    other.erase(self.local, self.empty);
                }
                Some(old)
            }
            Image::Staged(a, b) => {
                self.image = Image::Live(a, None);
                changes.staged -= 1;
                Some(b)
            }
            _ => None,
        };
        // A different span could otherwise expose an old prefix or tail.
        // A changed physical range of the same length is overwritten in full.
        if let Some(old) = detached {
            if !old.covers(first, count) {
                old.erase(self.local, self.empty);
            }
        }
        // map() has already ruled out any overlap. A neighbor cannot
        // change the first run, even if it fills the rest of this leaf.
        self.image = match self.image {
            Image::Live(a, None) if count >= MIN_NEIGHBOR_PAGES => Image::Live(a, Some(run)),
            Image::Live(..) | Image::Staged(..) => self.image,
            _ if render
                && count * PAGE >= super::MIN_REUSE_BYTES
                && self.slots.iter().all(|&s| s == 0) =>
            {
                Image::Live(run, None)
            }
            _ => Image::Ordinary,
        };
        for (slot, bits) in self.masks(base, count) {
            self.slots[slot] |= bits;
        }
        if detached != Some(run) {
            for index in 0..count {
                put(base, index, (physical + index * PAGE) as u64 | pat | 3);
            }
            crate::cache::flush_lines(base, count * ENTRY);
        }
        if detached.is_some() && !matches!(self.image, Image::Staged(..)) {
            // There is no running descriptor. The Edit fence publishes
            // both the leaf and the restored link before the next post.
            self.link(self.physical as u64 | 3, changes);
        }
    }

    pub(super) fn remove(&mut self, base: Word, count: Word, changes: &mut Changes) {
        if matches!(self.image, Image::Detached(..)) {
            return;
        }
        let first = (base - self.local) / ENTRY;
        for (slot, bits) in self.masks(base, count) {
            self.slots[slot] &= !bits;
        }
        if let Image::Staged(a, b) = self.image {
            changes.staged -= 1;
            if a.covers(first, count) && self.slots.iter().all(|&s| s == 0) {
                // Both runs are gone. The PDE already points at scratch.
                self.image = Image::Detached(a, Some(b));
                return;
            }
            self.finish_staged(changes);
        }
        if let Image::Live(a, other) = self.image {
            if a.covers(first, count) && self.slots.iter().all(|&s| s == 0) {
                self.link(self.parent_empty, changes);
                self.image = Image::Detached(a, None);
                return;
            }
            if a.overlaps(first, count) {
                self.image = Image::Ordinary;
            } else if let Some(b) = other {
                if b.covers(first, count) {
                    // Retire in reverse order. Only keep the two spans
                    // if the same edit also unmaps the entire first run.
                    self.link(self.parent_empty, changes);
                    self.image = Image::Staged(a, b);
                    changes.staged += 1;
                    return;
                }
                if b.overlaps(first, count) {
                    self.image = Image::Live(a, None);
                }
            }
        }
        clear(base, count, self.empty);
    }
}
