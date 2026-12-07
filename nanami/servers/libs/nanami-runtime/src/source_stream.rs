//! Native-only immutable source streaming. No automatic replay after failures.
use super::*;

/// Read-only negotiation. Do not mistake malformed/fatal/transport replies for
/// an old service: only its documented unsupported-header response falls back.
pub fn request_memory_source_stream_supported() -> Result<bool, RequestError> {
    let (status, magic, version) = call_os_port(
        OS_REQUEST_MEMORY_SOURCE_CREATE,
        OS_MEMORY_SOURCE_STREAM_BEGIN,
        0,
        0,
        0,
        5,
    )?;
    match status {
        OS_RESPONSE_OK => {
            if magic != OS_MEMORY_SOURCE_STREAM_BEGIN || version != 1 {
                return Err(RequestError::Protocol);
            }
            Ok(true)
        }
        OS_RESPONSE_INVALID_ARGUMENT => Ok(false),
        _ => Err(RequestError::Status(status)),
    }
}

pub fn request_memory_source_begin(
    bytes: Word,
    source: Word,
    prefix: Word,
) -> Result<Word, RequestError> {
    let capacity = bytes
        .checked_add(4095)
        .ok_or(RequestError::InvalidArgument)?
        & !4095;
    if bytes == 0
        || source == 0
        || prefix == 0
        || prefix > bytes
        || (prefix != bytes && prefix & 4095 != 0)
        || source.checked_add(prefix).is_none()
    {
        return Err(RequestError::InvalidArgument);
    }
    let (status, local, accepted) = call_os_port(
        OS_REQUEST_MEMORY_SOURCE_CREATE,
        OS_MEMORY_SOURCE_STREAM_BEGIN,
        bytes,
        source,
        prefix,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if local == 0
        || local & 4095 != 0
        || local.checked_add(capacity).is_none()
        || accepted != prefix
    {
        return Err(RequestError::Protocol);
    }
    Ok(local)
}

pub fn request_memory_source_append(
    local: Word,
    offset: Word,
    source: Word,
    bytes: Word,
) -> Result<(), RequestError> {
    let end = offset
        .checked_add(bytes)
        .ok_or(RequestError::InvalidArgument)?;
    if local == 0
        || local & 4095 != 0
        || offset & 4095 != 0
        || bytes == 0
        || source == 0
        || local.checked_add(end).is_none()
        || source.checked_add(bytes).is_none()
    {
        return Err(RequestError::InvalidArgument);
    }
    let (status, echoed, accepted) = call_os_port(
        OS_REQUEST_MEMORY_SOURCE_CREATE,
        local,
        offset,
        source,
        bytes,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if echoed != local || accepted != end {
        return Err(RequestError::Protocol);
    }
    Ok(())
}
