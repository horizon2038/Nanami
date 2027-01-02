//! Device completions return to the filesystem's single metadata owner.
use super::*;
use core::sync::atomic::Ordering::{Relaxed, Release};
use nanami_client::{block, vfs};
use nanami_runtime::{
    OS_RESPONSE_FATAL, OS_RESPONSE_ILLEGAL_OPERATION, OS_RESPONSE_INVALID_ARGUMENT,
    OS_RESPONSE_INVALID_DESCRIPTOR, OS_RESPONSE_OK, OS_RESPONSE_PERMISSION_DENIED,
};

#[path = "async_read/cached.rs"]
pub(crate) mod cached;

#[path = "async_read/background.rs"]
mod background;
pub(super) use background::{before_store, periodic_writeback, settle_background, stream_writeback};

fn periodic_barriers() -> bool {
    cfg!(test) || option_env!("NANAMI_EXT2_ASYNC_BARRIERS") != Some("0")
}

pub(super) fn async_writeback() -> bool {
    periodic_barriers() || option_env!("NANAMI_EXT2_ASYNC_WRITEBACK") == Some("1")
}

fn async_reads() -> bool {
    cfg!(test) || option_env!("NANAMI_EXT2_ASYNC_CHANNEL") == Some("1")
}

const SLOT_SOURCE_NOTIFY: Word = 30;
const SLOT_FILE_NOTIFY: Word = 31;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    Source,
    File,
}

impl Lane {
    const fn other(self) -> Self {
        match self {
            Self::Source => Self::File,
            Self::File => Self::Source,
        }
    }

    const fn notify(self) -> (Word, Word) {
        match self {
            Self::Source => (SLOT_SOURCE_NOTIFY, vfs::VFS_READ_CHANNEL_NOTIFICATION),
            Self::File => (SLOT_FILE_NOTIFY, vfs::VFS_FILE_READ_NOTIFICATION),
        }
    }
}

pub(super) struct Reads {
    peers: [(Word, Word); 2],
    file_completion: Option<(Word, Word)>,
    window: Word,
    capacity: usize,
    next_ticket: Word,
    failed: bool,
    background: background::Writeback,
    cached: cached::Endpoint,
    jobs: [Option<Job>; 2],
    active: Option<Lane>,
}

pub(super) struct Input {
    pub channel: Word,
    pub controller: Word,
    pub grant: Word,
    pub output: Word,
    pub offset: usize,
    pub bytes: usize,
}

enum Authority {
    Source {
        channel: Word,
        controller: Word,
        grant: Word,
    },
    File {
        owner: Word,
        handle: usize,
        generation: Word,
    },
}

struct Range {
    output: Word,
    offset: usize,
    bytes: usize,
}

struct Job {
    authority: Authority,
    range: Range,
    identity: Word,
    ticket: Word,
    copied: usize,
    pending: Option<(Word, Transfer)>,
    result: Option<(Word, Word, Word)>,
}

struct Transfer {
    block: usize,
    count: usize,
    copy_offset: usize,
    copy_bytes: usize,
    cache: bool,
    write_generation: usize,
}

impl Reads {
    pub(super) const fn new() -> Self {
        Self {
            peers: [(0, 0); 2],
            file_completion: None,
            window: 0,
            capacity: 0,
            next_ticket: 1,
            failed: false,
            background: background::Writeback::new(),
            cached: cached::Endpoint::new(),
            jobs: [None, None],
            active: None,
        }
    }

    /// The file lane writes to a client-owned data window, independent of
    /// the source lane. A terminal job will never write its destination again.
    pub(super) fn file_idle(&self, owner: Word) -> bool {
        let lane = Lane::File as usize;
        self.peers[lane].0 != owner
            || (self.active != Some(Lane::File)
                && self.jobs[lane].as_ref().is_none_or(|job| job.result.is_some()))
    }

