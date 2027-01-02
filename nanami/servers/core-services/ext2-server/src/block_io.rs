use super::*;
use core::num::NonZeroU32;

/// Keep this optional, single-owner result mapping separate from ordinary
/// scratch. A device can still be writing to it after a failed transfer.
pub(super) fn open_read_view(port: Word, scratch: Word, size: Word) -> Word {
    if size <= 64 * 1024 { return 0; }
    let Ok((address, bytes)) = nanami_client::block::block_device_open_read_view(port, size) else {
        return 0;
    };
    let Some(end) = address.checked_add(bytes) else { return 0; };
    let Some(scratch_end) = scratch.checked_add(size) else { return 0; };
    if address == 0 || bytes != size || (address < scratch_end && scratch < end) { return 0; }
    nanami_runtime::println!("[ext2-server] direct read view bytes={}", bytes);
    address
}

pub(super) fn zero_block(runtime: &mut Ext2Runtime, block: usize) -> Result<(), RequestError> {
    validate_run(runtime, block, 1)?;
    unsafe {
        ptr::write_bytes(runtime.block_shm as *mut u8, 0, runtime.block_size);
    }
    write_block(runtime, block)
}

pub(super) fn read_block(runtime: &mut Ext2Runtime, block: usize) -> Result<(), RequestError> {
    read_blocks(runtime, block, 1)
}

/// Mixed cached/cold file payload. Keep cached bytes out of device scratch,
/// and defer cache fills until every missing run has completed. The server
/// dispatches no other request here; uncached I/O only borrows runtime.
pub(super) fn read_blocks_into(
    runtime: &mut Ext2Runtime, block: usize, count: usize, offset: usize, target: &mut [u8], streaming: bool,
) -> Result<(), RequestError> {
    validate_run(runtime, block, count)?;
    if offset >= runtime.block_size || offset.checked_add(target.len())
        .is_none_or(|end| end > count * runtime.block_size)
    { return Err(RequestError::InvalidArgument); }
    if runtime.block_cache.load_range(block, offset, target) {
        return Ok(());
    }
    if streaming && count * runtime.block_size >= 64 * 1024 {
        let blocks = block..block + count;
        if runtime.read_view != 0
            && runtime.block_cache.read_gaps(blocks.clone()).next() == Some(blocks.clone())
        {
            let address = read_payload(runtime, block, count)?;
            // No block call or event dispatch before consuming this result.
            let source = unsafe { core::slice::from_raw_parts(address as *const u8, count * runtime.block_size) };
            target.copy_from_slice(&source[offset..offset + target.len()]);
            return Ok(());
        }
        // Read only gaps. Until every transfer succeeds, leave both the
        // client output and cache alone. Then copy each byte from its source.
        for gap in runtime.block_cache.read_gaps(blocks.clone()) {
            let missing = gap.len();
            read_blocks_uncached(runtime, gap.start, missing, (gap.start - block) * runtime.block_size)?;
            #[cfg(not(test))]
            if option_env!("NANAMI_STREAMING_READ_DIAG") == Some("1") {
                use core::sync::atomic::{AtomicUsize, Ordering};
                static COMMANDS: AtomicUsize = AtomicUsize::new(0);
                static BLOCKS: AtomicUsize = AtomicUsize::new(0);
                let commands = COMMANDS.fetch_add(1, Ordering::Relaxed) + 1;
                let blocks = BLOCKS.fetch_add(missing, Ordering::Relaxed) + missing;
                if commands.is_power_of_two() {
                    nanami_runtime::println!("[ext2.stream] commands={} blocks={} bytes={}", commands, blocks, blocks * runtime.block_size);
                }
            }
        }
        let scratch = unsafe {
            core::slice::from_raw_parts(runtime.block_shm as *const u8, count * runtime.block_size)
        };
        if !runtime.block_cache.finish_streamed_read(blocks, scratch, offset, target) {
            return Err(RequestError::Protocol);
        }
        return Ok(());
    }
    let plan = if count == 1 { None } else { runtime.block_cache.plan_read(block, count) };
    if let Some(plan) = plan {
        #[cfg(not(test))]
        let cached = if option_env!("NANAMI_MIXED_READ_DIAG") == Some("1") { plan.cached_blocks() } else { 0 };
        for (first, blocks) in plan.missing_runs() {
            read_blocks_uncached(runtime, block + first, blocks, first * runtime.block_size)?;
        }
        let scratch = unsafe { core::slice::from_raw_parts(runtime.block_shm as *const u8, count * runtime.block_size) };
        if !runtime.block_cache.finish_read(plan, scratch, offset, target) { return Err(RequestError::Protocol); }
        #[cfg(not(test))]
        if option_env!("NANAMI_MIXED_READ_DIAG") == Some("1") {
            use core::sync::atomic::{AtomicUsize, Ordering};
            static REPORTS: AtomicUsize = AtomicUsize::new(0);
            if REPORTS.fetch_add(1, Ordering::Relaxed) < 32 {
                nanami_runtime::println!("[ext2.read] mixed cached-blocks={} blocks={} requested-bytes={}", cached, count, target.len());
            }
        }
    } else {
        // A miss has no resident blocks in this run. Read once and fill
        // without repeating the residency scan.
        read_cold_payload(runtime, block, count, offset, target, 0)?;
    }
    Ok(())
}

