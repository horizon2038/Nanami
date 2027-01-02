use a9n_abi::CapabilityDescriptor;

use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};

use super::constants::{
    VFS_REQUEST_READ_CURSOR, VFS_REQUEST_READ_CURSOR_GRANTED,
    VFS_REQUEST_SEEK_CURSOR, VFS_REQUEST_SEEK_CURSOR_GRANTED,
    VFS_REQUEST_FSTAT_GRANTED, VFS_REQUEST_READ_GRANTED, VFS_REQUEST_READ_VERSIONED_GRANTED,
    VFS_CONTROL_ATTACH_DELEGATED_SHARED_MEMORY, VFS_CONTROL_ATTACH_SHARED_MEMORY,
    VFS_DELEGATE_ID_SHIFT, VFS_DELEGATE_VALUE_MASK, VFS_OPEN_HANDLE_MASK, VFS_OPEN_INODE_SHIFT,
    VFS_REQUEST_CLOSE, VFS_REQUEST_CONTROL, VFS_REQUEST_CREATE, VFS_REQUEST_FSTAT,
    VFS_REQUEST_LINK, VFS_REQUEST_MKDIR, VFS_REQUEST_OPEN, VFS_REQUEST_OPEN_COMPOUND,
    VFS_REQUEST_READ, VFS_REQUEST_READ_DELEGATED, VFS_REQUEST_READ_DIR, VFS_REQUEST_REMOVE,
    VFS_REQUEST_RENAME, VFS_REQUEST_STAT, VFS_REQUEST_WRITE, VFS_REQUEST_WRITE_DELEGATED,
    VFS_REQUEST_READ_VERSIONED,
    VFS_STAT_SIZE_MASK, VFS_STAT_TYPE_SHIFT,
};

pub fn vfs_flock(
    port: CapabilityDescriptor, handle: Word, operation: Word, wake: bool,
) -> Result<bool, RequestError> {
    let (status, result, reserved) = call_port(
        port, super::VFS_REQUEST_FLOCK, handle, operation, wake as Word, 0, 4,
    )?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    match (result, reserved) {
        (0, 0) if operation != super::VFS_FLOCK_UNLOCK => Ok(false),
        (1, 0) => Ok(true),
        _ => Err(RequestError::Protocol),
    }
}