    /// Called only after confirmation of process exit. Forget old addresses
    /// before releasing them so even an ambiguous release cannot be replayed.
    pub(super) fn retire_file(&mut self, owner: Word) -> bool {
        if !self.file_idle(owner) { return false; }
        self.background.retire(owner);
        self.cached.retire(owner);
        let lane = Lane::File as usize;
        if self.peers[lane].0 == owner {
            self.jobs[lane] = None;
            self.peers[lane] = (0, 0);
            if let Some((local, _)) = self.file_completion.take() {
                if let Err(error) = nanami_runtime::request_mapping_release(
                    local, vfs::VFS_FILE_READ_COMPLETION_BYTES,
                ) {
                    log_request_error("[ext2-server] release file completion: ", error);
                }
            }
        }
        true
    }

    pub(super) fn owns_channel(&self, token: Word) -> bool {
        self.jobs[Lane::Source as usize].as_ref().is_some_and(
            |job| matches!(job.authority, Authority::Source {channel, ..} if channel == token),
        )
    }

    pub(super) fn release_channel(&mut self, token: Word) -> bool {
        if self.owns_channel(token) {
            let slot = &mut self.jobs[Lane::Source as usize];
            if slot.as_ref().is_some_and(|job| job.result.is_none()) {
                return false;
            }
            // A terminal job cannot make another store to the channel window.
            // A failed block RPC can still DMA into the separate block window.
            *slot = None;
        }
        true
    }
}

fn response(status: Word) -> (Word, Word, Word) {
    (status, 0, 0)
}

pub(super) fn configure(runtime: &mut Ext2Runtime) {
    if !async_reads() && !periodic_barriers() {
        return;
    }
    configure_device(runtime, async_reads() || super::writeback::file_sync_enabled());
}

pub(super) fn configure_device(runtime: &mut Ext2Runtime, transfers: bool) {
    if !transfers {
        runtime.async_read.background.open_flush(
            runtime.block_port, runtime.block_shm, runtime.block_shm_size,
        );
        return;
    }
    let open = |bytes| {
        block::block_device_open_async_read(
            runtime.block_port,
            bytes,
            nanami_runtime::PROCESS_SLOT_NOTIFICATION,
        )
    };
    let size = runtime.block_shm_size;
    let result = if option_env!("NANAMI_EXT2_BULK_ASYNC_READ") == Some("1") {
        match open(4 * 1024 * 1024) {
            // Older providers check the size before creating a DMA window.
            Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)) => open(size),
            result => result,
        }
    } else {
        open(size)
    };
    let reads = &mut runtime.async_read;
    match result {
        Ok((window, bytes)) if bytes >= runtime.block_size => {
            reads.window = window;
            reads.capacity = bytes;
            if periodic_barriers() || (async_writeback() && super::writeback::file_sync_enabled())
            {
                reads.background.enable(runtime.block_port);
            }
        }
        Err(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION | OS_RESPONSE_INVALID_ARGUMENT))
        | Err(RequestError::Unsupported) => {
            // USB can accept a separate write window even when it has no
            // asynchronous read channel. Only a clean refusal permits a
            // second registration attempt.
            if periodic_barriers() {
                reads.background.open_flush(runtime.block_port, runtime.block_shm, size);
            }
        }
        result => {
            reads.failed = true;
            let error = result.err().unwrap_or(RequestError::Protocol);
            log_request_error("[ext2-server] async block window: ", error);
        }
    }
}

fn attach_peer(runtime: &mut Ext2Runtime, lane: Lane, pid: Word, slot: Word) -> (Word, Word, Word) {
    if !async_reads() {
        return response(OS_RESPONSE_ILLEGAL_OPERATION);
    }
    let reads = &mut runtime.async_read;
    if reads.failed {
        return response(OS_RESPONSE_FATAL);
    }
    if reads.window == 0 {
        return response(OS_RESPONSE_ILLEGAL_OPERATION);
    }
    let (worker, current_slot) = reads.peers[lane as usize];
    if worker == pid && current_slot == slot {
        return response(OS_RESPONSE_OK);
    }
    if worker != 0
        && (reads.jobs[lane as usize].is_some()
            || nanami_runtime::request_process_alive(worker) != Ok(false))
    {
        return response(OS_RESPONSE_ILLEGAL_OPERATION);
    }
    let (destination, badge) = lane.notify();
    if let Err(error) =
        nanami_runtime::request_notification_port_copy(pid, slot, destination, badge)
    {
        reads.failed = true;
        return response(map_request_error_to_status(error));
    }
    reads.peers[lane as usize] = (pid, slot);
    response(OS_RESPONSE_OK)
}

