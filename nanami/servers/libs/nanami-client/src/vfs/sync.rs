use super::{VFS_REQUEST_FSYNC, VFS_REQUEST_SYNC};
use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};

/// Write StorageStatus at offset zero of this client's attached shared memory.
/// This is a read-only query and never clears or retries a recorded failure.
pub fn vfs_storage_status(port: Word) -> Result<(), RequestError> {
    vfs_storage_status_with_owner(port).map(|_| ())
}

/// Return the failed overwrite's inode, or zero if attribution is ambiguous.
pub fn vfs_storage_status_with_owner(port: Word) -> Result<Word, RequestError> {
    let (status, bytes, owner) = call_port(
        port, super::VFS_REQUEST_CONTROL, super::VFS_CONTROL_STORAGE_STATUS, 0, 0, 0, 2,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if bytes != core::mem::size_of::<super::StorageStatus>() {
        return Err(RequestError::Protocol);
    }
    Ok(owner)
}

pub fn vfs_fsync(port: Word, handle: Word) -> Result<(), RequestError> {
    synchronize(port, VFS_REQUEST_FSYNC, handle)
}

pub fn vfs_sync(port: Word) -> Result<(), RequestError> {
    synchronize(port, VFS_REQUEST_SYNC, 0)
}

pub fn vfs_sync_range(port: Word, handle: Word, offset: Word, bytes: Word, flags: Word)
    -> Result<(), RequestError>
{
    let (status, _, _) = call_port(port, super::VFS_REQUEST_SYNC_RANGE, handle, offset, bytes, flags, 5)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}

/// Power-manager only: synchronize the device and reject further mutations.
pub fn vfs_freeze(port: Word) -> Result<(), RequestError> {
    synchronize(port, super::VFS_REQUEST_FREEZE, 0)
}

/// Undo a freeze when a power transition fails.
pub fn vfs_thaw(port: Word) -> Result<(), RequestError> {
    synchronize(port, super::VFS_REQUEST_THAW, 0)
}

fn synchronize(port: Word, code: Word, handle: Word) -> Result<(), RequestError> {
    let (status, _, _) = call_port(port, code, handle, 0, 0, 0, 2)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}
