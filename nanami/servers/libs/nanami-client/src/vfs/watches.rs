use super::watch;
use super::{PathError, VFS_PATH_RESPONSE_ERROR};
use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};

pub fn vfs_watch_attach(port: Word, notification: Word) -> Result<(Word, Word), RequestError> {
    let (status, base, bytes) = call_port(port, watch::ATTACH, notification, 0, 0, 0, 2)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((base, bytes))
}
pub fn vfs_watch_add(
    port: Word,
    offset: Word,
    bytes: Word,
    cookie: Word,
    mask: u32,
) -> Result<(Word, bool), PathError> {
    let (status, cookie, exists) =
        call_port(port, watch::ADD, offset, bytes, cookie, mask as Word, 5)
            .map_err(PathError::Transport)?;
    if status == VFS_PATH_RESPONSE_ERROR {
        return Err(PathError::Filesystem(cookie));
    }
    if status != OS_RESPONSE_OK {
        return Err(PathError::Transport(RequestError::Status(status)));
    }
    Ok((cookie, exists != 0))
}
pub fn vfs_watch_remove(port: Word, cookie: Word) -> Result<(), RequestError> {
    let (status, _, _) = call_port(port, watch::REMOVE, cookie, 0, 0, 0, 2)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}
