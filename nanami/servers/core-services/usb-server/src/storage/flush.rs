//! A periodic ext2 barrier can release its caller while BOT runs. The
//! controller remains serialized with all earlier writes and later requests.
use super::*;
use nanami_runtime::ipc;

// USB reserves 20..26 for the service, input, time and discovery. IRQs
// start at 32. Only the owner of the root block session can bind this slot.
const SLOT_FLUSH_NOTIFY: Word = 27;

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Submitted,
    Complete(Result<(), RequestError>),
    Disabled,
}

#[derive(Default)]
pub(super) struct Channel {
    slot: Option<Word>,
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
                SLOT_FLUSH_NOTIFY,
                BLOCK_DEVICE_READ_NOTIFICATION,
            )?;
            self.slot = Some(request.arg1);
            self.state = State::Idle;
        }
        Ok((0, 0))
    }

    pub(super) fn submit(&mut self, request: ServiceRequest) -> Result<(Word, Word), RequestError> {
        if self.slot.is_none()
            || !matches!(self.state, State::Idle)
            || request.arg0 | request.arg1 | request.arg2 | request.arg3 != 0
        {
            return Err(RequestError::InvalidArgument);
        }
        self.ticket = self.ticket.checked_add(1).ok_or(RequestError::Protocol)?;
        self.state = State::Submitted;
        Ok((self.ticket, 0))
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
                result.map(|()| (0, 0))
            }
            State::Submitted => Err(RequestError::Status(BLOCK_DEVICE_RESPONSE_PENDING)),
            _ => Err(RequestError::InvalidArgument),
        }
    }
}

impl Storage {
    /// Run only after replying with the ticket, before the next receive.
    /// Keep the result until collection even if the wakeup is lost.
    pub fn complete_flush(&mut self, controllers: &mut [Controller], input: &mut Input) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if !matches!(session.flush.state, State::Submitted) {
            return;
        }
        let result = self
            .root
            .as_ref()
            .ok_or(RequestError::Transport)
            .and_then(|root| synchronize(root, &mut controllers[root.controller], input));
        session.flush.state = State::Complete(result);
        if let Err(error) =
            ipc::notification_notify(ipc::process_slot_descriptor(SLOT_FLUSH_NOTIFY))
        {
            nanami_runtime::println!("[usb-server] FLUSH notification failed: {}", error);
        }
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
    if scsi::execute(controller, root.disk, &cdb, &mut [], false, input)? != 0 {
        return Err(RequestError::Protocol);
    }
    Ok(())
}
