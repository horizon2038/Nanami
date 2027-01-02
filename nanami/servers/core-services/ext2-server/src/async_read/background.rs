//! Periodic and explicit writeback. Providers can supply an independent
//! write window, or just release ext2 while a durability barrier runs.
use super::*;
use crate::block_cache::{BlockKind, PeriodicFence, StagedWrites, WritebackFailure};

const SLOT_SYNC_NOTIFY: Word = 28;

struct Sync {
    ticket: Word,
    status: Option<Word>,
}

#[derive(Clone, Copy)]
enum Operation {
    Write { first: usize, count: usize },
    // A single contiguous data command. No metadata selection or fence.
    Stream { first: usize, count: usize, due: bool },
    Barrier,
    Periodic(PeriodicFence),
}

pub(super) struct Writeback {
    enabled: bool,
    pending: Option<(Word, Operation)>,
    staged: Option<StagedWrites>,
    progressed: bool,
    peer: Option<(Word, Word)>,
    sync: Option<Sync>,
}

impl Writeback {
    pub(super) const fn new() -> Self {
        Self {
            enabled: false,
            pending: None,
            staged: None,
            progressed: false,
            peer: None,
            sync: None,
        }
    }

    pub(super) fn enable(&mut self, port: Word) {
        self.enabled = block::block_device_async_writeback_supported(port) == Ok(true);
        if self.enabled && !cfg!(test) {
            nanami_runtime::println!("[ext2-server] asynchronous data writeback enabled");
        }
    }

    pub(super) fn open_flush(&mut self, port: Word, scratch: Word, scratch_bytes: usize) {
        match block::block_device_open_async_flush(port, nanami_runtime::PROCESS_SLOT_NOTIFICATION) {
            Ok(()) => {
                self.enabled = true;
                let mut capacity = 0;
                if let Ok((window, bytes)) = block::block_device_open_periodic_writes(port) {
                    self.staged = StagedWrites::new(window, bytes, scratch, scratch_bytes);
                    if self.staged.is_some() {
                        capacity = bytes;
                    }
                }
                if !cfg!(test) {
                    nanami_runtime::println!(
                        "[ext2-server] asynchronous FLUSH enabled writeback-window={}", capacity,
                    );
                }
            }
            Err(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION | OS_RESPONSE_INVALID_ARGUMENT))
            | Err(RequestError::Unsupported) => {}
            // Registration may have succeeded at the provider. Do not open
            // a second session. No disk command has been issued yet.
            Err(error) => log_request_error("[ext2-server] async FLUSH registration: ", error),
        }
    }

    pub(super) fn retire(&mut self, owner: Word) {
        if self.peer.is_some_and(|(pid, _)| pid == owner) {
            // Only the notification and result belong to this client.
            // Any pending writes and barriers must run to completion.
            self.peer = None;
            self.sync = None;
        }
    }

    pub(super) fn active(&self) -> bool {
        self.pending.is_some()
    }
}

