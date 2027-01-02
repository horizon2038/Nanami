//! The descriptor table can span multiple filesystem blocks on a large disk.
use super::*;

const DESCRIPTOR_BYTES: usize = 32;

pub(super) fn read_groups(
    runtime: &mut Ext2Runtime,
    count: usize,
) -> Result<Vec<Ext2GroupDescriptor>, RequestError> {
    let first = runtime.superblock.first_data_block as usize;
    let per_group = runtime.superblock.blocks_per_group as usize;
    let table_blocks = count
        .checked_mul(DESCRIPTOR_BYTES)
        .ok_or(RequestError::Protocol)?
        .div_ceil(runtime.block_size);
    if count == 0 || first + 1 + table_blocks > runtime.block_count {
        return Err(RequestError::Protocol);
    }
    let mut groups = Vec::new();
    groups
        .try_reserve_exact(count)
        .map_err(|_| RequestError::Unsupported)?;
    for group in 0..count {
        let offset = group * DESCRIPTOR_BYTES;
        if offset % runtime.block_size == 0 {
            read_block(runtime, first + 1 + offset / runtime.block_size)?;
        }
        let address = runtime.block_shm + offset % runtime.block_size;
        let descriptor = Ext2GroupDescriptor {
            block_bitmap_block: r32(address),
            inode_bitmap_block: r32(address + 4),
            inode_table_block: r32(address + 8),
            block_count: min(runtime.block_count - (first + group * per_group), per_group) as u32,
        };
        if [
            descriptor.block_bitmap_block,
            descriptor.inode_bitmap_block,
            descriptor.inode_table_block,
        ]
        .iter()
        .any(|&block| block == 0 || block as usize >= runtime.block_count)
        {
            return Err(RequestError::Protocol);
        }
        groups.push(descriptor);
    }
    Ok(groups)
}

pub(super) fn descriptor_block(runtime: &Ext2Runtime, group: usize) -> usize {
    runtime.superblock.first_data_block as usize + 1 + group * DESCRIPTOR_BYTES / runtime.block_size
}

pub(super) fn adjust_free_count(
    runtime: &mut Ext2Runtime,
    group: usize,
    is_inode: bool,
    delta: i32,
) -> Result<(), RequestError> {
    if group >= runtime.group_count {
        return Err(RequestError::InvalidArgument);
    }
    let (super_offset, group_offset) = if is_inode {
        (16usize, 14usize)
    } else {
        (12usize, 12usize)
    };
    let super_addr = read_superblock(runtime)? + super_offset;
    w32_mem(super_addr, add_signed_u32(r32(super_addr), delta));
    write_block(runtime, EXT2_SUPERBLOCK_OFFSET / runtime.block_size)?;

    let offset = group * DESCRIPTOR_BYTES + group_offset;
    let gd_block = descriptor_block(runtime, group);
    read_block(runtime, gd_block)?;
    let group_addr = runtime.block_shm + offset % runtime.block_size;
    w16_mem(group_addr, add_signed_u16(r16(group_addr), delta));
    write_block(runtime, gd_block)
}