pub(super) fn attach(runtime: &mut Ext2Runtime, worker: Word, slot: Word) -> (Word, Word, Word) {
    attach_peer(runtime, Lane::Source, worker, slot)
}

pub(super) fn submit(
    runtime: &mut Ext2Runtime,
    worker: Word,
    input: Input,
    file: FileHandle,
) -> (Word, Word, Word) {
    if worker == 0 || runtime.async_read.peers[Lane::Source as usize].0 != worker {
        return response(OS_RESPONSE_ILLEGAL_OPERATION);
    }
    let authority = Authority::Source {
        channel: input.channel,
        controller: input.controller,
        grant: input.grant,
    };
    let range = Range {
        output: input.output,
        offset: input.offset,
        bytes: input.bytes,
    };
    let identity = file_io::versioned_file_identity(runtime, file);
    if identity >> 32 == 0 {
        return response(OS_RESPONSE_ILLEGAL_OPERATION);
    }
    enqueue(runtime, Lane::Source, authority, range, identity)
}

pub(super) fn collect(
    runtime: &mut Ext2Runtime,
    worker: Word,
    channel: Word,
    ticket: Word,
) -> (Word, Word, Word) {
    if worker == 0 || runtime.async_read.peers[Lane::Source as usize].0 != worker {
        return response(OS_RESPONSE_PERMISSION_DENIED);
    }
    let slot = &mut runtime.async_read.jobs[Lane::Source as usize];
    let Some(job) = slot.as_ref().filter(|job| {
        job.ticket == ticket
            && matches!(job.authority, Authority::Source{channel:c, ..} if c == channel)
    }) else {
        return response(OS_RESPONSE_INVALID_DESCRIPTOR);
    };
    let Some(result) = job.result else {
        return response(vfs::VFS_RESPONSE_READ_CHANNEL_PENDING);
    };
    let job = slot.take().unwrap();
    let Authority::Source { controller, .. } = job.authority else {
        unreachable!()
    };
    // A mutation after notification can invalidate an immutable source.
    if result.0 == OS_RESPONSE_OK
        && (nanami_runtime::request_process_alive(controller) != Ok(true) || !job.current(runtime))
    {
        return response(OS_RESPONSE_INVALID_DESCRIPTOR);
    }
    result
}

pub(super) fn handles(code: Word) -> bool {
    matches!(
        code,
        vfs::VFS_REQUEST_FILE_READ_NOTIFY
            | vfs::VFS_REQUEST_FILE_SYNC_NOTIFY
            | vfs::VFS_REQUEST_FILE_SYNC_SUBMIT
            | vfs::VFS_REQUEST_FILE_SYNC_COLLECT
            | vfs::VFS_REQUEST_ATTACH_CACHED_READ
            | vfs::VFS_REQUEST_FILE_READ_SUBMIT
            | vfs::VFS_REQUEST_FILE_READ_COLLECT
    )
}

