//! Optional fast path for an authorized, quiescent guest VM. The service
//! PCB owns this endpoint. Raw worker PCBs have their own capability roots.
use super::*;
use core::sync::atomic::{AtomicUsize, Ordering};

static PORT: AtomicUsize = AtomicUsize::new(0);

pub fn bind_vm_worker(slot: Word) -> Result<(), RequestError> {
    let (status, version, cpu) =
        call_os_port(OS_REQUEST_VM_WORKER_BIND, slot, VM_WORKER_VERSION, 0, 0, 3)?;
    if status != OS_RESPONSE_OK || version == 0 {
        return Ok(()); // Older Alpha, local primary or no worker.
    }
    if version != VM_WORKER_VERSION || cpu == 0 {
        return Err(RequestError::Protocol);
    }
    PORT.store(ipc::process_slot_descriptor(slot), Ordering::Release);
    Ok(())
}

fn accepted((status, done, reserved): (Word, Word, Word)) -> Result<bool, RequestError> {
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    match (done, reserved) {
        (0, 0) => Ok(false),
        (1, 0) => Ok(true),
        _ => Err(RequestError::Protocol),
    }
}

pub(super) fn page(
    pid: Word,
    va: Word,
    len: Word,
    op: Word,
    rights: Word,
) -> Result<bool, RequestError> {
    if len != 4096
        || pid == 0
        || va & 4095 != 0
        || !(0x1_0000_0000..(1 << 47)).contains(&va)
        || (!matches!(op, VM_PAGE_RELEASE | VM_PAGE_PRIVATE | VM_PAGE_EMPTY)
            && !matches!(rights, 1 | 3))
    {
        return Ok(false);
    }
    let port = PORT.load(Ordering::Acquire);
    if port == 0 {
        return Ok(false);
    }
    let local = || {
        accepted(call_port(
            port,
            OS_REQUEST_VM_WORKER_PAGE,
            pid,
            va,
            op,
            rights,
            5,
        )?)
    };
    if local()? {
        return Ok(true);
    }
    // A grant never publishes a guest PTE. Ask once, then tolerate a
    // concurrent revocation between the grant reply and the second CALL.
    if rights == 3
        && matches!(op, VM_PAGE_NEW | VM_PAGE_PROTECT)
        && accepted(call_os_port(OS_REQUEST_VM_WORKER_GRANT, pid, va, 0, 0, 3)?)?
    {
        return local();
    }
    Ok(false)
}
