//! Successful metadata lookups only. The server publishes a new revision
//! before changing an inode or a directory. A miss is tagged with the value
//! sampled *before* the RPC, never a newer value observed after its reply.
use super::state::Stat;
use alloc::vec::Vec;
use core::cell::Cell;
use core::sync::atomic::{AtomicUsize, Ordering::Acquire};
use nanami_client::vfs::{
    PathCredentials, PathMetadata, PathStat, StatAttributes, VFS_PATH_WITH_ATTRIBUTES,
};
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
    paths: [PathEntry; 8],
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

    pub(super) fn read_word(&self) -> Option<Word> {
        (self.address != 0).then(|| self.address + core::mem::size_of::<Word>())
    }

    pub(super) fn inode(&self, description: usize) -> Option<u32> {
        let (_, attrs) = self.get(self.revision(), description, super::constants::STAT_ATTRIBUTES)?;
        (attrs.inode != 0).then_some(attrs.inode)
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

    /// Seed the same entry used by fstat, with the revision sampled before
    /// opening. Bad optional metadata must never cause a second open.
    pub(super) fn opened(
        &self, revision: Word, description: usize, kind: Word, stat: PathStat,
    ) {
        let m = stat.metadata;
        let a = stat.attributes;
        if m.inode == 0 || m.inode != a.inode as Word || m.file_type != kind
            || m.mode > u16::MAX as Word || m.links_count > u16::MAX as Word
            || !a.block_size.is_power_of_two()
        {
            return;
        }
        let identity = m.inode | (m.mode << 32) | (m.links_count << 48);
        let value = (identity, m.size, super::path::vfs_kind_to_posix(kind), 0, 0);
        self.put(revision, description, super::constants::STAT_ATTRIBUTES, (value, a));
    }

    pub(super) fn put(
        &self, revision: Word, description: usize, flags: Word, value: (Stat, StatAttributes),
    ) {
        if revision != 0 {
            self.slot(description).set(Some(Entry { revision, description, flags, value }));
        }
    }
}

// Only root-relative RESOLVE with metadata, never an open, a mutation,
// a delegated handle, or a lookup relative to a recyclable directory FD.
#[derive(Clone, Copy)]
pub(super) struct Lookup<'a> {
    pub revision: Word,
    pub credentials: Option<PathCredentials>,
    pub flags: Word,
    pub root: &'a [u8],
    pub path: &'a [u8],
    pub capacity: usize,
}

#[derive(Default)]
struct PathEntry {
    revision: Word,
    credentials: Option<PathCredentials>,
    flags: Word,
    root_len: usize,
    path_len: usize,
    kind: Word,
    bytes: Vec<u8>,
}

impl Metadata {
    fn path_slot(&self, path: &[u8]) -> usize {
        // Only a placement hint. Root, complete name, identity and flags
        // are all compared before replaying either metadata or path bytes.
        path.iter().fold(0usize, |h, &b| h.wrapping_mul(31).wrapping_add(b as usize))
            % self.paths.len()
    }

    pub(super) fn resolved(&self, key: Lookup<'_>) -> Option<(Word, &[u8])> {
        let entry = &self.paths[self.path_slot(key.path)];
        if key.revision == 0 || entry.revision != key.revision || entry.flags != key.flags
            || entry.credentials != key.credentials || entry.root_len != key.root.len()
            || entry.path_len != key.path.len()
        {
            return None;
        }
        let (root, rest) = entry.bytes.split_at(entry.root_len);
        let (path, result) = rest.split_at(entry.path_len);
        (root == key.root && path == key.path && result.len() <= key.capacity)
            .then_some((entry.kind, result))
    }

    pub(super) fn remember(&mut self, key: Lookup<'_>, kind: Word, output: &[u8]) {
        let prefix = if key.flags & VFS_PATH_WITH_ATTRIBUTES != 0 {
            core::mem::size_of::<PathStat>()
        } else { core::mem::size_of::<PathMetadata>() };
        // Missing final components and oversized names remain uncached.
        let len = key.root.len() + key.path.len() + output.len();
        if kind == 0 || key.revision == 0 || len > 2048 || output.get(prefix) != Some(&b'/') {
            return;
        }
        let index = self.path_slot(key.path);
        let entry = &mut self.paths[index];
        let mut bytes = core::mem::take(&mut entry.bytes);
        bytes.clear();
        if bytes.try_reserve_exact(len).is_err() {
            entry.revision = 0;
            return;
        }
        bytes.extend_from_slice(key.root);
        bytes.extend_from_slice(key.path);
        bytes.extend_from_slice(output);
        *entry = PathEntry {
            revision: key.revision, credentials: key.credentials, flags: key.flags,
            root_len: key.root.len(), path_len: key.path.len(), kind, bytes,
        };
    }
}
