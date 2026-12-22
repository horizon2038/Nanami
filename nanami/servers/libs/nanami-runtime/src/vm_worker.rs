//! Optional fast path for an authorized, quiescent guest VM. The service
//! PCB owns this endpoint. Raw worker PCBs have their own capability roots.
use super::*;
use core::sync::atomic::{AtomicUsize, Ordering};

static PORT: AtomicUsize = AtomicUsize::new(0);

// Cold one-off mappings (notably during exec) must not pay for setting
// up a new grant and handing the same page back to the primary. These
// hints only select a port. Neither a stale hint nor a race can establish
// authority, ownership, residency or successful completion.
struct History {
    previous_pid: AtomicUsize,
    previous_page: AtomicUsize,
    grant_pid: AtomicUsize,
    grant_base: AtomicUsize,
}
impl History {
    const fn new() -> Self {
        Self {
            previous_pid: AtomicUsize::new(0),
            previous_page: AtomicUsize::new(0),
            grant_pid: AtomicUsize::new(0),
            grant_base: AtomicUsize::new(0),
        }
    }
    fn warm(&self, pid: Word, va: Word) -> bool {
        let last = self.previous_page.load(Ordering::Relaxed);
        let hit = self.previous_pid.load(Ordering::Relaxed) == pid
            && matches!(va.wrapping_sub(last), 0 | 4096);
        self.previous_page.store(va, Ordering::Relaxed);
        self.previous_pid.store(pid, Ordering::Relaxed);
        hit
    }
    fn remember(&self, pid: Word, va: Word) {
        self.grant_base.store(va, Ordering::Relaxed);
        self.grant_pid.store(pid, Ordering::Relaxed);
    }
    fn near_grant(&self, pid: Word, va: Word) -> bool {
        self.grant_pid.load(Ordering::Relaxed) == pid
            && va.wrapping_sub(self.grant_base.load(Ordering::Relaxed)) < 8 * 4096
    }
}
static HISTORY: History = History::new();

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
    let candidate = rights == 3 && matches!(op, VM_PAGE_NEW | VM_PAGE_PROTECT);
    let warm = candidate && HISTORY.warm(pid, va);
    if HISTORY.near_grant(pid, va) && local()? {
        return Ok(true);
    }
    // A grant never publishes a guest PTE. Ask once, then tolerate a
    // concurrent revocation between the grant reply and the second CALL.
    if warm && accepted(call_os_port(OS_REQUEST_VM_WORKER_GRANT, pid, va, 0, 0, 3)?)? {
        if local()? {
            HISTORY.remember(pid, va);
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_only_admits_repeated_or_sequential_requests_of_one_task() {
        let h = History::new();
        let base = 1usize << 32;
        assert!(!h.near_grant(17, base));
        assert!(!h.warm(17, base));
        assert!(!h.warm(18, base));
        assert!(h.warm(18, base));
        assert!(h.warm(18, base + 4096));
        assert!(!h.warm(18, base + 16384));
        h.remember(18, base);
        assert!(h.near_grant(18, base + 7 * 4096));
        assert!(!h.near_grant(17, base));
        assert!(!h.near_grant(18, base + 8 * 4096));
        assert!(!h.near_grant(18, base - 4096));
    }
}
