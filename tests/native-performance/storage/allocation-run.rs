//! The same cache, bitmap proofs, counters, allocation and writeback as ext2.
use super::super::{
    block_cache::BlockKind, initialize_file_blocks, validate_run, Ext2GroupDescriptor, Ext2Superblock,
};
use super::*;
use std::cmp::min;

const EXT2_SUPERBLOCK_OFFSET: usize = 1024;
const BITMAP: usize = 5;
const LEAF: usize = 15;
const PARENT: usize = 16;
const BASE: usize = 100;
const BIT: usize = BASE;
const ENTRIES: usize = BLOCK_SIZE / 4;
const FIRST: usize = EXT2_MAX_DIRECT_BLOCKS;

fn read_superblock(r: &mut Ext2Runtime) -> Result<usize, RequestError> {
    read_block(r, 1)?;
    Ok(r.block_shm)
}
fn r16(addr: usize) -> u16 {
    unsafe { (addr as *const u16).read_unaligned() }
}
fn w16_mem(addr: usize, value: u16) {
    unsafe { (addr as *mut u16).write_unaligned(value) }
}
fn add_signed_u16(n: u16, delta: i32) -> u16 {
    n.checked_add_signed(delta as i16).unwrap()
}
fn add_signed_u32(n: u32, delta: i32) -> u32 {
    n.checked_add_signed(delta).unwrap()
}

#[path = "../../../nanami/servers/core-services/ext2-server/src/groups.rs"]
mod groups;
use groups::adjust_free_count;
#[path = "../../../nanami/servers/core-services/ext2-server/src/allocation_run.rs"]
mod production;

fn metadata(r: &mut Ext2Runtime, number: usize, f: impl FnOnce(&mut [u8])) {
    let mut bytes = [0; BLOCK_SIZE];
    r.block_cache.load_range(number, 0, &mut bytes);
    f(&mut bytes);
    r.block_cache.store(number, &bytes, Some(BlockKind::Metadata));
}

fn setup(logical: usize) -> (Ext2Runtime, Ext2Inode) {
    let mut r = runtime(Vec::new());
    r.block_cache.reserve_short_reads(80 * BLOCK_SIZE, 0);
    r.superblock = Ext2Superblock { first_data_block: 1, blocks_per_group: 1024 };
    r.group_count = 1;
    r.groups.push(Ext2GroupDescriptor {
        block_count: 1023,
        block_bitmap_block: BITMAP as u32,
        inode_bitmap_block: 6,
        inode_table_block: 7,
    });
    let mut inode = Ext2Inode { sectors: 12, ..Default::default() };
    let i = logical - FIRST;
    if i < ENTRIES {
        inode.block[EXT2_SINGLE_INDIRECT_INDEX] = LEAF as u32;
    } else {
        inode.block[EXT2_DOUBLE_INDIRECT_INDEX] = PARENT as u32;
        let index = i / ENTRIES - 1;
        metadata(&mut r, PARENT, |b| b[index * 4..][..4].copy_from_slice(&(LEAF as u32).to_le_bytes()));
    }
    let offset = i % ENTRIES * 4;
    metadata(&mut r, LEAF, |b| b[offset..][..4].copy_from_slice(&(BASE as u32).to_le_bytes()));
    metadata(&mut r, 1, |b| b[12..16].copy_from_slice(&900u32.to_le_bytes()));
    metadata(&mut r, 2, |b| b[12..14].copy_from_slice(&900u16.to_le_bytes()));
    metadata(&mut r, BITMAP, |b| {
        for i in 0..BIT {
            b[i / 8] |= 1 << (i % 8);
        }
    });
    r.block_cache.record_allocated_prefix(BITMAP, BIT);
    (r, inode)
}

