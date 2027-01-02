//! At most one page per POSIX context. A private copy is necessary because
//! both reads and writes can reuse the delegated transfer buffer.
use super::metadata::Metadata;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering::Acquire};
use nanami_client::vfs::VFS_REUSABLE_READ_BYTES;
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
        self.word != 0 && bytes != 0 && bytes <= VFS_REUSABLE_READ_BYTES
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
        let Some(start) = offset.checked_sub(self.offset) else { return false; };
        let Some(slice) = self.bytes.get(start..).and_then(|s| s.get(..bytes)) else { return false; };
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
        self.bytes.clear();
        if self.bytes.try_reserve(bytes).is_err() { return; }
        // SAFETY: the completed VFS read initialized precisely these bytes.
        let data = unsafe { core::slice::from_raw_parts((self.base + output) as *const u8, bytes) };
        self.bytes.extend_from_slice(data);
        self.revision = revision;
        self.offset = offset;
        self.description = Some(description);
        self.inode = metadata.inode(description);
    }
}