/// The cold run starts at `block`. A cursor may also need the preceding
/// cached prefix. It occupies no scratch space. Publish neither part until
/// I/O succeeds, and copy the prefix before admission can evict its slots.
pub(super) fn read_cold_payload(
    runtime: &mut Ext2Runtime, block: usize, count: usize, offset: usize,
    target: &mut [u8], prefix: usize,
) -> Result<(), RequestError> {
    validate_run(runtime, block, count)?;
    let split = prefix.checked_mul(runtime.block_size)
        .filter(|&n| n <= target.len()).ok_or(RequestError::InvalidArgument)?;
    let (cached, cold) = target.split_at_mut(split);
    let bytes = count * runtime.block_size;
    if prefix > block || offset > bytes || cold.len() > bytes - offset {
        return Err(RequestError::InvalidArgument);
    }
    let address = read_payload(runtime, block, count)?;
    if prefix != 0 && !runtime.block_cache.load_range(block - prefix, 0, cached) {
        return Err(RequestError::Protocol);
    }
    // Both copies complete before the next block command. No pointer to
    // the DMA result is installed in the cache or handed to the client.
    let source = unsafe { core::slice::from_raw_parts(address as *const u8, bytes) };
    cold.copy_from_slice(&source[offset..offset + cold.len()]);
    runtime.block_cache.store_read_misses(block, source);
    Ok(())
}

/// Pointer-only lookups need four cached bytes, not a full scratch-block copy.
/// Cold reads retain the ordinary validation, retry and cache-fill path.
pub(super) fn read_block_u32(
    runtime: &mut Ext2Runtime, block: usize, offset: usize,
) -> Result<u32, RequestError> {
    validate_run(runtime, block, 1)?;
    if offset.checked_add(4).is_none_or(|end| end > runtime.block_size) {
        return Err(RequestError::InvalidArgument);
    }
    let mut bytes = [0; 4];
    if !runtime.block_cache.load_range(block, offset, &mut bytes) {
        read_block(runtime, block)?;
        unsafe {
            ptr::copy_nonoverlapping((runtime.block_shm + offset) as *const u8, bytes.as_mut_ptr(), 4);
        }
    }
    Ok(u32::from_le_bytes(bytes))
}

