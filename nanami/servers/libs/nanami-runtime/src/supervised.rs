//! Placement-aware forms of the existing supervised process operations.
//! A legacy Alpha has no placement payload. The operation has still
//! completed and must never be repeated just to discover its CPU.
use super::*;

fn request(code: Word, args: [Word; 4], words: u8) -> Result<(Word, TaskPlacement), RequestError> {
    let [a, b, c, d] = args;
    let (status, value, placement) = call_os_port(code, a, b, c, d, words)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((value, TaskPlacement::decode(placement)))
}

pub fn seal(pid: Word) -> Result<Option<Word>, RequestError> {
    seal_with_affinity(pid).map(|(_, cpu)| cpu)
}

/// The CPU set is optional. A legacy reply leaves its discovery to
/// the first affinity query. Never repeat the seal to fill this cache.
pub fn seal_with_affinity(pid: Word) -> Result<(Word, Option<Word>), RequestError> {
    seal_with_placement(pid).map(|(mask, placement)| (mask, placement.cpu))
}

pub fn seal_with_placement(pid: Word) -> Result<(Word, TaskPlacement), RequestError> {
    request(OS_REQUEST_PROCESS_SEAL_CAPABILITIES, [pid, 0, 0, 0], 2)
}

/// Return the CPU after the hint, even when Alpha kept the old placement.
pub fn balance_local_worker(pid: Word, idle: Word) -> Result<Option<Word>, RequestError> {
    request(OS_REQUEST_PROCESS_BALANCE_LOCAL_WORKER, [pid, idle, 0, 0], 5)
        .map(|(_, placement)| placement.cpu)
}

pub fn prefer_supervisor(pid: Word) -> Result<Option<Word>, RequestError> {
    request(OS_REQUEST_PROCESS_PREFER_SUPERVISOR, [pid, 0, 0, 0], 5)
        .map(|(_, placement)| placement.cpu)
}

pub fn burst_placement(pid: Word, local: bool) -> Result<(bool, Option<Word>), RequestError> {
    request(
        OS_REQUEST_PROCESS_BURST_PLACEMENT,
        [pid, Word::from(local), 0, 0],
        5,
    )
    .map(|(active, placement)| (active == 1, placement.cpu))
}

pub fn affinity(pid: Word, mask: Option<Word>) -> Result<(Word, Option<Word>), RequestError> {
    if pid == 0 || mask == Some(0) {
        return Err(RequestError::InvalidArgument);
    }
    let (effective, placement) = request(
        OS_REQUEST_PROCESS_AFFINITY,
        [pid, mask.unwrap_or(0), 0, 0],
        5,
    )?;
    if effective == 0
        || mask.is_some_and(|requested| effective & !requested != 0)
        || placement.cpu.is_some_and(|cpu| effective & (1 << cpu) == 0)
    {
        return Err(RequestError::Protocol);
    }
    Ok((effective, placement.cpu))
}

pub fn thread_create(
    source: Word,
    slot: impl Into<TaskPcbSlot>,
    priority: Word,
) -> Result<(Word, TaskPlacement), RequestError> {
    let (slot, options) = slot.into().request();
    request(
        OS_REQUEST_PROCESS_THREAD_CREATE,
        [source, slot, priority, options],
        5,
    )
}

/// For private COW the same quiescence, view invalidation and write
/// repair rules apply as for request_process_fork_shared_readonly.
pub fn fork(
    source: Word,
    slot: impl Into<TaskPcbSlot>,
    priority: Word,
    private_cow: bool,
) -> Result<(Word, TaskPlacement), RequestError> {
    let (slot, destination) = slot.into().request();
    let options = destination | if private_cow { OS_FORK_SHARE_READONLY } else { 0 };
    request(
        OS_REQUEST_PROCESS_FORK,
        [source, slot, priority, options],
        5,
    )
}