pub(super) fn file_request(
    runtime: &mut Ext2Runtime,
    request: ServiceRequest,
) -> Option<(Word, Word, Word)> {
    match request.code {
        vfs::VFS_REQUEST_FILE_SYNC_NOTIFY
        | vfs::VFS_REQUEST_FILE_SYNC_SUBMIT
        | vfs::VFS_REQUEST_FILE_SYNC_COLLECT => Some(background::sync_request(runtime, request)),
        vfs::VFS_REQUEST_ATTACH_CACHED_READ => Some(cached::attach(runtime, request)),
        vfs::VFS_REQUEST_FILE_READ_NOTIFY => {
            if request.arg0 == 0
                || request.arg1 != 0
                || request.arg2 != 0
                || request.arg3 != 0
                || find_session(runtime, request.identifier).is_none()
            {
                return Some(response(OS_RESPONSE_INVALID_ARGUMENT));
            }
            Some(attach_file(runtime, request.identifier, request.arg0))
        }
        vfs::VFS_REQUEST_FILE_READ_SUBMIT => Some(submit_file(runtime, request)),
        vfs::VFS_REQUEST_FILE_READ_COLLECT => Some(collect_file(runtime, request)),
        _ => None,
    }
}

fn attach_file(runtime: &mut Ext2Runtime, owner: Word, slot: Word) -> (Word, Word, Word) {
    let peer = runtime.async_read.peers[Lane::File as usize];
    if peer != (0, 0) && peer != (owner, slot)
        && (peer.0 == owner || nanami_runtime::request_process_alive(peer.0) != Ok(false)
            || !runtime.async_read.retire_file(peer.0))
    {
        return response(OS_RESPONSE_ILLEGAL_OPERATION);
    }
    let reply = attach_peer(runtime, Lane::File, owner, slot);
    if reply.0 != OS_RESPONSE_OK {
        return reply;
    }
    let reads = &mut runtime.async_read;
    let bytes = vfs::VFS_FILE_READ_COMPLETION_BYTES;
    if let Some((_, view)) = reads.file_completion {
        return (OS_RESPONSE_OK, view, bytes);
    }
    match nanami_runtime::request_shared_memory(owner, bytes) {
        Ok((local, view)) if local != 0 && local % bytes == 0 => {
            reads.file_completion = Some((local, view));
            (OS_RESPONSE_OK, view, bytes)
        }
        result => {
            // Sharing may already have published an alias. No later attach
            // may replace this endpoint on an uncertain allocation history.
            reads.failed = true;
            let error = result.err().unwrap_or(RequestError::Protocol);
            response(map_request_error_to_status(error))
        }
    }
}

fn submit_file(runtime: &mut Ext2Runtime, request: ServiceRequest) -> (Word, Word, Word) {
    if request.identifier == 0
        || runtime.async_read.peers[Lane::File as usize].0 != request.identifier
        || runtime.async_read.file_completion.is_none()
    {
        return response(vfs::VFS_RESPONSE_FILE_READ_DECLINED);
    }
    let Some(file) = runtime
        .handles
        .get(request.arg0)
        .copied()
        .filter(|file| file.active && file.owner_pid == request.identifier)
    else {
        return response(OS_RESPONSE_INVALID_DESCRIPTOR);
    };
    if file.mode & EXT2_S_IFMT != EXT2_S_IFREG {
        return response(OS_RESPONSE_ILLEGAL_OPERATION);
    }
    let Some((session, start)) = file_io::delegated_buffer(request, runtime) else {
        return response(OS_RESPONSE_INVALID_ARGUMENT);
    };
    if start
        .checked_add(request.arg2)
        .is_none_or(|end| end > session.shm_size)
        || request
            .arg1
            .checked_add(request.arg2)
            .is_none_or(|end| end > isize::MAX as Word)
    {
        return response(OS_RESPONSE_INVALID_ARGUMENT);
    }
    let identity = file_io::versioned_file_identity(runtime, file);
    if identity >> 32 == 0 || file.open_generation == 0 {
        return response(vfs::VFS_RESPONSE_FILE_READ_DECLINED);
    }
    let Some(output) = session.shm_local.checked_add(start) else {
        return response(OS_RESPONSE_INVALID_ARGUMENT);
    };
    let authority = Authority::File {
        owner: request.identifier,
        handle: request.arg0,
        generation: file.open_generation,
    };
    let range = Range {
        output,
        offset: request.arg1,
        bytes: request.arg2,
    };
    enqueue(runtime, Lane::File, authority, range, identity)
}

