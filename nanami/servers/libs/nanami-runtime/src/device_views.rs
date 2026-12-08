//! Optional userland device aliases. This is not a RAM-sharing request.
use crate::{call_os_port, RequestError, Word, OS_RESPONSE_OK};
use nanami_uapi::os::{OS_REQUEST_READONLY_DEVICE_VIEW, OS_READONLY_DEVICE_VIEW_MAGIC,
    OS_READONLY_DEVICE_VIEW_VERSION};

pub fn readonly_device_views_supported() -> Result<(), RequestError> {
    let (status, magic, version) = call_os_port(OS_REQUEST_READONLY_DEVICE_VIEW, 0, 0, 0, 0, 1)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if magic != OS_READONLY_DEVICE_VIEW_MAGIC || version != OS_READONLY_DEVICE_VIEW_VERSION {
        return Err(RequestError::Protocol);
    }
    Ok(())
}

/// Source is an existing native MMIO page in this caller. Target0 means this
/// caller; otherwise it must be a sealed supervised task. Requested VA0 uses
/// ordinary shared placement. Unknown replies do not prove absence: retain the
/// target for explicit cleanup/reap, never replay onto that address blindly.
pub fn request_readonly_device_view(target_pid: Word, source: Word, requested: Word)
    -> Result<Word, RequestError> {
    if source == 0 || (source | requested) & 4095 != 0
        || source.checked_add(4096).is_none()
        || requested.checked_add(4096).is_none() { return Err(RequestError::InvalidArgument); }
    let (status, actual, bytes) = call_os_port(OS_REQUEST_READONLY_DEVICE_VIEW,
        target_pid, source, requested, 0, 5)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if actual == 0 || actual & 4095 != 0 || actual.checked_add(4096).is_none()
        || bytes != 4096 || requested != 0 && actual != requested {
        return Err(RequestError::Protocol);
    }
    Ok(actual)
}
