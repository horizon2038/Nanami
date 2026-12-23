//! Bitmap bit zero is the group's first block, not absolute block zero.
use super::*;

pub(super) fn alloc_block(runtime: &mut Ext2Runtime) -> Result<usize, RequestError> {
    alloc_in_groups(runtime, 0..runtime.group_count)
}

// Directory contents and indirect tables share the metadata writeback pass.
// Prefer different groups from payload so neither stream fragments the other.
// Search every group on pressure, using the same first-fit bitmap proofs.
pub(super) fn alloc_metadata_block(runtime: &mut Ext2Runtime) -> Result<usize, RequestError> {
    alloc_in_groups(runtime, (0..runtime.group_count).rev())
}

fn alloc_in_groups(
    runtime: &mut Ext2Runtime,
    groups: impl Iterator<Item = usize>,
) -> Result<usize, RequestError> {
    let first = runtime.superblock.first_data_block as usize;
    let blocks_per_group = runtime.superblock.blocks_per_group as usize;
    for group in groups {
        let limit = runtime.groups[group].block_count as usize;
        if let Some(bit) = alloc_block_bit(
            runtime,
            runtime.groups[group].block_bitmap_block as usize,
            limit,
        )? {
            adjust_free_count(runtime, group, false, -1)?;
            return Ok(first + group * blocks_per_group + bit);
        }
    }
    Err(RequestError::Status(nanami_client::vfs::VFS_RESPONSE_NO_SPACE))
}

pub(super) fn free_block(runtime: &mut Ext2Runtime, block: usize) -> Result<(), RequestError> {
    let first = runtime.superblock.first_data_block as usize;
    if block < first || block >= runtime.block_count {
        return Err(RequestError::InvalidArgument);
    }
    let blocks_per_group = runtime.superblock.blocks_per_group as usize;
    let relative = block - first;
    let group = relative / blocks_per_group;
    if group >= runtime.group_count {
        return Err(RequestError::InvalidArgument);
    }
    let bit = relative % blocks_per_group;
    clear_bitmap_bit(
        runtime,
        runtime.groups[group].block_bitmap_block as usize,
        bit,
    )?;
    adjust_free_count(runtime, group, false, 1)
}
