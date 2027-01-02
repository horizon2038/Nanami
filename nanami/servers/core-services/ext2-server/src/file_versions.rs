//! Content identities survive unrelated reads, not filesystem mutations.
//! Sparse inode blocks retain tokens without pinning file contents or handles.
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering::Release};

// One short-read window per tracked session. Inode changes revoke the
// window even when a same-size overwrite can skip inode writeback.
#[derive(Default)]
struct Reader {
    owner: usize,
    address: usize,
    inode: u32,
    revision: usize,
}

impl Reader {
    fn publish(&mut self, inode: u32, revision: usize) {
        self.inode = inode;
        self.revision = revision;
        // SAFETY: replace_reader installs only aligned words and retires
        // them before the server releases the old mapping.
        unsafe { AtomicUsize::from_ptr(self.address as *mut usize) }.store(revision, Release);
    }
}

const BLOCK_BITS: u32 = 8;
const BLOCK_ENTRIES: usize = 1 << BLOCK_BITS;

struct Block {
    number: u32,
    // Separately allocated: insertion moves only directory records, never the
    // 1-KiB token blocks. Sparse/high inode numbers need no dense inode array.
    versions: Vec<u32>,
}

pub(super) struct Versions {
    blocks: Vec<Block>,
    serial: u32,
    readers: Vec<Reader>,
    read_serial: usize,
}

impl Versions {
    pub(super) const fn new() -> Self {
        Self { blocks: Vec::new(), serial: 0, readers: Vec::new(), read_serial: 0 }
    }

    /// Called with an existing session slot. Failure to grow the optional
    /// table declines reuse without failing the attachment or any read.
    ///
    /// # Safety
    /// A nonzero address is a distinct aligned word in the live trailer,
    /// writable by VFS until the next replacement of this slot.
    pub(super) unsafe fn replace_reader(&mut self, slot: usize, owner: usize, address: usize) {
        if slot >= self.readers.len() {
            if address == 0 { return; }
            let Some(len) = slot.checked_add(1) else { return; };
            if self.readers.try_reserve(len - self.readers.len()).is_err() { return; }
            self.readers.resize_with(len, Reader::default);
        }
        let reader = &mut self.readers[slot];
        if reader.address != 0 { reader.publish(0, 0); }
        *reader = Reader::default();
        if address != 0 {
            reader.owner = owner;
            reader.address = address;
            reader.publish(0, 0);
        }
    }

    pub(super) fn offer_read(&mut self, owner: usize, inode: u32) -> usize {
        if owner == 0 || inode == 0 { return 0; }
        let Some(reader) = self.readers.iter_mut().find(|r| r.owner == owner) else {
            return 0;
        };
        if reader.inode != inode {
            // Never reuse a revision, even after session or inode reuse.
            let Some(next) = self.read_serial.checked_add(1) else { return 0; };
            self.read_serial = next;
            reader.publish(inode, next);
        }
        reader.revision
    }

    pub(super) fn get(&mut self, inode: u32) -> u32 {
        let number = inode >> BLOCK_BITS;
        let offset = inode as usize & (BLOCK_ENTRIES - 1);
        let found = self.blocks.binary_search_by_key(&number, |block| block.number);
        if let Ok(index) = found {
            let version = self.blocks[index].versions[offset];
            if version != 0 {
                return version;
            }
        }
        // Zero declines optional content caching. Exhaustion must never wrap
        // onto an old snapshot's token; existing identities remain usable.
        let Some(version) = self.serial.checked_add(1) else {
            return 0;
        };
        let index = match found {
            Ok(index) => index,
            Err(index) => {
                // Metadata pressure loses an optimization, not a file read.
                // Publish no identity/serial until both reservations succeed.
                if self.blocks.try_reserve(1).is_err() {
                    return 0;
                }
                let mut versions = Vec::new();
                if versions.try_reserve_exact(BLOCK_ENTRIES).is_err() {
                    return 0;
                }
                versions.resize(BLOCK_ENTRIES, 0);
                self.blocks.insert(index, Block { number, versions });
                index
            }
        };
        self.blocks[index].versions[offset] = version;
        self.serial = version;
        version
    }

    pub(super) fn revoke_reads(&mut self, inode: u32) {
        for reader in &mut self.readers {
            if reader.revision != 0 && reader.inode == inode {
                reader.publish(0, 0);
            }
        }
    }

