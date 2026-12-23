//! Grow the block payload without relocating or copying resident pages.
//! A block always fits in a single allocation. Adjacent slots in a read or
//! write plan can straddle allocations, so split copies at those boundaries.
use alloc::vec::Vec;

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(super) struct Payload {
    pub(super) base: Vec<u8>,
    chunks: Vec<Vec<u8>>,
    chunk_bytes: usize,
}

impl Payload {
    pub(super) fn new(base: Vec<u8>) -> Self {
        Self {
            base,
            chunks: Vec::new(),
            chunk_bytes: 0,
        }
    }

    pub(super) fn extra_bytes(&self) -> usize {
        self.chunks.len() * self.chunk_bytes
    }

    pub(super) fn append_chunk(&mut self, bytes: usize) -> bool {
        debug_assert!(bytes != 0 && (self.chunks.is_empty() || bytes == self.chunk_bytes));
        let mut chunk = Vec::new();
        if self.chunks.try_reserve(1).is_err() || chunk.try_reserve_exact(bytes).is_err() {
            return false;
        }
        chunk.resize(bytes, 0);
        self.chunk_bytes = bytes;
        self.chunks.push(chunk);
        true
    }

    #[inline]
    fn tail(&self, offset: usize) -> &[u8] {
        if offset < self.base.len() {
            return &self.base[offset..];
        }
        let relative = offset - self.base.len();
        &self.chunks[relative / self.chunk_bytes][relative % self.chunk_bytes..]
    }

    #[inline]
    pub(super) fn slice(&self, offset: usize, bytes: usize) -> &[u8] {
        if bytes == 0 {
            return &[];
        }
        &self.tail(offset)[..bytes]
    }

    pub(super) fn copy_out(&self, mut offset: usize, mut target: &mut [u8]) {
        while !target.is_empty() {
            let source = self.tail(offset);
            let n = target.len().min(source.len());
            target[..n].copy_from_slice(&source[..n]);
            target = &mut target[n..];
            offset += n;
        }
    }

    pub(super) fn copy_in(&mut self, mut offset: usize, mut source: &[u8]) {
        while !source.is_empty() {
            let target = if offset < self.base.len() {
                &mut self.base[offset..]
            } else {
                let relative = offset - self.base.len();
                &mut self.chunks[relative / self.chunk_bytes][relative % self.chunk_bytes..]
            };
            let n = target.len().min(source.len());
            target[..n].copy_from_slice(&source[..n]);
            source = &source[n..];
            offset += n;
        }
    }
}
