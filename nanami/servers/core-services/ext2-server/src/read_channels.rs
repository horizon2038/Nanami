//! Explicit two-party readonly delegation for an asynchronous I/O actor.
//! Only descriptors cross IPC; the provider and controller share one data
//! window. The worker never acquires the controller's native buffer mapping.
use super::*;
use nanami_client::vfs::*;

const SLOT_BITS: u32 = Word::BITS / 2;
const SLOT_MASK: Word = (1 << SLOT_BITS) - 1;

#[derive(Clone, Copy)]
enum Phase {
    Unaccepted,
    Ready(Word),
    Poisoned,
    ReleaseUncertain,
}

#[derive(Clone, Copy)]
struct Channel {
    token: Word,
    worker: Word,
    controller: Word,
    local: Word,
    bytes: Word,
    phase: Phase,
}

pub(super) struct Channels {
    slots: Vec<Option<Channel>>,
    next_serial: Word,
}

impl Channels {
    pub(super) const fn new() -> Self {
        Self {
            slots: Vec::new(),
            next_serial: 1,
        }
    }

    fn get(&self, token: Word) -> Option<(usize, Channel)> {
        if token == 0 {
            return None;
        }
        let index = token & SLOT_MASK;
        let channel = self.slots.get(index)?.as_ref()?;
        (channel.token == token).then_some((index, *channel))
    }

    fn reserve(&mut self) -> Option<usize> {
        if let Some(index) = self.slots.iter().position(Option::is_none) {
            return Some(index);
        }
        if self.slots.len() > SLOT_MASK || self.slots.try_reserve(1).is_err() {
            return None;
        }
        let index = self.slots.len();
        self.slots.push(None);
        Some(index)
    }

    fn token(&mut self, index: usize) -> Option<Word> {
        if self.next_serial == 0 || self.next_serial > Word::MAX >> SLOT_BITS {
            return None;
        }
        let token = (self.next_serial << SLOT_BITS) | index;
        self.next_serial += 1;
        Some(token)
    }

    #[cfg(test)]
    pub(super) fn set_next_serial_for_test(&mut self, serial: Word) {
        self.next_serial = serial;
    }
}

pub(super) fn handles(code: Word) -> bool {
    matches!(
        code,
        VFS_REQUEST_READ_CHANNEL_OPEN
            | VFS_REQUEST_READ_CHANNEL_ACCEPT
            | VFS_REQUEST_READ_CHANNEL_READ
            | VFS_REQUEST_READ_CHANNEL_RESET
            | VFS_REQUEST_READ_CHANNEL_CLOSE
    )
}

fn failed(status: Word) -> (Word, Word, Word) {
    (status, 0, 0)
}

fn retire(runtime: &mut Ext2Runtime, index: usize, channel: Channel) -> (Word, Word, Word) {
    if matches!(channel.phase, Phase::ReleaseUncertain) {
        return failed(nanami_runtime::OS_RESPONSE_FATAL);
    }
    runtime.read_channels.slots[index].as_mut().unwrap().phase = Phase::ReleaseUncertain;
    match nanami_runtime::request_mapping_release(channel.local, channel.bytes) {
        Ok(()) => {
            runtime.read_channels.slots[index] = None;
            (nanami_runtime::OS_RESPONSE_OK, 0, 0)
        }
        Err(error) => failed(map_request_error_to_status(error)),
    }
}

fn reap_dead(runtime: &mut Ext2Runtime) {
    // Only channel creation scans peers. Reads retain direct token lookup and
    // never scan unrelated sessions. Confirmed exit invalidates queued old
    // tokens before dropping our reference; surviving peer views still pin RAM.
    for index in 0..runtime.read_channels.slots.len() {
        let Some(channel) = runtime.read_channels.slots[index] else {
            continue;
        };
        if matches!(channel.phase, Phase::ReleaseUncertain) {
            continue;
        }
        if nanami_runtime::request_process_alive(channel.worker) == Ok(false)
            || nanami_runtime::request_process_alive(channel.controller) == Ok(false)
        {
            let _ = retire(runtime, index, channel);
        }
    }
}

