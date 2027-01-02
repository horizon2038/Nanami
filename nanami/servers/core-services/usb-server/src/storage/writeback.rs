//! Periodic writes and barriers release the caller while BOT runs. The
//! controller remains serialized with all earlier writes and later requests.
use super::*;
use nanami_runtime::ipc;

// USB reserves 20..26 for the service, input, time and discovery. IRQs
// start at 32. Only the owner of the root block session can bind this slot.
const SLOT_WRITEBACK_NOTIFY: Word = 27;
const DEFAULT_WINDOW_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Command {
    Flush,
    Write { lba: u64, offset: Word, bytes: Word },
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Submitted(Command),
    Complete(Result<Word, RequestError>),
    Disabled,
}

#[derive(Clone, Copy)]
struct Window {
    peer: Word,
    bytes: Word,
    // Some for an ordinary shared mapping, None for the dedicated DMA
    // window. Neither kind can be replaced while a ticket is outstanding.
    local: Option<Word>,
}

impl Window {
    fn open(
        controller: &mut Controller,
        disk: Disk,
        pid: Word,
        bytes: Word,
    ) -> Result<Self, RequestError> {
        // The filesystem keeps the snapshot stable until collection.
        // Preserve the copy path on small disks and under DMA pressure.
        if bytes >= DEFAULT_WINDOW_BYTES {
            if let Ok(peer) = controller.open_view(disk, pid, bytes, mass_storage::View::Writeback)
            {
                nanami_runtime::println!("[usb-server] direct writeback bytes={}", bytes);
                return Ok(Self {
                    local: None,
                    peer,
                    bytes,
                });
            }
        }
        let shared = |bytes| {
            nanami_runtime::request_shared_memory(pid, bytes).map(|(local, peer)| Self {
                local: Some(local),
                peer,
                bytes,
            })
        };
        match shared(bytes.max(DEFAULT_WINDOW_BYTES)) {
            Err(_) if bytes > DEFAULT_WINDOW_BYTES => shared(DEFAULT_WINDOW_BYTES),
            result => result,
        }
    }
}

#[derive(Default)]
pub(super) struct Channel {
    slot: Option<Word>,
    window: Option<Window>,
    ticket: Word,
    state: State,
}

impl Channel {
    pub(super) fn open(&mut self, request: ServiceRequest) -> Result<(Word, Word), RequestError> {
        if request.arg1 == 0
            || request.arg2 != 0
            || request.arg3 != 0
            || matches!(self.state, State::Disabled)
        {
            return Err(RequestError::InvalidArgument);
        }
        if let Some(slot) = self.slot {
            if slot != request.arg1 {
                return Err(RequestError::InvalidArgument);
            }
        } else {
            // A failed copy may already have installed a capability.
            self.state = State::Disabled;
            nanami_runtime::request_notification_port_copy(
                request.identifier,
                request.arg1,
                SLOT_WRITEBACK_NOTIFY,
                BLOCK_DEVICE_READ_NOTIFICATION,
            )?;
            self.slot = Some(request.arg1);
            self.state = State::Idle;
        }
        Ok((0, 0))
    }

    pub(super) fn open_window(
        &mut self,
        request: ServiceRequest,
        transfer_bytes: Word,
        controller: &mut Controller,
        disk: Disk,
    ) -> Result<(Word, Word), RequestError> {
        if self.slot.is_none()
            || !matches!(self.state, State::Idle)
            || request.arg1 | request.arg2 | request.arg3 != 0
        {
            return Err(RequestError::InvalidArgument);
        }
        let window = match self.window {
            Some(window) => window,
            None => {
                let window = Window::open(controller, disk, request.identifier, transfer_bytes)?;
                self.window = Some(window);
                window
            }
        };
        Ok((window.peer, window.bytes))
    }

    pub(super) fn submit_flush(
        &mut self,
        request: ServiceRequest,
        root: &Root,
    ) -> Result<(Word, Word), RequestError> {
        if request.arg0 | request.arg1 | request.arg2 | request.arg3 != 0 {
            return Err(RequestError::InvalidArgument);
        }
        if root.write_cache == Some(false) {
            return self.submit(State::Complete(Ok(0)));
        }
        self.submit(State::Submitted(Command::Flush))
    }

