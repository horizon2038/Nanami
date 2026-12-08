//! Ordered supervised release batches; preserve scalar ownership and failure order.
use super::{call_os_port, RequestError, Word};
use nanami_uapi::os::{OS_MAPPING_RELEASE_PAGES_MAGIC, OS_MAPPING_RELEASE_PAGES_MAX,
    OS_MAPPING_RELEASE_PAGES_VERSION, OS_REQUEST_PROCESS_MAPPING_RELEASE_PAGES,
    OS_RESPONSE_INVALID_ARGUMENT, OS_RESPONSE_OK};

/// Only the old unsupported-request response permits scalar fallback. This
/// query is read-only; never negotiate by retrying an actual failed release.
pub fn request_process_mapping_release_pages_supported() -> Result<bool, RequestError> {
    let (status, magic, version) = call_os_port(
        OS_REQUEST_PROCESS_MAPPING_RELEASE_PAGES, 0, 0, 0, 0, 5,
    )?;
    match status {
        OS_RESPONSE_OK => {
            if magic != OS_MAPPING_RELEASE_PAGES_MAGIC || version != OS_MAPPING_RELEASE_PAGES_VERSION {
                return Err(RequestError::Protocol);
            }
            Ok(true)
        }
        OS_RESPONSE_INVALID_ARGUMENT => Ok(false),
        _ => Err(RequestError::Status(status)),
    }
}

/// `completed` entries are confirmed released; failure belongs to the next
/// page, which may be uncertain. No later page was attempted. On a transport
/// or malformed reply retain all requested ownership/metadata until retry.
pub fn request_process_mapping_release_pages(
    pid: Word, base: Word, count: usize,
) -> Result<(Word, Word), RequestError> {
    if pid == 0 || base == 0 || base & 4095 != 0 || count == 0
        || count > OS_MAPPING_RELEASE_PAGES_MAX || base.checked_add(count * 4096).is_none()
    {
        return Err(RequestError::InvalidArgument);
    }
    let (status, completed, failure) = call_os_port(
        OS_REQUEST_PROCESS_MAPPING_RELEASE_PAGES, pid, base, count, 0, 5,
    )?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if completed > count || (completed == count) != (failure == 0) {
        return Err(RequestError::Protocol);
    }
    Ok((completed, failure))
}
