//! A single bounded pread from a grant. Never issue device I/O in this lane.
use super::*;
use core::sync::atomic::Ordering::Acquire;
use vfs::{CachedRead, VFS_CACHED_READ_PAGE as PAGE, VFS_RESPONSE_FILE_READ_DECLINED as MISS};

// 30 and 31 are reserved for source and file completions. Watch streams start at 32.
const SLOT_DONE: Word = 29;

pub(super) struct Endpoint {
    peer: Word,
    control: Word,
    last: Word,
}

impl Endpoint {
    pub(super) const fn new() -> Self {
        Self { peer: 0, control: 0, last: 0 }
    }

    pub(super) fn retire(&mut self, owner: Word) {
        // Cached reads complete synchronously in this dispatcher.
        if self.peer != owner { return; }
        let control = self.control;
        *self = Self::new();
        if control != 0 {
            if let Err(error) = nanami_runtime::request_mapping_release(control, 2 * PAGE) {
                log_request_error("[ext2-server] release cached read: ", error);
            }
        }
    }
}

pub(super) fn attach(runtime: &mut Ext2Runtime, request: ServiceRequest) -> (Word, Word, Word) {
    let peer = request.identifier;
    let owner = runtime.async_read.peers[Lane::File as usize].0;
    if peer == 0 || owner == 0 || request.arg0 == 0 || request.arg1 | request.arg2 | request.arg3 != 0
        || find_session(runtime, peer).is_none()
        || !runtime.delegated_sessions.iter().any(|s| s.active && s.owner_pid == owner && s.peer_pid == peer)
    {
        return response(OS_RESPONSE_PERMISSION_DENIED);
    }
    let channel = &mut runtime.async_read.cached;
    if channel.peer != 0 {
        return response(OS_RESPONSE_ILLEGAL_OPERATION);
    }
    // Claim the endpoint before either operation. Ambiguous setup never
    // replaces a capability or publishes a potentially aliased window.
    channel.peer = peer;
    if let Err(error) = nanami_runtime::request_notification_port_copy(
        peer, request.arg0, SLOT_DONE, vfs::VFS_CACHED_READ_COMPLETE,
    ) {
        return response(map_request_error_to_status(error));
    }
    let size = 2 * PAGE;
    match nanami_runtime::request_shared_memory(peer, size) {
        Ok((local, view)) if local != 0 && local % PAGE == 0 && local.checked_add(size).is_some() => {
            channel.control = local;
            (OS_RESPONSE_OK, view, size)
        }
        result => response(map_request_error_to_status(result.err().unwrap_or(RequestError::Protocol))),
    }
}

pub(crate) fn process(runtime: &mut Ext2Runtime) {
    let channel = &runtime.async_read.cached;
    if channel.control == 0 {
        return;
    }
    let header = unsafe { &*(channel.control as *const CachedRead) };
    let ticket = header.submitted.load(Acquire);
    if ticket <= channel.last {
        return;
    }
    let peer = channel.peer;
    let grant = header.grant.load(Relaxed);
    let range = Range {
        offset: header.offset.load(Relaxed),
        bytes: header.length.load(Relaxed),
        output: channel.control + PAGE,
    };
    runtime.async_read.cached.last = ticket;
    let (status, bytes) = read(runtime, peer, grant, range);
    header.result.status.store(status, Relaxed);
    header.result.bytes.store(bytes, Relaxed);
    header.result.ticket.store(ticket, Release);
    let port = nanami_runtime::ipc::process_slot_descriptor(SLOT_DONE);
    if let Err(error) = nanami_runtime::ipc::notification_notify(port) {
        log_request_error("[ext2-server] cached read completion failed: ", error);
    }
}

fn read(runtime: &mut Ext2Runtime, peer: Word, grant: Word, range: Range) -> (Word, Word) {
    if range.bytes == 0 || range.bytes > PAGE
        || range.offset.checked_add(range.bytes).is_none_or(|end| end > isize::MAX as Word)
    {
        return (OS_RESPONSE_INVALID_ARGUMENT, 0);
    }
    // Resolve the serial and delegate on every submission, even for a hit.
    let Some((handle, _)) = read_grants::resolve(runtime, peer, grant) else {
        return (MISS, 0);
    };
    let file = runtime.handles[handle];
    let identity = file_io::versioned_file_identity(runtime, file);
    if identity >> 32 == 0 || runtime.block_size > PAGE {
        return (MISS, 0);
    }
    let mut job = Job {
        authority: Authority::File {
            owner: file.owner_pid,
            handle,
            generation: file.open_generation,
        },
        range, identity, ticket: 0, copied: 0, pending: None, result: None,
    };
    // A miss may have copied a cached prefix into this private page.
    // The consumer never exposes it and retries through its pinned FD.
    match job.step(runtime, PAGE) {
        Ok(None) => (OS_RESPONSE_OK, job.copied),
        Ok(Some(_)) => (MISS, 0),
        Err(error) => (map_request_error_to_status(error), 0),
    }
}
