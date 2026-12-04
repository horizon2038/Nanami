//! Production directory counters with inode/block I/O modeled in memory.
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestError {
    InvalidArgument,
    Protocol,
    Io,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ext2Inode {
    mode: u16,
    links_count: u16,
}
struct Superblock {
    inodes_count: u32,
    inodes_per_group: u32,
    first_data_block: u32,
}
struct Ext2Runtime {
    superblock: Superblock,
    group_count: usize,
    block_size: usize,
    block_shm: usize,
    scratch: Box<[u8]>,
    disk: Vec<u8>,
    inodes: BTreeMap<u32, Ext2Inode>,
    writes: Vec<usize>,
    inode_writes: Vec<u32>,
    fail_read: bool,
    fail_write: bool,
}
const EXT2_S_IFMT: u16 = 0xf000;
const EXT2_S_IFDIR: u16 = 0x4000;
#[path = "../../nanami/servers/core-services/ext2-server/src/directory_accounting.rs"]
mod accounting;
fn read_inode(r: &mut Ext2Runtime, number: u32) -> Result<Ext2Inode, RequestError> {
    r.inodes
        .get(&number)
        .copied()
        .ok_or(RequestError::InvalidArgument)
}
fn write_inode_existing_blocks(
    r: &mut Ext2Runtime,
    number: u32,
    inode: Ext2Inode,
) -> Result<(), RequestError> {
    if r.fail_write {
        return Err(RequestError::Io);
    }
    r.inodes.insert(number, inode);
    r.inode_writes.push(number);
    Ok(())
}
fn read_block(r: &mut Ext2Runtime, block: usize) -> Result<(), RequestError> {
    if r.fail_read {
        return Err(RequestError::Io);
    }
    r.scratch
        .copy_from_slice(&r.disk[block * r.block_size..(block + 1) * r.block_size]);
    Ok(())
}
fn write_block(r: &mut Ext2Runtime, block: usize) -> Result<(), RequestError> {
    if r.fail_write {
        return Err(RequestError::Io);
    }
    r.disk[block * r.block_size..(block + 1) * r.block_size].copy_from_slice(&r.scratch);
    r.writes.push(block);
    Ok(())
}
fn r16(address: usize) -> u16 {
    unsafe { (address as *const u16).read_unaligned() }
}
fn w16_mem(address: usize, value: u16) {
    unsafe {
        (address as *mut u16).write_unaligned(value);
    }
}
fn runtime(block_size: usize) -> Ext2Runtime {
    let mut scratch = vec![0; block_size].into_boxed_slice();
    Ext2Runtime {
        superblock: Superblock {
            inodes_count: 128,
            inodes_per_group: 2,
            first_data_block: u32::from(block_size == 1024),
        },
        group_count: 64,
        block_size,
        block_shm: scratch.as_mut_ptr() as usize,
        scratch,
        disk: vec![0; block_size * 8],
        inodes: [
            (
                2,
                Ext2Inode {
                    mode: EXT2_S_IFDIR | 0o755,
                    links_count: 2,
                },
            ),
            (
                3,
                Ext2Inode {
                    mode: EXT2_S_IFDIR | 0o755,
                    links_count: 2,
                },
            ),
        ]
        .into(),
        writes: vec![],
        inode_writes: vec![],
        fail_read: false,
        fail_write: false,
    }
}

#[test]
fn mkdir_rmdir_and_cross_parent_rename_preserve_parent_link_counts() {
    let mut r = runtime(1024);
    accounting::adjust_parent_links(&mut r, 2, 1).unwrap();
    assert_eq!(r.inodes[&2].links_count, 3);
    accounting::move_parent(&mut r, 2, 3).unwrap();
    assert_eq!((r.inodes[&2].links_count, r.inodes[&3].links_count), (2, 3));
    accounting::adjust_parent_links(&mut r, 3, -1).unwrap();
    assert_eq!(r.inodes[&3].links_count, 2);
    let writes = r.inode_writes.clone();
    accounting::move_parent(&mut r, 2, 2).unwrap();
    assert_eq!(r.inode_writes, writes);
}

#[test]
fn rename_checks_both_parent_counters_before_modifying_either() {
    let mut r = runtime(1024);
    r.inodes.get_mut(&3).unwrap().links_count = u16::MAX;
    assert_eq!(
        accounting::move_parent(&mut r, 2, 3),
        Err(RequestError::Protocol)
    );
    assert_eq!(r.inodes[&2].links_count, 2);
    assert!(r.inode_writes.is_empty());
}

#[test]
fn group_directory_count_tracks_allocation_and_release_without_touching_neighbors() {
    for block_size in [1024, 4096] {
        for group in [0, 31, 32, 63] {
            let mut r = runtime(block_size);
            r.disk.fill(0x5a);
            let before = r.disk.clone();
            let offset =
                (r.superblock.first_data_block as usize + 1) * block_size + group * 32 + 16;
            let number = group as u32 * r.superblock.inodes_per_group + 1;
            accounting::adjust_used_directories(&mut r, number, 1).unwrap();
            assert_eq!(
                u16::from_le_bytes(r.disk[offset..offset + 2].try_into().unwrap()),
                0x5a5b
            );
            assert_eq!(&r.disk[..offset], &before[..offset]);
            assert_eq!(&r.disk[offset + 2..], &before[offset + 2..]);
            accounting::adjust_used_directories(&mut r, number, -1).unwrap();
            assert_eq!(r.disk, before);
        }
    }
}

#[test]
fn invalid_inode_and_counter_underflow_do_not_write_metadata() {
    let mut r = runtime(1024);
    assert_eq!(
        accounting::adjust_used_directories(&mut r, 0, 1),
        Err(RequestError::InvalidArgument)
    );
    assert_eq!(
        accounting::adjust_used_directories(&mut r, 129, 1),
        Err(RequestError::InvalidArgument)
    );
    assert_eq!(
        accounting::adjust_used_directories(&mut r, 1, -1),
        Err(RequestError::Protocol)
    );
    assert!(r.writes.is_empty());
}

#[test]
fn block_and_inode_write_failures_are_propagated() {
    let mut r = runtime(1024);
    r.fail_read = true;
    assert_eq!(
        accounting::adjust_used_directories(&mut r, 1, 1),
        Err(RequestError::Io)
    );
    r.fail_read = false;
    r.fail_write = true;
    assert_eq!(
        accounting::adjust_used_directories(&mut r, 1, 1),
        Err(RequestError::Io)
    );
    assert_eq!(
        accounting::adjust_parent_links(&mut r, 2, 1),
        Err(RequestError::Io)
    );
    assert!(r.writes.is_empty());
    assert!(r.inode_writes.is_empty());
}
