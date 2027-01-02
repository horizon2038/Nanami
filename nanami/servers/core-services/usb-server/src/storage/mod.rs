mod discovery;
mod probe;
mod scsi;
mod writeback;

use crate::{
    input::Input,
    usb::mass_storage::{self, Data},
    xhci::{Controller, Disk},
};
use nanami_client::block::*;
use nanami_runtime::{ipc::ServiceRequest, RequestError, Word};

struct Root {
    controller: usize,
    disk: Disk,
    partition: nanami_gpt::Partition,
    write_cache: Option<bool>,
}

/// The server runs the command immediately after replying to the hint.
/// Only a complete transfer can satisfy a subsequent contained read.
#[derive(Default)]
enum Prefetch {
    #[default]
    Empty,
    Submitted {
        lba: u64,
        bytes: Word,
    },
    Ready {
        lba: u64,
        bytes: Word,
    },
}

impl Prefetch {
    /// Offset and unused tail within a completed transfer.
    fn locate(&self, lba: u64, bytes: Word) -> Option<(Word, Word)> {
        let Self::Ready {
            lba: first,
            bytes: len,
        } = *self
        else {
            return None;
        };
        let offset = Word::try_from(lba.checked_sub(first)?.checked_mul(512)?).ok()?;
        Some((offset, len.checked_sub(offset.checked_add(bytes)?)?))
    }

    /// A cursor may change request size partway through a stream. Serve
    /// smaller reads in place until the last subrange or an unrelated read.
    fn consume(&mut self, lba: u64, bytes: Word) -> Option<Word> {
        let found = self.locate(lba, bytes);
        if found.is_none_or(|(_, tail)| tail == 0) {
            *self = Self::Empty;
        }
        found.map(|(offset, _)| offset)
    }

    fn invalidate_write(&mut self, lba: u64, bytes: Word) {
        let Self::Ready {
            lba: first,
            bytes: len,
        } = *self
        else {
            return;
        };
        // Both inclusive ends were checked by block_range. Unrelated
        // background writeback must not force a second read of the data.
        let last = first + (len as u64 / 512 - 1);
        let end = lba + (bytes as u64 / 512 - 1);
        if lba <= last && first <= end {
            *self = Self::Empty;
        }
    }
}

struct Session {
    pid: Word,
    local: Word,
    peer: Word,
    bytes: Word,
    writeback: writeback::Channel,
    view: Option<(Word, Word)>,
    prefetch: Prefetch,
}

impl Session {
    fn negotiate(
        pid: Word,
        root: &Root,
        controller: &mut Controller,
        input: &mut Input,
    ) -> Result<(Word, Word, Word), RequestError> {
        let sectors = root.partition.sector_count;
        let limit = controller.prepare_root_io(root.disk, sectors);
        let mut mapping = None;
        for bytes in mass_storage::root_windows(sectors).filter(|&n| n <= limit) {
            // Reuse the first successful allocation for any smaller probe.
            let (local, peer) = match mapping {
                Some(pair) => pair,
                None => {
                    let Ok(pair) = nanami_runtime::request_shared_memory(pid, bytes) else {
                        continue;
                    };
                    mapping = Some(pair);
                    pair
                }
            };
            let (cdb, len) =
                mass_storage::read_write(root.partition.first_lba, (bytes / 512) as u32, false)
                    .map_err(|_| RequestError::InvalidArgument)?;
            let data = unsafe { core::slice::from_raw_parts_mut(local as *mut u8, bytes) };
            let read = scsi::execute(
                controller,
                root.disk,
                &cdb[..len],
                Data::Receive(data),
                input,
            );
            data.fill(0);
            if !controller.disk_present(root.disk) || matches!(read, Err(RequestError::Transport)) {
                return Err(RequestError::Transport);
            }
            match read {
                Ok(n) if n == bytes => return Ok((local, peer, bytes)),
                // Only a short READ or a clean unsupported-command sense
                // can negotiate down. Never retry uncertain writes.
                Ok(_) | Err(RequestError::Unsupported) => continue,
                Err(_) => break,
            }
        }
        let bytes = BLOCK_DEVICE_DEFAULT_SHM_BYTES;
        let (local, peer) = match mapping {
            Some(pair) => pair,
            None => nanami_runtime::request_shared_memory(pid, bytes)?,
        };
        Ok((local, peer, bytes))
    }

