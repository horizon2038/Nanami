//! A single VFS operation can be in flight per native file window. The
//! guest scheduler submits work and consumes completions on the same thread.
use super::*;
use core::sync::atomic::Ordering::{Acquire, Relaxed};
use fd::release_pin;

#[derive(Default)]
pub(crate) struct Queue {
    suffix: Word,
    mode: Option<FileIoQueue>,
    async_sync: bool,
    pending_sync: Option<(Word, Word)>,
    read_completion: Word,
    failed: bool,
    last: Word,
    result: Option<(Word, FileResult)>,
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

impl Posix {
    /// Reserve the tail of the delegated window only for transfer mode.
    /// Sync-only mode never borrows a data window.
    pub fn attach_queue(&self, mode: FileIoQueue, suffix: Word) -> Result<bool, RequestError> {
        let runtime = self.state.borrow();
        let mut queue = self.queue.borrow_mut();
        if queue.mode.is_some() || mode == FileIoQueue::Disabled {
            return Err(RequestError::InvalidArgument);
        }
        let slot = nanami_runtime::PROCESS_SLOT_NOTIFICATION;
        if mode == FileIoQueue::Sync {
            queue.async_sync = vfs::vfs_file_sync_notify(runtime.vfs_port, slot).is_ok();
        } else {
            if runtime.session.direct_vfs_delegate == 0
                || suffix & 4095 != 0
                || suffix.checked_add(POSIX_FILE_IO_CAPACITY)
                    != Some(runtime.session.direct_io_size)
            {
                return Err(RequestError::InvalidArgument);
            }
            queue.suffix = suffix;
            queue.read_completion = vfs::vfs_file_read_notify(runtime.vfs_port, slot).unwrap_or(0);
        }
        queue.mode = Some(mode);
        Ok(queue.read_completion != 0)
    }

    pub fn submit_file(
        &self,
        ticket: Word,
        op: FileOp,
        fd: Word,
        len: Word,
        offset: Word,
    ) -> Result<(), RequestError> {
        let mut queue = self.queue.borrow_mut();
        if ticket <= queue.last
            || queue.failed
            || queue.mode.is_none()
            || queue.result.is_some()
            || queue.pending.is_some()
            || queue.consumption.is_some()
            || queue.pending_sync.is_some()
        {
            return Err(RequestError::Protocol);
        }
        queue.last = ticket;
        queue.submit(&mut self.state.borrow_mut(), ticket, op, fd, len, offset);
        Ok(())
    }

    /// Advance a pending request after a VFS notification or watchdog timeout.
    /// Never resubmit a transfer whose side effects are uncertain.
    pub fn progress_file(&self, notification: Word, probe: bool) {
        let mut queue = self.queue.borrow_mut();
        if queue.failed {
            return;
        }
        if queue.pending_sync.is_some()
            && (probe || notification & vfs::VFS_FILE_SYNC_NOTIFICATION != 0)
        {
            queue.complete_sync(&self.state.borrow());
        }
        if queue.pending.is_some() && (probe || notification & vfs::VFS_FILE_READ_NOTIFICATION != 0)
        {
            queue.complete(&mut self.state.borrow_mut(), probe);
        }
    }

    pub fn file_result_ready(&self) -> bool {
        self.queue.borrow().result.is_some()
    }

    pub fn take_file_result(&self) -> Option<(Word, FileResult)> {
        self.queue.borrow_mut().result.take()
    }