fn open(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    let worker = request.identifier;
    let controller = request.arg0;
    let bytes = request.arg1;
    if worker == 0
        || controller == 0
        || worker == controller
        || !(VFS_READ_CHANNEL_MIN_BYTES..=VFS_READ_CHANNEL_MAX_BYTES).contains(&bytes)
        || bytes & 4095 != 0
        || request.arg2 != 0
        || request.arg3 != 0
    {
        return failed(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
    }
    // A worker cannot replace its controller or data window. Duplicate opens
    // are idempotent and cannot multiply aliases after a lost response.
    if let Some(channel) = runtime
        .read_channels
        .slots
        .iter()
        .flatten()
        .find(|channel| channel.worker == worker)
    {
        if channel.controller != controller || channel.bytes != bytes {
            return failed(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED);
        }
        return match channel.phase {
            Phase::Unaccepted | Phase::Ready(_) => {
                (nanami_runtime::OS_RESPONSE_OK, channel.token, bytes)
            }
            Phase::Poisoned | Phase::ReleaseUncertain => failed(nanami_runtime::OS_RESPONSE_FATAL),
        };
    }
    match nanami_runtime::request_process_alive(controller) {
        Ok(true) => {}
        Ok(false) => return failed(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR),
        Err(error) => return failed(map_request_error_to_status(error)),
    }
    reap_dead(runtime);
    let Some(index) = runtime.read_channels.reserve() else {
        return failed(nanami_runtime::OS_RESPONSE_FATAL);
    };
    let Some(token) = runtime.read_channels.token(index) else {
        return failed(nanami_runtime::OS_RESPONSE_FATAL);
    };
    let local = match nanami_runtime::request_memory_create(bytes) {
        Ok(local) => local,
        Err(error) => return failed(map_request_error_to_status(error)),
    };
    let valid = local != 0 && local & 4095 == 0 && local.checked_add(bytes).is_some();
    runtime.read_channels.slots[index] = Some(Channel {
        token,
        worker,
        controller,
        local,
        bytes,
        phase: if valid {
            Phase::Unaccepted
        } else {
            Phase::ReleaseUncertain
        },
    });
    if !valid {
        return failed(nanami_runtime::OS_RESPONSE_FATAL);
    }
    (nanami_runtime::OS_RESPONSE_OK, token, bytes)
}

pub(super) fn handle(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    if request.code == VFS_REQUEST_READ_CHANNEL_OPEN {
        return open(request, runtime);
    }
    let Some((index, channel)) = runtime.read_channels.get(request.arg0) else {
        return failed(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR);
    };
    match request.code {
        VFS_REQUEST_READ_CHANNEL_ACCEPT => {
            if request.identifier != channel.controller || request.identifier == 0 {
                return failed(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED);
            }
            if request.arg1 != channel.bytes || request.arg2 != 0 || request.arg3 != 0 {
                return failed(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
            }
            match channel.phase {
                Phase::Ready(view) => return (nanami_runtime::OS_RESPONSE_OK, view, channel.bytes),
                Phase::Poisoned | Phase::ReleaseUncertain => {
                    return failed(nanami_runtime::OS_RESPONSE_FATAL)
                }
                Phase::Unaccepted => {}
            }
            match nanami_runtime::request_mapping_share(
                channel.controller,
                channel.local,
                channel.bytes,
            ) {
                Ok(view)
                    if view != 0
                        && view & 4095 == 0
                        && view.checked_add(channel.bytes).is_some() =>
                {
                    runtime.read_channels.slots[index].as_mut().unwrap().phase = Phase::Ready(view);
                    (nanami_runtime::OS_RESPONSE_OK, view, channel.bytes)
                }
                result => {
                    // A failed/malformed share can have side effects. Keep the
                    // owner, and never retry that share or reuse this window.
                    runtime.read_channels.slots[index].as_mut().unwrap().phase = Phase::Poisoned;
                    let status = match result {
                        Err(error) => map_request_error_to_status(error),
                        Ok(_) => nanami_runtime::OS_RESPONSE_FATAL,
                    };
                    failed(status)
                }
            }
        }
        VFS_REQUEST_READ_CHANNEL_READ => read(request, runtime, channel),
        VFS_REQUEST_READ_CHANNEL_RESET => {
            if request.identifier != channel.controller || request.identifier == 0 {
                return failed(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED);
            }
            if request.arg1 != 0 || request.arg2 != 0 || request.arg3 != 0 {
                return failed(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
            }
            let Phase::Ready(view) = channel.phase else {
                return failed(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR);
            };
            let Some(token) = runtime.read_channels.token(index) else {
                runtime.read_channels.slots[index].as_mut().unwrap().phase = Phase::Poisoned;
                return failed(nanami_runtime::OS_RESPONSE_FATAL);
            };
            runtime.read_channels.slots[index].as_mut().unwrap().token = token;
            // This server cannot dispatch a RESET during a read. Earlier reads
            // have finished; queued reads with the old generation now fail.
            (nanami_runtime::OS_RESPONSE_OK, token, view)
        }
        VFS_REQUEST_READ_CHANNEL_CLOSE => {
            if request.identifier == 0
                || (request.identifier != channel.controller
                    && request.identifier != channel.worker)
            {
                return failed(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED);
            }
            if request.arg1 != 0 || request.arg2 != 0 || request.arg3 != 0 {
                return failed(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
            }
            // Revoke first. Uncertain release is a tombstone, not a free slot:
            // the native VA may already be recycled, so never retry it.
            retire(runtime, index, channel)
        }
        _ => failed(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT),
    }
}

fn read(
    request: ServiceRequest,
    runtime: &mut Ext2Runtime,
    channel: Channel,
) -> (Word, Word, Word) {
    if request.identifier != channel.worker || request.identifier == 0 {
        return failed(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED);
    }
    if !matches!(channel.phase, Phase::Ready(_)) {
        return failed(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR);
    }
    let bytes = request.arg3 & VFS_DELEGATE_VALUE_MASK;
    let output = request.arg3 >> VFS_DELEGATE_ID_SHIFT;
    if output
        .checked_add(bytes)
        .is_none_or(|end| end > channel.bytes)
        || request.arg2 > isize::MAX as Word
        || request
            .arg2
            .checked_add(bytes)
            .is_none_or(|end| end > isize::MAX as Word)
    {
        return failed(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
    }
    // A consented actor must not retain authority after its controller exits.
    match nanami_runtime::request_process_alive(channel.controller) {
        Ok(true) => {}
        Ok(false) => return failed(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR),
        Err(error) => return failed(map_request_error_to_status(error)),
    }
    let Some((handle, _)) = super::read_grants::resolve(runtime, channel.controller, request.arg1)
    else {
        return failed(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR);
    };
    let file = runtime.handles[handle];
    let session = ClientSession {
        active: true,
        pid: channel.worker,
        shm_local: channel.local,
        shm_size: channel.bytes,
    };
    let positioned = ServiceRequest {
        arg0: handle,
        arg1: request.arg2,
        arg2: bytes,
        arg3: output,
        ..request
    };
    let (status, read, _) =
        super::file_io::read_file_handle(positioned, runtime, session, output, file);
    if status != nanami_runtime::OS_RESPONSE_OK {
        return failed(status);
    }
    if read > bytes {
        return failed(nanami_runtime::OS_RESPONSE_FATAL);
    }
    (
        status,
        read,
        super::file_io::versioned_file_identity(runtime, file),
    )
}