pub(super) fn sync_request(
    runtime: &mut Ext2Runtime, request: ServiceRequest,
) -> (Word, Word, Word) {
    let owner = request.identifier;
    if request.arg1 != 0 || request.arg2 != 0 || request.arg3 != 0
        || find_session(runtime, owner).is_none()
    {
        return response(OS_RESPONSE_INVALID_ARGUMENT);
    }
    let reads = &mut runtime.async_read;
    let background = &mut reads.background;
    if request.code == vfs::VFS_REQUEST_FILE_SYNC_NOTIFY {
        if !periodic_barriers() || !background.enabled || reads.failed || request.arg0 == 0 {
            return response(OS_RESPONSE_ILLEGAL_OPERATION);
        }
        if let Some(peer) = background.peer {
            if peer == (owner, request.arg0) { return response(OS_RESPONSE_OK); }
            if peer.0 == owner || nanami_runtime::request_process_alive(peer.0) != Ok(false) {
                return response(OS_RESPONSE_ILLEGAL_OPERATION);
            }
            background.retire(peer.0);
        }
        if let Err(e) = nanami_runtime::request_notification_port_copy(
            owner, request.arg0, SLOT_SYNC_NOTIFY, vfs::VFS_FILE_SYNC_NOTIFICATION,
        ) {
            return response(map_request_error_to_status(e));
        }
        background.peer = Some((owner, request.arg0));
        return response(OS_RESPONSE_OK);
    }
    if !background.peer.is_some_and(|(pid, _)| pid == owner) {
        return response(OS_RESPONSE_PERMISSION_DENIED);
    }
    if request.code == vfs::VFS_REQUEST_FILE_SYNC_COLLECT {
        let ticket = request.arg0;
        let Some(sync) = background.sync.as_ref().filter(|s| s.ticket == ticket) else {
            return response(OS_RESPONSE_INVALID_ARGUMENT);
        };
        if sync.status.is_none() {
            // A watchdog probe also recovers a lost device notification.
            completed(runtime);
        }
        let background = &mut runtime.async_read.background;
        let Some(status) = background.sync.as_ref().and_then(|s| s.status) else {
            return (vfs::VFS_RESPONSE_FILE_SYNC_PENDING, ticket, 0);
        };
        background.sync = None;
        return (status, ticket, 0);
    }
    if background.sync.is_some() {
        return response(OS_RESPONSE_ILLEGAL_OPERATION);
    }
    let ticket = reads.next_ticket;
    let Some(next) = ticket.checked_add(1) else {
        return response(OS_RESPONSE_FATAL);
    };
    match crate::writeback::prepare_sync(runtime, owner, Some(request.arg0)) {
        Err(status) => return response(status),
        Ok(false) => return response(OS_RESPONSE_OK),
        Ok(true) => {}
    }
    // A periodic snapshot may predate the last write to this file. Drain it
    // before selecting this generation. Never join an older device fence.
    if let Err(e) = settle_background(runtime) {
        return response(map_request_error_to_status(e));
    }
    let reads = &runtime.async_read;
    if reads.failed || reads.active.is_some() {
        return response(flush_blocks(runtime).map_or_else(map_request_error_to_status, |()| OS_RESPONSE_OK));
    }
    let mut reads = core::mem::replace(&mut runtime.async_read, Reads::new());
    let result = reads.submit_periodic(runtime, BlockKind::Data);
    runtime.async_read = reads;
    if let Err(e) = result {
        return response(map_request_error_to_status(e));
    }
    if !runtime.async_read.has_background_write() {
        return response(OS_RESPONSE_OK);
    }
    runtime.async_read.next_ticket = next;
    runtime.async_read.background.sync = Some(Sync { ticket, status: None });
    (OS_RESPONSE_OK, ticket, 0)
}

/// Overlap a long sequential writer with one device command. A periodic
/// or explicit flush still drains the command and owns both barriers.
pub(crate) fn stream_writeback(runtime: &mut Ext2Runtime) -> Result<(), RequestError> {
    let reads = &mut runtime.async_read;
    if !reads.background.enabled || reads.failed || reads.background.active()
        || reads.background.sync.is_some() || reads.active.is_some()
        || reads.jobs.iter().flatten().any(|job| job.result.is_none())
    {
        return Ok(());
    }
    let Some(staged) = reads.background.staged.as_mut() else { return Ok(()); };
    runtime.block_cache.check_writable()?;
    let Some((first, count)) = runtime.block_cache.stage_stream(staged, runtime.block_shm_size)
        else { return Ok(()); };
    let mut reads = core::mem::replace(&mut runtime.async_read, Reads::new());
    let result = reads.submit_background(runtime, Operation::Stream { first, count, due: false });
    runtime.async_read = reads;
    result
}

pub(crate) fn periodic_writeback(runtime: &mut Ext2Runtime) -> Result<(), RequestError> {
    if !runtime.async_read.background.enabled || runtime.async_read.failed {
        return flush_blocks(runtime);
    }
    if runtime.async_read.has_background_write() {
        // A full-window write has no barrier of its own. Hand this timer
        // tick to its completion so streaming cannot starve periodic sync.
        if let Some((_, Operation::Stream { due, .. })) = &mut runtime.async_read.background.pending {
            *due = true;
        }
        // A "nonblocking" collect is still a synchronous IPC. In particular
        // USB cannot receive it while it is transferring the next extent.
        // Probe for a lost notification only after a full quiet interval.
        if !runtime.async_read.background.progressed {
            completed(runtime);
        }
        runtime.async_read.background.progressed = false;
        return crate::writeback::after_request(runtime);
    }
    if runtime
        .async_read
        .jobs
        .iter()
        .flatten()
        .any(|job| job.result.is_none())
    {
        return crate::writeback::after_request(runtime);
    }
    runtime.block_cache.check_writable()?;
    let mut reads = core::mem::replace(&mut runtime.async_read, Reads::new());
    let result = if reads.window != 0 && super::writeback::file_sync_enabled() {
        // A queued read has not acquired this window. The next DMA command
        // owns its bytes until the corresponding device fence.
        let window =
            unsafe { core::slice::from_raw_parts_mut(reads.window as *mut u8, reads.capacity) };
        runtime.block_cache.prepare_background_write(window)
    } else {
        Ok(None)
    };
    let pending = match result {
        Ok(Some((_, 0))) => reads
            .submit_background(runtime, Operation::Barrier)
            .map(|()| true),
        Ok(Some((first, count))) => reads
            .submit_background(runtime, Operation::Write { first, count })
            .map(|()| true),
        Ok(None) if periodic_barriers() && runtime.block_cache.is_dirty() =>
            reads.submit_periodic(runtime, BlockKind::Data).map(|()| true),
        Ok(None) => Ok(false),
        Err(error) => Err(error),
    };
    runtime.async_read = reads;
    if pending? {
        runtime.async_read.background.progressed = false;
        // Keep one timer while dirty state remains, including while a device
        // fence is outstanding. The notification usually completes it first.
        crate::writeback::after_request(runtime)
    } else {
        flush_blocks(runtime)
    }
}

