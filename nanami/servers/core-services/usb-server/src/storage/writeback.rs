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
    Write {
        lba: u64,
        address: Word,
        bytes: Word,
    },
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Submitted(Command),
    Complete(Result<Word, RequestError>),
    Disabled,
}

#[derive(Default)]
pub(super) struct Channel {
    slot: Option<Word>,
    window: Option<(Word, Word, Word)>,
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
    ) -> Result<(Word, Word), RequestError> {
        if self.slot.is_none()
            || !matches!(self.state, State::Idle)
            || request.arg1 | request.arg2 | request.arg3 != 0
        {
            return Err(RequestError::InvalidArgument);
        }
        let (_, peer, bytes) = match self.window {
            Some(window) => window,
            None => {
                // Keep one full command in the staging area when possible.
                // The client already splits runs to the smaller of both windows.
                let allocate = |n| {
                    nanami_runtime::request_shared_memory(request.identifier, n)
                        .map(|(local, peer)| (local, peer, n))
                };
                let window = if transfer_bytes > DEFAULT_WINDOW_BYTES {
                    allocate(transfer_bytes).or_else(|_| allocate(DEFAULT_WINDOW_BYTES))?
                } else {
                    allocate(DEFAULT_WINDOW_BYTES)?
                };
                self.window = Some(window);
                window
            }
        };
        Ok((peer, bytes))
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
        let (local, _, capacity) = self.window.ok_or(RequestError::InvalidArgument)?;
        if offset.checked_add(bytes).is_none_or(|end| end > capacity) {
            return Err(RequestError::InvalidArgument);
        }
        self.submit(State::Submitted(Command::Write {
            lba,
            address: local + offset,
            bytes,
        }))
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
                    Command::Write {
                        lba,
                        address,
                        bytes,
                    } => {
                        // The offset and length were checked at submission. The
                        // owner holds the mapping stable through collection.
                        let data =
                            unsafe { core::slice::from_raw_parts(address as *const u8, bytes) };
                        root.transfer(controller, input, lba, Data::Send(data))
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
