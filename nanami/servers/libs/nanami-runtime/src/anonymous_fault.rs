//! Optional fused userland fault repair; no Kernel ABI extension.
use super::{call_os_port, RequestError, Word, OS_REQUEST_PROCESS_PRIVATE_WRITE,
    OS_PRIVATE_WRITE_ANONYMOUS_POPULATE, OS_PRIVATE_WRITE_ANONYMOUS_MAGIC,
    OS_PRIVATE_WRITE_FRESH_ANONYMOUS, OS_PRIVATE_WRITE_FRESH_ANONYMOUS_MAGIC, OS_RESPONSE_OK};

pub fn request_process_large_fault_supported() -> Result<bool, RequestError> {
    use nanami_uapi::os::{OS_PRIVATE_WRITE_LARGE_FAULT, OS_PRIVATE_WRITE_LARGE_FAULT_MAGIC};
    fault_supported(OS_PRIVATE_WRITE_LARGE_FAULT, OS_PRIVATE_WRITE_LARGE_FAULT_MAGIC)
}

pub fn request_process_zero_tail_supported() -> Result<bool, RequestError> {
    use nanami_uapi::os::{OS_PRIVATE_WRITE_ZERO_TAIL, OS_PRIVATE_WRITE_ZERO_TAIL_MAGIC};
    fault_supported(OS_PRIVATE_WRITE_ZERO_TAIL, OS_PRIVATE_WRITE_ZERO_TAIL_MAGIC)
}

pub fn request_process_zero_prefix_supported() -> Result<bool, RequestError> {
    use nanami_uapi::os::{OS_PRIVATE_WRITE_ZERO_PREFIX, OS_PRIVATE_WRITE_ZERO_PREFIX_MAGIC};
    fault_supported(OS_PRIVATE_WRITE_ZERO_PREFIX, OS_PRIVATE_WRITE_ZERO_PREFIX_MAGIC)
}

fn fault_supported(operation: Word, expected: Word) -> Result<bool, RequestError> {
    let (status, magic, reserved) = call_os_port(OS_REQUEST_PROCESS_PRIVATE_WRITE,
        0, 0, 0, operation, 5)?;
    if status != OS_RESPONSE_OK { return Ok(false); }
    if magic != expected || reserved != 0 {
        return Err(RequestError::Protocol);
    }
    Ok(true)
}

/// Caller validated and invalidated the complete 2 MiB anonymous RW interval
/// with all VM users stopped. Only Ok(false) permits a different repair.
pub fn request_process_large_fault(pid: Word, page: Word, write: bool) -> Result<bool, RequestError> {
    first_touch(pid, page, if write { 2 } else { 1 }, nanami_uapi::os::OS_PRIVATE_WRITE_LARGE_FAULT)
}

/// The tail from page through the end of this 2 MiB interval must lie inside one checked anonymous RW VMA.
/// The caller invalidates it under the same barrier as a large first touch.
pub fn request_process_zero_tail(pid: Word, page: Word) -> Result<bool, RequestError> {
    first_touch(pid, page, 1,
        nanami_uapi::os::OS_PRIVATE_WRITE_ZERO_TAIL)
}

/// The checked range starts at the 2 MiB boundary and includes the faulting
/// page. The same VM barrier and invalidation rules apply as for a zero tail.
pub fn request_process_zero_prefix(pid: Word, page: Word) -> Result<bool, RequestError> {
    first_touch(pid, page, 1, nanami_uapi::os::OS_PRIVATE_WRITE_ZERO_PREFIX)
}

fn first_touch(pid: Word, page: Word, rights: Word, operation: Word) -> Result<bool, RequestError> {
    const LARGE: Word = 1 << 21;
    if pid == 0 || page < LARGE || page & 4095 != 0
        || (page & !(LARGE - 1)).checked_add(LARGE).is_none()
    { return Err(RequestError::InvalidArgument); }
    let (status, mapped, reserved) = call_os_port(OS_REQUEST_PROCESS_PRIVATE_WRITE,
        pid, page, rights, operation, 5)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if mapped > 1 || reserved != 0 { return Err(RequestError::Protocol); }
    Ok(mapped == 1)
}