pub(super) fn read_blocks(
    runtime: &mut Ext2Runtime,
    block: usize,
    count: usize,
) -> Result<(), RequestError> {
    validate_run(runtime, block, count)?;
    let mut offset = 0;
    while offset < count {
        let target = unsafe {
            core::slice::from_raw_parts_mut(
                (runtime.block_shm + offset * runtime.block_size) as *mut u8,
                (count - offset) * runtime.block_size,
            )
        };
        let (cached, next_cached) = runtime.block_cache.load_prefix_and_gap(block + offset, count - offset, target);
        offset += cached;
        if offset == count { break; }
        let first = offset;
        offset += next_cached - cached;
        read_blocks_uncached(
            runtime,
            block + first,
            offset - first,
            first * runtime.block_size,
        )?;
        let source = unsafe {
            core::slice::from_raw_parts(
                (runtime.block_shm + first * runtime.block_size) as *const u8,
                (offset - first) * runtime.block_size,
            )
        };
        // The gap scan proved every block absent. Device I/O only borrows
        // runtime; bulk filling keeps the same scalar CLOCK/identity order.
        runtime.block_cache.store_read_misses(block + first, source);
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn read_blocks_reference(runtime: &mut Ext2Runtime, block: usize, count: usize) -> Result<(), RequestError> {
    validate_run(runtime, block, count)?;
    let mut offset = 0;
    while offset < count {
        let target = unsafe { core::slice::from_raw_parts_mut(
            (runtime.block_shm + offset * runtime.block_size) as *mut u8, runtime.block_size) };
        if runtime.block_cache.load(block + offset, target) { offset += 1; continue; }
        let first = offset;
        offset += 1;
        while offset < count && !runtime.block_cache.contains(block + offset) { offset += 1; }
        read_blocks_uncached(runtime, block + first, offset - first, first * runtime.block_size)?;
        for index in first..offset {
            let source = unsafe { core::slice::from_raw_parts(
                (runtime.block_shm + index * runtime.block_size) as *const u8, runtime.block_size) };
            runtime.block_cache.store(block + index, source, None);
        }
    }
    Ok(())
}

pub(super) fn validate_run(runtime: &Ext2Runtime, block: usize, count: usize) -> Result<(), RequestError> {
    validate_run_in_window(runtime, block, count, runtime.block_shm_size)
}

pub(super) fn validate_run_in_window(
    runtime: &Ext2Runtime, block: usize, count: usize, capacity: usize,
) -> Result<(), RequestError> {
    if count == 0
        || block
            .checked_add(count)
            .is_none_or(|end| end > runtime.block_count)
        || count
            .checked_mul(runtime.block_size)
            .is_none_or(|bytes| bytes > capacity)
    {
        return Err(RequestError::InvalidArgument);
    }
    Ok(())
}

fn read_blocks_uncached(
    runtime: &Ext2Runtime,
    block: usize,
    count: usize,
    offset: usize,
) -> Result<(), RequestError> {
    // The caller validated the whole transfer and selected this missing
    // run. Keep multi-block device reads intact. On a compact hit, return
    // the same scratch contents as the device, leaving admission and any
    // outstanding read plan to the caller.
    if count == 1 {
        let target = unsafe {
            core::slice::from_raw_parts_mut((runtime.block_shm + offset) as *mut u8, runtime.block_size)
        };
        if runtime.block_cache.restore_compact(block, target) {
            return Ok(());
        }
    }
    read_device(runtime, block, count, offset, false).map(|_| ())
}

/// A validated cold payload can be consumed in place. Reads with multiple
/// gaps need scratch to retain the earlier results until all have succeeded.
fn read_payload(runtime: &Ext2Runtime, block: usize, count: usize) -> Result<Word, RequestError> {
    if runtime.read_view != 0 && count * runtime.block_size >= 64 * 1024 {
        let offset = read_device(runtime, block, count, 0, true)?;
        runtime.read_view.checked_add(offset).ok_or(RequestError::Protocol)
    } else {
        read_blocks_uncached(runtime, block, count, 0)?;
        Ok(runtime.block_shm)
    }
}

fn read_device(
    runtime: &Ext2Runtime, block: usize, count: usize, offset: usize, view: bool,
) -> Result<usize, RequestError> {
    let mut attempt = 0;
    let (read, start) = loop {
        if option_env!("NANAMI_BOOT_IO_TRACE") == Some("1") {
            nanami_runtime::println!(
                "[vfs.trace] block-read begin block={} count={} attempt={}",
                block,
                count,
                attempt + 1
            );
        }
        let before = nanami_runtime::diagnostics::stamp();
        let first = block * runtime.device_blocks_per_block;
        let sectors = count * runtime.device_blocks_per_block;
        let result = if view {
            nanami_client::block::block_device_read_view(runtime.block_port, first, sectors)
        } else {
            nanami_client::block::block_device_read(runtime.block_port, first, sectors, offset)
                .map(|bytes| (bytes, 0))
        };
        nanami_runtime::diagnostics::rpc(
            nanami_runtime::diagnostics::RpcStage::VfsUsb,
            before,
            nanami_runtime::diagnostics::stamp(),
            result.as_ref().map_or(0, |&(bytes, _)| bytes),
            result.is_err(),
        );
        if option_env!("NANAMI_BOOT_IO_TRACE") == Some("1") {
            nanami_runtime::println!(
                "[vfs.trace] block-read end block={} result={:?}",
                block,
                result
            );
        }
        match result {
            Ok(read) => break read,
            Err(error)
                if attempt + 1 < BLOCK_READ_RETRY_LIMIT
                    && matches!(
                        error,
                        RequestError::Transport
                            | RequestError::Protocol
                            | RequestError::Status(nanami_runtime::OS_RESPONSE_FATAL)
                    ) =>
            {
                attempt += 1;
                nanami_runtime::print!(
                    "[ext2-server] retry block read attempt={} block={} count={}\n",
                    attempt + 1,
                    block,
                    count
                );
                nanami_runtime::yield_now();
            }
            Err(error) => return Err(error),
        }
    };
    if read == count * runtime.block_size
        && start.checked_add(read).is_some_and(|end| end <= runtime.block_shm_size)
    {
        Ok(start)
    } else {
        Err(RequestError::Protocol)
    }
}

pub(super) fn write_block(runtime: &mut Ext2Runtime, block: usize) -> Result<(), RequestError> {
    // Directory contents, inode tables and allocation metadata all use this
    // path. Invalidate before a write attempt, including partial/error paths.
    directory::invalidate(runtime);
    write_inode_table_block(runtime, block)
}

/// Metadata persistence without a directory-cookie generation change. Only
/// regular-file inode records may use this directly; generic metadata writes
/// must keep write_block's conservative invalidation.
pub(super) fn write_inode_table_block(runtime: &mut Ext2Runtime, block: usize) -> Result<(), RequestError> {
    // Directory entries and regular inode records share this path.
    // Retire stale lookups before publishing bytes or notifying watchers.
    runtime.metadata.changing();
    cache_write(runtime, block, 1, block_cache::BlockKind::Metadata, None)
}

pub(super) fn write_blocks(
    runtime: &mut Ext2Runtime,
    block: usize,
    count: usize,
) -> Result<(), RequestError> {
    cache_write(runtime, block, count, block_cache::BlockKind::Data, None)
}

pub(super) fn overwrite_file_blocks(
    runtime: &mut Ext2Runtime,
    inode: u32,
    block: usize,
    count: usize,
) -> Result<(), RequestError> {
    let owner = if writeback::file_sync_enabled() {
        NonZeroU32::new(inode)
    } else {
        None
    };
    cache_write(runtime, block, count, block_cache::BlockKind::Data, owner)
}

pub(super) fn initialize_file_block(
    runtime: &mut Ext2Runtime, block: usize, inode: u32, logical: usize,
) -> Result<(), RequestError> {
    initialize_file_blocks(runtime, block, 1, inode, logical)
}

pub(super) fn initialize_file_blocks(
    runtime: &mut Ext2Runtime, block: usize, count: usize, inode: u32, logical: usize,
) -> Result<(), RequestError> {
    reserve_write(runtime, block, count)?;
    let source = unsafe {
        core::slice::from_raw_parts(runtime.block_shm as *const u8, count * runtime.block_size)
    };
    for (i, bytes) in source.chunks_exact(runtime.block_size).enumerate() {
        runtime.block_cache.store_initialized(block + i, inode, logical + i, bytes);
    }
    Ok(())
}

fn reserve_write(
    runtime: &mut Ext2Runtime, block: usize, count: usize,
) -> Result<(), RequestError> {
    validate_run(runtime, block, count)?;
    #[cfg(target_os = "none")]
    async_read::before_store(runtime, block, count)?;
    runtime.block_cache.check_writable()?;
    let cache = &mut runtime.block_cache;
    if !cache.has_room_for(block, count)
        && !(cache.grow_writeback() && cache.has_room_for(block, count))
    {
        // Only wait once the bounded reserve is exhausted. A completed
        // background pass may release enough space to avoid another flush.
        #[cfg(target_os = "none")]
        if async_read::async_writeback() {
            async_read::settle_background(runtime)?;
        }
        if !runtime.block_cache.has_room_for(block, count) {
            flush_blocks(runtime)?;
        }
    }
    Ok(())
}

fn cache_write(
    runtime: &mut Ext2Runtime,
    block: usize,
    count: usize,
    kind: block_cache::BlockKind,
    owner: Option<NonZeroU32>,
) -> Result<(), RequestError> {
    reserve_write(runtime, block, count)?;
    if (cfg!(test) || option_env!("NANAMI_EXT2_ASYNC_WRITEBACK") == Some("1")) && count > 1 {
        if let Some(inode) = owner {
            debug_assert_eq!(kind, block_cache::BlockKind::Data);
            let source = unsafe {
                core::slice::from_raw_parts(runtime.block_shm as *const u8, count * runtime.block_size)
            };
            runtime.block_cache.store_overwrites(block, source, inode);
            return Ok(());
        }
    }
    for offset in 0..count {
        let source = unsafe {
            core::slice::from_raw_parts(
                (runtime.block_shm + offset * runtime.block_size) as *const u8,
                runtime.block_size,
            )
        };
        runtime
            .block_cache
            .store_tagged(block + offset, source, Some(kind), owner);
    }
    Ok(())
}

pub(super) fn flush_blocks(runtime: &mut Ext2Runtime) -> Result<(), RequestError> {
    #[cfg(target_os = "none")]
    if async_read::async_writeback() {
        async_read::settle_background(runtime)?;
    }
    let scratch = unsafe {
        core::slice::from_raw_parts_mut(runtime.block_shm as *mut u8, runtime.block_shm_size)
    };
    runtime.block_cache.flush(runtime.block_port, scratch, runtime.device_blocks_per_block)
}
