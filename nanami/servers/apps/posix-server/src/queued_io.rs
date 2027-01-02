//! Own the FIFO mailbox's provider window independently of synchronous IPC.
use super::*;
use core::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};
use nanami_client::vfs;

const COMPLETION_SLOT: Word = 24;

pub(super) fn enabled() -> bool {
    cfg!(test) || FileIoQueue::configured() != FileIoQueue::Disabled
}

pub(super) struct Endpoint {
    peer: Word,
    local: Word,
    suffix: Word,
    ticket: Word,
    enabled: bool,
    sync_only: bool,
    async_sync: bool,
    pending_sync: Option<(Word, Word)>,
    read_completion: Word,
    failed: bool,
    pending: Option<Read>,
    consumption: Option<Consumption>,
}

struct Read {
    sequence: Word,
    ticket: Word,
    open: usize,
    position: Option<Word>,
    len: Word,
    offset: Word,
    delegate: Word,
}

struct Consumption {
    sequence: Word,
    open: usize,
    position: Word,
    available: Word,
}

impl Endpoint {
    pub(super) const fn new() -> Self {
        Self {
            peer: 0,
            local: 0,
            suffix: 0,
            ticket: 0,
            enabled: false,
            sync_only: false,
            async_sync: false,
            pending_sync: None,
            read_completion: 0,
            failed: false,
            pending: None,
            consumption: None,
        }
    }