#[test]
fn run_stops_at_first_live_pointer_set_bit_group_end_leaf_and_request() {
    for (logical, mode, n) in [
        (FIRST, "request", 15),
        (FIRST + ENTRIES * 4 + 5, "request", 15),
        (FIRST + ENTRIES - 4, "leaf", 3),
        (FIRST + 2 * ENTRIES - 6, "leaf", 5),
        (FIRST, "group", 8),
        (FIRST, "bit", 4),
        (FIRST, "pointer", 6),
    ] {
        let (mut r, mut inode) = setup(logical);
        match mode {
            "group" => r.groups[0].block_count = (BIT + n) as u32,
            "bit" => {
                metadata(&mut r, BITMAP, |b| b[(BIT + n) / 8] |= 1 << ((BIT + n) % 8));
                r.block_cache.record_allocated_prefix(BITMAP, BIT);
            }
            "pointer" => {
                metadata(&mut r, LEAF, |b| b[(1 + n) * 4..][..4].copy_from_slice(&999u32.to_le_bytes()))
            }
            _ => {}
        }
        let count = production::extend(&mut r, &mut inode, logical, BASE, 15, |r, start, len| {
            assert_eq!((start, len), (BASE + 1, n));
            for i in 0..len {
                r.scratch[i * BLOCK_SIZE..][..BLOCK_SIZE].fill(0x10 + i as u8);
            }
            initialize_file_blocks(r, start, len, 42, logical + 1)
        })
        .unwrap();
        assert_eq!(count, n, "{mode}");
        assert_eq!(inode.sectors as usize, 12 + n * 2);
        assert_eq!(r.block_cache.allocated_prefix(BITMAP), BIT + n);
        FAKE.with_borrow(|f| assert!(f.reads.is_empty()));
        flush_blocks(&mut r).unwrap();
        for i in 0..=n {
            assert_eq!(mapped(&inode, logical + i), (BASE + i) as u32);
        }
        if mode == "pointer" {
            assert_eq!(mapped(&inode, logical + n + 1), 999);
        }
        FAKE.with_borrow(|f| {
            let disk = &f.durable;
            let bytes = &disk[BITMAP * BLOCK_SIZE..][..BLOCK_SIZE];
            for i in 0..BIT + 20 {
                let used = i < BIT + n || mode == "bit" && i == BIT + n;
                assert_eq!(bytes[i / 8] & (1 << (i % 8)) != 0, used, "{mode} bit {i}");
            }
            assert_eq!(&disk[BLOCK_SIZE + 12..][..4], &(900 - n as u32).to_le_bytes());
            assert_eq!(&disk[2 * BLOCK_SIZE + 12..][..2], &(900 - n as u16).to_le_bytes());
            for i in 0..n {
                assert_eq!(&disk[(BASE + 1 + i) * BLOCK_SIZE..][..BLOCK_SIZE], &[0x10 + i as u8; BLOCK_SIZE]);
            }
        });
    }
}

#[test]
fn missing_proofs_and_pressure_fall_back_without_mutating_allocations() {
    for case in
        ["summary", "wrong-leaf", "dirty-budget", "overflow", "clean", "pointer", "bit", "group", "direct"]
    {
        let (mut r, mut inode) = setup(FIRST);
        match case {
            "summary" => r.block_cache.record_allocated_prefix(BITMAP, BIT - 1),
            "wrong-leaf" => inode.block[EXT2_SINGLE_INDIRECT_INDEX] = 0,
            "dirty-budget" => {
                for block in 500..900 {
                    if !r.block_cache.has_room_for(block, 1) {
                        break;
                    }
                    r.block_cache.store(block, &[0; BLOCK_SIZE], Some(BlockKind::Data));
                }
                assert!(!r.block_cache.has_room_for(BASE + 1, 1));
            }
            "overflow" => inode.sectors = u32::MAX,
            "clean" => flush_blocks(&mut r).unwrap(),
            "pointer" => metadata(&mut r, LEAF, |b| b[4] = 1),
            "bit" => {
                metadata(&mut r, BITMAP, |b| b[BIT / 8] |= 1 << (BIT % 8));
                r.block_cache.record_allocated_prefix(BITMAP, BIT);
            }
            "group" => r.groups[0].block_count = BIT as u32,
            _ => {}
        }
        let old = (r.block_cache.dirty_blocks(), inode.sectors, r.directory_invalidations);
        let logical = if case == "direct" { 4 } else { FIRST };
        let result = production::extend(&mut r, &mut inode, logical, BASE, 15, |_, _, _| {
            panic!("unexpected allocation for {case}")
        });
        assert_eq!(result, Ok(0), "{case}");
        assert_eq!((r.block_cache.dirty_blocks(), inode.sectors, r.directory_invalidations), old);
    }
}

#[test]
fn initializer_failure_does_not_claim_bits_or_publish_pointers() {
    let (mut r, mut inode) = setup(FIRST);
    let before = r.block_cache.dirty_blocks();
    let fail = production::extend(&mut r, &mut inode, FIRST, BASE, 8, |_, _, _| Err(RequestError::Transport));
    assert_eq!(fail, Err(RequestError::Transport));
    assert_eq!(r.block_cache.dirty_blocks(), before);
    assert_eq!(r.block_cache.allocated_prefix(BITMAP), BIT);
    assert_eq!(inode.sectors, 12);
    flush_blocks(&mut r).unwrap();
    assert_eq!(mapped(&inode, FIRST + 1), 0);
}
