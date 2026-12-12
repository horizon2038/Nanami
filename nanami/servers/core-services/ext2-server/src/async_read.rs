//! Device completions return to the filesystem's single metadata owner.
use super::*;
use nanami_client::{block, vfs};
use nanami_runtime::{
    OS_RESPONSE_FATAL, OS_RESPONSE_ILLEGAL_OPERATION, OS_RESPONSE_INVALID_ARGUMENT,
    OS_RESPONSE_INVALID_DESCRIPTOR, OS_RESPONSE_OK, OS_RESPONSE_PERMISSION_DENIED,
};

#[path = "async_read/background.rs"]
mod background;
pub(super) use background::{periodic_writeback, settle_background};

const SLOT_READ_NOTIFY: Word = 30;

pub(super) struct Reads {
    worker: Word,
    slot: Word,
    window: Word,
    capacity: usize,
    next_ticket: Word,
    failed: bool,
    job: Option<Job>,
    background: background::Writeback,
}

pub(super) struct Input {
    pub channel: Word,
    pub controller: Word,
    pub grant: Word,
    pub output: Word,
    pub offset: usize,
    pub bytes: usize,
}

struct Job {
    input: Input,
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
}

impl Reads {
    pub(super) const fn new() -> Self {
        Self {
            worker: 0,
            slot: 0,
            window: 0,
            capacity: 0,
            next_ticket: 1,
            failed: false,
            job: None,
            background: background::Writeback::new(),
        }
    }

    pub(super) fn owns_channel(&self, token: Word) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| job.input.channel == token)
    }

    pub(super) fn release_channel(&mut self, token: Word) -> bool {
        if let Some(job) = self.job.as_ref().filter(|job| job.input.channel == token) {
            if job.result.is_none() {
                return false;
            }
            // A terminal job cannot make another store to the channel window.
            // A failed block RPC can still DMA into the separate block window.
            self.job = None;
        }
        true
    }
}

fn response(status: Word) -> (Word, Word, Word) {
    (status, 0, 0)
}

pub(super) fn configure(runtime: &mut Ext2Runtime) {
    if !cfg!(test) && option_env!("NANAMI_EXT2_ASYNC_CHANNEL") != Some("1") {
        return;
    }
    let reads = &mut runtime.async_read;
    match block::block_device_open_async_read(
        runtime.block_port,
        runtime.block_shm_size,
        nanami_runtime::PROCESS_SLOT_NOTIFICATION,
    ) {
        Ok((window, bytes)) if bytes >= runtime.block_size => {
            reads.window = window;
            reads.capacity = bytes;
            if (cfg!(test) || option_env!("NANAMI_EXT2_ASYNC_WRITEBACK") == Some("1"))
                && super::writeback::file_sync_enabled()
            {
                reads.background.enable(runtime.block_port);
            }
        }
        Err(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION | OS_RESPONSE_INVALID_ARGUMENT))
        | Err(RequestError::Unsupported) => {}
        result => {
            reads.failed = true;
            let error = result.err().unwrap_or(RequestError::Protocol);
            log_request_error("[ext2-server] async block window: ", error);
        }
    }
}

pub(super) fn attach(runtime: &mut Ext2Runtime, worker: Word, slot: Word) -> (Word, Word, Word) {
    let reads = &mut runtime.async_read;
    if reads.failed {
        return response(OS_RESPONSE_FATAL);
    }
    if reads.window == 0 {
        return response(OS_RESPONSE_ILLEGAL_OPERATION);
    }
    if reads.worker == worker && reads.slot == slot {
        return response(OS_RESPONSE_OK);
    }
    if reads.worker != 0
        && (reads.job.is_some() || nanami_runtime::request_process_alive(reads.worker) != Ok(false))
    {
        return response(OS_RESPONSE_ILLEGAL_OPERATION);
    }
    if let Err(error) = nanami_runtime::request_notification_port_copy(
        worker,
        slot,
        SLOT_READ_NOTIFY,
        vfs::VFS_READ_CHANNEL_NOTIFICATION,
    ) {
        reads.failed = true;
        return response(map_request_error_to_status(error));
    }
    reads.worker = worker;
    reads.slot = slot;
    response(OS_RESPONSE_OK)
}

pub(super) fn submit(
    runtime: &mut Ext2Runtime,
    worker: Word,
    input: Input,
    file: FileHandle,
) -> (Word, Word, Word) {
    if runtime.async_read.failed {
        return response(OS_RESPONSE_FATAL);
    }
    if runtime.async_read.worker != worker || worker == 0 {
        return response(OS_RESPONSE_ILLEGAL_OPERATION);
    }
    if runtime.async_read.job.is_some() {
        return response(vfs::VFS_RESPONSE_READ_CHANNEL_PENDING);
    }
    let identity = file_io::versioned_file_identity(runtime, file);
    if identity >> 32 == 0 {
        return response(OS_RESPONSE_ILLEGAL_OPERATION);
    }
    let mut reads = core::mem::replace(&mut runtime.async_read, Reads::new());
    let ticket = reads.next_ticket;
    let reply = if let Some(next_ticket) = ticket.checked_add(1) {
        reads.next_ticket = next_ticket;
        let mut job = Job {
            input,
            identity,
            ticket,
            copied: 0,
            pending: None,
            result: None,
        };
        if !reads.has_background_write() {
            reads.advance(runtime, &mut job);
        }
        let ready = Word::from(job.result.is_some());
        reads.job = Some(job);
        (OS_RESPONSE_OK, ticket, ready)
    } else {
        response(OS_RESPONSE_FATAL)
    };
    runtime.async_read = reads;
    reply
}