    /// A read may publish fewer bytes to the guest than VFS supplied, e.g.
    /// when a later iovec faults. Only advance the cursor by that prefix.
    pub fn consume_file(&self, sequence: Word, bytes: Word) -> Result<(), RequestError> {
        self.queue
            .borrow_mut()
            .consume(&mut self.state.borrow_mut(), sequence, bytes)
    }
}

impl Queue {
    fn submit(
        &mut self,
        runtime: &mut Runtime,
        ticket: Word,
        code: FileOp,
        fd: Word,
        len: Word,
        offset: Word,
    ) {
        if self.mode == Some(FileIoQueue::Sync) && (code != FileOp::Sync || len != 0 || offset != 0)
        {
            self.publish(ticket, nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0);
            return;
        }
        if self.async_sync {
            let result = sync::sync_handle(runtime, fd)
                .map_err(map_request_error_to_status)
                .and_then(|handle| {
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
        let batched = code == FileOp::ReadBatch;
        let operation = if batched { FileOp::Read } else { code };
        if self.read_completion != 0
            && self.submit_read(runtime, ticket, operation, fd, len, offset)
        {
            return;
        }
        if batched {
            self.result = Some((ticket, FileResult::BatchDeclined));
            return;
        }
        let result = if matches!(code, FileOp::Seek | FileOp::Sync) {
            if code == FileOp::Seek {
                io::seek(runtime, fd, offset, len)
            } else {
                sync::sync(runtime, Some(fd)).map(|()| 0)
            }
        } else {
            if len == 0
                || len > POSIX_FILE_IO_CAPACITY
                || self.suffix.checked_add(POSIX_FILE_IO_CAPACITY)
                    != Some(runtime.session.direct_io_size)
            {
                self.publish(ticket, nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0);
                return;
            }
            match code {
                FileOp::Read => io::read(runtime, fd, self.suffix, len, io::ReadAt::Cursor, true)
                    .map(|(bytes, _)| bytes),
                FileOp::Pread => io::read(
                    runtime,
                    fd,
                    self.suffix,
                    len,
                    io::ReadAt::Offset(offset),
                    true,
                )
                .map(|(bytes, _)| bytes),
                FileOp::Write => io::write(runtime, fd, self.suffix, len, None, true),
                FileOp::Pwrite => io::write(runtime, fd, self.suffix, len, Some(offset), true),
                _ => unreachable!(),
            }
        };
        match result {
            Ok(bytes) => self.publish(ticket, nanami_runtime::OS_RESPONSE_OK, bytes),
            Err(error) => {
                let status = map_request_error_to_status(error);
                if status == nanami_runtime::OS_RESPONSE_FATAL
                    && !matches!(code, FileOp::Sync | FileOp::Seek)
                {
                    self.poison(ticket, error);
                } else {
                    self.publish(ticket, status, 0);
                }
            }
        }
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

    fn complete_sync(&mut self, runtime: &Runtime) {
        let Some((sequence, ticket)) = self.pending_sync else {
            return;
        };
        let status = match vfs::vfs_file_sync_collect(runtime.vfs_port, ticket) {
            Ok(false) => return,
            Ok(true) => nanami_runtime::OS_RESPONSE_OK,
            Err(error) => self.sync_error(error),
        };
        self.pending_sync = None;
        self.publish(sequence, status, 0);
    }

    fn publish(&mut self, ticket: Word, status: Word, bytes: Word) {
        self.result = Some((
            ticket,
            if status == nanami_runtime::OS_RESPONSE_OK {
                FileResult::Complete(bytes)
            } else {
                FileResult::Error(status)
            },
        ));
    }

    fn submit_read(
        &mut self,
        runtime: &mut Runtime,
        sequence: Word,
        code: FileOp,
        fd: Word,
        len: Word,
        offset: Word,
    ) -> bool {
        if !matches!(code, FileOp::Read | FileOp::Pread) || len == 0 || len > POSIX_FILE_IO_CAPACITY
        {
            return false;
        }
        let client = &runtime.session;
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
        if code == FileOp::Read && (file.vfs_cursor || file.cursor_busy) {
            // The VFS owns this position. Until its read and seek both use
            // the same reservation, dispatch a single ordinary cursor read.
            return false;
        }
        let position = (code == FileOp::Read).then_some(file.offset);
        let Some(pin) = file.ref_count.checked_add(1) else {
            return false;
        };
        file.ref_count = pin;
        file.pins += 1;
        if position.is_some() {
            file.cursor_busy = true;
        }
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
                if position.is_some() {
                    runtime.open_files[open].cursor_busy = false;
                }
                release_pin(runtime, open);
                return false;
            }
            Err(RequestError::Status(status)) => {
                if position.is_some() {
                    runtime.open_files[open].cursor_busy = false;
                }
                release_pin(runtime, open);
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
        nanami_runtime::println!("[posix] unfenced queued file I/O: {:?}", error);
        self.result = Some((sequence, FileResult::Unfenced));
    }

    fn complete(&mut self, runtime: &mut Runtime, probe_provider: bool) {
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
                let fetch = if read.position.is_some()
                    && runtime.vfs_features & vfs::VFS_FEATURE_READ_STREAM != 0
                {
                    vfs::vfs_read_stream
                } else {
                    vfs::vfs_read_delegated
                };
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
        if let Some(position) = read
            .position
            .filter(|_| status == nanami_runtime::OS_RESPONSE_OK && bytes != 0)
        {
            // The transport is fenced. Only the controller knows how many of
            // these bytes were published to the still-current guest mapping.
            self.consumption = Some(Consumption {
                sequence: read.sequence,
                open: read.open,
                position,
                available: bytes,
            });
        } else {
            if read.position.is_some() {
                runtime.open_files[read.open].cursor_busy = false;
            }
            release_pin(runtime, read.open);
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

    fn consume(
        &mut self,
        runtime: &mut Runtime,
        sequence: Word,
        bytes: Word,
    ) -> Result<(), RequestError> {
        if self.failed {
            return Err(RequestError::Protocol);
        }
        // A synchronous fallback has already committed its own position.
        let Some(reservation) = &self.consumption else {
            return Ok(());
        };
        if sequence != reservation.sequence || bytes > reservation.available {
            self.failed = true;
            return Err(RequestError::Protocol);
        }
        let offset = reservation
            .position
            .checked_add(bytes)
            .ok_or(RequestError::Protocol)?;
        let reservation = self.consumption.take().unwrap();
        runtime.open_files[reservation.open].offset = offset;
        runtime.open_files[reservation.open].cursor_busy = false;
        release_pin(runtime, reservation.open);
        Ok(())
    }
}

// FileResult carries provider status codes for both synchronous and async completions.
fn map_request_error_to_status(error: RequestError) -> Word {
    match error {
        RequestError::InvalidArgument => nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        RequestError::Status(status) => status,
        RequestError::Unsupported => nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
        RequestError::Transport | RequestError::Protocol => nanami_runtime::OS_RESPONSE_FATAL,
    }
}
