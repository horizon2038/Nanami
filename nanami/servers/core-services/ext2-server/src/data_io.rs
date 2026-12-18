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
    // Device requests complete synchronously, so waits have no pending work.
    // Retained I/O failures must still reach callers requesting completion.
    if flags != 0 {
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

/// Extend a cold sequential read in the same device command. The preceding
/// block must be resident and contiguous in this file. The planner consults
/// only the inode and resident pointer tables, never a second device request.
fn sequential_blocks(
    runtime: &mut Ext2Runtime, inode: &Ext2Inode, logical: usize, block: usize, demand: usize,
) -> usize {
    let size = runtime.block_size;
    let limit = (32 * 1024).min(runtime.block_shm_size)
        .min(runtime.block_cache.io_budget_bytes() / 4) / size;
    let limit = limit.min((inode.size as usize).div_ceil(size).saturating_sub(logical))
        .min(runtime.block_count.saturating_sub(block));
    if logical == 0 || limit <= demand || block == 0
        || runtime.block_cache.contains(block + demand - 1)
        || !runtime.block_cache.contains(block - 1)
    {
        return demand;
    }
    let Ok(Ok((previous, count))) =
        data_run::plan_read_data_run(runtime, inode, logical - 1, limit + 1)
    else { return demand; };
    if previous == 0 || previous as usize + 1 != block || count <= demand + 1 {
        return demand;
    }
    // A non-aligned read can start in the previous call's last block.
    // Keep that prefix in cache. Extend only a missing run that already
    // covers the end of the demand, stopping before any resident suffix.
    let end = block + count - 1;
    match runtime.block_cache.read_gaps(block..end).next() {
        Some(gap) if gap.start < block + demand => demand.max(gap.end - block),
        _ => demand,
    }
}

pub(super) fn read_file(
    runtime: &mut Ext2Runtime,
    session: ClientSession,
    inode: Ext2Inode,
    file_offset: usize,
    len: usize,
    out_offset: usize,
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
        let block = physical_block as usize;
        let fetch = if copied == 0 && n == len && (block_size..=8192).contains(&n) {
            sequential_blocks(runtime, &inode, logical_block, block, run_blocks)
        } else { run_blocks };
        // Only the requested bytes enter the client window. A definitive
        // device rejection of a wider range may concern only its suffix.
        // Do not add a retry on an uncertain transport or protocol failure.
        match read_blocks_into(runtime, block, fetch, block_offset, output, streaming) {
            Err(RequestError::Status(_)) if fetch > run_blocks =>
                read_blocks_into(runtime, block, run_blocks, block_offset, output, streaming),
            result => result,
        }.map_err(map_request_error_to_status)?;
        copied += n;
        remaining -= n;
    }
    Ok(copied)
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
    if end > inode.size as usize && runtime.mapped_pages.pins(inode_no) {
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
                write_blocks(runtime, block, 1)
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