pub(super) fn collect(
    runtime: &mut Ext2Runtime,
    worker: Word,
    channel: Word,
    ticket: Word,
) -> (Word, Word, Word) {
    let reads = &mut runtime.async_read;
    if worker != reads.worker || worker == 0 {
        return response(OS_RESPONSE_PERMISSION_DENIED);
    }
    let Some(job) = reads
        .job
        .as_ref()
        .filter(|job| job.ticket == ticket && job.input.channel == channel)
    else {
        return response(OS_RESPONSE_INVALID_DESCRIPTOR);
    };
    let Some(result) = job.result else {
        return response(vfs::VFS_RESPONSE_READ_CHANNEL_PENDING);
    };
    // A mutation can occur even after the complete notification was sent.
    // Verify the file and grant once more before authorizing source publication.
    let job = reads.job.take().unwrap();
    if result.0 == OS_RESPONSE_OK
        && (nanami_runtime::request_process_alive(job.input.controller) != Ok(true)
            || !job.current(runtime))
    {
        return response(OS_RESPONSE_INVALID_DESCRIPTOR);
    }
    result
}

pub(super) fn completed(runtime: &mut Ext2Runtime) {
    let mut reads = core::mem::replace(&mut runtime.async_read, Reads::new());
    let background = reads.has_background_write();
    if background {
        reads.finish_background_io(runtime, false);
    }
    if let Some(mut job) = reads.job.take() {
        if !reads.has_background_write() && job.result.is_none()
            && (job.pending.is_none() || reads.take_completion(runtime, &mut job))
        {
            if reads.failed {
                job.result = Some(response(OS_RESPONSE_FATAL));
            } else {
                reads.advance(runtime, &mut job);
            }
            if job.result.is_some() {
                let notify = nanami_runtime::ipc::process_slot_descriptor(SLOT_READ_NOTIFY);
                if let Err(error) = nanami_runtime::ipc::notification_notify(notify) {
                    log_request_error(
                        "[ext2-server] async read completion notification failed: ",
                        error,
                    );
                }
            }
        }
        reads.job = Some(job);
    }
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
                    cache_transfer(runtime, transfer.block, transfer.count, source);
                    if transfer.copy_bytes != 0 {
                        let end = transfer.copy_offset + transfer.copy_bytes;
                        job.output(transfer.copy_bytes)
                            .copy_from_slice(&source[transfer.copy_offset..end]);
                        job.copied += transfer.copy_bytes;
                    }
                } else {
                    job.result = Some(response(OS_RESPONSE_INVALID_DESCRIPTOR));
                }
            }
            result => {
                // Transport ambiguity poisons the window. No later request
                // may overwrite it even if the initial operation took effect.
                self.failed = true;
                let error = result.err().unwrap_or(RequestError::Protocol);
                job.result = Some(response(map_request_error_to_status(error)));
            }
        }
        job.pending = None;
        true
    }

    fn advance(&mut self, runtime: &mut Ext2Runtime, job: &mut Job) {
        if job.result.is_some() {
            return;
        }
        match job.step(runtime, self.capacity) {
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
                        job.result = Some(response(map_request_error_to_status(error)));
                    }
                }
            }
            Ok(None) => job.result = Some((OS_RESPONSE_OK, job.copied, job.identity)),
            Err(error) => job.result = Some(response(map_request_error_to_status(error))),
        }
    }
}

impl Job {
    fn current(&self, runtime: &mut Ext2Runtime) -> bool {
        let Some((index, _)) =
            read_grants::resolve(runtime, self.input.controller, self.input.grant)
        else {
            return false;
        };
        let file = runtime.handles[index];
        file_io::versioned_file_identity(runtime, file) == self.identity
    }

    fn output(&mut self, bytes: usize) -> &mut [u8] {
        // The channel owns this validated region until the ticket is collected.
        unsafe {
            core::slice::from_raw_parts_mut((self.input.output + self.copied) as *mut u8, bytes)
        }
    }

    fn step(
        &mut self,
        runtime: &mut Ext2Runtime,
        capacity: usize,
    ) -> Result<Option<Transfer>, RequestError> {
        if !self.current(runtime) {
            return Err(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR));
        }
        let inode_no = self.identity as u32;
        let inode = match inode_read::read_inode_cached(runtime, inode_no)? {
            Ok(inode) => inode,
            Err(block) => return Ok(Some(Transfer::metadata(block))),
        };
        let end = self
            .input
            .bytes
            .min((inode.size as usize).saturating_sub(self.input.offset));
        let block_bytes = runtime.block_size;
        while self.copied < end {
            let offset = self.input.offset + self.copied;
            let in_block = offset % block_bytes;
            let remaining = end - self.copied;
            let maximum = (in_block + remaining)
                .div_ceil(block_bytes)
                .min(capacity / block_bytes);
            let (block, count) =
                match data_run::plan_read_data_run(runtime, &inode, offset / block_bytes, maximum)?
                {
                    Ok(run) => run,
                    Err(block) => return Ok(Some(Transfer::metadata(block))),
                };
            if block == 0 {
                let bytes = remaining.min(count * block_bytes - in_block);
                self.output(bytes).fill(0);
                self.copied += bytes;
                continue;
            }
            let block = block as usize;
            validate_run(runtime, block, count)?;
            let gap = runtime.block_cache.read_gaps(block..block + count).next();
            if let Some(gap) = &gap {
                if gap.start == block {
                    let count = gap.len();
                    return Ok(Some(Transfer {
                        block,
                        count,
                        copy_offset: in_block,
                        copy_bytes: remaining.min(count * block_bytes - in_block),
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
    fn metadata(block: usize) -> Self {
        Self {
            block,
            count: 1,
            copy_offset: 0,
            copy_bytes: 0,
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
