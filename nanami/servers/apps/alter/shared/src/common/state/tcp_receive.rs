//! Read-ahead belongs to a native connection, not a process or descriptor.
//! Duplicate/forked descriptors consume the same stream; last close releases it.
use super::Word;
use alloc::vec::Vec;

pub const READ_AHEAD_BYTES: usize = 32 * 1024;

/// A retired native slot can never supply this connection ID again.
/// Keep the terminal state until the last alias releases the stream.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StreamState {
    Open,
    WriteShut,
    Closed,
}

struct Buffer {
    id: Word,
    state: StreamState,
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

    fn ensure(&mut self, id: Word) -> Option<usize> {
        if id == 0 {
            return None;
        }
        Some(match self.index(id) {
            Ok(index) => index,
            Err(index) => {
                self.buffers.try_reserve(1).ok()?;
                self.buffers.insert(
                    index,
                    Buffer {
                        id,
                        state: StreamState::Open,
                        data: Vec::new(),
                        head: 0,
                        len: 0,
                    },
                );
                index
            }
        })
    }

    pub fn state(&self, id: Word) -> StreamState {
        self.index(id).map_or(StreamState::Open, |i| self.buffers[i].state)
    }

    pub fn set_state(&mut self, id: Word, state: StreamState) -> bool {
        let Some(index) = self.ensure(id) else { return false };
        self.buffers[index].state = state;
        true
    }

    /// Reserve before removing extra bytes from native TCP. Allocation failure
    /// only disables read-ahead; the original exact-size receive remains usable.
    pub fn prepare(&mut self, id: Word, capacity: usize) -> bool {
        if id == 0 || capacity == 0 || capacity > READ_AHEAD_BYTES {
            return false;
        }
        let Some(index) = self.ensure(id) else { return false };
        let buffer = &mut self.buffers[index];
        if buffer.len != 0 {
            return false;
        }
        if buffer
            .data
            .try_reserve(capacity.saturating_sub(buffer.data.len()))
            .is_err()
        {
            if buffer.state == StreamState::Open {
                self.buffers.remove(index);
            }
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