    pub(super) fn submit_write(
        &mut self,
        lba: u64,
        bytes: Word,
        offset: Word,
    ) -> Result<(Word, Word), RequestError> {
        let window = self.window.ok_or(RequestError::InvalidArgument)?;
        if offset
            .checked_add(bytes)
            .is_none_or(|end| end > window.bytes)
        {
            return Err(RequestError::InvalidArgument);
        }
        self.submit(State::Submitted(Command::Write { lba, offset, bytes }))
    }

    fn submit(&mut self, state: State) -> Result<(Word, Word), RequestError> {
        if self.slot.is_none() || !matches!(self.state, State::Idle) {
            return Err(RequestError::InvalidArgument);
        }
        self.ticket = self.ticket.checked_add(1).ok_or(RequestError::Protocol)?;
        self.state = state;
        Ok((
            self.ticket,
            Word::from(matches!(self.state, State::Complete(_))),
        ))
    }

    pub(super) fn collect(
        &mut self,
        request: ServiceRequest,
    ) -> Result<(Word, Word), RequestError> {
        if self.ticket != request.arg0 || request.arg1 > 1 || request.arg2 != 0 || request.arg3 != 0
        {
            return Err(RequestError::InvalidArgument);
        }
        match self.state {
            State::Complete(result) => {
                self.state = State::Idle;
                result.map(|bytes| (bytes, 0))
            }
            State::Submitted(_) => Err(RequestError::Status(BLOCK_DEVICE_RESPONSE_PENDING)),
            _ => Err(RequestError::InvalidArgument),
        }
    }
}

impl Storage {
    /// Run only after replying with the ticket, before the next receive.
    /// Keep the result until collection even if the wakeup is lost.
    /// Return successful transfer bytes for profiling, never a ticket.
    pub fn complete_writeback(
        &mut self,
        controllers: &mut [Controller],
        input: &mut Input,
    ) -> Word {
        let Some(session) = self.session.as_mut() else {
            return 0;
        };
        let State::Submitted(command) = session.writeback.state else {
            return 0;
        };
        let result = self
            .root
            .as_ref()
            .ok_or(RequestError::Transport)
            .and_then(|root| {
                let controller = &mut controllers[root.controller];
                match command {
                    Command::Flush => synchronize(root, controller, input).map(|()| 0),
                    Command::Write { lba, offset, bytes } => {
                        // Only accept a range of the snapshot checked at
                        // submission. Never accept an address from the client.
                        let window = session.writeback.window.ok_or(RequestError::Protocol)?;
                        let data = match window.local {
                            Some(local) => Data::Send(unsafe {
                                core::slice::from_raw_parts((local + offset) as *const u8, bytes)
                            }),
                            None => Data::WriteView { offset, bytes },
                        };
                        root.transfer(controller, input, lba, data)
                    }
                }
            });
        let bytes = result.as_ref().copied().unwrap_or(0);
        session.writeback.state = State::Complete(result);
        if let Err(error) =
            ipc::notification_notify(ipc::process_slot_descriptor(SLOT_WRITEBACK_NOTIFY))
        {
            nanami_runtime::println!("[usb-server] writeback notification failed: {}", error);
        }
        bytes
    }
}

pub(super) fn synchronize(
    root: &Root,
    controller: &mut Controller,
    input: &mut Input,
) -> Result<(), RequestError> {
    if root.write_cache == Some(false) {
        // With WCE=0, a successful WRITE is already write-through.
        return Ok(());
    }
    // IMMED=0: only a successful CSW establishes durability. No retries.
    let mut cdb = [0; 10];
    cdb[0] = mass_storage::SYNCHRONIZE_CACHE_10;
    if scsi::execute(controller, root.disk, &cdb, Data::Send(&[]), input)? != 0 {
        return Err(RequestError::Protocol);
    }
    Ok(())
}