fn collect_file(runtime: &mut Ext2Runtime, request: ServiceRequest) -> (Word, Word, Word) {
    if request.identifier == 0
        || runtime.async_read.peers[Lane::File as usize].0 != request.identifier
    {
        return response(OS_RESPONSE_PERMISSION_DENIED);
    }
    if request.arg1 != 0 || request.arg2 != 0 || request.arg3 != 0 {
        return response(OS_RESPONSE_INVALID_ARGUMENT);
    }
    let file = &runtime.async_read.jobs[Lane::File as usize];
    if file
        .as_ref()
        .is_some_and(|job| job.ticket == request.arg0 && job.result.is_none())
    {
        // A watchdog may ask after a device notification failed to arrive.
        // Inspect the active block ticket through the same completion path.
        completed(runtime);
    }
    let slot = &mut runtime.async_read.jobs[Lane::File as usize];
    let Some(job) = slot.as_ref().filter(|job| job.ticket == request.arg0) else {
        return response(OS_RESPONSE_INVALID_DESCRIPTOR);
    };
    let Some(result) = job.result else {
        return response(vfs::VFS_RESPONSE_READ_CHANNEL_PENDING);
    };
    let job = slot.take().unwrap();
    // Ordinary reads linearize as the bytes enter the output window. A
    // subsequent file write need not invalidate a successful prefix.
    if job.file(runtime).is_none() {
        return response(OS_RESPONSE_INVALID_DESCRIPTOR);
    }
    result
}

fn enqueue(
    runtime: &mut Ext2Runtime,
    lane: Lane,
    authority: Authority,
    range: Range,
    identity: Word,
) -> (Word, Word, Word) {
    let reads = &mut runtime.async_read;
    if runtime.block_cache.write_generation() == 0 {
        if reads.failed {
            return response(OS_RESPONSE_FATAL);
        }
        return response(match lane {
            Lane::Source => OS_RESPONSE_ILLEGAL_OPERATION,
            Lane::File => vfs::VFS_RESPONSE_FILE_READ_DECLINED,
        });
    }
    if reads.jobs[lane as usize]
        .as_ref()
        .is_some_and(|job| lane == Lane::Source || job.result.is_none())
    {
        return response(vfs::VFS_RESPONSE_READ_CHANNEL_PENDING);
    }
    let ticket = reads.next_ticket;
    let Some(next) = ticket.checked_add(1) else {
        return response(OS_RESPONSE_FATAL);
    };
    let job = Job {
        authority,
        range,
        identity,
        ticket,
        copied: 0,
        pending: None,
        result: None,
    };
    if reads.failed {
        return read_after_failure(runtime, job, next);
    }
    reads.next_ticket = next;
    reads.jobs[lane as usize] = Some(job);
    let mut reads = core::mem::replace(&mut runtime.async_read, Reads::new());
    reads.drive(runtime, lane, Some(lane));
    let ready = reads.jobs[lane as usize]
        .as_ref()
        .is_some_and(|job| job.result.is_some());
    runtime.async_read = reads;
    (OS_RESPONSE_OK, ticket, Word::from(ready))
}

#[cold]
fn read_after_failure(runtime: &mut Ext2Runtime, mut job: Job, next: Word) -> (Word, Word, Word) {
    // A writeback error leaves the cache authoritative and the device
    // window quarantined. Only the ordinary reader has its own delegated
    // output and permits a short result at the first nonresident block.
    if !matches!(job.authority, Authority::File { .. })
        || runtime.block_cache.failure().is_none()
        || !job.current(runtime)
    {
        return response(OS_RESPONSE_FATAL);
    }
    // step only plans missing transfers. Never issue one or call drive
    // here, even after a late notification from the failed device.
    let result = match job.step(runtime, runtime.async_read.capacity) {
        Ok(None) => (OS_RESPONSE_OK, job.copied, 0),
        Ok(Some(_)) => job.failure(OS_RESPONSE_FATAL),
        Err(error) => job.failure(map_request_error_to_status(error)),
    };
    if result.0 != OS_RESPONSE_OK {
        return result;
    }
    job.result = Some(result);
    let ticket = job.ticket;
    let reads = &mut runtime.async_read;
    reads.next_ticket = next;
    reads.announce(Lane::File, &job, false);
    reads.jobs[Lane::File as usize] = Some(job);
    (OS_RESPONSE_OK, ticket, 1)
}

