//! One immutable file extent, valid only while its VMA generation is unchanged.
use super::Word;
use core::cell::Cell;

/// Small, supervisor-only hints for concurrently loading address spaces. A
/// different guest's mmap must not destroy another loader's remap proof.
/// Replacement only loses an optimization: identity and generation are still
/// checked before every reuse, and CLONE_VM peers use the same VM-group key.
pub struct ReadonlyOrigins {
    entries: [Cell<ReadonlyMapping>; 8],
    next: Cell<usize>,
}

impl ReadonlyOrigins {
    pub const fn new() -> Self {
        Self { entries: [const { Cell::new(ReadonlyMapping::EMPTY) }; 8], next: Cell::new(0) }
    }

    pub fn get(&self, group: Word) -> ReadonlyMapping {
        if group == 0 { return ReadonlyMapping::EMPTY; }
        self.entries.iter().map(Cell::get)
            .find(|origin| origin.vm_group == group).unwrap_or(ReadonlyMapping::EMPTY)
    }

    pub fn set(&self, group: Word, mut origin: ReadonlyMapping) {
        if group == 0 { return; }
        let existing = self.entries.iter().position(|entry| entry.get().vm_group == group);
        if origin.generation == 0 {
            if let Some(index) = existing { self.entries[index].set(ReadonlyMapping::EMPTY); }
            return;
        }
        let index = existing.or_else(|| self.entries.iter().position(|entry| entry.get().generation == 0))
            .unwrap_or_else(|| {
                let index = self.next.get();
                self.next.set((index + 1) % self.entries.len());
                index
            });
        origin.vm_group = group;
        self.entries[index].set(origin);
    }
}

#[derive(Clone, Copy)]
pub struct ReadonlyMapping {
    pub generation: Word,
    identity: Word,
    file_size: Word,
    base: Word,
    size: Word,
    offset: Word,
    shared_file: bool,
    deferred_snapshot: bool,
    vm_group: Word,
}

impl ReadonlyMapping {
    pub fn in_vm(mut self, vm_group: Word) -> Self {
        self.vm_group = vm_group;
        self
    }

    /// A checked write in another known VM cannot change this private readonly
    /// extent, even at the same VA. A stale retained generation stays inert:
    /// reuse still requires the owner's current, never-reused generation.
    pub fn checked_write_preserves(self, vm_group: Word, generation: Word, base: Word, size: Word) -> bool {
        if self.generation == 0 || generation == 0 || vm_group == 0 || base.checked_add(size).is_none() {
            return false;
        }
        if self.vm_group != 0 && vm_group != 0 && self.vm_group != vm_group {
            return true;
        }
        self.disjoint_write(generation, base, size)
    }
    /// Checked writes to disjoint VAs in this same VM cannot alter this private
    /// immutable extent. Protection/remap changes still invalidate generation.
    pub fn disjoint_write(self, generation: Word, base: Word, size: Word) -> bool {
        self.generation != 0 && self.generation == generation
            && base.checked_add(size).is_some_and(|end| {
                end <= self.base || base >= self.base + self.size
            })
    }
    pub const EMPTY: Self = Self {
        generation: 0, identity: 0, file_size: 0, base: 0, size: 0, offset: 0, shared_file: false, deferred_snapshot: false, vm_group: 0,
    };

    pub fn new(generation: Word, identity: Word, file_size: Word,
        base: Word, size: Word, offset: Word) -> Self
    {
        if generation == 0 || identity >> 32 == 0 || base == 0 || size == 0
            || base.checked_add(size).is_none() || offset.checked_add(size).is_none()
        {
            return Self::EMPTY;
        }
        Self { generation, identity, file_size, base, size, offset, shared_file: true, deferred_snapshot: false, vm_group: 0 }
    }

    /// Fresh private copies are immutable under R/RX just like aliases, but
    /// must not be mistaken for shared snapshot pages during WRITE upgrades.
    pub fn copied(generation: Word, identity: Word, file_size: Word,
        base: Word, size: Word, offset: Word) -> Self
    {
        let mut origin = Self::new(generation, identity, file_size, base, size, offset);
        origin.shared_file = false;
        origin
    }

    pub fn shared_file(self) -> bool { self.shared_file }
    pub fn with_deferred_snapshot(mut self) -> Self { self.deferred_snapshot = true; self }
    pub fn deferred_snapshot(self) -> bool { self.generation != 0 && self.deferred_snapshot }

    pub fn covers(self, generation: Word, identity: Word, file_size: Word,
        base: Word, size: Word, offset: Word) -> bool
    {
        self.covers_range(generation, base, size)
            && self.identity == identity && self.file_size == file_size
            && self.offset.checked_add(base - self.base) == Some(offset)
    }

    /// Backing provenance only. Writers still need ordinary VM quiescence and
    /// Alpha detachment; this does not grant permissions or reuse file content.
    pub fn covers_range(self, generation: Word, base: Word, size: Word) -> bool {
        self.generation != 0 && self.generation == generation
            && size != 0 && base >= self.base
            && base.checked_add(size).is_some_and(|end| end <= self.base + self.size)
    }

    /// Page-aligned callers can skip a sharing query only in the aliased file
    /// prefix. An entirely zero-filled suffix keeps the ordinary query path.
    pub fn covers_file_page(self, generation: Word, base: Word, size: Word) -> bool {
        self.shared_file && self.covers_range(generation, base, size)
            && self.offset.checked_add(base - self.base)
                .is_some_and(|offset| offset < self.file_size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(generation: Word) -> ReadonlyMapping {
        ReadonlyMapping::new(generation, 1 << 32 | 7, 8192, 4096, 8192, 0)
    }

    #[test]
    fn concurrent_loaders_and_vm_local_invalidation_keep_independent_proofs() {
        let hints = ReadonlyOrigins::new();
        hints.set(1, origin(11));
        hints.set(2, origin(22));
        assert!(hints.get(1).covers(11, 1 << 32 | 7, 8192, 4096, 8192, 0));
        assert!(hints.get(2).covers(22, 1 << 32 | 7, 8192, 4096, 8192, 0));
        hints.set(2, ReadonlyMapping::EMPTY);
        assert_eq!(hints.get(2).generation, 0);
        assert_eq!(hints.get(1).generation, 11);
        assert!(!hints.get(1).covers(12, 1 << 32 | 7, 8192, 4096, 8192, 0));
    }

    #[test]
    fn bounded_replacement_and_unknown_groups_only_lose_hints() {
        let hints = ReadonlyOrigins::new();
        hints.set(0, origin(1));
        assert_eq!(hints.get(0).generation, 0);
        for group in 1..=8 { hints.set(group, origin(group)); }
        hints.set(9, origin(9));
        assert_eq!(hints.get(1).generation, 0);
        assert_eq!(hints.get(9).generation, 9);
        hints.set(2, origin(22));
        assert_eq!(hints.get(2).generation, 22);
        hints.set(99, ReadonlyMapping::EMPTY);
        assert_eq!(hints.get(2).generation, 22);
    }
}
