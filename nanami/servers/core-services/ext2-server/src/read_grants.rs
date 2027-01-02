//! Read-only authority bound to an active open description and one delegate.
//! The token's monotonically increasing serial prevents handle-slot reuse.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Grant {
    token: Word,
    peer: Word,
    delegate: Word,
}
impl Grant {
    pub(super) const EMPTY: Self = Self { token: 0, peer: 0, delegate: 0 };
}
const _: () = assert!(MAX_HANDLES.is_power_of_two());
const SLOT_BITS: u32 = MAX_HANDLES.ilog2();
const SLOT_MASK: Word = MAX_HANDLES - 1;

pub(super) fn issue(runtime: &mut Ext2Runtime, handle: usize, owner: Word, delegate: Word) -> Word {
    let Some(buffer) = delegate.checked_sub(1).and_then(|index| runtime.delegated_sessions.get(index))
        .filter(|buffer| buffer.active && buffer.owner_pid == owner && buffer.peer_pid != 0)
    else { return 0 };
    grant(runtime, handle, owner, buffer.peer_pid, delegate)
}

fn grant(runtime: &mut Ext2Runtime, handle: usize, owner: Word, peer: Word, delegate: Word) -> Word {
    let Some(file) = runtime.handles.get(handle).filter(|file|
        file.active && file.owner_pid == owner && file.mode & EXT2_S_IFMT == EXT2_S_IFREG)
    else { return 0 };
    let old = file.read_grant;
    if old.token != 0 && old.peer == peer && old.delegate == delegate { return old.token; }
    let serial = runtime.next_read_grant;
    // Leave eight bits for the open reply's type. Exhaustion disables grants;
    // it must never wrap or affect an otherwise valid ordinary open.
    if handle > SLOT_MASK || serial == 0 || serial > Word::MAX >> (SLOT_BITS + 8) { return 0; }
    runtime.next_read_grant = serial + 1;
    let token = (serial << SLOT_BITS) | handle;
    runtime.handles[handle].read_grant = Grant { token, peer, delegate };
    token
}

pub(super) fn resolve(runtime: &Ext2Runtime, peer: Word, token: Word) -> Option<(usize, ClientSession)> {
    if token == 0 { return None; }
    let index = token & SLOT_MASK;
    let file = runtime.handles.get(index)?;
    let grant = file.read_grant;
    if !file.active || grant.token != token || grant.peer != peer || peer == 0 { return None; }
    if grant.delegate == 0 {
        // A native child supplies its own VFS control window. The lender
        // never obtains a mapping of the child's memory.
        return Some((index, find_session(runtime, peer)?));
    }
    let buffer = runtime.delegated_sessions.get(grant.delegate.checked_sub(1)?)?;
    if !buffer.active || buffer.owner_pid != file.owner_pid || buffer.peer_pid != peer { return None; }
    Some((index, ClientSession { active: true, pid: peer, shm_local: buffer.shm_local, shm_size: buffer.shm_size }))
}

/// Convert a local read position exactly once. The authenticated owner
/// retains the handle and its pin while the peer is running.
pub(super) fn lend(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    let (owner, handle, peer, offset) = (request.identifier, request.arg0, request.arg1, request.arg2);
    if peer == 0 || owner == 0 || peer == owner || offset > isize::MAX as Word || request.arg3 != 0 {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    let Some(file) = runtime.handles.get(handle).filter(|file| file.active && file.owner_pid == owner) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    if file.close_pending || file.mode & EXT2_S_IFMT != EXT2_S_IFREG
        || file.read_grant.token != 0 || file.cursor.is_some()
    {
        return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    }
    let token = grant(runtime, handle, owner, peer, 0);
    if token == 0 { return (nanami_runtime::OS_RESPONSE_FATAL, 0, 0); }
    runtime.handles[handle].cursor = Some(offset);
    (nanami_runtime::OS_RESPONSE_OK, token, 0)
}

pub(super) fn reclaim(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    let Some(file) = runtime.handles.get_mut(request.arg0).filter(|file|
        file.active && file.owner_pid == request.identifier && request.arg1 != 0
        && file.read_grant.token == request.arg1 && file.read_grant.delegate == 0)
    else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    let Some(offset) = file.cursor.take() else {
        return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    };
    file.read_grant = Grant::EMPTY;
    (nanami_runtime::OS_RESPONSE_OK, offset, 0)
}
