//! Read-only, supervisor-owned empty-range proof. No guest memory is touched.
use super::{call_os_port, RequestError, Word, OS_MEMORY_RESIDENCY_FRESH_RANGE,
    OS_MEMORY_RESIDENCY_PAGES, OS_REQUEST_PROCESS_MEMORY_RESIDENCY, OS_RESPONSE_OK,
    OS_MEMORY_FRESH_RANGE_MAGIC, OS_MEMORY_FRESH_RANGE_VERSION, OS_MEMORY_FRESH_RANGE_REPLY_TAG};

/// Query once per native supervisor lifetime before using the optional mode.
/// Older Alpha servers reject it; a malformed success is not support.
pub fn request_process_memory_fresh_supported() -> Result<bool, RequestError> {
    let (status, magic, version) = call_os_port(OS_REQUEST_PROCESS_MEMORY_RESIDENCY,
        0, 0, 0, OS_MEMORY_RESIDENCY_FRESH_RANGE, 5)?;
    if status != OS_RESPONSE_OK {
        return Ok(false);
    }
    if magic != OS_MEMORY_FRESH_RANGE_MAGIC || version != OS_MEMORY_FRESH_RANGE_VERSION {
        return Err(RequestError::Protocol);
    }
    Ok(true)
}

/// Read-only absence proof, not merely an absent PTE/Frame. Hold the target's
/// VM barrier across this query and any dependent initialized construction.
/// A rejected/lost/malformed reply proves nothing and must not become true.
pub fn request_process_memory_fresh_range(pid: Word, base: Word, pages: usize)
    -> Result<bool, RequestError>
{
    if pid == 0 || base == 0 || base & 4095 != 0 || pages == 0
        || pages > OS_MEMORY_RESIDENCY_PAGES || base.checked_add(pages * 4096).is_none()
    {
        return Err(RequestError::InvalidArgument);
    }
    let (status, occupied, count) = call_os_port(OS_REQUEST_PROCESS_MEMORY_RESIDENCY,
        pid, base, pages, OS_MEMORY_RESIDENCY_FRESH_RANGE, 5)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if occupied > 1 || count != (OS_MEMORY_FRESH_RANGE_REPLY_TAG | pages) {
        return Err(RequestError::Protocol);
    }
    Ok(occupied == 0)
}