fn notify(lane: Lane) {
    let (slot, _) = lane.notify();
    let port = nanami_runtime::ipc::process_slot_descriptor(slot);
    if let Err(error) = nanami_runtime::ipc::notification_notify(port) {
        log_request_error(
            "[ext2-server] async read completion notification failed: ",
            error,
        );
    }
}

pub(super) fn completed(runtime: &mut Ext2Runtime) {
    let mut reads = core::mem::replace(&mut runtime.async_read, Reads::new());
    let background = reads.has_background_write();
    if background {
        reads.finish_background_io(runtime, false);
    }
    let mut preferred = Lane::Source;
    if let Some(lane) = reads.active {
        preferred = lane.other();
        let mut job = reads.jobs[lane as usize].take().unwrap();
        if reads.take_completion(runtime, &mut job) {
            reads.active = None;
            if job.result.is_some() {
                reads.announce(lane, &job, true);
            }
        }
        reads.jobs[lane as usize] = Some(job);
    }
    reads.drive(runtime, preferred, None);
    runtime.async_read = reads;
    if background && !runtime.async_read.has_background_write() {
        if let Err(error) = super::writeback::after_request(runtime) {
            log_request_error("[ext2-server] writeback scheduling failed: ", error);
        }
    }
}

impl Reads {
    pub(super) fn has_background_write(&self) -> bool {
        self.background.active()
    }
    fn announce(&self, lane: Lane, job: &Job, wake: bool) {
        if lane == Lane::File {
            let (local, _) = self.file_completion.unwrap();
            let (status, bytes, _) = job.result.unwrap();
            let completion = unsafe { &*(local as *const vfs::FileReadCompletion) };
            completion.status.store(status, Relaxed);
            completion.bytes.store(bytes, Relaxed);
            completion.ticket.store(job.ticket, Release);
        }
        if wake {
            notify(lane);
        }
    }

    fn drive(&mut self, runtime: &mut Ext2Runtime, preferred: Lane, quiet: Option<Lane>) {
        for lane in [preferred, preferred.other()] {
            // Only a newly submitted ordinary read can use its own output
            // window while the shared DMA window belongs to another job.
            // Never retry a queued miss on an unrelated wakeup.
            let new_file = lane == Lane::File && quiet == Some(Lane::File);
            if !new_file && (self.active.is_some() || self.has_background_write()) {
                break;
            }
            let Some(mut job) = self.jobs[lane as usize].take() else {
                continue;
            };
            if job.result.is_none() {
                if self.failed {
                    job.result = Some(job.failure(OS_RESPONSE_FATAL));
                } else {
                    self.advance(runtime, &mut job);
                }
                if job.pending.is_some() {
                    self.active = Some(lane);
                } else if job.result.is_some() {
                    self.announce(lane, &job, quiet != Some(lane));
                }
            }
            self.jobs[lane as usize] = Some(job);
        }
    }
    /// Returns true after a matching fenced completion, including an error.
    fn take_completion(&mut self, runtime: &mut Ext2Runtime, job: &mut Job) -> bool {
        let Some((ticket, transfer)) = job.pending.as_ref() else {
            return false;
        };
        match block::block_device_collect_read(runtime.block_port, *ticket) {
            Ok(None) => return false,
            Ok(Some(bytes)) if bytes == transfer.count * runtime.block_size => {
                let source =
                    unsafe { core::slice::from_raw_parts(self.window as *const u8, bytes) };
                if job.current(runtime) {
                    let transfer = job.pending.take().unwrap().1;
                    // A concurrent dispatch may have changed and evicted
                    // these blocks after DMA began, including shared inode
                    // table data. Use the current cache or submit again.
                    if transfer.write_generation == runtime.block_cache.write_generation() {
                        if transfer.cache {
                            cache_transfer(runtime, transfer.block, transfer.count, source);
                        }
                        if transfer.copy_bytes != 0 {
                            let end = transfer.copy_offset + transfer.copy_bytes;
                            job.output(transfer.copy_bytes)
                                .copy_from_slice(&source[transfer.copy_offset..end]);
                            job.copied += transfer.copy_bytes;
                        }
                    }
                } else {
                    job.result = Some(job.invalidated(runtime));
                }
            }
            result => {
                // Transport ambiguity poisons the window. No later request
                // may overwrite it even if the initial operation took effect.
                self.failed = true;
                let error = result.err().unwrap_or(RequestError::Protocol);
                job.result = Some(job.failure(map_request_error_to_status(error)));
            }
        }
        job.pending = None;
        true
    }