/// Discover support before any mutating request. Cache only for the current
/// native supervisor/Alpha lifetime. A malformed success proves no support.
pub fn request_process_anonymous_fault_supported() -> Result<bool, RequestError> {
    let (status, magic, reserved) = call_os_port(OS_REQUEST_PROCESS_PRIVATE_WRITE,
        0, 0, 0, OS_PRIVATE_WRITE_ANONYMOUS_POPULATE, 5)?;
    if status != OS_RESPONSE_OK {
        return Ok(false);
    }
    if magic != OS_PRIVATE_WRITE_ANONYMOUS_MAGIC || reserved != 0 {
        return Err(RequestError::Protocol);
    }
    Ok(true)
}

/// Requires a sealed supervised task, an admitted anonymous RW missing write
/// fault, quiescent VM users and invalidated views across the entire possible
/// DETACH_POPULATE window. A failed reply must not trigger a fallback mutation.
pub fn request_process_anonymous_fault(pid: Word, page: Word) -> Result<(), RequestError> {
    if pid == 0 || page == 0 || page & 4095 != 0 || page.checked_add(4096).is_none() {
        return Err(RequestError::InvalidArgument);
    }
    if super::vm_worker::page(pid, page, 4096, super::VM_PAGE_NEW, 3)? { return Ok(()); }
    let (status, completed, reserved) = call_os_port(OS_REQUEST_PROCESS_PRIVATE_WRITE,
        pid, page, 4096, OS_PRIVATE_WRITE_ANONYMOUS_POPULATE, 5)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if completed != 1 || reserved != 0 {
        return Err(RequestError::Protocol);
    }
    Ok(())
}

pub fn request_process_anonymous_run_supported() -> Result<bool, RequestError> {
    use nanami_uapi::os::{OS_PRIVATE_WRITE_ANONYMOUS_RUN, OS_PRIVATE_WRITE_ANONYMOUS_RUN_MAGIC};
    let (status, magic, reserved) = call_os_port(OS_REQUEST_PROCESS_PRIVATE_WRITE,
        0, 0, 0, OS_PRIVATE_WRITE_ANONYMOUS_RUN, 5)?;
    if status != OS_RESPONSE_OK { return Ok(false); }
    if magic != OS_PRIVATE_WRITE_ANONYMOUS_RUN_MAGIC || reserved != 0 {
        return Err(RequestError::Protocol);
    }
    Ok(true)
}

/// The supervisor holds the VM barrier and has invalidated the cluster.
/// Return the last repaired page in access order, including scalar repairs.
pub fn request_process_anonymous_run(pid: Word, page: Word, last: Word) -> Result<Word, RequestError> {
    use nanami_uapi::os::{anonymous_fault_run, OS_PRIVATE_WRITE_ANONYMOUS_RUN};
    let (_, pages) = anonymous_fault_run(page, last).ok_or(RequestError::InvalidArgument)?;
    if pid == 0 { return Err(RequestError::InvalidArgument); }
    let (status, count, reserved) = call_os_port(OS_REQUEST_PROCESS_PRIVATE_WRITE,
        pid, page, last, OS_PRIVATE_WRITE_ANONYMOUS_RUN, 5)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if reserved != 0 { return Err(RequestError::Protocol); }
    if count == pages { return Ok(last); }
    if count == 1 { return Ok(page); }
    Err(RequestError::Protocol)
}

/// Pure discovery; no stopped-VM requirement. Only an exact versioned reply
/// enables the operation. Rejection by an older Alpha changes no guest memory.
pub fn request_process_fresh_anonymous_fault_supported() -> Result<bool, RequestError> {
    let (status, magic, reserved) = call_os_port(OS_REQUEST_PROCESS_PRIVATE_WRITE,
        0, 0, 0, OS_PRIVATE_WRITE_FRESH_ANONYMOUS, 5)?;
    if status != OS_RESPONSE_OK {
        return Ok(false);
    }
    if magic != OS_PRIVATE_WRITE_FRESH_ANONYMOUS_MAGIC || reserved != 0 {
        return Err(RequestError::Protocol);
    }
    Ok(true)
}

