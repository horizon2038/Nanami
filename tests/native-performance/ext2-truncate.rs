//! Production block-tree pruning with a small in-memory block device.
#![allow(dead_code)]
extern crate alloc;
#[path = "../../nanami/servers/core-services/ext2-server/src/file_versions.rs"]
mod file_versions;
extern crate self as nanami_client;
type Word = usize;
mod vfs {
    pub const VFS_RESPONSE_MAPPING_BUSY: usize = 0x9118_0001;
    pub const VFS_ALLOCATE_KEEP_SIZE: usize = 1;
    pub const VFS_RESPONSE_NO_SPACE: usize = 0x9128_0001;
    pub const VFS_RESPONSE_FILE_TOO_LARGE: usize = 0x9128_0002;
}
use std::{cmp::min, collections::BTreeSet, ptr};
const EXT2_MAX_DIRECT_BLOCKS: usize = 12;
const EXT2_SINGLE_INDIRECT_INDEX: usize = 12;
const EXT2_DOUBLE_INDIRECT_INDEX: usize = 13;
const BLOCK_SIZE: usize = 64;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestError {
    InvalidArgument,
    Protocol,
    Transport,
    Unsupported,
    Status(usize),
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Ext2Inode {
    size: u32,
    sectors: u32,
    block: [u32; 15],
}
struct Ext2Runtime {
    file_versions: file_versions::Versions,
    mapped_pages: MappedPages,
    block_size: usize,
    block_shm: usize,
    scratch: Box<[u8; BLOCK_SIZE]>,
    disk: Vec<[u8; BLOCK_SIZE]>,
    freed: BTreeSet<usize>,
    committed: Ext2Inode,
    inode_writes: usize,
    fail_inode: bool,
    fail_read: Option<usize>,
    allocation_limit: usize,
}
struct MappedPages(bool);
impl MappedPages {
    fn pins(&self, _: u32) -> bool {
        self.0
    }
    fn pins_tail(&self, _: u32, size: usize) -> bool {
        self.0 && size % 4096 != 0
    }
}
#[path = "../../nanami/servers/core-services/ext2-server/src/truncate.rs"]
mod production;
#[path = "../../nanami/servers/core-services/ext2-server/src/block_allocation.rs"]
mod block_allocation;
use block_allocation::ensure_data_block;
use alloc_block as alloc_metadata_block;
fn alloc_block(r: &mut Ext2Runtime) -> Result<usize, RequestError> {
    if r.disk.len() >= r.allocation_limit {
        return Err(RequestError::Status(vfs::VFS_RESPONSE_NO_SPACE));
    }
    let block = r.disk.len();
    r.disk.push([0xcc; BLOCK_SIZE]);
    Ok(block)
}
fn zero_block(r: &mut Ext2Runtime, block: usize) -> Result<(), RequestError> {
    r.scratch.fill(0);
    write_block(r, block)
}
fn indirect_entries_per_block(_: &Ext2Runtime) -> usize {
    BLOCK_SIZE / 4
}
fn max_file_blocks(r: &Ext2Runtime) -> usize {
    let n = indirect_entries_per_block(r);
    12 + n + n * n
}
fn r32(p: usize) -> u32 {
    unsafe { ptr::read_unaligned(p as *const u32) }
}
fn w32_mem(p: usize, value: u32) {
    unsafe { ptr::write_unaligned(p as *mut u32, value) }
}
fn read_block(r: &mut Ext2Runtime, block: usize) -> Result<(), RequestError> {
    if r.fail_read == Some(block) {
        return Err(RequestError::Transport);
    }
    assert!(!r.freed.contains(&block));
    *r.scratch = r.disk[block];
    Ok(())
}
fn write_block(r: &mut Ext2Runtime, block: usize) -> Result<(), RequestError> {
    assert!(!r.freed.contains(&block));
    r.disk[block] = *r.scratch;
    Ok(())
}
fn write_blocks(r: &mut Ext2Runtime, block: usize, count: usize) -> Result<(), RequestError> {
    assert_eq!(count, 1);
    write_block(r, block)
}
fn write_inode(r: &mut Ext2Runtime, _: u32, inode: Ext2Inode) -> Result<(), RequestError> {
    if r.fail_inode {
        return Err(RequestError::Transport);
    }
    r.committed = inode;
    r.inode_writes += 1;
    Ok(())
}
fn table_get(r: &mut Ext2Runtime, block: u32, index: usize) -> Result<u32, RequestError> {
    if block == 0 {
        return Ok(0);
    }
    read_block(r, block as usize)?;
    Ok(r32(r.block_shm + index * 4))
}
fn get_data_block(
    r: &mut Ext2Runtime,
    inode: &Ext2Inode,
    logical: usize,
) -> Result<u32, RequestError> {
    if logical < 12 {
        return Ok(inode.block[logical]);
    }
    let n = indirect_entries_per_block(r);
    if logical < 12 + n {
        return table_get(r, inode.block[12], logical - 12);
    }
    let i = logical - 12 - n;
    let table = table_get(r, inode.block[13], i / n)?;
    table_get(r, table, i % n)
}
fn references(r: &Ext2Runtime) -> BTreeSet<usize> {
    fn tree(r: &Ext2Runtime, found: &mut BTreeSet<usize>, block: u32, level: u32) {
        if block == 0 {
            return;
        }
        assert!(found.insert(block as usize));
        if level != 0 {
            for entry in r.disk[block as usize].chunks_exact(4) {
                tree(
                    r,
                    found,
                    u32::from_le_bytes(entry.try_into().unwrap()),
                    level - 1,
                );
            }
        }
    }
    let mut found = BTreeSet::new();
    for b in &r.committed.block[..12] {
        tree(r, &mut found, *b, 0);
    }
    tree(r, &mut found, r.committed.block[12], 1);
    tree(r, &mut found, r.committed.block[13], 2);
    found
}
fn free_block(r: &mut Ext2Runtime, block: usize) -> Result<(), RequestError> {
    assert!(
        !references(r).contains(&block),
        "free of a referenced block"
    );
    assert!(r.freed.insert(block), "double free");
    Ok(())
}
fn allocate(r: &mut Ext2Runtime, data: bool) -> u32 {
    let block = r.disk.len() as u32;
    r.disk.push([if data { 0x73 } else { 0 }; BLOCK_SIZE]);
    block
}
fn set(r: &mut Ext2Runtime, table: u32, index: usize, value: u32) {
    r.disk[table as usize][index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
}
fn fixture(blocks: usize) -> (Ext2Runtime, Ext2Inode) {
    let mut scratch = Box::new([0; BLOCK_SIZE]);
    let mut r = Ext2Runtime {
        file_versions: file_versions::Versions::new(),
        mapped_pages: MappedPages(false),
        block_size: BLOCK_SIZE,
        block_shm: scratch.as_mut_ptr() as usize,
        scratch,
        disk: vec![[0; BLOCK_SIZE]],
        freed: BTreeSet::new(),
        committed: Ext2Inode::default(),
        inode_writes: 0,
        fail_inode: false,
        fail_read: None,
        allocation_limit: usize::MAX,
    };
    let mut inode = Ext2Inode {
        size: (blocks * BLOCK_SIZE) as u32,
        ..Ext2Inode::default()
    };
    let n = indirect_entries_per_block(&r);
    for logical in 0..blocks {
        let block = allocate(&mut r, true);
        if logical < 12 {
            inode.block[logical] = block;
        } else if logical < 12 + n {
            if inode.block[12] == 0 {
                inode.block[12] = allocate(&mut r, false);
            }
            set(&mut r, inode.block[12], logical - 12, block);
        } else {
            if inode.block[13] == 0 {
                inode.block[13] = allocate(&mut r, false);
            }
            let index = logical - 12 - n;
            let mut child = table_get(&mut r, inode.block[13], index / n).unwrap();
            if child == 0 {
                child = allocate(&mut r, false);
                set(&mut r, inode.block[13], index / n, child);
            }
            set(&mut r, child, index % n, block);
        }
    }
    r.committed = inode;
    (r, inode)
}

#[test]
fn pinned_read_pages_reject_shrink_and_partial_tail_growth_before_mutation() {
    let (mut runtime, mut inode) = fixture(3);
    let before = inode;
    runtime.mapped_pages.0 = true;
    assert_eq!(
        production::resize_inode(&mut runtime, 7, &mut inode, 0),
        Err(RequestError::Status(vfs::VFS_RESPONSE_MAPPING_BUSY))
    );
    assert_eq!(inode, before);
    assert_eq!(runtime.inode_writes, 0);
    assert!(runtime.freed.is_empty());
    assert_eq!(
        production::resize_inode(&mut runtime, 7, &mut inode, before.size as usize + 1),
        Err(RequestError::Status(vfs::VFS_RESPONSE_MAPPING_BUSY))
    );
    assert_eq!(runtime.inode_writes, 0);
    assert_eq!(
        production::resize_inode(&mut runtime, 7, &mut inode, before.size as usize),
        Ok(())
    );
}

#[test]
fn pinned_full_pages_allow_sparse_and_preallocated_extension() {
    let (mut r, mut inode) = fixture(4096 / BLOCK_SIZE);
    let prefix = r.disk.clone();
    r.mapped_pages.0 = true;
    production::resize_inode(&mut r, 7, &mut inode, 8192).unwrap();
    assert_eq!(inode.size, 8192);
    assert_eq!(r.disk, prefix);
    production::allocate_inode(&mut r, 7, &mut inode, 8192, 43, 0).unwrap();
    assert_eq!(inode.size, 8192 + 43);
    assert_eq!(r.committed, inode);
    assert!(r.freed.is_empty());
    assert_eq!(r.disk[1], prefix[1]);
}

#[test]
fn shrinking_across_every_block_tree_boundary_frees_only_unreachable_blocks() {
    for length in [
        0,
        1,
        12 * BLOCK_SIZE - 1,
        12 * BLOCK_SIZE,
        12 * BLOCK_SIZE + 1,
        28 * BLOCK_SIZE - 1,
        28 * BLOCK_SIZE,
        28 * BLOCK_SIZE + 1,
        44 * BLOCK_SIZE,
        45 * BLOCK_SIZE - 3,
    ] {
        let (mut r, mut inode) = fixture(50);
        let allocated = r.disk.len() - 1;
        production::resize_inode(&mut r, 7, &mut inode, length).unwrap();
        assert_eq!(inode.size as usize, length);
        assert_eq!(references(&r).len() + r.freed.len(), allocated);
        for logical in 0..50 {
            let b = get_data_block(&mut r, &inode, logical).unwrap() as usize;
            if logical < length.div_ceil(BLOCK_SIZE) {
                assert_ne!(b, 0);
                for (i, byte) in r.disk[b].iter().copied().enumerate() {
                    assert_eq!(
                        byte,
                        if logical * BLOCK_SIZE + i < length {
                            0x73
                        } else {
                            0
                        }
                    );
                }
            } else {
                assert_eq!(b, 0);
            }
        }
    }
}

#[test]
fn fallocate_reserves_real_zeroed_blocks_across_all_tree_boundaries_without_erasing_data() {
    for keep_size in [0, vfs::VFS_ALLOCATE_KEEP_SIZE] {
        let (mut r, mut inode) = fixture(1);
        let original = inode.block[0] as usize;
        // Stop inside a block, leaving a hole before the reserved region.
        let start = 11 * BLOCK_SIZE + 3;
        let end = 45 * BLOCK_SIZE - 7;
        production::allocate_inode(&mut r, 7, &mut inode, start, end - start, keep_size).unwrap();
        assert_eq!(inode.size as usize, if keep_size == 0 { end } else { BLOCK_SIZE });
        assert_eq!(r.disk[original], [0x73; BLOCK_SIZE]);
        for logical in 1..45 {
            let block = get_data_block(&mut r, &inode, logical).unwrap();
            if logical < 11 {
                assert_eq!(block, 0);
            } else {
                assert_ne!(block, 0);
                assert_eq!(r.disk[block as usize], [0; BLOCK_SIZE]);
            }
        }
        assert_eq!(references(&r).len(), r.disk.len() - 1);
        let count = r.disk.len();
        production::allocate_inode(&mut r, 7, &mut inode, start, end - start, keep_size).unwrap();
        assert_eq!(r.disk.len(), count, "already reserved blocks must not allocate again");
        production::resize_inode(&mut r, 7, &mut inode, 0).unwrap();
        assert_eq!(r.freed.len(), count - 1, "truncation frees reservations beyond EOF too");
    }
}

#[test]
fn fallocate_enospc_retains_only_reachable_initialized_allocations_and_old_size() {
    for limit in 2..9 {
        let (mut r, mut inode) = fixture(0);
        r.allocation_limit = limit;
        let result = production::allocate_inode(&mut r, 7, &mut inode, 28 * BLOCK_SIZE, 8 * BLOCK_SIZE, 0);
        assert_eq!(result, Err(RequestError::Status(vfs::VFS_RESPONSE_NO_SPACE)));
        assert_eq!(inode.size, 0);
        assert_eq!(r.committed, inode);
        assert_eq!(references(&r).len(), r.disk.len() - 1);
        for logical in 28..36 {
            let block = get_data_block(&mut r, &inode, logical).unwrap();
            if block != 0 {
                assert_eq!(r.disk[block as usize], [0; BLOCK_SIZE]);
            }
        }
    }
}

#[test]
fn fallocate_rejects_invalid_ranges_and_pinned_growth_before_allocating() {
    let (mut r, mut inode) = fixture(1);
    let before = r.disk.len();
    for (offset, length, flags, error) in [
        (0, 0, 0, RequestError::InvalidArgument),
        (0, 1, 2, RequestError::InvalidArgument),
        (usize::MAX, 1, 0, RequestError::Status(vfs::VFS_RESPONSE_FILE_TOO_LARGE)),
        (BLOCK_SIZE * 300, 1, 0, RequestError::Status(vfs::VFS_RESPONSE_FILE_TOO_LARGE)),
    ] {
        assert_eq!(production::allocate_inode(&mut r, 7, &mut inode, offset, length, flags), Err(error));
        assert_eq!(r.disk.len(), before);
    }
    r.mapped_pages.0 = true;
    assert_eq!(production::allocate_inode(&mut r, 7, &mut inode, BLOCK_SIZE, 1, 0),
        Err(RequestError::Status(vfs::VFS_RESPONSE_MAPPING_BUSY)));
    assert_eq!(r.disk.len(), before);
    production::allocate_inode(&mut r, 7, &mut inode, BLOCK_SIZE, 1, vfs::VFS_ALLOCATE_KEEP_SIZE).unwrap();
    assert_eq!(inode.size as usize, BLOCK_SIZE);
}

#[test]
fn fallocate_growing_from_a_partial_block_preserves_prefix_and_zeroes_new_bytes() {
    let (mut r, mut inode) = fixture(1);
    inode.size = 5;
    r.committed = inode;
    production::allocate_inode(&mut r, 7, &mut inode, 0, 100, 0).unwrap();
    let block = inode.block[0] as usize;
    assert_eq!(&r.disk[block][..5], &[0x73; 5]);
    assert!(r.disk[block][5..].iter().all(|byte| *byte == 0));
    assert_eq!(inode.size, 100);
}
#[test]
fn shrink_then_grow_preserves_prefix_zeroes_tail_and_keeps_holes_sparse() {
    let (mut r, mut inode) = fixture(50);
    production::resize_inode(&mut r, 7, &mut inode, 5).unwrap();
    let allocation = r.disk.len();
    production::resize_inode(&mut r, 7, &mut inode, 50 * BLOCK_SIZE).unwrap();
    assert_eq!(r.disk.len(), allocation);
    assert_eq!(&r.disk[inode.block[0] as usize][..5], &[0x73; 5]);
    assert!(r.disk[inode.block[0] as usize][5..].iter().all(|b| *b == 0));
    for logical in 1..50 {
        assert_eq!(get_data_block(&mut r, &inode, logical), Ok(0));
    }
}
#[test]
fn grow_clears_existing_partial_eof_and_same_size_does_no_io() {
    let (mut r, mut inode) = fixture(1);
    inode.size = 5;
    production::resize_inode(&mut r, 7, &mut inode, 100).unwrap();
    assert!(r.disk[inode.block[0] as usize][5..].iter().all(|b| *b == 0));
    r.fail_inode = true;
    production::resize_inode(&mut r, 7, &mut inode, 100).unwrap();
    assert_eq!(r.inode_writes, 1);
}
#[test]
fn read_or_inode_write_failure_never_releases_referenced_blocks() {
    for fail_read in [false, true] {
        let (mut r, mut inode) = fixture(50);
        if fail_read {
            r.fail_read = Some(inode.block[13] as usize);
        } else {
            r.fail_inode = true;
        }
        assert_eq!(
            production::resize_inode(&mut r, 7, &mut inode, 5),
            Err(RequestError::Transport)
        );
        assert!(r.freed.is_empty());
        assert_eq!(inode.size as usize, 50 * BLOCK_SIZE);
    }
}
#[test]
fn invalid_size_is_rejected_before_mutation() {
    let (mut r, mut inode) = fixture(1);
    let original = inode;
    assert_eq!(
        production::resize_inode(&mut r, 7, &mut inode, usize::MAX),
        Err(RequestError::InvalidArgument)
    );
    assert_eq!(inode, original);
    assert_eq!(r.inode_writes, 0);
    assert!(r.freed.is_empty());
}
