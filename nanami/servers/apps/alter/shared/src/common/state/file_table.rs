//! Runtime owns these allocations. Copyable process snapshots borrow a table;
//! CLONE_FILES installs the same table and the last process releases it.
use super::{LinuxFile, Word, LINUX_FD_MAX};
use alloc::boxed::Box;
use core::ops::{Deref, DerefMut};
use core::cell::Cell;
use core::sync::atomic::{AtomicUsize, Ordering};

// Never reuse a description-set identity, even if an allocation is recycled.
// Exhaustion disables optional readiness proofs instead of wrapping to a hit.
static NEXT_GENERATION: AtomicUsize = AtomicUsize::new(1);
fn next_generation(counter: &AtomicUsize) -> Word {
    counter.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |next| next.checked_add(1))
        .unwrap_or(0)
}

struct Storage {
    generation: Cell<Word>,
    files: [LinuxFile; LINUX_FD_MAX],
}

#[derive(Clone, Copy)]
pub struct FileTable {
    address: Word,
}

impl FileTable {
    pub const EMPTY: Self = Self { address: 0 };

    pub(crate) fn new(files: [LinuxFile; LINUX_FD_MAX]) -> Self {
        Self {
            address: Box::into_raw(Box::new(Storage {
                generation: Cell::new(next_generation(&NEXT_GENERATION)), files,
            })) as Word,
        }
    }

    // Internal identity valid only while this allocation exists. The last
    // owner retires its record locks before returning the storage.
    pub(crate) fn lock_owner(self) -> Word { self.address }

    pub fn same_storage(self, other: Self) -> bool {
        self.address != 0 && self.address == other.address
    }

    pub fn generation(self) -> Word {
        if self.address == 0 { return 0; }
        unsafe { (*(self.address as *const Storage)).generation.get() }
    }

    #[cfg(test)]
    pub fn allocation_bytes() -> usize { core::mem::size_of::<Storage>() }

    pub(crate) fn release(&mut self) {
        if self.address != 0 {
            drop(unsafe { Box::from_raw(self.address as *mut Storage) });
            self.address = 0;
        }
    }
}

impl Deref for FileTable {
    type Target = [LinuxFile];
    fn deref(&self) -> &Self::Target {
        if self.address == 0 {
            return &[];
        }
        unsafe { &(*(self.address as *const Storage)).files }
    }
}

impl DerefMut for FileTable {
    fn deref_mut(&mut self) -> &mut Self::Target {
        if self.address == 0 {
            return &mut [];
        }
        let storage = unsafe { &mut *(self.address as *mut Storage) };
        // All mutations (including direct indexing, inherited copies and
        // shared CLONE_FILES aliases) pass this boundary. A borrow can cause
        // a conservative miss even if the caller leaves the bytes unchanged.
        storage.generation.set(next_generation(&NEXT_GENERATION));
        &mut storage.files
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_costs_one_word_per_table_not_per_descriptor_or_process_handle() {
        assert_eq!(core::mem::size_of::<Storage>(),
            core::mem::size_of::<[LinuxFile; LINUX_FD_MAX]>() + core::mem::size_of::<Word>());
        assert_eq!(core::mem::size_of::<FileTable>(), core::mem::size_of::<Word>());
    }

    #[test]
    fn readonly_borrows_keep_the_epoch_and_every_mutable_access_invalidates_shared_aliases() {
        let mut owner = FileTable::new([LinuxFile::EMPTY; LINUX_FD_MAX]);
        let mut alias = owner;
        let first = owner.generation();
        assert_ne!(first, 0);
        let _ = owner[0];
        let _ = alias.iter().count();
        assert_eq!(alias.generation(), first);
        for kind in 0..4 {
            let before = owner.generation();
            match kind {
                0 => alias[0] = LinuxFile::EMPTY,
                1 => alias.fill(LinuxFile::EMPTY),
                2 => alias.copy_from_slice(&[LinuxFile::EMPTY; LINUX_FD_MAX]),
                _ => { let _ = alias.get_mut(0); }
            }
            assert_ne!(owner.generation(), before);
            assert_ne!(owner.generation(), 0);
            assert_eq!(owner.generation(), alias.generation());
        }
        owner.release();
        assert_eq!(owner.generation(), 0);
    }

    #[test]
    fn independent_and_recycled_allocations_do_not_reuse_description_set_identities() {
        let mut first = FileTable::new([LinuxFile::EMPTY; LINUX_FD_MAX]);
        let mut second = FileTable::new([LinuxFile::EMPTY; LINUX_FD_MAX]);
        let identity = first.generation();
        assert!(!first.same_storage(second));
        assert_ne!(identity, second.generation());
        first.release();
        let mut replacement = FileTable::new([LinuxFile::EMPTY; LINUX_FD_MAX]);
        assert_ne!(replacement.generation(), identity);
        assert_eq!(FileTable::EMPTY.generation(), 0);
        replacement.release();
        second.release();
    }

    #[test]
    fn exhausted_generations_disable_proofs_permanently_instead_of_wrapping() {
        let counter = AtomicUsize::new(Word::MAX - 1);
        assert_eq!(next_generation(&counter), Word::MAX - 1);
        assert_eq!(next_generation(&counter), 0);
        assert_eq!(next_generation(&counter), 0);
        assert_eq!(counter.load(Ordering::Relaxed), Word::MAX);
    }
}