/// Only after the supervisor admits a missing data fault in anonymous RW
/// memory and confirms both read and write access to the entire page.
/// True completes initialization; false proves no mutation and permits the
/// ordinary stopped-VM path. Errors prove neither completion nor nonmutation.
pub fn request_process_try_fresh_anonymous_fault(pid: Word, page: Word) -> Result<bool, RequestError> {
    if pid == 0 || page == 0 || page & 4095 != 0 || page.checked_add(4096).is_none() {
        return Err(RequestError::InvalidArgument);
    }
    if super::vm_worker::page(pid, page, 4096, super::VM_PAGE_NEW, 3)? { return Ok(true); }
    let (status, completed, reserved) = call_os_port(OS_REQUEST_PROCESS_PRIVATE_WRITE,
        pid, page, 4096, OS_PRIVATE_WRITE_FRESH_ANONYMOUS, 5)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if completed > 1 || reserved != 0 {
        return Err(RequestError::Protocol);
    }
    Ok(completed == 1)
}

pub fn request_process_fresh_cluster_supported() -> Result<bool, RequestError> {
    use nanami_uapi::os::{OS_PRIVATE_WRITE_FRESH_CLUSTER, OS_PRIVATE_WRITE_FRESH_CLUSTER_MAGIC};
    fault_supported(OS_PRIVATE_WRITE_FRESH_CLUSTER, OS_PRIVATE_WRITE_FRESH_CLUSTER_MAGIC)
}

/// Requires one checked, invalidated anonymous RW cluster. Peers can be
/// running. Only a successful decline permits the stopped-VM constructor.
pub fn request_process_try_fresh_cluster(pid: Word, base: Word) -> Result<bool, RequestError> {
    use nanami_uapi::os::{OS_PRIVATE_WRITE_FRESH_CLUSTER, OS_PRIVATE_WRITE_POPULATE_WINDOW as SIZE};
    if pid == 0 || base == 0 || base % SIZE != 0 || base.checked_add(SIZE).is_none() {
        return Err(RequestError::InvalidArgument);
    }
    publish_fresh(pid, base, SIZE, OS_PRIVATE_WRITE_FRESH_CLUSTER)
}

pub fn request_process_fresh_run_supported() -> Result<bool, RequestError> {
    use nanami_uapi::os::{OS_PRIVATE_WRITE_FRESH_RUN, OS_PRIVATE_WRITE_FRESH_RUN_MAGIC};
    fault_supported(OS_PRIVATE_WRITE_FRESH_RUN, OS_PRIVATE_WRITE_FRESH_RUN_MAGIC)
}

/// Both endpoints are inclusive, in fault order. The supervisor verifies
/// and invalidates just these RW pages before publication with running peers.
pub fn request_process_try_fresh_run(pid: Word, page: Word, last: Word) -> Result<bool, RequestError> {
    use nanami_uapi::os::{fresh_fault_run, OS_PRIVATE_WRITE_FRESH_RUN};
    if pid == 0 || fresh_fault_run(page, last).is_none() {
        return Err(RequestError::InvalidArgument);
    }
    publish_fresh(pid, page, last, OS_PRIVATE_WRITE_FRESH_RUN)
}

fn publish_fresh(pid: Word, base: Word, arg2: Word, operation: Word) -> Result<bool, RequestError> {
    let (status, completed, reserved) = call_os_port(OS_REQUEST_PROCESS_PRIVATE_WRITE,
        pid, base, arg2, operation, 5)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    if completed > 1 || reserved != 0 { return Err(RequestError::Protocol); }
    Ok(completed == 1)
}
