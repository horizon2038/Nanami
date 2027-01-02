use a9n_abi::CapabilityDescriptor;

use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};

use super::constants::*;

pub fn block_device_attach_shared_memory(
    service_port: CapabilityDescriptor,
    size_bytes: Word,
) -> Result<(Word, Word), RequestError> {
    attach_memory(service_port, size_bytes, BLOCK_DEVICE_CONTROL_ATTACH_SHARED_MEMORY)
}

/// Prefer a DMA read window, falling back to ordinary shared memory.
/// Failed reads may have modified the requested bytes. Consume the window
/// only after a successful response.
pub fn block_device_attach_dma_read_memory(
    service_port: CapabilityDescriptor,
    size_bytes: Word,
) -> Result<(Word, Word), RequestError> {
    attach_memory(service_port, size_bytes, BLOCK_DEVICE_CONTROL_ATTACH_DMA_READ_MEMORY)
        .or_else(|_| block_device_attach_shared_memory(service_port, size_bytes))
}

fn attach_memory(
    service_port: CapabilityDescriptor,
    size_bytes: Word,
    operation: Word,
) -> Result<(Word, Word), RequestError> {
    let (status, local_vaddr, mapped_size) = call_port(
        service_port,
        BLOCK_DEVICE_REQUEST_CONTROL,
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

pub fn block_device_info(service_port: CapabilityDescriptor) -> Result<(Word, Word), RequestError> {
    let (status, block_size, block_count) = call_port(
        service_port,
        BLOCK_DEVICE_REQUEST_CONTROL,
        BLOCK_DEVICE_CONTROL_GET_INFO,
        0,
        0,
        0,
        2,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((block_size, block_count))
}

/// Obtain a separate bulk result window. Retain its mapping even on a
/// subsequent transport error. It is never used for ordinary READ or WRITE.
pub fn block_device_open_read_view(
    service_port: CapabilityDescriptor, bytes: Word,
) -> Result<(Word, Word), RequestError> {
    let (address, size) = attach_memory(service_port, bytes, BLOCK_DEVICE_CONTROL_OPEN_READ_VIEW)?;
    if address == 0 || address & 4095 != 0 || size != bytes || size == 0
        || address.checked_add(size).is_none()
    {
        return Err(RequestError::Protocol);
    }
    Ok((address, size))
}

/// Relinquish the current result and suggest the next extent. Consumption
/// always goes through a later, synchronous block_device_read_view call.
pub fn block_device_prefetch_view(
    service_port: CapabilityDescriptor, block_index: Word, block_count: Word,
) -> Result<(), RequestError> {
    let (status, _, _) = call_port(
        service_port, BLOCK_DEVICE_REQUEST_PREFETCH_VIEW, block_index, block_count, 0, 0, 3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}

/// Returns the byte count and offset within the negotiated result window.
/// Check both against the mapping before dereferencing the result.
pub fn block_device_read_view(
    service_port: CapabilityDescriptor, block_index: Word, block_count: Word,
) -> Result<(Word, Word), RequestError> {
    let (status, bytes, location) = call_port(
        service_port, BLOCK_DEVICE_REQUEST_READ_VIEW, block_index, block_count, 0, 0, 3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((bytes, location.saturating_sub(1)))
}

pub fn block_device_read(
    service_port: CapabilityDescriptor,
    block_index: Word,
    block_count: Word,
    shm_offset: Word,
) -> Result<Word, RequestError> {
    let (status, bytes, _) = call_port(
        service_port,
        BLOCK_DEVICE_REQUEST_READ,
        block_index,
        block_count,
        shm_offset,
        0,
        4,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(bytes)
}

pub fn block_device_write(
    service_port: CapabilityDescriptor,
    block_index: Word,
    block_count: Word,
    shm_offset: Word,
) -> Result<Word, RequestError> {
    let (status, bytes, _) = call_port(
        service_port,
        BLOCK_DEVICE_REQUEST_WRITE,
        block_index,
        block_count,
        shm_offset,
        0,
        4,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(bytes)
}

pub fn block_device_flush(service_port: CapabilityDescriptor) -> Result<(), RequestError> {
    let (status, _, _) = call_port(service_port, BLOCK_DEVICE_REQUEST_FLUSH, 0, 0, 0, 0, 1)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}

/// Asynchronous reads use a separate window. A submission with an uncertain
/// result must not be replayed, and the caller must retain the window.
pub fn block_device_open_async_read(
    service_port: CapabilityDescriptor,
    bytes: Word,
    notification_slot: Word,
) -> Result<(Word, Word), RequestError> {
    let (status, window, capacity) = call_port(
        service_port, BLOCK_DEVICE_REQUEST_CONTROL, BLOCK_DEVICE_CONTROL_OPEN_ASYNC_READ,
        bytes, notification_slot, 0, 4,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if window == 0 || capacity == 0 || capacity > bytes
        || window & 4095 != 0 || window.checked_add(capacity).is_none()
    {
        return Err(RequestError::Protocol);
    }
    Ok((window, capacity))
}

/// Bind notifications without granting access to an asynchronous DMA window.
pub fn block_device_open_async_flush(
    service_port: CapabilityDescriptor,
    notification_slot: Word,
) -> Result<(), RequestError> {
    let (status, window, bytes) = call_port(
        service_port, BLOCK_DEVICE_REQUEST_CONTROL, BLOCK_DEVICE_CONTROL_OPEN_ASYNC_FLUSH,
        notification_slot, 0, 0, 3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if window != 0 || bytes != 0 {
        return Err(RequestError::Protocol);
    }
    Ok(())
}

/// Optional staging space for the owner of a FLUSH notification channel.
pub fn block_device_open_periodic_writes(
    service_port: CapabilityDescriptor,
) -> Result<(Word, Word), RequestError> {
    attach_memory(service_port, 0, BLOCK_DEVICE_CONTROL_OPEN_PERIODIC_WRITES)
}

pub fn block_device_submit_read(
    service_port: CapabilityDescriptor,
    block_index: Word,
    block_count: Word,
    offset: Word,
) -> Result<(Word, bool), RequestError> {
    submit(service_port, BLOCK_DEVICE_REQUEST_SUBMIT_READ, block_index, block_count, offset)
}

pub fn block_device_async_writeback_supported(
    service_port: CapabilityDescriptor,
) -> Result<bool, RequestError> {
    let (status, _, _) = call_port(service_port, BLOCK_DEVICE_REQUEST_CONTROL,
        BLOCK_DEVICE_CONTROL_ASYNC_WRITEBACK, 0, 0, 0, 2)?;
    match status {
        OS_RESPONSE_OK => Ok(true),
        nanami_uapi::os::OS_RESPONSE_ILLEGAL_OPERATION
        | nanami_uapi::os::OS_RESPONSE_INVALID_ARGUMENT => Ok(false),
        _ => Err(RequestError::Status(status)),
    }
}

pub fn block_device_submit_write(
    service_port: CapabilityDescriptor,
    block_index: Word,
    block_count: Word,
) -> Result<(Word, bool), RequestError> {
    block_device_submit_write_at(service_port, block_index, block_count, 0)
}

pub fn block_device_submit_write_at(
    service_port: CapabilityDescriptor,
    block_index: Word,
    block_count: Word,
    offset: Word,
) -> Result<(Word, bool), RequestError> {
    submit(service_port, BLOCK_DEVICE_REQUEST_SUBMIT_WRITE, block_index, block_count, offset)
}

pub fn block_device_submit_flush(
    service_port: CapabilityDescriptor,
) -> Result<(Word, bool), RequestError> {
    submit(service_port, BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH, 0, 0, 0)
}

fn submit(
    service_port: CapabilityDescriptor, operation: Word, block_index: Word,
    block_count: Word, offset: Word,
) -> Result<(Word, bool), RequestError> {
    let (status, ticket, ready) = call_port(service_port, operation, block_index, block_count, offset, 0, 4)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if ticket == 0 || ready > 1 {
        return Err(RequestError::Protocol);
    }
    Ok((ticket, ready != 0))
}

/// None denotes an outstanding request. A completion status is sent only after
/// the provider has fenced hardware access to the window.
pub fn block_device_collect_read(
    service_port: CapabilityDescriptor,
    ticket: Word,
) -> Result<Option<Word>, RequestError> {
    collect(service_port, BLOCK_DEVICE_REQUEST_COLLECT_READ, ticket, false)
}

pub fn block_device_collect_writeback(
    service_port: CapabilityDescriptor, ticket: Word, wait: bool,
) -> Result<Option<Word>, RequestError> {
    collect(service_port, BLOCK_DEVICE_REQUEST_COLLECT_WRITEBACK, ticket, wait)
}

fn collect(
    service_port: CapabilityDescriptor, operation: Word, ticket: Word, wait: bool,
) -> Result<Option<Word>, RequestError> {
    let words = if wait { 3 } else { 2 };
    let (status, bytes, _) = call_port(service_port, operation, ticket, Word::from(wait), 0, 0, words)?;
    match status {
        BLOCK_DEVICE_RESPONSE_PENDING => Ok(None),
        OS_RESPONSE_OK => Ok(Some(bytes)),
        _ => Err(RequestError::Status(status)),
    }
}