    fn advance(&mut self, runtime: &mut Ext2Runtime, job: &mut Job) {
        if job.result.is_some() {
            return;
        }
        if !job.current(runtime) {
            job.result = Some(job.invalidated(runtime));
            return;
        }
        let capacity = match job.authority {
            Authority::Source { .. } => self.capacity.min(runtime.block_shm_size),
            Authority::File { .. } => self.capacity,
        };
        match job.step(runtime, capacity) {
            // A cached prefix has already been copied. Resume at job.copied
            // and revalidate the handle after the current device fence.
            Ok(Some(_)) if self.active.is_some() || self.has_background_write() => return,
            Ok(Some(transfer)) => {
                let sectors = runtime.device_blocks_per_block;
                match block::block_device_submit_read(
                    runtime.block_port,
                    transfer.block * sectors,
                    transfer.count * sectors,
                    0,
                ) {
                    Ok((ticket, ready)) => {
                        job.pending = Some((ticket, transfer));
                        // Even a fast completion is driven by the loop again.
                        // A local completion notification uses the same path.
                        if ready {
                            nanami_runtime::ipc::preserve_interrupted_notification(
                                block::BLOCK_DEVICE_READ_NOTIFICATION,
                            );
                        }
                    }
                    Err(error) => {
                        self.failed = true;
                        job.result = Some(job.failure(map_request_error_to_status(error)));
                    }
                }
            }
            Ok(None) => {
                let identity = if matches!(job.authority, Authority::Source { .. }) {
                    job.identity
                } else {
                    0
                };
                job.result = Some((OS_RESPONSE_OK, job.copied, identity));
            }
            Err(error) => job.result = Some(job.failure(map_request_error_to_status(error))),
        }
    }
}

impl Job {
    fn file(&self, runtime: &Ext2Runtime) -> Option<FileHandle> {
        match self.authority {
            Authority::Source {
                controller, grant, ..
            } => {
                let (handle, _) = read_grants::resolve(runtime, controller, grant)?;
                Some(runtime.handles[handle])
            }
            Authority::File {
                owner,
                handle,
                generation,
            } => runtime.handles.get(handle).copied().filter(|file| {
                file.active && file.owner_pid == owner && file.open_generation == generation
            }),
        }
    }

    fn current(&self, runtime: &mut Ext2Runtime) -> bool {
        self.file(runtime)
            .is_some_and(|file| file_io::versioned_file_identity(runtime, file) == self.identity)
    }

    fn failure(&self, status: Word) -> (Word, Word, Word) {
        if matches!(self.authority, Authority::File { .. }) && self.copied != 0 {
            return (OS_RESPONSE_OK, self.copied, 0);
        }
        response(status)
    }

