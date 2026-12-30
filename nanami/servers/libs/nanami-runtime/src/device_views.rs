//! Device page views and revocable DMA extents are separate protocols.
use crate::{call_os_port, RequestError, Word, OS_RESPONSE_OK};
use nanami_uapi::os::{
    DMA_PAGE_ALIGNED, OS_REQUEST_DMA_REQUEST, OS_REQUEST_READONLY_DEVICE_VIEW,
    OS_READONLY_DEVICE_VIEW_MAGIC, OS_READONLY_DEVICE_VIEW_VERSION,
};

pub fn request_dma(size_bytes: Word) -> Result<(Word, Word), RequestError> {
    request_dma_with_flags(size_bytes, 0)
}

/// For hardware that only needs 4 KiB alignment, including when a
/// contiguous buffer is larger than the largest available buddy block.
pub fn request_page_aligned_dma(size_bytes: Word) -> Result<(Word, Word), RequestError> {
    request_dma_with_flags(size_bytes, DMA_PAGE_ALIGNED)
}

fn request_dma_with_flags(size_bytes: Word, flags: Word) -> Result<(Word, Word), RequestError> {
    if size_bytes == 0 {
        return Err(RequestError::InvalidArgument);
    }
    let words = if flags == 0 { 2 } else { 3 };
    let (status, paddr, vaddr) = call_os_port(OS_REQUEST_DMA_REQUEST, size_bytes, flags, 0, 0, words)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((paddr, vaddr))
}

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

/// The device owner retains its original mapping. A nonzero address
/// revokes the exact page previously lent to this peer. Quarantine the
/// device range if a mapping or revocation cannot be confirmed.
pub fn request_device_page_lease(peer: Word, source: Word, revoke: Word)
    -> Result<Word, RequestError> {
    device_lease(nanami_uapi::os::OS_DEVICE_PAGE_LEASE_VERSION, peer, source, revoke)
}

/// The supervisor may install aliases in its sealed children. Revocation
/// fails while any such alias remains mapped, including inherited views.
pub fn request_render_device_lease(peer: Word, source: Word, revoke: Word)
    -> Result<Word, RequestError> {
    device_lease(nanami_uapi::os::OS_DEVICE_PAGE_LEASE_SUPERVISED, peer, source, revoke)
}

fn device_lease(kind: Word, peer: Word, source: Word, revoke: Word)
    -> Result<Word, RequestError> {
    use nanami_uapi::os::OS_REQUEST_DEVICE_PAGE_LEASE;
    if peer == 0 || source == 0 || (source | revoke) & 4095 != 0
        || source.checked_add(4096).is_none() || revoke.checked_add(4096).is_none() {
        return Err(RequestError::InvalidArgument);
    }
    let (status, actual, bytes) = call_os_port(OS_REQUEST_DEVICE_PAGE_LEASE,
        peer, source, revoke, kind, 5)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if bytes != 4096 || actual == 0 || actual & 4095 != 0
        || actual.checked_add(4096).is_none() || (revoke != 0 && actual != revoke) {
        return Err(RequestError::Protocol);
    }
    Ok(actual)
}

/// Only for an interrupted loan whose returned address is unknown.
/// A dead but unreaped peer may still hold a device mapping.
pub fn confirm_device_page_absent(peer: Word, source: Word) -> Result<(), RequestError> {
    use nanami_uapi::os::{OS_DEVICE_PAGE_LEASE_ABSENT, OS_REQUEST_DEVICE_PAGE_LEASE};
    if peer == 0 || source == 0 || source & 4095 != 0 || source.checked_add(4096).is_none() {
        return Err(RequestError::InvalidArgument);
    }
    let (status, address, bytes) = call_os_port(OS_REQUEST_DEVICE_PAGE_LEASE,
        peer, source, 0, OS_DEVICE_PAGE_LEASE_ABSENT, 5)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if address != 0 || bytes != 4096 { return Err(RequestError::Protocol); }
    Ok(())
}

/// Only a read-only query can select the legacy single-page protocol.
pub fn device_page_leases_supported() -> Result<bool, RequestError> {
    use nanami_uapi::os::{OS_DEVICE_PAGE_LEASES_MAGIC, OS_DEVICE_PAGE_LEASES_VERSION,
        OS_REQUEST_DEVICE_PAGE_LEASES, OS_RESPONSE_INVALID_ARGUMENT};
    match call_os_port(OS_REQUEST_DEVICE_PAGE_LEASES, 0, 0, 0, 0, 5)? {
        (OS_RESPONSE_OK, OS_DEVICE_PAGE_LEASES_MAGIC, OS_DEVICE_PAGE_LEASES_VERSION) => Ok(true),
        (OS_RESPONSE_OK, _, _) => Err(RequestError::Protocol),
        (OS_RESPONSE_INVALID_ARGUMENT, _, _) => Ok(false),
        (status, _, _) => Err(RequestError::Status(status)),
    }
}

