//! Bounded SHARE requests, with the ordinary one-page ownership/failure rules.
use super::{call_os_port, RequestError, Word};
use nanami_uapi::os::{
    OS_MAPPING_SHARE_PAGES_MAGIC, OS_MAPPING_SHARE_PAGES_MAX, OS_MAPPING_SHARE_PAGES_VERSION,
    OS_REQUEST_MAPPING_SHARE_PAGES, OS_REQUEST_MAPPING_SHARE_PAGES_PROTECTED,
    OS_RESPONSE_INVALID_ARGUMENT, OS_RESPONSE_OK,
};

/// Read-only negotiation. Only an old service's unsupported-header response
/// permits scalar fallback; malformed/fatal/transport responses are not probes.
pub fn request_mapping_share_pages_supported() -> Result<bool, RequestError> {
    supported(OS_REQUEST_MAPPING_SHARE_PAGES)
}

pub fn request_mapping_share_pages_protected_supported() -> Result<bool, RequestError> {
    supported(OS_REQUEST_MAPPING_SHARE_PAGES_PROTECTED)
}

fn supported(code: Word) -> Result<bool, RequestError> {
    let (status, magic, version) = call_os_port(code, 0, 0, 0, 0, 5)?;
    match status {
        OS_RESPONSE_OK => {
            if magic != OS_MAPPING_SHARE_PAGES_MAGIC || version != OS_MAPPING_SHARE_PAGES_VERSION {
                return Err(RequestError::Protocol);
            }
            Ok(true)
        }
        OS_RESPONSE_INVALID_ARGUMENT => Ok(false),
        _ => Err(RequestError::Status(status)),
    }
}

/// On OK, `completed` preceding entries succeeded. Nonzero `failure` belongs
/// to the next entry; its target may be partially installed. On a transport
/// or malformed-response error every requested target is potentially installed.
/// Never replay SHARE after a failure. Retire uncertain targets instead.
pub fn request_mapping_share_pages(
    pid: Word, sources: &[Word], target: Word,
) -> Result<(Word, Word), RequestError> {
    share_pages(pid, sources, target, OS_REQUEST_MAPPING_SHARE_PAGES, 0)
}

/// Same ordered completion contract as request_mapping_share_pages. A failed
/// submission is never permission to resend the batch through the old opcode.
pub fn request_mapping_share_pages_protected(
    pid: Word, sources: &[Word], target: Word, rights: Word,
) -> Result<(Word, Word), RequestError> {
    if !(1..=7).contains(&rights) { return Err(RequestError::InvalidArgument); }
    share_pages(pid, sources, target, OS_REQUEST_MAPPING_SHARE_PAGES_PROTECTED, rights)
}

fn share_pages(
    pid: Word, sources: &[Word], target: Word, code: Word, rights: Word,
) -> Result<(Word, Word), RequestError> {
    if pid == 0 || target == 0 || target & 4095 != 0
        || sources.is_empty() || sources.len() > OS_MAPPING_SHARE_PAGES_MAX
        || target.checked_add(sources.len() * 4096).is_none()
        || sources.iter().any(|&source| source == 0 || source & 4095 != 0
            || source.checked_add(4096).is_none()) {
        return Err(RequestError::InvalidArgument);
    }
    let (status, completed, failure) = call_os_port(
        code, pid, sources.as_ptr() as Word, sources.len(), target | rights, 5,
    )?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if completed > sources.len() || (completed == sources.len()) != (failure == 0) {
        return Err(RequestError::Protocol);
    }
    Ok((completed, failure))
}
