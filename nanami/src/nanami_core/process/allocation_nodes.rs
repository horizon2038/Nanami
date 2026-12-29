//! Storage for stable ownership indices. Whole groups of a process's
//! mappings can share an owner and address prefix. Every slot keeps its
//! own page number, backing, bounds, links and lifetime.
use super::{AllocationState, Link, Node, PageBounds, ProcessPhysicalAllocation};
use super::super::USER_PAGE_SIZE;
use alloc::vec::Vec;
use core::cell::Cell;

pub(super) const NODES_PER_CHUNK: usize = 256;

pub(super) struct Slot {
    pub(super) next: Link,
    pub(super) previous: Link,
    pub(super) lookup_next: Cell<Link>,
    pub(super) state: AllocationState,
    pub(super) unmapped: bool,
    pub(super) pages: PageBounds,
    base_page: usize,
    start_slot: usize,
    owns_frame_cap: bool,
    page_number: u32,
}

impl Slot {
    // A private page replacement never changes its owner, VA or extent.
    // Keep this operation allocation-free even after a PTE has been changed.
    pub(super) fn set_backing(&mut self, p: ProcessPhysicalAllocation) {
        self.base_page = p.base_page;
        self.start_slot = p.start_slot;
        self.owns_frame_cap = p.owns_frame_cap;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    owner: usize,
    base_va: usize,
    page_count: usize,
}

impl Node {
    fn split(self) -> (Key, Slot) {
        let p = self.allocation;
        let key = Key { owner: self.owner, base_va: p.base_va, page_count: p.page_count };
        let slot = Slot {
            next: self.next,
            previous: self.previous,
            lookup_next: Cell::new(self.lookup_next),
            state: self.state,
            unmapped: self.unmapped,
            pages: self.pages,
            base_page: p.base_page,
            start_slot: p.start_slot,
            owns_frame_cap: p.owns_frame_cap,
            page_number: page_number(p.base_va),
        };
        (key, slot)
    }
}

// The low 32 bits of the virtual page number fit in unused space in
// each slot. Preserve all remaining bits in the common prefix. Unaligned
// addresses, extents and mixed prefixes keep full keys.
fn page_number(va: usize) -> u32 {
    (va / USER_PAGE_SIZE) as u32
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Prefix {
    owner: usize,
    base: usize,
}

impl Prefix {
    fn of(key: Key) -> Option<Self> {
        if key.page_count != 1 || key.base_va % USER_PAGE_SIZE != 0 {
            return None;
        }
        let offset = page_number(key.base_va) as usize * USER_PAGE_SIZE;
        Some(Self { owner: key.owner, base: key.base_va - offset })
    }

    fn key(self, slot: &Slot) -> Key {
        let base_va = self.base + slot.page_number as usize * USER_PAGE_SIZE;
        Key { owner: self.owner, base_va, page_count: 1 }
    }
}

enum Keys {
    Explicit(Vec<Key>),
    Pages(Prefix),
}

impl Keys {
    fn compact(&mut self) {
        let Self::Explicit(keys) = self else { return };
        let Some(prefix) = Prefix::of(keys[0]) else { return };
        if keys.iter().skip(1).all(|&key| Prefix::of(key) == Some(prefix)) {
            *self = Self::Pages(prefix);
        }
    }

    #[inline]
    fn get(&self, index: usize, slot: &Slot) -> Key {
        match self {
            Self::Explicit(keys) => keys[index],
            Self::Pages(prefix) => prefix.key(slot),
        }
    }

    fn prepare_edit(&mut self, slots: &[Slot]) -> Result<&mut Vec<Key>, ()> {
        if let Self::Pages(prefix) = self {
            let mut keys = Vec::new();
            keys.try_reserve_exact(NODES_PER_CHUNK).map_err(|_| ())?;
            keys.extend(slots.iter().map(|slot| prefix.key(slot)));
            *self = Self::Explicit(keys);
        }
        match self {
            Self::Explicit(keys) => Ok(keys),
            Self::Pages(_) => unreachable!(),
        }
    }
}

struct Chunk {
    slots: Vec<Slot>,
    keys: Keys,
    live: usize,
    was_empty: bool,
}

#[derive(Default)]
pub(super) struct Nodes {
    chunks: Vec<Chunk>,
    len: usize,
}

impl Nodes {
    pub(super) fn len(&self) -> usize { self.len }

    #[cfg(test)]
    pub(super) fn capacity(&self) -> usize { self.chunks.len() * NODES_PER_CHUNK }

    #[cfg(test)]
    pub(super) fn storage_bytes(&self) -> usize {
        use core::mem::size_of;
        self.chunks.capacity() * size_of::<Chunk>() + self.chunks.iter().map(|chunk| {
            chunk.slots.capacity() * size_of::<Slot>() + match &chunk.keys {
                Keys::Explicit(keys) => keys.capacity() * size_of::<Key>(),
                Keys::Pages(_) => 0,
            }
        }).sum::<usize>()
    }

    #[cfg(test)]
    pub(super) fn explicit_keys(&self) -> usize {
        self.chunks.iter().map(|chunk| match &chunk.keys {
            Keys::Explicit(keys) => keys.len(),
            Keys::Pages(_) => 0,
        }).sum()
    }

    pub(super) fn try_reserve(&mut self, additional: usize) -> Result<(), ()> {
        let required = self.len.checked_add(additional).ok_or(())?;
        let chunks = required.div_ceil(NODES_PER_CHUNK);
        self.chunks.try_reserve(chunks.saturating_sub(self.chunks.len())).map_err(|_| ())?;
        while self.chunks.len() < chunks {
            let mut slots = Vec::new();
            let mut keys = Vec::new();
            slots.try_reserve_exact(NODES_PER_CHUNK).map_err(|_| ())?;
            keys.try_reserve_exact(NODES_PER_CHUNK).map_err(|_| ())?;
            self.chunks.push(Chunk {
                slots, keys: Keys::Explicit(keys), live: 0, was_empty: false,
            });
        }
        Ok(())
    }

    // An extent split consumes its old (always explicit) node, then any
    // free indices before the new tail. Prepare those edits before removing
    // the extent. A failed allocation never changes the ownership chains.
    pub(super) fn prepare_reuse(&mut self, mut free: Option<usize>, additional: usize) -> Result<(), ()> {
        for _ in 0..additional {
            let Some(index) = free else { break };
            self.prepare_edit(index)?;
            free = self[index].next.get();
        }
        Ok(())
    }

    pub(super) fn prepare_edit(&mut self, index: usize) -> Result<(), ()> {
        let chunk = &mut self.chunks[index / NODES_PER_CHUNK];
        chunk.keys.prepare_edit(&chunk.slots)?;
        Ok(())
    }

    pub(super) fn rebind(&mut self, index: usize, va: usize, slot: usize) {
        let chunk = &mut self.chunks[index / NODES_PER_CHUNK];
        let i = index % NODES_PER_CHUNK;
        let Keys::Explicit(keys) = &mut chunk.keys else { unreachable!() };
        keys[i].base_va = va;
        chunk.slots[i].page_number = page_number(va);
        chunk.slots[i].start_slot = slot;
    }

    pub(super) fn push_free(&mut self, index: usize, free: &mut Option<usize>) {
        let chunk = &mut self.chunks[index / NODES_PER_CHUNK];
        let slot = &mut chunk.slots[index % NODES_PER_CHUNK];
        slot.previous = Link::new(None);
        slot.next = Link::new(*free);
        *free = Some(index);
        chunk.live -= 1;
        if chunk.live == 0 {
            chunk.was_empty = true;
        }
    }

    pub(super) fn replace(&mut self, index: usize, node: Node) {
        let chunk = &mut self.chunks[index / NODES_PER_CHUNK];
        let i = index % NODES_PER_CHUNK;
        let (key, slot) = node.split();
        // A free slot's previous key is immaterial. Only a completely
        // empty chunk can change prefix without restoring all live keys.
        if let Keys::Pages(prefix) = &mut chunk.keys {
            match Prefix::of(key) {
                Some(new) if chunk.live == 0 => *prefix = new,
                Some(new) if *prefix == new => {}
                _ => {
                    chunk.keys.prepare_edit(&chunk.slots)
                        .expect("physical ownership metadata exhausted");
                }
            }
        }
        if let Keys::Explicit(keys) = &mut chunk.keys { keys[i] = key; }
        chunk.slots[i] = slot;
        chunk.live += 1;
        // Check at most once per full refill. A prepared split cannot
        // need another key edit in a chunk with no remaining free slots.
        if chunk.was_empty && chunk.live == NODES_PER_CHUNK {
            chunk.keys.compact();
            chunk.was_empty = false;
        }
    }

    pub(super) fn push(&mut self, node: Node) {
        if self.len / NODES_PER_CHUNK == self.chunks.len() {
            self.try_reserve(1).expect("physical ownership metadata exhausted");
        }
        let chunk = &mut self.chunks[self.len / NODES_PER_CHUNK];
        let Keys::Explicit(keys) = &mut chunk.keys else { unreachable!() };
        let (key, slot) = node.split();
        chunk.slots.push(slot);
        chunk.live += 1;
        keys.push(key);
        if keys.len() == NODES_PER_CHUNK {
            chunk.keys.compact();
        }
        self.len += 1;
    }

    #[inline]
    pub(super) fn read(&self, index: usize) -> Node {
        let chunk = &self.chunks[index / NODES_PER_CHUNK];
        let i = index % NODES_PER_CHUNK;
        let slot = &chunk.slots[i];
        let key = chunk.keys.get(i, slot);
        Node {
            allocation: ProcessPhysicalAllocation {
                base_va: key.base_va, page_count: key.page_count,
                base_page: slot.base_page, start_slot: slot.start_slot,
                owns_frame_cap: slot.owns_frame_cap,
            },
            owner: key.owner,
            next: slot.next,
            previous: slot.previous,
            lookup_next: slot.lookup_next.get(),
            state: slot.state,
            unmapped: slot.unmapped,
            pages: slot.pages,
        }
    }

    pub(super) fn get(&self, index: usize) -> Option<Node> {
        (index < self.len).then(|| self.read(index))
    }

    #[cfg(test)]
    pub(super) fn iter(&self) -> impl Iterator<Item = Node> + '_ {
        (0..self.len).map(|i| self.read(i))
    }
}

impl core::ops::Index<usize> for Nodes {
    type Output = Slot;
    fn index(&self, index: usize) -> &Slot {
        &self.chunks[index / NODES_PER_CHUNK].slots[index % NODES_PER_CHUNK]
    }
}

impl core::ops::IndexMut<usize> for Nodes {
    fn index_mut(&mut self, index: usize) -> &mut Slot {
        &mut self.chunks[index / NODES_PER_CHUNK].slots[index % NODES_PER_CHUNK]
    }
}
