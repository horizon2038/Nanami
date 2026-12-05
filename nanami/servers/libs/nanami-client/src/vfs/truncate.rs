use super::{VFS_REQUEST_FALLOCATE, VFS_REQUEST_FTRUNCATE};
use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};

pub fn vfs_ftruncate(port: Word, handle: Word, length: Word) -> Result<(), RequestError> {
    let (status, _, _) = call_port(port, VFS_REQUEST_FTRUNCATE, handle, length, 0, 0, 3)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}

pub fn vfs_fallocate(
    port: Word,
    handle: Word,
    offset: Word,
    length: Word,
    flags: Word,
) -> Result<(), RequestError> {
    let (status, _, _) = call_port(
        port,
        VFS_REQUEST_FALLOCATE,
        handle,
        offset,
        length,
        flags,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}