pub struct DeviceLeaseProgress {
    pub address: Word,
    pub completed: usize,
    pub failure: Option<RequestError>,
}

/// The grant prefix (or revoke suffix) has a known outcome. On a partial
/// failure the next page is uncertain. On Err the entire request may have
/// taken effect. Never retry a grant after an error.
pub fn request_device_page_leases(
    peer: Word, source: Word, revoke: Word, pages: usize, supervised: bool,
) -> Result<DeviceLeaseProgress, RequestError> {
    use nanami_uapi::os::{OS_DEVICE_PAGE_LEASES_MAX, OS_DEVICE_PAGE_LEASES_SUPERVISED,
        OS_REQUEST_DEVICE_PAGE_LEASES, OS_RESPONSE_FATAL};
    if peer == 0 || source == 0 || (source | revoke) & 4095 != 0
        || pages == 0 || pages > OS_DEVICE_PAGE_LEASES_MAX
        || source.checked_add(pages * 4096).is_none() || revoke.checked_add(pages * 4096).is_none() {
        return Err(RequestError::InvalidArgument);
    }
    let flags = if supervised { OS_DEVICE_PAGE_LEASES_SUPERVISED } else { 0 };
    let (status, address, completed) =
        call_os_port(OS_REQUEST_DEVICE_PAGE_LEASES, peer, source, revoke, pages | flags, 5)?;
    if status != OS_RESPONSE_OK && completed == 0 {
        return Err(RequestError::Status(status));
    }
    if status > OS_RESPONSE_FATAL || completed == 0 || completed > pages
        || address == 0 || address & 4095 != 0 || address.checked_add(completed * 4096).is_none()
        || (revoke != 0 && (address != revoke || (status == OS_RESPONSE_OK && completed != pages)))
        || (status != OS_RESPONSE_OK && completed == pages) {
        return Err(RequestError::Protocol);
    }
    Ok(DeviceLeaseProgress {
        address,
        completed,
        failure: (status != OS_RESPONSE_OK).then_some(RequestError::Status(status)),
    })
}

/// Share or revoke one complete DMA allocation. A lost reply never
/// authorizes reuse. Verify exclusivity after every importer has left.
pub fn request_dma_lease(peer: Word, source: Word, bytes: Word, revoke: Word)
    -> Result<Word, RequestError> {
    if peer == 0 { return Err(RequestError::InvalidArgument); }
    dma_lease(nanami_uapi::os::OS_REQUEST_DMA_LEASE, peer, source, bytes, revoke)
}

/// Allow page-sized mappings only in children of this supervisor.
/// The driver must still check exclusivity before recycling a BO.
pub fn request_render_dma_lease(peer: Word, source: Word, bytes: Word, revoke: Word)
    -> Result<Word, RequestError> {
    if peer == 0 { return Err(RequestError::InvalidArgument); }
    dma_lease(nanami_uapi::os::OS_REQUEST_RENDER_LEASE, peer, source, bytes, revoke)
}

pub fn confirm_dma_exclusive(source: Word, bytes: Word) -> Result<(), RequestError> {
    dma_lease(nanami_uapi::os::OS_REQUEST_DMA_LEASE, 0, source, bytes, 0).map(|_| ())
}

/// Prepare a uniquely held render grant for independent page-aligned
/// loans. A lost reply does not authorize splitting or recycling it.
pub fn prepare_render_dma_pages(source: Word, bytes: Word) -> Result<(), RequestError> {
    dma_lease(nanami_uapi::os::OS_REQUEST_RENDER_LEASE, 0, source, bytes, 0).map(|_| ())
}

fn dma_lease(code: Word, peer: Word, source: Word, bytes: Word, revoke: Word)
    -> Result<Word, RequestError> {
    if source == 0 || bytes == 0 || (source | bytes | revoke) & 4095 != 0
        || source.checked_add(bytes).is_none() || revoke.checked_add(bytes).is_none() {
        return Err(RequestError::InvalidArgument);
    }
    let (status, address, actual) = call_os_port(code,
        peer, source, bytes, revoke, 5)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if actual != bytes || address & 4095 != 0 || address.checked_add(bytes).is_none()
        || (peer == 0) != (address == 0) || (revoke != 0 && address != revoke) {
        return Err(RequestError::Protocol);
    }
    Ok(address)
}
