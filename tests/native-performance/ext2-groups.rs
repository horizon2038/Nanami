//! Exercise production descriptor loading/counter updates with bounded scratch.
#![allow(dead_code)]
extern crate alloc;
use core::cmp::min;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestError {
    Protocol,
    InvalidArgument,
    Unsupported,
    Io,
}
#[derive(Clone, Copy, Debug)]
struct Ext2GroupDescriptor {
    block_bitmap_block: u32,
    inode_bitmap_block: u32,
    inode_table_block: u32,
    block_count: u32,
}
struct Superblock {
    first_data_block: u32,
    blocks_per_group: u32,
}
struct Ext2Runtime {
    superblock: Superblock,
    block_size: usize,
    block_count: usize,
    group_count: usize,
    block_shm: usize,
    scratch: Box<[u8]>,
    disk: Vec<u8>,
    reads: Vec<usize>,
    writes: Vec<usize>,
    fail: Option<usize>,
}
const EXT2_SUPERBLOCK_OFFSET: usize = 1024;
#[path = "../../nanami/servers/core-services/ext2-server/src/groups.rs"]
mod production;
fn r32(p: usize) -> u32 {
    unsafe { (p as *const u32).read_unaligned().to_le() }
}
fn r16(p: usize) -> u16 {
    unsafe { (p as *const u16).read_unaligned().to_le() }
}
fn w32_mem(p: usize, n: u32) {
    unsafe {
        (p as *mut u32).write_unaligned(n.to_le());
    }
}
fn w16_mem(p: usize, n: u16) {
    unsafe {
        (p as *mut u16).write_unaligned(n.to_le());
    }
}
fn add_signed_u32(n: u32, delta: i32) -> u32 {
    n.checked_add_signed(delta).unwrap()
}
fn add_signed_u16(n: u16, delta: i32) -> u16 {
    n.checked_add_signed(delta as i16).unwrap()
}
fn read_block(r: &mut Ext2Runtime, block: usize) -> Result<(), RequestError> {
    if r.fail == Some(block) {
        return Err(RequestError::Io);
    }
    r.reads.push(block);
    r.scratch
        .copy_from_slice(&r.disk[block * r.block_size..(block + 1) * r.block_size]);
    Ok(())
}
fn write_block(r: &mut Ext2Runtime, block: usize) -> Result<(), RequestError> {
    r.writes.push(block);
    r.disk[block * r.block_size..(block + 1) * r.block_size].copy_from_slice(&r.scratch);
    Ok(())
}
fn read_superblock(r: &mut Ext2Runtime) -> Result<usize, RequestError> {
    read_block(r, 1024 / r.block_size)?;
    Ok(r.block_shm + 1024 % r.block_size)
}
fn fixture(block_size: usize, count: usize) -> Ext2Runtime {
    let first = usize::from(block_size == 1024);
    let per_group = block_size * 8;
    let mut scratch = vec![0; block_size].into_boxed_slice();
    let mut r = Ext2Runtime {
        superblock: Superblock {
            first_data_block: first as u32,
            blocks_per_group: per_group as u32,
        },
        block_size,
        block_count: first + (count - 1) * per_group + per_group / 2,
        group_count: count,
        block_shm: scratch.as_mut_ptr() as usize,
        scratch,
        disk: vec![0; (first + 1 + (count * 32).div_ceil(block_size)) * block_size],
        reads: vec![],
        writes: vec![],
        fail: None,
    };
    r.disk[1036..1040].copy_from_slice(&500_u32.to_le_bytes());
    r.disk[1040..1044].copy_from_slice(&600_u32.to_le_bytes());
    for group in 0..count {
        let offset = (first + 1) * block_size + group * 32;
        for (field, block) in [10, 11, 12].into_iter().enumerate() {
            let value = (first + group * per_group + block) as u32;
            r.disk[offset + field * 4..offset + field * 4 + 4]
                .copy_from_slice(&value.to_le_bytes());
        }
        r.disk[offset + 12..offset + 14].copy_from_slice(&100_u16.to_le_bytes());
        r.disk[offset + 14..offset + 16].copy_from_slice(&200_u16.to_le_bytes());
    }
    r
}

#[test]
fn descriptors_cross_blocks_without_exceeding_scratch() {
    for block_size in [1024, 2048, 4096] {
        for count in [1, 32, 33, 129, 260] {
            let mut r = fixture(block_size, count);
            let groups = production::read_groups(&mut r, count).unwrap();
            assert_eq!(groups.len(), count);
            let first = r.superblock.first_data_block as usize;
            let per_group = r.superblock.blocks_per_group as usize;
            for (number, group) in groups.iter().enumerate() {
                assert_eq!(
                    group.block_bitmap_block as usize,
                    first + number * per_group + 10
                );
                assert_eq!(group.inode_bitmap_block, group.block_bitmap_block + 1);
                assert_eq!(group.inode_table_block, group.block_bitmap_block + 2);
                let expected = if number + 1 == count {
                    per_group / 2
                } else {
                    per_group
                };
                assert_eq!(group.block_count as usize, expected);
            }
            assert_eq!(r.reads.len(), (count * 32).div_ceil(block_size));
        }
    }
}

#[test]
fn counters_in_later_descriptor_blocks_update_only_their_own_records() {
    for block_size in [1024, 2048, 4096] {
        for is_inode in [false, true] {
            let mut r = fixture(block_size, 260);
            let before = r.disk.clone();
            production::adjust_free_count(&mut r, 259, is_inode, -1).unwrap();
            let descriptor = (r.superblock.first_data_block as usize + 1) * block_size + 259 * 32;
            let (super_offset, group_offset, expected) = if is_inode {
                (1040, 14, 199_u16)
            } else {
                (1036, 12, 99_u16)
            };
            let mut expected_disk = before;
            let previous = u32::from_le_bytes(
                expected_disk[super_offset..super_offset + 4]
                    .try_into()
                    .unwrap(),
            );
            expected_disk[super_offset..super_offset + 4]
                .copy_from_slice(&(previous - 1).to_le_bytes());
            expected_disk[descriptor + group_offset..descriptor + group_offset + 2]
                .copy_from_slice(&expected.to_le_bytes());
            assert_eq!(r.disk, expected_disk);
            assert_eq!(r.writes.len(), 2);
        }
    }
}

#[test]
fn invalid_tables_and_failed_reads_publish_no_partial_groups() {
    let mut r = fixture(1024, 129);
    r.fail = Some(3);
    assert!(matches!(
        production::read_groups(&mut r, 129),
        Err(RequestError::Io)
    ));
    assert!(matches!(
        production::read_groups(&mut r, 0),
        Err(RequestError::Protocol)
    ));
    assert!(matches!(
        production::read_groups(&mut r, usize::MAX),
        Err(RequestError::Protocol)
    ));
    r.fail = None;
    r.disk[2048..2052].copy_from_slice(&(r.block_count as u32).to_le_bytes());
    assert!(matches!(
        production::read_groups(&mut r, 129),
        Err(RequestError::Protocol)
    ));
    let before = r.disk.clone();
    assert_eq!(
        production::adjust_free_count(&mut r, 129, false, -1),
        Err(RequestError::InvalidArgument)
    );
    assert_eq!(r.disk, before);
}
