//! Extend a successful first-fit allocation through consecutive empty
//! pointers. Only use dirty, resident metadata from the same writeback
//! generation. Any missing proof leaves the scalar allocator in charge.
use super::*;

struct Run {
    group: usize,
    bitmap: usize,
    bit: usize,
    leaf: usize,
    index: usize,
    count: usize,
    sectors: u32,
}

fn plan(
    runtime: &mut Ext2Runtime,
    inode: &Ext2Inode,
    logical: usize,
    physical: usize,
    maximum: usize,
) -> Option<Run> {
    #[cfg(target_os = "none")]
    if runtime.async_read.has_background_write() {
        return None;
    }

    let entries = indirect_entries_per_block(runtime);
    let indirect = logical.checked_sub(EXT2_MAX_DIRECT_BLOCKS)?;
    let index = indirect % entries + 1;
    let limit = maximum.min(entries - index);
    if limit < 2 {
        return None;
    }
    let leaf = if indirect < entries {
        inode.block[EXT2_SINGLE_INDIRECT_INDEX] as usize
    } else {
        let parent = inode.block[EXT2_DOUBLE_INDIRECT_INDEX] as usize;
        if parent == 0 || parent >= runtime.block_count {
            return None;
        }
        let word = runtime.block_cache.load_record::<4>(parent, (indirect / entries - 1) * 4)?;
        u32::from_le_bytes(*word) as usize
    };
    if leaf == 0 || leaf >= runtime.block_count {
        return None;
    }
    let words = runtime.block_cache.load_slice(leaf, (index - 1) * 4, (limit + 1) * 4)?;
    if u32::from_le_bytes(words[..4].try_into().unwrap()) as usize != physical {
        return None;
    }
    let holes = words[4..].chunks_exact(4).take_while(|word| *word == [0; 4]).count();
    if holes < 2 {
        return None;
    }

    let width = runtime.superblock.blocks_per_group as usize;
    let relative = physical.checked_sub(runtime.superblock.first_data_block as usize)?;
    let group = relative.checked_div(width)?;
    let bit = relative % width + 1;
    let descriptor = runtime.groups.get(group)?;
    let bitmap = descriptor.block_bitmap_block as usize;
    let limit = holes.min((descriptor.block_count as usize).checked_sub(bit)?);
    if limit < 2
        || bit + limit > runtime.block_size * 8
        || runtime.block_cache.allocated_prefix(bitmap) != bit
    {
        return None;
    }
    let bits = runtime.block_cache.load_slice(bitmap, 0, runtime.block_size)?;
    let count = (bit..bit + limit).take_while(|&i| bits[i / 8] & (1 << (i % 8)) == 0).count();
    let first = physical.checked_add(1)?;
    if count < 2
        || validate_run(runtime, first, count).is_err()
        || !runtime.block_cache.has_room_for(first, count)
    {
        return None;
    }
    // These four existing rows cannot be evicted or require a pressure
    // flush after data initialization. Avoid aliases on malformed images.
    let metadata =
        [bitmap, EXT2_SUPERBLOCK_OFFSET / runtime.block_size, groups::descriptor_block(runtime, group), leaf];
    for (i, &block) in metadata.iter().enumerate() {
        if (physical..first + count).contains(&block)
            || metadata[..i].contains(&block)
            || !runtime.block_cache.dirty_metadata(block)
        {
            return None;
        }
    }
    let sectors = inode.sectors.checked_add((count * (runtime.block_size / 512)) as u32)?;
    Some(Run { group, bitmap, bit, leaf, index, count, sectors })
}

pub(super) fn extend(
    runtime: &mut Ext2Runtime,
    inode: &mut Ext2Inode,
    logical: usize,
    physical: usize,
    maximum: usize,
    initialize: impl FnOnce(&mut Ext2Runtime, usize, usize) -> Result<(), RequestError>,
) -> Result<usize, RequestError> {
    let Some(run) = plan(runtime, inode, logical, physical, maximum) else {
        return Ok(0);
    };
    // The owner does not dispatch another allocation here. Initialize all
    // payloads before changing the bitmap or publishing any file pointer.
    initialize(runtime, physical + 1, run.count)?;
    read_block(runtime, run.bitmap)?;
    let bytes = unsafe { core::slice::from_raw_parts_mut(runtime.block_shm as *mut u8, runtime.block_size) };
    for i in run.bit..run.bit + run.count {
        bytes[i / 8] |= 1 << (i % 8);
    }
    write_block(runtime, run.bitmap)?;
    runtime.block_cache.record_allocated_prefix(run.bitmap, run.bit + run.count);
    adjust_free_count(runtime, run.group, false, -(run.count as i32))?;

    read_block(runtime, run.leaf)?;
    for i in 0..run.count {
        w32_mem(runtime.block_shm + (run.index + i) * 4, (physical + 1 + i) as u32);
    }
    write_block(runtime, run.leaf)?;
    inode.sectors = run.sectors;
    Ok(run.count)
}