    pub(super) fn attach(&mut self, runtime: &mut Runtime, request: ServiceRequest) -> ReplyAction {
        let sync_only = request.arg2 == POSIX_FILE_SYNC_PROTOCOL;
        let mode = if sync_only { FileIoQueue::Sync } else { FileIoQueue::Transfers };
        if !cfg!(test) && FileIoQueue::configured() != mode {
            return ReplyAction::error(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION);
        }
        let Some(session) = find_session(runtime, request.identifier) else {
            return ReplyAction::error(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
        };
        let client = &runtime.sessions[session];
        let valid_window = if sync_only {
            request.arg1 == 0
        } else {
            request.arg2 == POSIX_FILE_IO_CONSUMPTION_PROTOCOL && request.arg1 & 4095 == 0
                && request.arg1.checked_add(POSIX_FILE_IO_CAPACITY) == Some(client.direct_io_size)
        };
        if request.arg0 == 0 || request.arg3 != 0 || client.direct_vfs_delegate == 0 || !valid_window
        {
            return ReplyAction::error(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
        }
        if self.peer != 0 {
            return ReplyAction::error(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION);
        }
        // A failed share or capability copy can still have side effects. Do
        // not replace the owner or create another endpoint on that history.
        self.peer = request.identifier;
        let result = (|| {
            let (local, view) =
                nanami_runtime::request_shared_memory(self.peer, POSIX_FILE_IO_CONTROL_BYTES)?;
            self.local = local;
            nanami_runtime::request_notification_port_copy(
                self.peer,
                request.arg0,
                COMPLETION_SLOT,
                POSIX_NOTIFICATION_FILE_COMPLETE,
            )?;
            self.suffix = request.arg1;
            self.enabled = true;
            self.sync_only = sync_only;
            if sync_only {
                self.async_sync = vfs::vfs_file_sync_notify(
                    runtime.vfs_port, nanami_runtime::PROCESS_SLOT_NOTIFICATION,
                ).is_ok();
                return Ok((view, 0));
            }
            self.read_completion = vfs::vfs_file_read_notify(
                runtime.vfs_port,
                nanami_runtime::PROCESS_SLOT_NOTIFICATION,
            )
            .unwrap_or(0);
            let async_cursor = if self.read_completion != 0 {
                POSIX_FILE_IO_HAS_ASYNC_CURSOR
            } else {
                0
            };
            Ok((view, POSIX_FILE_IO_CAPACITY | async_cursor))
        })();
        match result {
            Ok((view, capacity)) => ReplyAction::ok(view, capacity),
            Err(error) => ReplyAction::error(map_request_error_to_status(error)),
        }
    }

    pub(super) fn work(&mut self, runtime: &mut Runtime) {
        if !self.enabled || self.failed {
            return;
        }
        if self.pending_sync.is_some() {
            // The controller can repeat its notification after a lost wakeup.
            self.complete_sync(runtime);
            return;
        }
        self.accept_consumption(runtime);
        if self.failed || self.consumption.is_some() {
            return;
        }
        if self.pending.is_some() {
            self.complete(runtime, true);
            return;
        }
        let mailbox = unsafe { &*(self.local as *const FileIoMailbox) };
        let ticket = mailbox.ticket.load(Acquire);
        if ticket <= self.ticket {
            return;
        }
        let code = mailbox.operation.load(Relaxed);
        let len = mailbox.length.load(Relaxed);
        let fd = mailbox.fd.load(Relaxed);
        let offset = mailbox.offset.load(Relaxed);
        if self.sync_only && (code != POSIX_REQUEST_FSYNC || len != 0 || offset != 0) {
            self.publish(ticket, nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0);
            return;
        }
        if self.async_sync {
            let handle = find_session(runtime, self.peer)
                .ok_or(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)
                .and_then(|session| sync::sync_handle(runtime, session, fd));
            let result = handle.and_then(|handle| {
                vfs::vfs_file_sync_submit(runtime.vfs_port, handle)
                    .map_err(|error| self.sync_error(error))
            });
            match result {
                Ok(0) => self.publish(ticket, nanami_runtime::OS_RESPONSE_OK, 0),
                Ok(id) => self.pending_sync = Some((ticket, id)),
                Err(status) => self.publish(ticket, status, 0),
            }
            return;
        }
        let batched = code == POSIX_FILE_IO_BATCH_READ;
        let operation = if batched { POSIX_REQUEST_READ } else { code };
        if self.read_completion != 0 && self.submit_read(runtime, ticket, operation, fd, len, offset) {
            return;
        }
        if batched {
            // A legacy cursor operation would commit the entire buffer even
            // if the controller can copy only a prefix into the iovec array.
            self.publish(ticket, POSIX_RESPONSE_FILE_IO_BATCH_DECLINED, 0);
            return;
        }
        let (status, bytes) = self.transfer(runtime, code, fd, len, offset);
        if status == nanami_runtime::OS_RESPONSE_FATAL
            && matches!(
                code,
                POSIX_REQUEST_READ
                    | POSIX_REQUEST_PREAD
                    | POSIX_REQUEST_WRITE
                    | POSIX_REQUEST_PWRITE
            )
        {
            // The synchronous POSIX handlers also report failed transports
            // as fatal. The VFS may still be using this delegated window.
            self.poison(ticket, RequestError::Status(status));
            return;
        }
        self.publish(ticket, status, bytes);
    }

    fn sync_error(&mut self, error: RequestError) -> Word {
        // An uncertain reply can leave the VFS ticket occupied. Report the
        // failure once and use ordinary fsync for subsequent requests only.
        if !matches!(error, RequestError::Status(status)
            if status != nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION)
        {
            self.async_sync = false;
        }
        map_request_error_to_status(error)
    }

    pub(super) fn complete_sync(&mut self, runtime: &Runtime) {
        let Some((sequence, ticket)) = self.pending_sync else { return; };
        let status = match vfs::vfs_file_sync_collect(runtime.vfs_port, ticket) {
            Ok(false) => return,
            Ok(true) => nanami_runtime::OS_RESPONSE_OK,
            Err(error) => self.sync_error(error),
        };
        self.pending_sync = None;
        self.publish(sequence, status, 0);
    }

    fn publish(&mut self, ticket: Word, status: Word, bytes: Word) {
        let mailbox = unsafe { &*(self.local as *const FileIoMailbox) };
        self.ticket = ticket;
        mailbox.status.store(status, Relaxed);
        mailbox.bytes.store(bytes, Relaxed);
        mailbox.completed.store(ticket, Release);
        let notification = nanami_runtime::ipc::process_slot_descriptor(COMPLETION_SLOT);
        if let Err(error) = nanami_runtime::ipc::notification_notify(notification) {
            log_request_error(
                "[posix-server] file I/O completion notification failed: ",
                error,
            );
        }
    }

    fn submit_read(
        &mut self,
        runtime: &mut Runtime,
        sequence: Word,
        code: Word,
        fd: Word,
        len: Word,
        offset: Word,
    ) -> bool {
        if !matches!(code, POSIX_REQUEST_READ | POSIX_REQUEST_PREAD)
            || len == 0
            || len > POSIX_FILE_IO_CAPACITY
        {
            return false;
        }
        let Some(session) = find_session(runtime, self.peer) else {
            return false;
        };
        let client = &runtime.sessions[session];
        let Some(descriptor) = client.fds.get(fd).filter(|fd| fd.active) else {
            return false;
        };
        if self.suffix.checked_add(POSIX_FILE_IO_CAPACITY) != Some(client.direct_io_size) {
            return false;
        }
        let open = descriptor.open_file;
        let Some(file) = runtime
            .open_files
            .get_mut(open)
            .filter(|file| file.active && file.kind == FdKind::Regular)
        else {
            return false;
        };
        if code == POSIX_REQUEST_READ && file.vfs_cursor {
            // The VFS owns this position. Until its read and seek both use
            // the same reservation, dispatch a single ordinary cursor read.
            return false;
        }
        let position = (code == POSIX_REQUEST_READ).then_some(file.offset);
        let Some(pin) = file.ref_count.checked_add(1) else {
            return false;
        };
        file.ref_count = pin;
        match vfs::vfs_file_read_submit(
            runtime.vfs_port,
            file.vfs_handle,
            position.unwrap_or(offset),
            len,
            client.direct_vfs_delegate,
            self.suffix,
        ) {
            Ok((ticket, ready)) => {
                if option_env!("NANAMI_POSIX_FILE_READ_TRACE") == Some("1") {
                    nanami_runtime::println!(
                        "[posix.async-read] submit ticket={} fd={} offset={} bytes={} ready={}",
                        ticket,
                        fd,
                        position.unwrap_or(offset),
                        len,
                        ready,
                    );
                }
                self.pending = Some(Read {
                    sequence,
                    ticket,
                    open,
                    position,
                    len,
                    offset,
                    delegate: client.direct_vfs_delegate,
                });
                if ready {
                    self.complete(runtime, false);
                }
            }
            Err(RequestError::Status(vfs::VFS_RESPONSE_FILE_READ_DECLINED)) => {
                release_open_file(runtime, open);
                return false;
            }
            Err(RequestError::Status(status)) => {
                release_open_file(runtime, open);
                self.publish(sequence, status, 0);
            }
            Err(error) => self.poison(sequence, error),
        }
        true
    }

    fn poison(&mut self, sequence: Word, error: RequestError) {
        // The VFS may still own the delegated window. Any pin acquired at
        // submission remains held until there is a provider fence.
        self.failed = true;
        log_request_error("[posix-server] unfenced queued file I/O: ", error);
        self.publish(sequence, POSIX_RESPONSE_FILE_IO_UNFENCED, 0);
    }

    pub(super) fn complete(&mut self, runtime: &mut Runtime, probe_provider: bool) {
        let Some(read) = self.pending.as_ref() else {
            return;
        };
        let completion = unsafe { &*(self.read_completion as *const vfs::FileReadCompletion) };
        let published = completion.ticket.load(Acquire);
        let result = if published == read.ticket {
            let status = completion.status.load(Relaxed);
            if status == nanami_runtime::OS_RESPONSE_OK {
                Ok(Some(completion.bytes.load(Relaxed)))
            } else {
                Err(RequestError::Status(status))
            }
        } else if published > read.ticket {
            Err(RequestError::Protocol)
        } else if probe_provider {
            // The watchdog may ring the doorbell again for the same ticket.
            // This query can recover a missed wakeup without submitting I/O.
            vfs::vfs_file_read_collect(runtime.vfs_port, read.ticket)
        } else {
            Ok(None)
        };
        if result == Ok(None) {
            return;
        }
        let read = self.pending.take().unwrap();
        let result = match result {
            Ok(Some(bytes)) => Ok(bytes),
            Err(RequestError::Status(vfs::VFS_RESPONSE_FILE_READ_DECLINED)) => {
                // The ticket consumed no bytes. Use the pinned description
                // because the descriptor number may already name another file.
                let fetch = if read.position.is_some() && runtime.vfs_features & vfs::VFS_FEATURE_READ_STREAM != 0 {
                    vfs::vfs_read_stream
                } else { vfs::vfs_read_delegated };
                fetch(
                    runtime.vfs_port,
                    runtime.open_files[read.open].vfs_handle,
                    read.position.unwrap_or(read.offset),
                    read.len,
                    read.delegate,
                    self.suffix,
                )
            }
            Err(error) => Err(error),
            Ok(None) => unreachable!(),
        };
        let (status, bytes) = match result {
            Ok(bytes) if bytes <= read.len => (nanami_runtime::OS_RESPONSE_OK, bytes),
            Err(RequestError::Status(status)) => (status, 0),
            other => {
                self.poison(read.sequence, other.err().unwrap_or(RequestError::Protocol));
                return;
            }
        };
        if let Some(position) = read.position.filter(|_| status == nanami_runtime::OS_RESPONSE_OK && bytes != 0) {
            // The transport is fenced. Only the controller knows how many of
            // these bytes were published to the still-current guest mapping.
            self.consumption = Some(Consumption {
                sequence: read.sequence, open: read.open, position, available: bytes,
            });
        } else {
            release_open_file(runtime, read.open);
        }
        if option_env!("NANAMI_POSIX_FILE_READ_TRACE") == Some("1") {
            nanami_runtime::println!(
                "[posix.async-read] complete ticket={} status={:#x} bytes={}",
                read.ticket,
                status,
                bytes,
            );
        }
        self.publish(read.sequence, status, bytes);
    }

    fn accept_consumption(&mut self, runtime: &mut Runtime) {
        if self.failed {
            return;
        }
        let Some(reservation) = self.consumption.as_ref() else { return };
        let mailbox = unsafe { &*(self.local as *const FileIoMailbox) };
        let sequence = mailbox.consumed.load(Acquire) & !POSIX_FILE_IO_CONSUMPTION_WAIT;
        if sequence < reservation.sequence {
            return;
        }
        let bytes = mailbox.consumed_bytes.load(Relaxed);
        if sequence != reservation.sequence || bytes > reservation.available {
            self.poison(reservation.sequence, RequestError::Protocol);
            return;
        }
        let Some(offset) = reservation.position.checked_add(bytes) else {
            self.poison(reservation.sequence, RequestError::Protocol);
            return;
        };
        let reservation = self.consumption.take().unwrap();
        runtime.open_files[reservation.open].offset = offset;
        release_open_file(runtime, reservation.open);
    }

    pub(super) fn wait_cursor(&mut self, runtime: &mut Runtime, request: ServiceRequest) -> bool {
        self.accept_consumption(runtime);
        if !matches!(
            request.code,
            POSIX_REQUEST_READ
                | POSIX_REQUEST_READ_DIRECT
                | POSIX_REQUEST_WRITE
                | POSIX_REQUEST_WRITE_DIRECT
                | POSIX_REQUEST_SEEK
        ) {
            return true;
        }
        let Some(open) = self.pending.as_ref().filter(|read| read.position.is_some()).map(|read| read.open)
            .or_else(|| self.consumption.as_ref().map(|read| read.open))
        else {
            return true;
        };
        let Some(index) = find_session(runtime, request.identifier) else {
            return true;
        };
        let conflicts = runtime.sessions[index]
            .fds
            .get(request.arg0)
            .is_some_and(|fd| fd.active && fd.open_file == open);
        if !conflicts {
            return true;
        }
        // Only a legacy operation on the same description waits. Defer
        // unrelated notifications until the conflicting IPC has a reply.
        let notification =
            nanami_runtime::ipc::process_slot_descriptor(nanami_runtime::PROCESS_SLOT_NOTIFICATION);
        let mailbox = unsafe { &*(self.local as *const FileIoMailbox) };
        mailbox.consumed.fetch_or(POSIX_FILE_IO_CONSUMPTION_WAIT, AcqRel);
        let mut unrelated = 0;
        let success = loop {
            self.complete(runtime, true);
            self.accept_consumption(runtime);
            if self.failed || self.pending.is_none() && self.consumption.is_none() {
                break !self.failed;
            }
            match nanami_runtime::ipc::notification_wait(notification) {
                Ok(bits) => unrelated |= bits & !vfs::VFS_FILE_READ_NOTIFICATION,
                Err(error) => {
                    let sequence = self.pending.take().map(|read| read.sequence)
                        .or_else(|| self.consumption.as_ref().map(|read| read.sequence));
                    if let Some(sequence) = sequence {
                        self.poison(sequence, error);
                    }
                    break false;
                }
            }
        };
        mailbox.consumed.fetch_and(!POSIX_FILE_IO_CONSUMPTION_WAIT, AcqRel);
        nanami_runtime::ipc::preserve_interrupted_notification(unrelated);
        success
    }

    fn transfer(
        &self,
        runtime: &mut Runtime,
        code: Word,
        fd: Word,
        len: Word,
        offset: Word,
    ) -> (Word, Word) {
        let Some(session) = find_session(runtime, self.peer) else {
            return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0);
        };
        if matches!(code, POSIX_REQUEST_SEEK | POSIX_REQUEST_FSYNC) {
            let request = ServiceRequest {
                identifier: self.peer,
                code,
                arg0: fd,
                arg1: offset,
                arg2: len,
                arg3: 0,
            };
            let (status, result, _) = if code == POSIX_REQUEST_SEEK {
                handle_seek(runtime, request)
            } else {
                sync::handle_sync(runtime, request)
            };
            return (status, result);
        }
        if len == 0
            || len > POSIX_FILE_IO_CAPACITY
            || self.suffix.checked_add(POSIX_FILE_IO_CAPACITY)
                != Some(runtime.sessions[session].direct_io_size)
        {
            return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0);
        }
        let code = match code {
            POSIX_REQUEST_READ => POSIX_REQUEST_READ_DIRECT,
            POSIX_REQUEST_PREAD => POSIX_REQUEST_PREAD_DIRECT,
            POSIX_REQUEST_WRITE => POSIX_REQUEST_WRITE_DIRECT,
            POSIX_REQUEST_PWRITE => POSIX_REQUEST_PWRITE_DIRECT,
            _ => return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0),
        };
        let request = ServiceRequest {
            identifier: self.peer,
            code,
            arg0: fd,
            arg1: self.suffix,
            arg2: len,
            arg3: offset,
        };
        let (status, bytes, _) = match code {
            POSIX_REQUEST_READ_DIRECT | POSIX_REQUEST_PREAD_DIRECT => {
                handle_read_direct(runtime, request)
            }
            _ => handle_write_direct(runtime, request),
        };
        (status, bytes)
    }
}
