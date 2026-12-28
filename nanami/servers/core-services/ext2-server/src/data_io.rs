use super::*;

pub(super) fn sync_range(runtime: &mut Ext2Runtime, inode: &Ext2Inode,
    offset: usize, bytes: usize, flags: Word) -> Result<(), RequestError>
{
    use nanami_client::vfs::{SYNC_RANGE_FLAGS, SYNC_RANGE_WRITE};
    if flags & !SYNC_RANGE_FLAGS != 0 {
        return Err(RequestError::InvalidArgument);
    }
    let end = if bytes == 0 { inode.size as usize }
        else { offset.checked_add(bytes).ok_or(RequestError::InvalidArgument)?.min(inode.size as usize) };
    // Drain a pending periodic barrier before reporting completion or
    // submitting another range through the same device.
    if flags != 0 {
        #[cfg(target_os = "none")]
        if async_read::async_writeback() {
            async_read::settle_background(runtime)?;
        }
        runtime.block_cache.check_writable()?;
    }
    if flags & SYNC_RANGE_WRITE == 0 || offset >= end {
        return Ok(());
    }
    const LINUX_PAGE_BYTES: usize = 4096;
    let mut logical = (offset & !(LINUX_PAGE_BYTES - 1)) / runtime.block_size;
    let end = end.div_ceil(LINUX_PAGE_BYTES) * LINUX_PAGE_BYTES;
    let limit = end.div_ceil(runtime.block_size);
    while logical < limit {
        let (physical, count) = get_read_data_run(runtime, inode, logical, limit - logical)?;
        if count == 0 {
            return Err(RequestError::Protocol);
        }
        if physical != 0 {
            let scratch = unsafe { core::slice::from_raw_parts_mut(runtime.block_shm as *mut u8,
                runtime.block_shm_size) };
            runtime.block_cache.write_range(runtime.block_port, scratch, runtime.device_blocks_per_block,
                physical as usize, count)?;
        }
        logical += count;
    }
    Ok(())
}

pub(super) fn read_file(
    runtime: &mut Ext2Runtime,
    session: ClientSession,
    inode: Ext2Inode,
    file_offset: usize,
    len: usize,
    out_offset: usize,
) -> Result<usize, Word> {
    read_file_with_window(runtime, session, inode, file_offset, len, out_offset, 0)
}