pub fn vfs_attach_cached_read(port: CapabilityDescriptor, slot: Word) -> Result<Word, RequestError> {
    let (status, view, bytes) = call_port(
        port, super::VFS_REQUEST_ATTACH_CACHED_READ, slot, 0, 0, 0, 2,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if view == 0 || view % super::VFS_CACHED_READ_PAGE != 0
        || bytes != 2 * super::VFS_CACHED_READ_PAGE || view.checked_add(bytes).is_none()
    {
        return Err(RequestError::Protocol);
    }
    Ok(view)
}

pub fn vfs_file_read_notify(port: CapabilityDescriptor, slot: Word) -> Result<Word, RequestError> {
    let (status, completion, bytes) = call_port(
        port, super::VFS_REQUEST_FILE_READ_NOTIFY, slot, 0, 0, 0, 2,
    )?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if bytes != super::VFS_FILE_READ_COMPLETION_BYTES
        || completion == 0
        || completion % bytes != 0
        || completion.checked_add(bytes).is_none()
    {
        return Err(RequestError::Protocol);
    }
    Ok(completion)
}

pub fn vfs_file_read_submit(
    port: CapabilityDescriptor, handle: Word, file_offset: Word,
    size: Word, delegate: Word, output: Word,
) -> Result<(Word, bool), RequestError> {
    if delegate == 0 || delegate > VFS_DELEGATE_VALUE_MASK || output > VFS_DELEGATE_VALUE_MASK {
        return Err(RequestError::InvalidArgument);
    }
    let window = (delegate << VFS_DELEGATE_ID_SHIFT) | output;
    let (status, ticket, ready) = call_port(
        port, super::VFS_REQUEST_FILE_READ_SUBMIT, handle, file_offset, size, window, 5,
    )?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if ticket == 0 || ready > 1 { return Err(RequestError::Protocol); }
    Ok((ticket, ready != 0))
}

pub fn vfs_file_read_collect(
    port: CapabilityDescriptor, ticket: Word,
) -> Result<Option<Word>, RequestError> {
    let (status, bytes, _) = call_port(
        port, super::VFS_REQUEST_FILE_READ_COLLECT, ticket, 0, 0, 0, 2,
    )?;
    match status {
        super::VFS_RESPONSE_READ_CHANNEL_PENDING => Ok(None),
        OS_RESPONSE_OK => Ok(Some(bytes)),
        other => Err(RequestError::Status(other)),
    }
}

/// Discover optional requests before any write. An older provider can
/// reject this query without making the status of a write ambiguous.
pub fn vfs_features(service_port: CapabilityDescriptor) -> Result<Word, RequestError> {
    let (status, features, _) = call_port(
        service_port, VFS_REQUEST_CONTROL, super::VFS_CONTROL_FEATURES, 0, 0, 0, 2,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(features)
}

pub fn vfs_attach_shared_memory(
    service_port: CapabilityDescriptor,
    size_bytes: Word,
) -> Result<(Word, Word), RequestError> {
    attach_memory(service_port, VFS_CONTROL_ATTACH_SHARED_MEMORY, size_bytes)
}

/// Only after negotiating VFS_FEATURE_METADATA_REVISION. The caller
/// owns the control prefix and must leave the trailing page untouched.
pub fn vfs_attach_tracked_memory(
    service_port: CapabilityDescriptor, size_bytes: Word,
) -> Result<(Word, Word), RequestError> {
    let page = super::VFS_METADATA_PAGE;
    if size_bytes == 0 || size_bytes % page != 0 || size_bytes.checked_add(page).is_none() {
        return Err(RequestError::InvalidArgument);
    }
    let (base, size) = attach_memory(service_port, super::VFS_CONTROL_ATTACH_TRACKED_MEMORY, size_bytes)?;
    if base == 0 || base % page != 0 || size != size_bytes || base.checked_add(size + page).is_none() {
        return Err(RequestError::Protocol);
    }
    Ok((base, size))
}

fn attach_memory(
    service_port: CapabilityDescriptor, operation: Word, size_bytes: Word,
) -> Result<(Word, Word), RequestError> {
    let (status, local_vaddr, mapped_size) = call_port(
        service_port,
        VFS_REQUEST_CONTROL,
        operation,
        size_bytes,
        0,
        0,
        3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((local_vaddr, mapped_size))
}

pub fn vfs_attach_delegated_shared_memory(
    service_port: CapabilityDescriptor,
    peer_pid: Word,
    size_bytes: Word,
) -> Result<(Word, Word, Word), RequestError> {
    let (status, peer_vaddr, packed) = call_port(
        service_port,
        VFS_REQUEST_CONTROL,
        VFS_CONTROL_ATTACH_DELEGATED_SHARED_MEMORY,
        peer_pid,
        size_bytes,
        0,
        4,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    let mapped_size = packed & VFS_DELEGATE_VALUE_MASK;
    let delegate_id = packed >> VFS_DELEGATE_ID_SHIFT;
    Ok((peer_vaddr, mapped_size, delegate_id))
}

pub fn vfs_open(
    service_port: CapabilityDescriptor,
    path_offset: Word,
    path_len: Word,
) -> Result<Word, RequestError> {
    let (status, handle, _) = call_port(
        service_port,
        VFS_REQUEST_OPEN,
        path_offset,
        path_len,
        0,
        0,
        3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(handle)
}

pub fn vfs_open_compound(
    service_port: CapabilityDescriptor,
    path_offset: Word,
    path_len: Word,
    flags: Word,
) -> Result<(Word, Word, Word, Word), RequestError> {
    vfs_open_compound_mode(service_port, path_offset, path_len, flags, 0)
}

pub fn vfs_open_compound_mode(
    service_port: CapabilityDescriptor,
    path_offset: Word,
    path_len: Word,
    flags: Word,
    mode: Word,
) -> Result<(Word, Word, Word, Word), RequestError> {
    let (status, opened, metadata) = call_port(
        service_port,
        VFS_REQUEST_OPEN_COMPOUND,
        path_offset,
        path_len,
        flags,
        mode,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    let handle = opened & VFS_OPEN_HANDLE_MASK;
    let inode = opened >> VFS_OPEN_INODE_SHIFT;
    let (_, size, kind) = decode_stat(inode, metadata);
    Ok((handle, inode, size, kind))
}

pub fn vfs_read(
    service_port: CapabilityDescriptor,
    handle: Word,
    file_offset: Word,
    len: Word,
    out_offset: Word,
) -> Result<Word, RequestError> {
    let (status, bytes, _) = call_port(
        service_port,
        VFS_REQUEST_READ,
        handle,
        file_offset,
        len,
        out_offset,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(bytes)
}

pub fn vfs_read_delegated(
    service_port: CapabilityDescriptor,
    handle: Word,
    file_offset: Word,
    len: Word,
    delegate_id: Word,
    out_offset: Word,
) -> Result<Word, RequestError> {
    if delegate_id == 0 { return Err(RequestError::InvalidArgument); }
    vfs_read_with_revision(
        service_port, handle, file_offset, len, delegate_id, out_offset, false,
    ).map(|r| r.0)
}

/// A nonzero revision is useful only with VFS_FEATURE_READ_REVISION and
/// the caller's own tracked attachment. The ordinary result is unchanged.
pub fn vfs_read_with_revision(
    port: CapabilityDescriptor, handle: Word, offset: Word, bytes: Word,
    delegate: Word, output: Word, stream: bool,
) -> Result<(Word, Word), RequestError> {
    let code = if stream { super::VFS_REQUEST_READ_STREAM }
        else if delegate != 0 { VFS_REQUEST_READ_DELEGATED }
        else { VFS_REQUEST_READ };
    owner_read(port, code, handle, offset, bytes, delegate, output)
}

pub fn vfs_write(
    service_port: CapabilityDescriptor,
    handle: Word,
    file_offset: Word,
    len: Word,
    input_offset: Word,
) -> Result<Word, RequestError> {
    let (status, bytes, _) = call_port(
        service_port,
        VFS_REQUEST_WRITE,
        handle,
        file_offset,
        len,
        input_offset,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(bytes)
}

pub fn vfs_read_versioned(
    service_port: CapabilityDescriptor, handle: Word, identity: Word, size: Word, delegate_id: Word,
) -> Result<(Word, Word), RequestError> {
    if delegate_id == 0 || delegate_id > VFS_DELEGATE_VALUE_MASK {
        return Err(RequestError::InvalidArgument);
    }
    let (status, bytes, verified) = call_port(
        service_port, VFS_REQUEST_READ_VERSIONED, handle, identity, size,
        delegate_id << VFS_DELEGATE_ID_SHIFT, 5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((bytes, verified))
}

fn delegated_input(delegate_id: Word, input_offset: Word) -> Result<Word, RequestError> {
    if delegate_id == 0
        || delegate_id > VFS_DELEGATE_VALUE_MASK
        || input_offset > VFS_DELEGATE_VALUE_MASK
    {
        return Err(RequestError::InvalidArgument);
    }
    Ok((delegate_id << VFS_DELEGATE_ID_SHIFT) | input_offset)
}

/// Select EOF and append in one filesystem request. The returned end
/// belongs to this write even if another description appends immediately.
pub fn vfs_append(
    service_port: CapabilityDescriptor,
    handle: Word,
    len: Word,
    input_offset: Word,
    delegate_id: Option<Word>,
) -> Result<(Word, Word), RequestError> {
    let (code, source) = match delegate_id {
        Some(id) => (super::VFS_REQUEST_APPEND_DELEGATED, delegated_input(id, input_offset)?),
        None => (super::VFS_REQUEST_APPEND, input_offset),
    };
    let (status, bytes, end) = call_port(service_port, code, handle, 0, len, source, 5)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if bytes > len || end < bytes || end > VFS_STAT_SIZE_MASK {
        return Err(RequestError::Protocol);
    }
    Ok((bytes, end))
}

/// The owner keeps the file handle; the delegated peer supplies the data buffer.
pub fn vfs_write_delegated(
    service_port: CapabilityDescriptor,
    handle: Word,
    file_offset: Word,
    len: Word,
    delegate_id: Word,
    input_offset: Word,
) -> Result<Word, RequestError> {
    let source = delegated_input(delegate_id, input_offset)?;
    let (status, bytes, _) = call_port(
        service_port,
        VFS_REQUEST_WRITE_DELEGATED,
        handle,
        file_offset,
        len,
        source,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(bytes)
}

pub fn vfs_create(
    service_port: CapabilityDescriptor,
    path_offset: Word,
    path_len: Word,
) -> Result<Word, RequestError> {
    vfs_create_node(service_port, path_offset, path_len, 0)
}

pub fn vfs_create_node(
    service_port: CapabilityDescriptor,
    path_offset: Word,
    path_len: Word,
    kind: Word,
) -> Result<Word, RequestError> {
    vfs_create_node_mode(service_port, path_offset, path_len, kind, 0)
}

pub fn vfs_create_node_mode(
    service_port: CapabilityDescriptor,
    path_offset: Word,
    path_len: Word,
    kind: Word,
    mode: Word,
) -> Result<Word, RequestError> {
    let (status, inode, _) = call_port(
        service_port,
        VFS_REQUEST_CREATE,
        path_offset,
        path_len,
        kind,
        mode,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(inode)
}

pub fn vfs_mkdir(
    service_port: CapabilityDescriptor,
    path_offset: Word,
    path_len: Word,
) -> Result<Word, RequestError> {
    vfs_mkdir_mode(service_port, path_offset, path_len, 0)
}

pub fn vfs_mkdir_mode(
    service_port: CapabilityDescriptor,
    path_offset: Word,
    path_len: Word,
    mode: Word,
) -> Result<Word, RequestError> {
    let (status, inode, _) = call_port(
        service_port,
        VFS_REQUEST_MKDIR,
        path_offset,
        path_len,
        0,
        mode,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(inode)
}

pub fn vfs_remove(
    service_port: CapabilityDescriptor,
    path_offset: Word,
    path_len: Word,
) -> Result<(), RequestError> {
    let (status, _, _) = call_port(
        service_port,
        VFS_REQUEST_REMOVE,
        path_offset,
        path_len,
        0,
        0,
        3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}

pub fn vfs_link(
    service_port: CapabilityDescriptor,
    old_path_offset: Word,
    old_path_len: Word,
    new_path_offset: Word,
    new_path_len: Word,
) -> Result<(), RequestError> {
    let (status, _, _) = call_port(
        service_port,
        VFS_REQUEST_LINK,
        old_path_offset,
        old_path_len,
        new_path_offset,
        new_path_len,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}

pub fn vfs_rename(
    service_port: CapabilityDescriptor,
    old_path_offset: Word,
    old_path_len: Word,
    new_path_offset: Word,
    new_path_len: Word,
) -> Result<(), RequestError> {
    let (status, _, _) = call_port(
        service_port,
        VFS_REQUEST_RENAME,
        old_path_offset,
        old_path_len,
        new_path_offset,
        new_path_len,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}

pub fn vfs_stat(
    service_port: CapabilityDescriptor,
    path_offset: Word,
    path_len: Word,
) -> Result<(Word, Word, Word), RequestError> {
    vfs_stat_flags(service_port, path_offset, path_len, 0)
}

/// INCLUDE_MODE packs the persisted mode into the high 32 bits of inode.
pub fn vfs_stat_flags(
    service_port: CapabilityDescriptor,
    path_offset: Word,
    path_len: Word,
    flags: Word,
) -> Result<(Word, Word, Word), RequestError> {
    let (status, inode, metadata) = call_port(
        service_port,
        VFS_REQUEST_STAT,
        path_offset,
        path_len,
        flags,
        0,
        4,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(decode_stat(inode, metadata))
}

pub fn vfs_fstat(
    service_port: CapabilityDescriptor,
    handle: Word,
) -> Result<(Word, Word, Word), RequestError> {
    vfs_fstat_flags(service_port, handle, 0)
}

/// INCLUDE_MODE packs the persisted mode into the high 32 bits of inode.
pub fn vfs_fstat_flags(
    service_port: CapabilityDescriptor,
    handle: Word,
    flags: Word,
) -> Result<(Word, Word, Word), RequestError> {
    let (status, inode, metadata) =
        call_port(service_port, VFS_REQUEST_FSTAT, handle, flags, 0, 0, 3)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(decode_stat(inode, metadata))
}

pub fn vfs_fstat_granted(port: CapabilityDescriptor, grant: Word, flags: Word) -> Result<(Word, Word, Word), RequestError> {
    let (status, inode, metadata) = call_port(port, VFS_REQUEST_FSTAT_GRANTED, grant, flags, 0, 0, 3)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    Ok(decode_stat(inode, metadata))
}

pub fn vfs_pread_granted(port: CapabilityDescriptor, grant: Word, offset: Word, bytes: Word, output: Word) -> Result<Word, RequestError> {
    let (status, read, _) = call_port(port, VFS_REQUEST_READ_GRANTED, grant, offset, bytes, output, 5)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    Ok(read)
}

pub fn vfs_read_versioned_granted(port: CapabilityDescriptor, grant: Word, identity: Word, bytes: Word) -> Result<(Word, Word), RequestError> {
    let (status, read, verified) = call_port(port, VFS_REQUEST_READ_VERSIONED_GRANTED, grant, identity, bytes, 0, 5)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    Ok((read, verified))
}

pub fn vfs_read_stream(
    port: CapabilityDescriptor, handle: Word, offset: Word, bytes: Word, delegate: Word, output: Word,
) -> Result<Word, RequestError> {
    owner_read(port, super::VFS_REQUEST_READ_STREAM, handle, offset, bytes, delegate, output).map(|r| r.0)
}

pub fn vfs_read_cursor(port: CapabilityDescriptor, handle: Word, bytes: Word, delegate: Word, output: Word) -> Result<Word, RequestError> {
    owner_read(port, VFS_REQUEST_READ_CURSOR, handle, 0, bytes, delegate, output).map(|r| r.0)
}

fn owner_read(
    port: CapabilityDescriptor, code: Word, handle: Word, offset: Word, bytes: Word, delegate: Word, output: Word,
) -> Result<(Word, Word), RequestError> {
    if delegate > VFS_DELEGATE_VALUE_MASK || output > VFS_DELEGATE_VALUE_MASK {
        return Err(RequestError::InvalidArgument);
    }
    let destination = (delegate << VFS_DELEGATE_ID_SHIFT) | output;
    read_reply(port, code, handle, offset, bytes, destination)
}

pub fn vfs_read_cursor_granted(port: CapabilityDescriptor, grant: Word, bytes: Word, output: Word) -> Result<Word, RequestError> {
    read_reply(port, VFS_REQUEST_READ_CURSOR_GRANTED, grant, 0, bytes, output).map(|r| r.0)
}

fn read_reply(
    port: CapabilityDescriptor, code: Word, handle: Word, offset: Word, bytes: Word, output: Word,
) -> Result<(Word, Word), RequestError> {
    let (status, read, revision) = call_port(port, code, handle, offset, bytes, output, 5)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if read > bytes { return Err(RequestError::Protocol); }
    Ok((read, revision))
}

pub fn vfs_seek_cursor(port: CapabilityDescriptor, handle: Word, offset: Word, whence: Word) -> Result<Word, RequestError> {
    cursor_seek(port, VFS_REQUEST_SEEK_CURSOR, handle, offset, whence)
}

pub fn vfs_seek_cursor_granted(port: CapabilityDescriptor, grant: Word, offset: Word, whence: Word) -> Result<Word, RequestError> {
    cursor_seek(port, VFS_REQUEST_SEEK_CURSOR_GRANTED, grant, offset, whence)
}

fn cursor_seek(port: CapabilityDescriptor, code: Word, handle: Word, offset: Word, whence: Word) -> Result<Word, RequestError> {
    let (status, position, _) = call_port(port, code, handle, offset, whence, 0, 4)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    Ok(position)
}

pub fn vfs_read_dir(
    service_port: CapabilityDescriptor,
    handle: Word,
    start_index: Word,
    max_entries: Word,
    out_offset: Word,
) -> Result<(Word, Word), RequestError> {
    let (status, entries, next_index) = call_port(
        service_port,
        VFS_REQUEST_READ_DIR,
        handle,
        start_index,
        max_entries,
        out_offset,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((entries, next_index))
}

fn decode_stat(inode: Word, metadata: Word) -> (Word, Word, Word) {
    let size = metadata & VFS_STAT_SIZE_MASK;
    let kind = metadata >> VFS_STAT_TYPE_SHIFT;
    (inode, size, kind)
}

pub fn vfs_close(service_port: CapabilityDescriptor, handle: Word) -> Result<(), RequestError> {
    let (status, _, _) = call_port(service_port, VFS_REQUEST_CLOSE, handle, 0, 0, 0, 2)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}

/// The owner must retain the handle until reclaim. The peer can only
/// read and seek through the grant, using its own attached VFS buffer.
pub fn vfs_lend_read_cursor(
    port: CapabilityDescriptor, handle: Word, peer: Word, offset: Word,
) -> Result<Word, RequestError> {
    if peer == 0 || offset > isize::MAX as Word { return Err(RequestError::InvalidArgument); }
    let (status, token, reserved) =
        call_port(port, super::VFS_REQUEST_LEND_READ_CURSOR, handle, peer, offset, 0, 4)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if token == 0 || reserved != 0 { return Err(RequestError::Protocol); }
    Ok(token)
}

pub fn vfs_reclaim_read_cursor(
    port: CapabilityDescriptor, handle: Word, token: Word,
) -> Result<Word, RequestError> {
    if token == 0 { return Err(RequestError::InvalidArgument); }
    let (status, offset, reserved) =
        call_port(port, super::VFS_REQUEST_RECLAIM_READ_CURSOR, handle, token, 0, 0, 3)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if offset > isize::MAX as Word || reserved != 0 { return Err(RequestError::Protocol); }
    Ok(offset)
}

/// Populate FilesystemStats at offset zero of the calling session's control window.
pub fn vfs_fstatfs(port: CapabilityDescriptor, handle: Word) -> Result<(), RequestError> {
    let (status, _, _) = call_port(port, super::VFS_REQUEST_FSTATFS, handle, 0, 0, 0, 2)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FilePage {
    Read,
    Unmap,
    Scratch,
    Write { observed_size: Word },
}

/// Page aliases are always returned to the authenticated handle owner.
pub fn vfs_file_page(
    port: CapabilityDescriptor, handle: Word, offset: Word, operation: FilePage,
) -> Result<Word, RequestError> {
    let (code, size, words) = match operation {
        FilePage::Read => (super::VFS_REQUEST_MAP_READ_PAGE, 0, 4),
        FilePage::Unmap => (super::VFS_REQUEST_UNMAP_READ_PAGE, 0, 4),
        FilePage::Scratch => (super::VFS_REQUEST_MAP_SCRATCH_PAGE, 0, 4),
        FilePage::Write { observed_size } => (super::VFS_REQUEST_MAP_WRITE_PAGE, observed_size, 5),
    };
    let (status, address, _) = call_port(port, code, handle, offset, 0, size, words)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if operation != FilePage::Unmap && (address == 0 || address & 4095 != 0) {
        return Err(RequestError::Protocol);
    }
    Ok(address)
}