    fn invalidated(&self, runtime: &Ext2Runtime) -> (Word, Word, Word) {
        if matches!(self.authority, Authority::File { .. }) && self.file(runtime).is_some() {
            // A positioned read that has exposed no bytes can be retried.
            return self.failure(vfs::VFS_RESPONSE_FILE_READ_DECLINED);
        }
        response(OS_RESPONSE_INVALID_DESCRIPTOR)
    }

    fn output(&mut self, bytes: usize) -> &mut [u8] {
        // The channel owns this validated region until the ticket is collected.
        unsafe {
            core::slice::from_raw_parts_mut((self.range.output + self.copied) as *mut u8, bytes)
        }
    }

    fn step(
        &mut self,
        runtime: &mut Ext2Runtime,
        capacity: usize,
    ) -> Result<Option<Transfer>, RequestError> {
        let generation = runtime.block_cache.write_generation();
        if generation == 0 {
            return Err(RequestError::Unsupported);
        }
        let inode_no = self.identity as u32;
        let inode = match inode_read::read_inode_cached(runtime, inode_no)? {
            Ok(inode) => inode,
            Err(block) => return Ok(Some(Transfer::metadata(block, generation))),
        };
        let end = self
            .range
            .bytes
            .min((inode.size as usize).saturating_sub(self.range.offset));
        let block_bytes = runtime.block_size;
        // Large source reads build a separate snapshot in the caller. Keep
        // the inode and indirect-block cache useful while streaming data.
        let stream = end > runtime.block_cache.io_budget_bytes()
            && (matches!(self.authority, Authority::File { .. })
                || option_env!("NANAMI_EXT2_STREAM_SOURCE_READ") == Some("1"));
        while self.copied < end {
            let offset = self.range.offset + self.copied;
            let in_block = offset % block_bytes;
            let remaining = end - self.copied;
            let maximum = (in_block + remaining)
                .div_ceil(block_bytes)
                .min(capacity / block_bytes);
            let (block, count) =
                match data_run::plan_read_data_run(runtime, &inode, offset / block_bytes, maximum)?
                {
                    Ok(run) => run,
                    Err(block) => return Ok(Some(Transfer::metadata(block, generation))),
                };
            if block == 0 {
                let bytes = remaining.min(count * block_bytes - in_block);
                self.output(bytes).fill(0);
                self.copied += bytes;
                continue;
            }
            let block = block as usize;
            validate_run_in_window(runtime, block, count, capacity)?;
            let gap = runtime.block_cache.read_gaps(block..block + count).next();
            if let Some(gap) = &gap {
                if gap.start == block {
                    let count = gap.len();
                    return Ok(Some(Transfer {
                        block,
                        count,
                        copy_offset: in_block,
                        copy_bytes: remaining.min(count * block_bytes - in_block),
                        cache: !stream,
                        write_generation: generation,
                    }));
                }
            }
            let cached = gap.map_or(count, |gap| gap.start - block);
            let bytes = remaining.min(cached * block_bytes - in_block);
            if !runtime
                .block_cache
                .load_range(block, in_block, self.output(bytes))
            {
                return Err(RequestError::Protocol);
            }
            self.copied += bytes;
        }
        Ok(None)
    }
}

impl Transfer {
    fn metadata(block: usize, write_generation: usize) -> Self {
        Self {
            block,
            count: 1,
            copy_offset: 0,
            copy_bytes: 0,
            cache: true,
            write_generation,
        }
    }
}

fn cache_transfer(runtime: &mut Ext2Runtime, block: usize, count: usize, data: &[u8]) {
    let end = block + count;
    let mut cursor = block;
    let block_bytes = runtime.block_size;
    // Another request can fill these blocks while DMA is pending. Never
    // replace an entry that is now resident, in particular dirty data.
    while cursor < end {
        let next = runtime.block_cache.read_gaps(cursor..end).next();
        let Some(gap) = next else {
            break;
        };
        let start = (gap.start - block) * block_bytes;
        let stop = (gap.end - block) * block_bytes;
        runtime
            .block_cache
            .store_read_misses(gap.start, &data[start..stop]);
        cursor = gap.end;
    }
}
