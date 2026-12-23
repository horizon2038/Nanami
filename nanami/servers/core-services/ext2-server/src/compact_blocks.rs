//! Retain clean victims that consist of a short prefix followed by zeroes.
//! Only the primary cache can contain writes. Every admission to it removes
//! the old compact copy, even if the new contents would not fit here.
use alloc::vec::Vec;

const PREFIX: usize = 128;

#[derive(Clone)]
struct Entry {
    block: usize,
    bytes: [u8; PREFIX],
}

#[derive(Default)]
pub(super) struct CompactBlocks {
    slots: Vec<Entry>,
}

impl CompactBlocks {
    pub(super) fn reserve(&mut self, count: usize) -> usize {
        if self.slots.is_empty() && count.is_power_of_two()
            && self.slots.try_reserve_exact(count).is_ok()
        {
            self.slots.resize(count, Entry { block: usize::MAX, bytes: [0; PREFIX] });
        }
        core::mem::size_of_val(self.slots.as_slice())
    }

    // The mask is valid for any configured power of two. An empty table
    // always misses, including when allocation failed at mount.
    fn index(&self, block: usize) -> usize {
        block & self.slots.len().wrapping_sub(1)
    }

    pub(super) fn forget(&mut self, block: usize) {
        let index = self.index(block);
        if let Some(entry) = self.slots.get_mut(index) {
            if entry.block == block {
                entry.block = usize::MAX;
            }
        }
    }

    pub(super) fn keep(&mut self, block: usize, data: &[u8]) {
        let index = self.index(block);
        let Some(entry) = self.slots.get_mut(index) else { return };
        if data.len() <= PREFIX || data[PREFIX..].iter().any(|&v| v != 0) {
            return;
        }
        entry.bytes.copy_from_slice(&data[..PREFIX]);
        entry.block = block;
    }

    pub(super) fn restore(&self, block: usize, data: &mut [u8]) -> bool {
        let Some(entry) = self.slots.get(self.index(block)) else { return false };
        if block == usize::MAX || entry.block != block || data.len() <= PREFIX {
            return false;
        }
        data[..PREFIX].copy_from_slice(&entry.bytes);
        data[PREFIX..].fill(0);
        true
    }
}
