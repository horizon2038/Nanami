//! One short read and its optional sequential continuation per context.
//! Both reads and writes can overwrite the delegated transfer buffer.
use super::metadata::Metadata;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering::Acquire};
use super::state::{Runtime, VFS_IO_OFFSET};
use nanami_client::vfs::VFS_READ_AHEAD_BYTES;
use nanami_runtime::Word;

#[derive(Default)]
pub(super) struct ReadWindow {
    word: Word,
    base: Word,
    capacity: Word,
    revision: Word,
    description: Option<usize>,
    inode: Option<u32>,
    offset: Word,
    next: Option<(usize, Word)>,
    bytes: Vec<u8>,
    ahead_offset: Word,
    ahead: Vec<u8>,
}

impl ReadWindow {
    /// # Safety
    /// The word is the second aligned word of this session's live tracked
    /// trailer. The direct window is disjoint from it and is exclusively
    /// available during each synchronous transfer.
    pub(super) unsafe fn attach(&mut self, word: Word, base: Word, capacity: Word) {
        *self = Self { word, base, capacity, ..Self::default() };
    }

    pub(super) fn accepts(&self, output: Word, bytes: Word) -> bool {
        self.word != 0 && bytes != 0 && bytes <= 4096
            && output.checked_add(bytes).is_some_and(|end| end <= self.capacity)
    }

    pub(super) fn forget(&mut self, description: usize) {
        if self.next.is_some_and(|(owner, _)| owner == description) {
            self.next = None;
        }
        if self.description == Some(description) {
            // A future open can only match by a fresh VFS inode identity.
            self.description = None;
        }
    }

    pub(super) fn copy(
        &self, metadata: &Metadata, description: usize, offset: Word, output: Word, bytes: Word,
    ) -> bool {
        if !self.accepts(output, bytes) || self.revision == 0 { return false; }
        let range = |base| offset.checked_sub(base).and_then(|i| i.checked_add(bytes).map(|end| i..end));
        let Some(slice) = range(self.offset).and_then(|r| self.bytes.get(r))
            .or_else(|| range(self.ahead_offset).and_then(|r| self.ahead.get(r)))
        else { return false; };
        if self.description != Some(description)
            && (self.inode.is_none() || self.inode != metadata.inode(description))
        {
            return false;
        }
        // The revision in the reply identifies exactly the bytes in the
        // private copy. Never tag a miss with a later load of the word.
        let word = unsafe { AtomicUsize::from_ptr(self.word as *mut Word) };
        if word.load(Acquire) != self.revision { return false; }
        // SAFETY: accepts checked the transfer bounds and attach owns the
        // window. The private Vec cannot alias the VFS attachment.
        unsafe {
            core::ptr::copy_nonoverlapping(slice.as_ptr(), (self.base + output) as *mut u8, bytes);
        }
        true
    }

    pub(super) fn remember(
        &mut self, metadata: &Metadata, description: usize, offset: Word, output: Word,
        bytes: Word, revision: Word,
    ) {
        if revision == 0 || !self.accepts(output, bytes) { return; }
        // An ascending stream should not copy every block a second time
        // or evict its first bytes (often a header). Seek and pread at a
        // different position can immediately start another window.
        let sequential = self.next == Some((description, offset)) && self.revision == revision;
        self.next = offset.checked_add(bytes).map(|end| (description, end));
        if sequential { return; }
        self.ahead.clear();
        self.bytes.clear();
        if self.bytes.try_reserve(bytes).is_err() {
            self.next = None;
            self.revision = 0;
            return;
        }
        // SAFETY: the completed VFS read initialized precisely these bytes.
        let data = unsafe { core::slice::from_raw_parts((self.base + output) as *const u8, bytes) };
        self.bytes.extend_from_slice(data);
        self.revision = revision;
        self.offset = offset;
        self.description = Some(description);
        self.inode = metadata.inode(description);
    }
}

impl Runtime {
    /// Once the caller asks for the next block, fetch a bounded continuation
    /// into the *primary* window. Only the requested bytes may overwrite the
    /// delegated output. These reads have an explicit offset and no provider
    /// cursor, so an error on speculative bytes can fall back to exact I/O.
    pub(super) fn read_ahead(
        &mut self, description: usize, offset: Word, output: Word, bytes: Word,
        fetch: impl FnOnce(Word) -> Option<(Word, Word)>,
    ) -> Option<Word> {
        let window = &mut self.read_window;
        if bytes < 512 || window.next != Some((description, offset))
            || !window.accepts(output, bytes) || self.vfs_shm == 0
        {
            return None;
        }
        let length = (bytes * 8).min(VFS_READ_AHEAD_BYTES)
            .min(self.vfs_shm_size.checked_sub(VFS_IO_OFFSET)?);
        if length <= bytes || offset.checked_add(length)? > isize::MAX as Word { return None; }
        let word = unsafe { AtomicUsize::from_ptr(window.word as *mut Word) };
        if word.load(Acquire) != window.revision { return None; }
        window.next = None;
        window.ahead.clear();
        window.ahead.try_reserve(length - bytes).ok()?;
        let (got, revision) = fetch(length)?;
        if got > length { return None; }
        let used = got.min(bytes);
        // SAFETY: both bounds were checked above. The live control mapping
        // is distinct from the direct transfer mapping and all private data.
        let data = unsafe {
            core::slice::from_raw_parts((self.vfs_shm + VFS_IO_OFFSET) as *const u8, got)
        };
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), (window.base + output) as *mut u8, used);
        }
        if got > used && revision != 0 && revision == window.revision {
            window.ahead_offset = offset + used;
            window.ahead.extend_from_slice(&data[used..]);
            window.next = Some((description, offset + got));
        }
        Some(used)
    }
}