    fn open_read_view(
        &mut self,
        controller: &mut Controller,
        disk: Disk,
        request: ServiceRequest,
    ) -> Result<(Word, Word), RequestError> {
        let bytes = request.arg1;
        if bytes <= BLOCK_DEVICE_DEFAULT_SHM_BYTES
            || bytes > self.bytes
            || bytes & 4095 != 0
            || request.arg2 | request.arg3 != 0
        {
            return Err(RequestError::InvalidArgument);
        }
        match self.view {
            Some(view) if view.1 == bytes => Ok(view),
            Some(_) => Err(RequestError::InvalidArgument),
            None => {
                let peer = controller.open_view(disk, self.pid, bytes, mass_storage::View::Read)?;
                self.view = Some((peer, bytes));
                Ok((peer, bytes))
            }
        }
    }

    fn attach(
        request: ServiceRequest,
        root: &Root,
        controller: &mut Controller,
        input: &mut Input,
    ) -> Result<Self, RequestError> {
        let pid = request.identifier;
        if pid == 0 || request.arg1 > BLOCK_DEVICE_DEFAULT_SHM_BYTES {
            return Err(RequestError::InvalidArgument);
        }
        let (local, peer, bytes) = if request.arg1 == 0 {
            Self::negotiate(pid, root, controller, input)?
        } else {
            let (local, peer) = nanami_runtime::request_shared_memory(pid, request.arg1)?;
            (local, peer, request.arg1)
        };
        nanami_runtime::println!("[usb-server] root I/O window bytes={}", bytes);
        Ok(Self {
            pid,
            local,
            peer,
            bytes,
            writeback: writeback::Channel::default(),
            view: None,
            prefetch: Prefetch::Empty,
        })
    }
}

pub struct Storage {
    root: Option<Root>,
    session: Option<Session>,
    discovery: Option<discovery::Discovery>,
}

impl Storage {
    pub fn new(manager: Word, discovery_failed: bool) -> Self {
        Self {
            root: None,
            session: None,
            discovery: Some(discovery::Discovery::new(manager, discovery_failed)),
        }
    }

    pub fn request(
        &mut self,
        request: ServiceRequest,
        controllers: &mut [Controller],
        input: &mut Input,
    ) -> (Word, Word, Word) {
        match self.handle(request, controllers, input) {
            Ok((value, extra)) => (nanami_runtime::OS_RESPONSE_OK, value, extra),
            Err(error) => (
                match error {
                    RequestError::InvalidArgument => nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
                    RequestError::Status(status) => status,
                    _ => nanami_runtime::OS_RESPONSE_FATAL,
                },
                0,
                0,
            ),
        }
    }

    /// Runs before receiving another request. Never publish partial data
    /// or replay a failed command here. A later demand can read normally.
    pub fn complete_prefetch(&mut self, controllers: &mut [Controller], input: &mut Input) -> Word {
        let (Some(session), Some(root)) = (&mut self.session, &self.root) else {
            return 0;
        };
        let Prefetch::Submitted { lba, bytes } = session.prefetch else {
            return 0;
        };
        session.prefetch = Prefetch::Empty;
        let controller = &mut controllers[root.controller];
        if root
            .transfer(controller, input, lba, Data::ReadView(bytes))
            .is_err()
        {
            return 0;
        }
        session.prefetch = Prefetch::Ready { lba, bytes };
        bytes
    }

