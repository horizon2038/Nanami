//! Successful metadata lookups only. The server publishes a new revision
//! before changing an inode or a directory. A miss is tagged with the value
//! sampled *before* the RPC, never a newer value observed after its reply.
use super::state::Stat;
use core::cell::Cell;
use core::sync::atomic::{AtomicUsize, Ordering::Acquire};
use nanami_client::vfs::StatAttributes;
use nanami_runtime::Word;

#[derive(Clone, Copy)]
struct Entry {
    revision: Word,
    description: usize,
    flags: Word,
    value: (Stat, StatAttributes),
}

#[derive(Default)]
pub(super) struct Metadata {
    address: Word,
    descriptions: [Cell<Option<Entry>>; 16],
}

impl Metadata {
    /// # Safety
    /// The address belongs to the tracked primary window for this native
    /// owner. It must be aligned and live for the lifetime of this table.
    pub(super) unsafe fn track(&mut self, address: Word) {
        self.address = address;
    }

    pub(super) fn revision(&self) -> Word {
        if self.address == 0 { return 0; }
        // SAFETY: connect owns the mapping, including the trailer. Unlike
        // the control prefix, this word is never handed to guest code.
        unsafe { AtomicUsize::from_ptr(self.address as *mut Word) }.load(Acquire)
    }

    fn slot(&self, description: usize) -> &Cell<Option<Entry>> {
        &self.descriptions[description % self.descriptions.len()]
    }

    pub(super) fn forget(&self, description: usize) {
        let slot = self.slot(description);
        if slot.get().is_some_and(|entry| entry.description == description) {
            slot.set(None);
        }
    }

    pub(super) fn get(
        &self, revision: Word, description: usize, flags: Word,
    ) -> Option<(Stat, StatAttributes)> {
        let entry = self.slot(description).get()?;
        (revision != 0 && entry.revision == revision
            && entry.description == description && entry.flags == flags).then_some(entry.value)
    }

    pub(super) fn put(
        &self, revision: Word, description: usize, flags: Word, value: (Stat, StatAttributes),
    ) {
        if revision != 0 {
            self.slot(description).set(Some(Entry { revision, description, flags, value }));
        }
    }
}