pub(super) fn read_file_with_window(
    runtime: &mut Ext2Runtime, session: ClientSession, inode: Ext2Inode,
    file_offset: usize, len: usize, out_offset: usize, window: usize,
) -> Result<usize, Word> {
    if out_offset
        .checked_add(len)
        .filter(|end| *end <= session.shm_size as usize)
        .is_none()
    {
        return Err(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
    }
    let file_size = inode.size as usize;
    if file_offset >= file_size || len == 0 {
        return Ok(0);
    }
    let mut remaining = min(len, file_size - file_offset);
    let streaming = remaining > runtime.block_cache.io_budget_bytes();
    let mut copied = 0usize;
    // Device geometry is fixed after mount; block/cache I/O cannot change it.
    let block_size = runtime.block_size;
    let block_capacity = runtime.block_shm_size as usize / block_size;
    // A multi-block cursor read may leave just the last block of a small
    // file for the next call. Include it before the sequential window grows.
    // Positioned reads have window == 0. Keep one-block probes demand-only.
    let window = if file_offset == 0 && window == len && len >= 2 * block_size
        && len % block_size == 0 && len < file_size && file_size - len <= block_size
    {
        file_size
    } else { window };
    while remaining > 0 {
        let logical_block = (file_offset + copied) / block_size;
        let block_offset = (file_offset + copied) % block_size;
        let needed_blocks =
            (block_offset + remaining + block_size - 1) / block_size;
        let max_blocks = min(needed_blocks, block_capacity.max(1));
        let Ok((physical_block, run_blocks)) =
            get_read_data_run(runtime, &inode, logical_block, max_blocks)
        else {
            return Err(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION);
        };
        if physical_block == 0 {
            let n = min(remaining, run_blocks * block_size - block_offset);
            unsafe {
                ptr::write_bytes(
                    (session.shm_local as usize + out_offset + copied) as *mut u8,
                    0,
                    n,
                );
            }
            copied += n;
            remaining -= n;
            continue;
        }
        if block_capacity == 0 {
            return Err(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
        }
        let n = min(remaining, run_blocks * block_size - block_offset);
        let output = unsafe {
            core::slice::from_raw_parts_mut(
                (session.shm_local as usize + out_offset + copied) as *mut u8,
                n,
            )
        };
        let start = physical_block as usize;
        // Only extend an aligned, entirely cold request. A warm cursor keeps
        // the ordinary lookup and never scans a larger indirect table.
        let ahead = if window > len && copied == 0 && n == remaining && block_offset == 0
            && n >= block_size && !streaming && file_size - file_offset > n
        {
            let limit = window.min(runtime.block_cache.io_budget_bytes())
                .min(runtime.block_shm_size).min(file_size - file_offset).div_ceil(block_size);
            cursor_run(runtime, &inode, logical_block, start, run_blocks, limit.min(block_capacity))
        } else { run_blocks };
        let read = read_blocks_into(runtime, start, ahead, block_offset, output, streaming);
        // A speculative suffix must never turn a readable prefix into EIO.
        if read.is_err() && ahead > run_blocks {
            read_blocks_into(runtime, start, run_blocks, block_offset, output, streaming)
        } else { read }.map_err(map_request_error_to_status)?;
        copied += n;
        remaining -= n;
    }
    Ok(copied)
}

fn cursor_run(
    runtime: &mut Ext2Runtime, inode: &Ext2Inode, logical: usize, start: usize,
    demand: usize, limit: usize,
) -> usize {
    // Stay in the current direct array or indirect leaf. No speculative
    // metadata lookup across a boundary or read past the first cached block.
    let leaf_left = if logical < EXT2_MAX_DIRECT_BLOCKS {
        EXT2_MAX_DIRECT_BLOCKS - logical
    } else {
        let entries = runtime.block_size / core::mem::size_of::<u32>();
        entries - (logical - EXT2_MAX_DIRECT_BLOCKS) % entries
    };
    let count = limit.min(leaf_left).min(runtime.block_count.saturating_sub(start));
    if count <= demand { return demand; }
    let cold = runtime.block_cache.cold_prefix(start, count);
    if cold <= demand { return demand; }
    match get_read_data_run(runtime, inode, logical, cold) {
        Ok((base, blocks)) if base as usize == start && blocks > demand => blocks,
        _ => demand,
    }
}

pub(super) fn write_file(
    runtime: &mut Ext2Runtime,
    session: ClientSession,
    inode: &mut Ext2Inode,
    inode_no: u32,
    file_offset: usize,
    len: usize,
    input_offset: usize,
) -> Result<usize, Word> {
    if len == 0 {
        return Ok(0);
    }
    if file_offset.checked_add(len).is_none() {
        return Err(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
    }
    let end = file_offset + len;
    // Double-indirect blocks on a 4 KiB filesystem can address more
    // bytes than the inode size field we persist.
    if end > u32::MAX as usize {
        return Err(nanami_client::vfs::VFS_RESPONSE_FILE_TOO_LARGE);
    }
    if end > inode.size as usize && runtime.mapped_pages.pins_tail(inode_no, inode.size as usize) {
        return Err(nanami_client::vfs::VFS_RESPONSE_MAPPING_BUSY);
    }
    if end > runtime.block_size * max_file_blocks(runtime) {
        return Err(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION);
    }
    let mut copied = 0usize;
    let mut inode_dirty = false;
    // Same-size writes need not write the inode. Invalidate before the first
    // possible data mutation, not only after successful metadata writeback.
    runtime.file_versions.invalidate(inode_no);
    let block_size = runtime.block_size;
    let block_capacity = runtime.block_shm_size as usize / block_size;
    while copied < len {
        let logical_block = (file_offset + copied) / block_size;
        let block_offset = (file_offset + copied) % block_size;
        let mut n = min(len - copied, block_size - block_offset);
        let whole_blocks = block_offset == 0 && n == block_size;
        let max_blocks = if whole_blocks {
            min(
                (len - copied) / block_size,
                block_capacity,
            )
        } else {
            1
        };
        let (existing, run_blocks) = get_data_run(runtime, inode, logical_block, max_blocks)
            .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        if existing == 0 {
            ensure_data_block_with(runtime, inode, logical_block, |runtime, block| {
                // Initialize new blocks with their payload in one cached write.
                // Partial writes must still zero all previously unallocated bytes.
                unsafe {
                    if n != block_size {
                        ptr::write_bytes(runtime.block_shm as *mut u8, 0, block_size);
                    }
                    ptr::copy_nonoverlapping(
                        (session.shm_local as usize + input_offset + copied) as *const u8,
                        (runtime.block_shm as usize + block_offset) as *mut u8,
                        n,
                    );
                }
                block_io::initialize_file_block(runtime, block, inode_no, logical_block)
            })
            .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
            inode_dirty = true;
            unsafe {
                runtime.mapped_pages.update(
                    inode_no,
                    file_offset + copied,
                    session.shm_local + input_offset + copied,
                    n,
                );
            }
            copied += n;
            continue;
        }
        let physical_block = existing as usize;
        if whole_blocks {
            // Look ahead only through already allocated, physically contiguous blocks.
            // Block-map reads may overwrite the scratch buffer: finish them before
            // staging any payload. Allocation and partial-block writes keep their path.
            n = run_blocks * block_size;
        } else {
            read_block(runtime, physical_block)
                .map_err(|_| nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
        }
        unsafe {
            ptr::copy_nonoverlapping(
                (session.shm_local as usize + input_offset + copied) as *const u8,
                (runtime.block_shm as usize + block_offset) as *mut u8,
                n,
            );
        }
        overwrite_file_blocks(runtime, inode_no, physical_block, run_blocks)
            .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        unsafe {
            runtime.mapped_pages.update(
                inode_no,
                file_offset + copied,
                session.shm_local + input_offset + copied,
                n,
            );
        }
        copied += n;
    }
    if end > inode.size as usize {
        inode.size = end as u32;
        inode_dirty = true;
    }
    if inode_dirty {
        // Allocation accounts data and pointer-table blocks as they are linked.
        // Rewalking the entire growing tree on every append is quadratic.
        write_inode_accounted(runtime, inode_no, *inode)
            .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    }
    Ok(copied)
}
