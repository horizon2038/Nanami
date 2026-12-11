use a9n_abi::CapabilityDescriptor;

use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};

use super::constants::{
    BLOCK_DEVICE_CONTROL_ATTACH_DMA_READ_MEMORY, BLOCK_DEVICE_CONTROL_ATTACH_SHARED_MEMORY,
    BLOCK_DEVICE_CONTROL_GET_INFO, BLOCK_DEVICE_CONTROL_OPEN_ASYNC_READ,
    BLOCK_DEVICE_REQUEST_CONTROL, BLOCK_DEVICE_REQUEST_FLUSH, BLOCK_DEVICE_REQUEST_READ,
    BLOCK_DEVICE_REQUEST_WRITE, BLOCK_DEVICE_REQUEST_SUBMIT_READ, BLOCK_DEVICE_REQUEST_COLLECT_READ,
    BLOCK_DEVICE_RESPONSE_PENDING,
};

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

pub fn block_device_submit_read(
    service_port: CapabilityDescriptor,
    block_index: Word,
    block_count: Word,
    offset: Word,
) -> Result<(Word, bool), RequestError> {
    let (status, ticket, ready) = call_port(
        service_port, BLOCK_DEVICE_REQUEST_SUBMIT_READ, block_index, block_count,
        offset, 0, 4,
    )?;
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
    let (status, bytes, _) = call_port(
        service_port, BLOCK_DEVICE_REQUEST_COLLECT_READ, ticket, 0, 0, 0, 2,
    )?;
    match status {
        BLOCK_DEVICE_RESPONSE_PENDING => Ok(None),
        OS_RESPONSE_OK => Ok(Some(bytes)),
        _ => Err(RequestError::Status(status)),
    }
}