/// Preserve any unsent bytes on a conflicting store. If that fails,
/// drain before modifying any row.
pub(crate) fn before_store(
    runtime: &mut Ext2Runtime, block: usize, count: usize,
) -> Result<(), RequestError> {
    if !runtime.async_read.has_background_write() {
        return Ok(());
    }
    if periodic_barriers() && matches!(
        runtime.async_read.background.pending,
        Some((_, Operation::Periodic(PeriodicFence { follow: true, .. })))
    ) && !runtime.block_cache.preserve_pending_metadata(block, count) {
        drain(runtime, false)?;
    }
    // An oversized generation pins only its not-yet-staged suffix. Recheck
    // after a data drain, which can select a new metadata suffix.
    if runtime.async_read.background.staged.as_mut()
        .is_some_and(|s| !s.preserve(&runtime.block_cache, block, count))
    {
        settle_background(runtime)?;
    }
    Ok(())
}

/// Pressure, freeze, range submission and explicit sync require the last
/// fence too. Each pass belongs to one snapshot, so draining is bounded.
pub(crate) fn settle_background(runtime: &mut Ext2Runtime) -> Result<(), RequestError> {
    drain(runtime, true)
}

fn drain(runtime: &mut Ext2Runtime, through_final: bool) -> Result<(), RequestError> {
    if runtime.async_read.has_background_write() {
        let mut reads = core::mem::replace(&mut runtime.async_read, Reads::new());
        reads.finish_background_io(runtime, true);
        if through_final && reads.has_background_write() {
            reads.finish_background_io(runtime, true);
        }
        runtime.async_read = reads;
        // Resume queued reads only after this caller releases its scratch.
        wake();
    }
    runtime.block_cache.check_writable()
}

fn wake() {
    nanami_runtime::ipc::preserve_interrupted_notification(block::BLOCK_DEVICE_READ_NOTIFICATION);
}

impl Reads {
    pub(crate) fn metadata_busy(&self) -> bool {
        self.background.pending.is_some_and(|(_, op)| !matches!(op, Operation::Stream { .. }))
    }

    fn submit_periodic(
        &mut self,
        runtime: &mut Ext2Runtime,
        first: BlockKind,
    ) -> Result<(), RequestError> {
        // The ordinary scratch also bounds each device command. A staged
        // pass pins any suffix that does not fit the independent window.
        let scratch = unsafe {
            core::slice::from_raw_parts_mut(runtime.block_shm as *mut u8, runtime.block_shm_size)
        };
        if let Some(fence) = runtime.block_cache.submit_periodic(
            runtime.block_port, scratch, runtime.device_blocks_per_block, first,
            self.background.staged.as_mut(),
        )? {
            self.submit_background(runtime, Operation::Periodic(fence))?;
        }
        Ok(())
    }

    fn submit_background(
        &mut self,
        runtime: &mut Ext2Runtime,
        operation: Operation,
    ) -> Result<(), RequestError> {
        let submitted = match operation {
            Operation::Stream { first, count, .. } => {
                let ratio = runtime.device_blocks_per_block;
                block::block_device_submit_write_at(runtime.block_port, first * ratio, count * ratio, 0)
            }
            Operation::Write { first, count } => {
                let ratio = runtime.device_blocks_per_block;
                block::block_device_submit_write(runtime.block_port, first * ratio, count * ratio)
            }
            Operation::Periodic(fence) => {
                let front = match self.background.staged.as_mut() {
                    Some(staged) => staged.front(&runtime.block_cache, fence.kind),
                    None => Ok(None),
                };
                match front {
                    Ok(Some((first, count, offset))) => {
                        let ratio = runtime.device_blocks_per_block;
                        block::block_device_submit_write_at(
                            runtime.block_port, first * ratio, count * ratio, offset,
                        )
                    }
                    Ok(None) => block::block_device_submit_flush(runtime.block_port),
                    Err(error) => Err(error),
                }
            }
            Operation::Barrier => block::block_device_submit_flush(runtime.block_port),
        };
        match submitted {
            Ok((ticket, ready)) => {
                self.background.pending = Some((ticket, operation));
                if ready {
                    wake();
                }
                Ok(())
            }
            Err(error) => {
                self.fail_background(runtime, operation, error);
                Err(error)
            }
        }
    }

