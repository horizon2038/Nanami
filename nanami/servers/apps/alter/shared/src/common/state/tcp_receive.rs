//! Read-ahead belongs to a native connection, not a process or descriptor.
//! Duplicate/forked descriptors consume the same stream; last close releases it.
use super::Word;
use alloc::vec::Vec;

pub const READ_AHEAD_BYTES: usize = 32 * 1024;

struct Buffer {
    id: Word,
    data: Vec<u8>,
    head: usize,
    len: usize,
}

pub struct TcpReceive {
    buffers: Vec<Buffer>,
}

impl TcpReceive {
    pub const fn new() -> Self {
        Self {
            buffers: Vec::new(),
        }
    }

    fn index(&self, id: Word) -> Result<usize, usize> {
        self.buffers.binary_search_by_key(&id, |buffer| buffer.id)
    }

    /// Reserve before removing extra bytes from native TCP. Allocation failure
    /// only disables read-ahead; the original exact-size receive remains usable.
    pub fn prepare(&mut self, id: Word, capacity: usize) -> bool {
        if id == 0 || capacity == 0 || capacity > READ_AHEAD_BYTES {
            return false;
        }
        let index = match self.index(id) {
            Ok(index) => index,
            Err(index) => {
                if self.buffers.try_reserve(1).is_err() {
                    return false;
                }
                self.buffers.insert(
                    index,
                    Buffer {
                        id,
                        data: Vec::new(),
                        head: 0,
                        len: 0,
                    },
                );
                index
            }
        };
        let buffer = &mut self.buffers[index];
        if buffer.len != 0 {
            return false;
        }
        if buffer
            .data
            .try_reserve(capacity.saturating_sub(buffer.data.len()))
            .is_err()
        {
            self.buffers.remove(index);
            return false;
        }
        buffer.data.resize(capacity, 0);
        buffer.head = 0;
        true
    }

    pub fn fill(&mut self, id: Word, data: &[u8]) -> bool {
        let Ok(index) = self.index(id) else {
            return false;
        };
        let buffer = &mut self.buffers[index];
        if buffer.len != 0 || data.len() > buffer.data.len() {
            return false;
        }
        buffer.data[..data.len()].copy_from_slice(data);
        buffer.head = 0;
        buffer.len = data.len();
        true
    }

    pub fn data(&self, id: Word, limit: usize) -> Option<&[u8]> {
        let buffer = &self.buffers[self.index(id).ok()?];
        if buffer.len == 0 {
            return None;
        }
        Some(&buffer.data[buffer.head..buffer.head + buffer.len.min(limit)])
    }

    pub fn readable(&self, id: Word) -> bool {
        self.data(id, 1).is_some()
    }

    /// Commit only after guest output succeeds. A copy fault leaves the same
    /// stream prefix available for a later valid receive.
    pub fn consume(&mut self, id: Word, bytes: usize) {
        if let Ok(index) = self.index(id) {
            let buffer = &mut self.buffers[index];
            let bytes = bytes.min(buffer.len);
            buffer.head += bytes;
            buffer.len -= bytes;
        }
    }

    pub fn release(&mut self, id: Word) {
        if let Ok(index) = self.index(id) {
            self.buffers.remove(index);
        }
    }
}
