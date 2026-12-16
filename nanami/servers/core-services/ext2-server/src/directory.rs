//! Continuation positions are a cache, never a new externally visible cookie.
use super::*;

#[cfg(test)]
static NAME_ZERO_BYTES: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
pub(super) fn take_name_zero_bytes() -> usize {
    NAME_ZERO_BYTES.swap(0, core::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone, Copy)]
struct Cursor {
    inode: u32,
    generation: u64,
    index: usize,
    block: usize,
    offset: usize,
}
impl Cursor {
    const EMPTY: Self = Self {
        inode: 0,
        generation: 0,
        index: 0,
        block: 0,
        offset: 0,
    };
}

pub(super) struct Cursors {
    generation: u64,
    entries: alloc::vec::Vec<Cursor>,
}
impl Cursors {
    pub(super) fn ensure_slot(&mut self, index: usize) -> Option<()> {
        if self.entries.len() <= index {
            self.entries.try_reserve(index + 1 - self.entries.len()).ok()?;
            self.entries.resize(index + 1, Cursor::EMPTY);
        }
        Some(())
    }

    pub(super) fn new() -> Self {
        Self {
            generation: 1,
            entries: alloc::vec![Cursor::EMPTY; 2],
        }
    }
}

pub(super) fn invalidate(runtime: &mut Ext2Runtime) {
    runtime.root_path.invalidate();
    runtime.resolved_paths.invalidate();
    let cursors = &mut runtime.directory_cursors;
    if let Some(next) = cursors.generation.checked_add(1) {
        cursors.generation = next;
    } else {
        cursors.entries.fill(Cursor::EMPTY);
        cursors.generation = 1;
    }
}

pub(super) fn read_directory(
    runtime: &mut Ext2Runtime,
    session: ClientSession,
    inode: Ext2Inode,
    start_index: usize,
    max_entries: usize,
    out_offset: usize,
    handle: usize,
) -> Result<(usize, usize), Word> {
    let record_bytes = nanami_client::vfs::VFS_DIRECTORY_ENTRY_RECORD_BYTES;
    let max_by_buffer = if out_offset <= session.shm_size as usize {
        (session.shm_size as usize - out_offset) / record_bytes
    } else {
        0
    };
    let limit_entries = min(max_entries, max_by_buffer);
    if limit_entries == 0 {
        return Ok((0, 0));
    }
    let inode_no = runtime.handles[handle].inode;
    let generation = runtime.directory_cursors.generation;
    let cached = runtime.directory_cursors.entries[handle];
    let mut cursor = if start_index != 0
        && cached.inode == inode_no
        && cached.generation == generation
        && cached.index == start_index
    {
        cached
    } else {
        Cursor {
            inode: inode_no,
            generation,
            ..Cursor::EMPTY
        }
    };
    let mut written = 0usize;
    while cursor.block < max_file_blocks(runtime) && written < limit_entries {
        let block_file_offset = cursor.block * runtime.block_size;
        if block_file_offset >= inode.size as usize {
            break;
        }
        let block = get_data_block(runtime, &inode, cursor.block)
            .map_err(|_| nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
        if block == 0 {
            break;
        }
        validate_run(runtime, block as usize, 1)
            .map_err(|_| nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
        let block_limit = min(runtime.block_size, inode.size as usize - block_file_offset);
        let output = session.shm_local as usize + out_offset;
        if let Some(bytes) = runtime.block_cache.load_slice(block as usize, 0, block_limit) {
            // The cache borrow outlives parsing/name serialization; the helper
            // cannot perform metadata I/O or evict the entry behind name_ptr.
            emit_block(bytes, &mut cursor, start_index, limit_entries, &mut written, output)?;
        } else {
            read_block(runtime, block as usize)
                .map_err(|_| nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
            // The successful full-block read backs this bounded EOF prefix.
            let bytes = unsafe { core::slice::from_raw_parts(runtime.block_shm as *const u8, block_limit) };
            emit_block(bytes, &mut cursor, start_index, limit_entries, &mut written, output)?;
        }
        if cursor.offset == block_limit {
            cursor.block += 1;
            cursor.offset = 0;
        }
    }
    runtime.directory_cursors.entries[handle] = cursor;
    Ok((written, cursor.index))
}

fn emit_block(
    bytes: &[u8], cursor: &mut Cursor, start_index: usize, limit_entries: usize,
    written: &mut usize, output: usize,
) -> Result<(), Word> {
    let record_bytes = nanami_client::vfs::VFS_DIRECTORY_ENTRY_RECORD_BYTES;
    while cursor.offset < bytes.len() && *written < limit_entries {
        let Some(entry) = parse_directory_entry(
            bytes.as_ptr() as usize + cursor.offset, bytes.len() - cursor.offset,
        ) else {
            return Err(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR);
        };
        if entry.inode != 0 {
            if cursor.index >= start_index {
                unsafe { write_vfs_dirent((output + *written * record_bytes) as *mut u8, entry); }
                *written += 1;
            }
            cursor.index += 1;
        }
        cursor.offset += entry.record_len;
    }
    Ok(())
}

pub(super) fn parse_directory_entry(addr: usize, available: usize) -> Option<Ext2DirectoryEntry> {
    if available < 8 {
        return None;
    }
    let record_len = r16(addr + 4) as usize;
    let name_len = unsafe { *((addr + 6) as *const u8) as usize };
    let file_type = unsafe { *((addr + 7) as *const u8) };
    if record_len < 8
        || record_len > available
        || name_len > EXT2_NAME_LEN_MAX
        || 8 + name_len > record_len
    {
        return None;
    }
    Some(Ext2DirectoryEntry {
        inode: r32(addr + 0),
        record_len,
        name_len,
        file_type,
        name_ptr: (addr + 8) as *const u8,
    })
}

pub(super) unsafe fn write_vfs_dirent(dst: *mut u8, entry: Ext2DirectoryEntry) {
    write_word(
        dst.add(nanami_client::vfs::VFS_DIRECTORY_ENTRY_INODE_OFFSET),
        entry.inode as Word,
    );
    write_word(
        dst.add(nanami_client::vfs::VFS_DIRECTORY_ENTRY_TYPE_OFFSET),
        ext2_dirent_file_type_to_vfs(entry.file_type),
    );
    write_word(
        dst.add(nanami_client::vfs::VFS_DIRECTORY_ENTRY_NAME_LEN_OFFSET),
        entry.name_len as Word,
    );
    write_word(
        dst.add(nanami_client::vfs::VFS_DIRECTORY_ENTRY_RECORD_LEN_OFFSET),
        nanami_client::vfs::VFS_DIRECTORY_ENTRY_RECORD_BYTES as Word,
    );
    let name_bytes = min(entry.name_len, nanami_client::vfs::VFS_DIRECTORY_ENTRY_NAME_BYTES);
    let tail_bytes = nanami_client::vfs::VFS_DIRECTORY_ENTRY_NAME_BYTES - name_bytes;
    #[cfg(test)]
    NAME_ZERO_BYTES.fetch_add(
        tail_bytes,
        core::sync::atomic::Ordering::Relaxed,
    );
    ptr::write_bytes(
        dst.add(nanami_client::vfs::VFS_DIRECTORY_ENTRY_NAME_OFFSET + name_bytes),
        0,
        tail_bytes,
    );
    ptr::copy_nonoverlapping(
        entry.name_ptr,
        dst.add(nanami_client::vfs::VFS_DIRECTORY_ENTRY_NAME_OFFSET),
        name_bytes,
    );
}