    fn handle(
        &mut self,
        request: ServiceRequest,
        controllers: &mut [Controller],
        input: &mut Input,
    ) -> Result<(Word, Word), RequestError> {
        let root = self.root.as_ref().ok_or(RequestError::Unsupported)?;
        let controller = &mut controllers[root.controller];
        if !controller.disk_present(root.disk) {
            self.root = None;
            nanami_runtime::print!("[usb-server] root device detached; I/O disabled\n");
            return Err(RequestError::Transport);
        }
        if request.code == BLOCK_DEVICE_REQUEST_CONTROL {
            return match request.arg0 {
                BLOCK_DEVICE_CONTROL_GET_INFO => Ok((
                    BLOCK_DEVICE_BLOCK_SIZE,
                    (root.partition.sector_count / 2) as Word,
                )),
                BLOCK_DEVICE_CONTROL_OPEN_ASYNC_FLUSH
                | BLOCK_DEVICE_CONTROL_OPEN_READ_VIEW
                | BLOCK_DEVICE_CONTROL_OPEN_PERIODIC_WRITES => {
                    let session = self
                        .session
                        .as_mut()
                        .filter(|s| s.pid == request.identifier)
                        .ok_or(RequestError::InvalidArgument)?;
                    if request.arg0 == BLOCK_DEVICE_CONTROL_OPEN_READ_VIEW {
                        session.open_read_view(controller, root.disk, request)
                    } else if request.arg0 == BLOCK_DEVICE_CONTROL_OPEN_ASYNC_FLUSH {
                        session.writeback.open(request)
                    } else {
                        session
                            .writeback
                            .open_window(request, session.bytes, controller, root.disk)
                    }
                }
                BLOCK_DEVICE_CONTROL_ATTACH_SHARED_MEMORY => {
                    if let Some(session) = &self.session {
                        if session.pid != request.identifier
                            || (request.arg1 != 0 && session.bytes != request.arg1)
                        {
                            return Err(RequestError::Status(
                                nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
                            ));
                        }
                        return Ok((session.peer, session.bytes));
                    }
                    let session = Session::attach(request, root, controller, input)?;
                    let response = (session.peer, session.bytes);
                    self.session = Some(session);
                    Ok(response)
                }
                _ => Err(RequestError::InvalidArgument),
            };
        }
        let session = self
            .session
            .as_mut()
            .filter(|s| s.pid == request.identifier)
            .ok_or(RequestError::InvalidArgument)?;
        let write = match request.code {
            BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH => {
                return session.writeback.submit_flush(request, root)
            }
            BLOCK_DEVICE_REQUEST_COLLECT_WRITEBACK => return session.writeback.collect(request),
            BLOCK_DEVICE_REQUEST_FLUSH => {
                writeback::synchronize(root, controller, input)?;
                return Ok((0, 0));
            }
            BLOCK_DEVICE_REQUEST_READ
            | BLOCK_DEVICE_REQUEST_READ_VIEW
            | BLOCK_DEVICE_REQUEST_PREFETCH_VIEW => false,
            BLOCK_DEVICE_REQUEST_WRITE | BLOCK_DEVICE_REQUEST_SUBMIT_WRITE => true,
            _ => return Err(RequestError::InvalidArgument),
        };
        let (lba, bytes) = mass_storage::block_range(
            root.partition.first_lba,
            root.partition.sector_count,
            request.arg0,
            request.arg1,
        )
        .ok_or(RequestError::InvalidArgument)?;
        if write {
            // Invalidate overlaps before submission, including writes
            // that might subsequently fail with an uncertain outcome.
            session.prefetch.invalidate_write(lba, bytes);
        }
        if matches!(
            request.code,
            BLOCK_DEVICE_REQUEST_READ_VIEW | BLOCK_DEVICE_REQUEST_PREFETCH_VIEW
        ) {
            if request.arg2 | request.arg3 != 0
                || session.view.is_none_or(|(_, available)| bytes > available)
            {
                return Err(RequestError::InvalidArgument);
            }
            if request.code == BLOCK_DEVICE_REQUEST_PREFETCH_VIEW {
                if session.prefetch.locate(lba, bytes).is_none() {
                    session.prefetch = Prefetch::Submitted { lba, bytes };
                }
                return Ok((0, 0));
            }
            if let Some(offset) = session.prefetch.consume(lba, bytes) {
                return Ok((bytes, offset + 1));
            }
            root.transfer(controller, input, lba, Data::ReadView(bytes))?;
            return Ok((bytes, 0));
        }
        if request.code == BLOCK_DEVICE_REQUEST_SUBMIT_WRITE {
            if bytes > session.bytes || request.arg3 != 0 {
                return Err(RequestError::InvalidArgument);
            }
            return session.writeback.submit_write(lba, bytes, request.arg2);
        }
        if request
            .arg2
            .checked_add(bytes)
            .is_none_or(|end| end > session.bytes)
        {
            return Err(RequestError::InvalidArgument);
        }
        let data = unsafe {
            core::slice::from_raw_parts_mut((session.local + request.arg2) as *mut u8, bytes)
        };
        let payload = if write {
            Data::Send(data)
        } else {
            Data::Receive(data)
        };
        root.transfer(controller, input, lba, payload)?;
        Ok((bytes, 0))
    }
}

impl Root {
    fn transfer(
        &self,
        controller: &mut Controller,
        input: &mut Input,
        lba: u64,
        data: Data<'_>,
    ) -> Result<Word, RequestError> {
        let write = data.outgoing();
        let bytes = data.len();
        let (cdb, len) = mass_storage::read_write(lba, (bytes / 512) as u32, write)
            .map_err(|_| RequestError::InvalidArgument)?;
        let transferred = scsi::execute(controller, self.disk, &cdb[..len], data, input)?;
        if transferred != bytes {
            return Err(RequestError::Protocol);
        }
        Ok(bytes)
    }
}
