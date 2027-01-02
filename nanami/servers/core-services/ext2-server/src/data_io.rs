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
    // Small readers saturate their own window before the device limit.
    // Overlap that smaller amount without increasing their read-ahead.
    let large_stream = runtime.read_view != 0 && window > len && window >= MIN_OVERLAP
        && window >= runtime.block_shm_size.min(len.saturating_mul(64))
        && runtime.block_shm_size >= 1024 * 1024 && !streaming;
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
        if large_stream {
            let entries = block_size / core::mem::size_of::<u32>();
            let last = logical_block + max_blocks - 1;
            // Only a leaf boundary within this demand can initiate I/O.
            if last >= EXT2_MAX_DIRECT_BLOCKS + entries
                && (last - EXT2_MAX_DIRECT_BLOCKS) % entries < max_blocks
            {
                if let Some((first, count)) = data_run::plan_leaf_batch(
                    runtime, &inode, last, file_size.div_ceil(block_size))
                {
                    // A rejected batch must not fail a readable demand block.
                    let _ = read_blocks(runtime, first, count);
                }
            }
        }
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
        // The last cold run may start after an indirect block split the
        // demand. Extend from that run, using its own EOF and leaf bounds.
        let file_left = file_size - file_offset - copied;
        let ahead = if window > len && n == remaining && block_offset == 0
            && n >= block_size && !streaming && file_left > n
        {
            let limit = window.min(runtime.block_cache.read_ahead_bytes())
                .min(runtime.block_shm_size).div_ceil(block_size);
            cursor_run(runtime, &inode, logical_block, start, run_blocks, limit.min(block_capacity))
        } else { None };
        // A speculative suffix must never turn a readable prefix into EIO.
        let filled = ahead.filter(|&(prefix, count)| {
            block_io::read_cold_payload(runtime, start + prefix, count, 0, output, prefix).is_ok()
        });
        if let Some((prefix, count)) = filled {
            // The payload is now independent of the result window. Let
            // the provider overlap one next extent with cached consumption.
            if large_stream && count * block_size >= MIN_OVERLAP {
                prefetch_next(runtime, &inode, logical_block + prefix + count, window);
            }
        } else {
            read_blocks_into(runtime, start, run_blocks, block_offset, output, streaming)
                .map_err(map_request_error_to_status)?;
        }
        copied += n;
        remaining -= n;
    }
    Ok(copied)
}

const MIN_OVERLAP: usize = 256 * 1024;

fn prefetch_next(runtime: &mut Ext2Runtime, inode: &Ext2Inode, logical: usize, window: usize) {
    let size = runtime.block_size;
    let remaining = (inode.size as usize).saturating_sub(logical * size);
    let entries = size / core::mem::size_of::<u32>();
    if logical < EXT2_MAX_DIRECT_BLOCKS || remaining < MIN_OVERLAP {
        return;
    }
    let leaf = entries - (logical - EXT2_MAX_DIRECT_BLOCKS) % entries;
    let limit = window.min(runtime.block_shm_size).min(runtime.block_cache.read_ahead_bytes());
    let count = (limit / size).min(leaf).min(remaining.div_ceil(size));
    if count * size < MIN_OVERLAP { return; }
    // Never issue a synchronous metadata request to speculate on data.
    let Ok(Ok((first, blocks))) = data_run::plan_read_data_run(runtime, inode, logical, count)
        else { return; };
    let first = first as usize;
    if first == 0 || blocks != count || validate_run(runtime, first, blocks).is_err()
        || runtime.block_cache.cold_prefix(first, blocks) != blocks
    {
        return;
    }
    let ratio = runtime.device_blocks_per_block;
    let _ = nanami_client::block::block_device_prefetch_view(runtime.block_port, first * ratio, blocks * ratio);
}

fn cursor_run(
    runtime: &mut Ext2Runtime, inode: &Ext2Inode, logical: usize, start: usize,
    demand: usize, limit: usize,
) -> Option<(usize, usize)> {
    let end = start.checked_add(demand)?;
    if end > runtime.block_count || runtime.block_cache.contains(end - 1) {
        return None;
    }
    // A request spanning an indirect boundary can have the tail of the
    // preceding leaf cached. Read from the first miss in the next leaf,
    // so the warm prefix doesn't consume part of the device window.
    let prefix = runtime.block_cache.read_gaps(start..end).next()?.start - start;
    let logical = logical + prefix;
    let start = start + prefix;
    let demand = demand - prefix;
    // Stay within the direct array or leaf already required by demand.
    // No speculative metadata lookup or read past a cached block.
    let leaf_left = if logical < EXT2_MAX_DIRECT_BLOCKS {
        EXT2_MAX_DIRECT_BLOCKS - logical
    } else {
        let entries = runtime.block_size / core::mem::size_of::<u32>();
        entries - (logical - EXT2_MAX_DIRECT_BLOCKS) % entries
    };
    let file_blocks = (inode.size as usize).div_ceil(runtime.block_size);
    let count = limit.min(leaf_left).min(file_blocks.saturating_sub(logical))
        .min(runtime.block_count.saturating_sub(start));
    if count <= demand { return None; }
    let cold = runtime.block_cache.cold_prefix(start, count);
    if cold <= demand { return None; }
    let (base, blocks) = get_read_data_run(runtime, inode, logical, cold).ok()?;
    // Recheck residency after resolving the block map. A cold pointer
    // table may have changed the cache, including on malformed images.
    (base as usize == start && blocks > demand
        && runtime.block_cache.cold_prefix(start, blocks) == blocks)
        .then_some((prefix, blocks))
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
    // Each overwrite must still fit in a minimal cache after a flush.
    // Writeback coalesces adjacent cached blocks up to the full device limit.
    let block_capacity = runtime.block_shm_size.min(runtime.block_cache.io_budget_bytes()) / block_size;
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
            let physical = ensure_data_block_with(runtime, inode, logical_block, |runtime, block| {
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
            if max_blocks > 2 {
                let extra = allocation_run::extend(runtime, inode, logical_block,
                    physical as usize, max_blocks - 1, |runtime, first, count| {
                        unsafe {
                            ptr::copy_nonoverlapping(
                                (session.shm_local + input_offset + copied + block_size) as *const u8,
                                runtime.block_shm as *mut u8,
                                count * block_size,
                            );
                        }
                        block_io::initialize_file_blocks(runtime, first, count, inode_no, logical_block + 1)
                    })
                    .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
                n += extra * block_size;
            }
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
    #[cfg(target_os = "none")]
    if runtime.block_shm_size >= 1024 * 1024 {
        async_read::stream_writeback(runtime).map_err(map_request_error_to_status)?;
    }
    Ok(copied)
}
