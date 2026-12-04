//! Directory entries, parent links and allocated-directory counts must agree.
use super::*;

const GROUP_DESCRIPTOR_BYTES: usize = 32;
const USED_DIRECTORIES_OFFSET: usize = 16;

fn adjusted_parent(
    runtime: &mut Ext2Runtime,
    number: u32,
    delta: i16,
) -> Result<Ext2Inode, RequestError> {
    let mut inode = read_inode(runtime, number)?;
    if inode.mode & EXT2_S_IFMT != EXT2_S_IFDIR {
        return Err(RequestError::InvalidArgument);
    }
    inode.links_count = inode
        .links_count
        .checked_add_signed(delta)
        .ok_or(RequestError::Protocol)?;
    Ok(inode)
}

pub(super) fn adjust_parent_links(
    runtime: &mut Ext2Runtime,
    parent: u32,
    delta: i16,
) -> Result<(), RequestError> {
    let inode = adjusted_parent(runtime, parent, delta)?;
    write_inode_existing_blocks(runtime, parent, inode)
}

pub(super) fn move_parent(
    runtime: &mut Ext2Runtime,
    old: u32,
    new: u32,
) -> Result<(), RequestError> {
    if old == new {
        return Ok(());
    }
    // Validate both counters before modifying either parent.
    let old_inode = adjusted_parent(runtime, old, -1)?;
    let new_inode = adjusted_parent(runtime, new, 1)?;
    write_inode_existing_blocks(runtime, old, old_inode)?;
    write_inode_existing_blocks(runtime, new, new_inode)
}

pub(super) fn adjust_used_directories(
    runtime: &mut Ext2Runtime,
    number: u32,
    delta: i16,
) -> Result<(), RequestError> {
    if number == 0
        || number > runtime.superblock.inodes_count
        || runtime.superblock.inodes_per_group == 0
    {
        return Err(RequestError::InvalidArgument);
    }
    let group = (number as usize - 1) / runtime.superblock.inodes_per_group as usize;
    if group >= runtime.group_count {
        return Err(RequestError::InvalidArgument);
    }
    let offset = group * GROUP_DESCRIPTOR_BYTES + USED_DIRECTORIES_OFFSET;
    let block = runtime.superblock.first_data_block as usize + 1 + offset / runtime.block_size;
    read_block(runtime, block)?;
    let address = runtime.block_shm + offset % runtime.block_size;
    let count = r16(address)
        .checked_add_signed(delta)
        .ok_or(RequestError::Protocol)?;
    w16_mem(address, count);
    write_block(runtime, block)
}