    pub(super) fn invalidate(&mut self, inode: u32) {
        self.revoke_reads(inode);
        let number = inode >> BLOCK_BITS;
        if let Ok(index) = self.blocks.binary_search_by_key(&number, |block| block.number) {
            self.blocks[index].versions[inode as usize & (BLOCK_ENTRIES - 1)] = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use core::sync::atomic::Ordering::Acquire;

    #[test]
    fn read_revisions_belong_to_one_live_window_and_never_wrap() {
        let a = AtomicUsize::new(99);
        let b = AtomicUsize::new(99);
        let mut v = Versions::new();
        assert_eq!(v.offer_read(12, 7), 0);
        unsafe {
            v.replace_reader(3, 12, a.as_ptr() as usize);
            v.replace_reader(0, 14, b.as_ptr() as usize);
        }
        assert_eq!(a.load(Acquire), 0);
        let first = v.offer_read(12, 7);
        let second = v.offer_read(14, 8);
        assert_ne!(first, 0);
        assert_eq!(v.offer_read(12, 7), first);
        v.invalidate(9);
        assert_eq!(a.load(Acquire), first);
        assert_eq!(b.load(Acquire), second);
        a.store(second, Release); // VFS never trusts the shared word.
        v.invalidate(7);
        assert_eq!(a.load(Acquire), 0);
        assert_eq!(b.load(Acquire), second);
        assert_ne!(v.offer_read(12, 7), first);
        assert_ne!(v.offer_read(14, 7), second);
        v.invalidate(7);
        assert_eq!((a.load(Acquire), b.load(Acquire)), (0, 0));
        v.read_serial = usize::MAX - 1;
        assert_eq!(v.offer_read(12, 7), usize::MAX);
        assert_eq!(v.offer_read(12, 8), 0);
        assert_eq!(v.offer_read(14, 7), 0);
        unsafe { v.replace_reader(3, 0, 0); }
        assert_eq!(a.load(Acquire), 0);
        a.store(123, Release);
        v.invalidate(7);
        assert_eq!(a.load(Acquire), 123);
    }

    #[test]
    fn unrelated_reads_do_not_change_a_live_files_content_identity() {
        let mut versions = Versions::new();
        let original = versions.get(1477);
        for inode in 20_000..24_096 {
            assert_ne!(versions.get(inode), 0);
        }
        assert_eq!(versions.get(1477), original);
    }

    #[test]
    fn sparse_index_matches_non_evicting_reference_through_reads_and_mutations() {
        let mut versions = Versions::new();
        let mut reference = BTreeMap::new();
        let mut serial = 0u32;
        let mut rng = 0x57ca_193du32;
        for step in 0..50_000 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let inode = if step % 37 == 0 { u32::MAX } else { rng % 8192 };
            if rng & 3 == 0 {
                versions.invalidate(inode);
                reference.remove(&inode);
            } else {
                let expected = *reference.entry(inode).or_insert_with(|| {
                    serial += 1;
                    serial
                });
                assert_eq!(versions.get(inode), expected);
            }
            assert_eq!(versions.serial, serial);
            assert!(versions.blocks.windows(2).all(|pair| pair[0].number < pair[1].number));
            if step % 251 == 0 {
                for (&key, &token) in &reference {
                    assert_eq!(versions.get(key), token);
                }
            }
        }
        for (&key, &token) in &reference {
            assert_eq!(versions.get(key), token);
        }
    }

    #[test]
    fn neighboring_inode_boundaries_and_high_ids_do_not_alias_or_allocate_gaps() {
        let mut versions = Versions::new();
        let keys = [0, 255, 256, 511, 512, 513, u32::MAX - 1, u32::MAX];
        let tokens: Vec<_> = keys.iter().map(|&inode| versions.get(inode)).collect();
        assert_eq!(versions.blocks.len(), 4);
        assert_eq!(versions.blocks.iter().map(|block| block.versions.len()).sum::<usize>(),
            4 * BLOCK_ENTRIES);
        for (index, &inode) in keys.iter().enumerate() {
            assert_eq!(versions.get(inode), tokens[index]);
            assert!(tokens[..index].iter().all(|&token| token != tokens[index]));
        }
        versions.invalidate(256);
        assert_ne!(versions.get(256), tokens[2]);
        for index in [0, 1, 3, 4, 5, 6, 7] {
            assert_eq!(versions.get(keys[index]), tokens[index]);
        }
    }

    #[test]
    fn invalidating_unknown_inodes_is_allocation_free_and_does_not_consume_a_token() {
        let mut versions = Versions::new();
        versions.invalidate(u32::MAX);
        assert!(versions.blocks.is_empty());
        assert_eq!(versions.serial, 0);
        let token = versions.get(7);
        let blocks = versions.blocks.len();
        for inode in [0, 8, 256, u32::MAX] {
            versions.invalidate(inode);
        }
        assert_eq!(versions.blocks.len(), blocks);
        assert_eq!(versions.serial, token);
        assert_eq!(versions.get(7), token);
    }

    #[test]
    fn mutation_and_inode_reuse_never_reuse_a_token() {
        let mut versions = Versions::new();
        let first = versions.get(1);
        assert_ne!(first, 0);
        versions.invalidate(1);
        let changed = versions.get(1);
        assert_ne!(changed, first);
        versions.invalidate(1);
        versions.invalidate(1);
        let reused = versions.get(1);
        assert_ne!(reused, changed);
        assert_ne!(reused, first);
    }

    #[test]
    fn exhaustion_keeps_hits_and_never_allocates_or_wraps_for_new_identities() {
        let mut versions = Versions::new();
        versions.serial = u32::MAX - 2;
        assert_eq!(versions.get(1), u32::MAX - 1);
        assert_eq!(versions.get(u32::MAX), u32::MAX);
        let blocks = versions.blocks.len();
        for inode in [0, 2, 512, 1 << 31] {
            assert_eq!(versions.get(inode), 0);
        }
        assert_eq!(versions.blocks.len(), blocks);
        assert_eq!(versions.get(1), u32::MAX - 1);
        assert_eq!(versions.get(u32::MAX), u32::MAX);
        versions.invalidate(1);
        assert_eq!(versions.get(1), 0);
        assert_eq!(versions.serial, u32::MAX);
    }
}
