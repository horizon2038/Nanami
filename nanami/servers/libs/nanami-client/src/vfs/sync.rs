use super::{VFS_REQUEST_FSYNC, VFS_REQUEST_SYNC};
use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};

/// Write StorageStatus at offset zero of this client's attached shared memory.
/// This is a read-only query and never clears or retries a recorded failure.
pub fn vfs_storage_status(port: Word) -> Result<(), RequestError> {
    let (status, bytes, _) = call_port(
        port, super::VFS_REQUEST_CONTROL, super::VFS_CONTROL_STORAGE_STATUS, 0, 0, 0, 2,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if bytes != core::mem::size_of::<super::StorageStatus>() {
        return Err(RequestError::Protocol);
    }
    Ok(())
}

pub fn vfs_fsync(port: Word, handle: Word) -> Result<(), RequestError> {
    synchronize(port, VFS_REQUEST_FSYNC, handle)
}

pub fn vfs_file_sync_notify(port: Word, slot: Word) -> Result<(), RequestError> {
    synchronize(port, super::VFS_REQUEST_FILE_SYNC_NOTIFY, slot)
}

/// Zero means that there is no outstanding writeback. Never resubmit on
/// transport failure, since the VFS may already have issued the writes.
pub fn vfs_file_sync_submit(port: Word, handle: Word) -> Result<Word, RequestError> {
    let (status, ticket, reserved) =
        call_port(port, super::VFS_REQUEST_FILE_SYNC_SUBMIT, handle, 0, 0, 0, 2)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if reserved != 0 {
        return Err(RequestError::Protocol);
    }
    Ok(ticket)
}

pub fn vfs_file_sync_collect(port: Word, ticket: Word) -> Result<bool, RequestError> {
    if ticket == 0 {
        return Err(RequestError::Protocol);
    }
    let (status, echoed, reserved) =
        call_port(port, super::VFS_REQUEST_FILE_SYNC_COLLECT, ticket, 0, 0, 0, 2)?;
    match status {
        OS_RESPONSE_OK | super::VFS_RESPONSE_FILE_SYNC_PENDING => {
            if echoed != ticket || reserved != 0 {
                return Err(RequestError::Protocol);
            }
            Ok(status == OS_RESPONSE_OK)
        }
        other => Err(RequestError::Status(other)),
    }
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