    pub(super) fn finish_background_io(&mut self, runtime: &mut Ext2Runtime, wait: bool) {
        self.advance_writeback(runtime, wait);
        // Both notification processing and a synchronous drain can finish
        // the last fence. A data completion alone may have started metadata.
        if self.background.active() {
            return;
        }
        if let Some(sync) = self.background.sync.as_mut().filter(|s| s.status.is_none()) {
            sync.status = Some(runtime.block_cache.check_writable()
                .map_or_else(map_request_error_to_status, |()| OS_RESPONSE_OK));
            let port = nanami_runtime::ipc::process_slot_descriptor(SLOT_SYNC_NOTIFY);
            if let Err(e) = nanami_runtime::ipc::notification_notify(port) {
                log_request_error("[ext2-server] sync completion notification failed: ", e);
            }
        }
    }

    fn advance_writeback(&mut self, runtime: &mut Ext2Runtime, wait: bool) {
        // Notifications advance one command. A blocking drain consumes
        // exactly this pass, including its barrier, before returning.
        let operation = loop {
            let Some((ticket, operation)) = self.background.pending else { return; };
            let expected = match operation {
                Operation::Write { count, .. } | Operation::Stream { count, .. } => count * runtime.block_size,
                Operation::Periodic(_) => self.background.staged.as_ref()
                    .and_then(|s| s.runs.front()).map_or(0, |run| run.count * runtime.block_size),
                Operation::Barrier => 0,
            };
            let collected = block::block_device_collect_writeback(runtime.block_port, ticket, wait);
            if collected == Ok(None) && !wait {
                return;
            }
            self.background.pending = None;
            if collected != Ok(Some(expected)) {
                self.fail_background(runtime, operation, collected.err().unwrap_or(RequestError::Protocol));
                return;
            }
            self.background.progressed = true;
            if !matches!(operation, Operation::Periodic(_))
                || self.background.staged.as_mut().and_then(|s| s.runs.pop_front()).is_none()
            {
                break operation;
            }
            if self.submit_background(runtime, operation).is_err() || !wait {
                return;
            }
        };
        match operation {
            Operation::Write { first, count } => {
                runtime.block_cache.complete_background_write(first, count);
                if wait {
                    runtime.block_cache.finish_background_write(false);
                } else {
                    // The matching completion releases the DMA window for the
                    // next physical extent from the same bounded selection.
                    let window = unsafe {
                        core::slice::from_raw_parts_mut(self.window as *mut u8, self.capacity)
                    };
                    let (first, count) = runtime
                        .block_cache
                        .stage_background_run(window, first + count);
                    let operation = if count == 0 {
                        Operation::Barrier
                    } else {
                        Operation::Write { first, count }
                    };
                    let _ = self.submit_background(runtime, operation);
                }
            }
            Operation::Stream { due, .. } => {
                // A blocking drain has its own subsequent sync/pressure
                // operation. A timer-driven completion can continue now.
                if due && !wait {
                    if let Err(error) = self.submit_periodic(runtime, BlockKind::Data) {
                        log_request_error("[ext2-server] periodic writeback failed: ", error);
                    }
                }
            }
            Operation::Barrier => runtime.block_cache.finish_background_write(true),
            Operation::Periodic(fence) => {
                runtime.block_cache.finish_periodic(fence.kind);
                if fence.follow {
                    if let Err(error) = self.submit_periodic(runtime, BlockKind::Metadata) {
                        // Both submission paths retain the failure in the cache.
                        log_request_error("[ext2-server] metadata writeback failed: ", error);
                    }
                }
            }
        }
    }

    fn fail_background(
        &mut self,
        runtime: &mut Ext2Runtime,
        operation: Operation,
        error: RequestError,
    ) {
        // No completion proof. Never submit using the same window again,
        // and keep dirty bytes available for readers and error reporting.
        self.failed = true;
        let (flush, block, blocks) = match operation {
            Operation::Write { first, count } | Operation::Stream { first, count, .. } => (false, first, count),
            Operation::Periodic(_) => self.background.staged.as_ref()
                .and_then(|s| s.runs.front())
                .map_or((true, 0, 0), |run| (false, run.first, run.count)),
            Operation::Barrier => (true, 0, 0),
        };
        runtime.block_cache.fail_background_write(WritebackFailure {
            error,
            kind: match operation {
                Operation::Periodic(fence) => fence.kind,
                _ => BlockKind::Data,
            },
            flush,
            block,
            blocks,
        });
        log_request_error("[ext2-server] asynchronous writeback failed: ", error);
    }
}
