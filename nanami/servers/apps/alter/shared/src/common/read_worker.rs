//! Positioned I/O actor. It owns no guest state and never maps file payload.
//! A controller-owned mailbox carries one descriptor; the provider writes its
//! own data window directly shared with the controller. Idle actors sleep on
//! an unbound notification, not a polling/timer loop.
use core::sync::atomic::{AtomicUsize, Ordering};
use nanami_runtime::{RequestError, Word};

pub(crate) const HELLO: Word = 0xb1f2;
pub(crate) const DONE: Word = 0xb1f3;
pub(crate) const WAKE_SLOT: Word = 23;
pub(crate) const WINDOW_BYTES: Word = nanami_uapi::vfs::VFS_READ_CHANNEL_MAX_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReadJob {
    pub grant: Word,
    pub offset: Word,
    pub bytes: Word,
    pub identity: Word,
    pub window_offset: Word,
}

impl ReadJob {
    fn valid(self, window: Word) -> bool {
        self.grant != 0
            && self.grant <= Word::MAX >> 8
            && self.bytes != 0
            && self.window_offset & 4095 == 0
            && self.window_offset.checked_add(self.bytes).is_some_and(|end| end <= window)
            && (4096..=WINDOW_BYTES).contains(&window)
            && window & 4095 == 0
            && self.identity >> 32 != 0
            && self.offset <= isize::MAX as Word
            && self
                .offset
                .checked_add(self.bytes)
                .is_some_and(|end| end <= isize::MAX as Word)
    }
}

/// Ownership of the pinned file and unfinished source belongs to the caller,
/// independently of guest jobs. Keep it until a matching completion or an
/// acknowledged provider fence, including after a guest exits or a notify fails.
pub(crate) struct Queue {
    next: Word,
    pending: Option<(Word, ReadJob)>,
    quarantined: bool,
}

impl Queue {
    pub(crate) const fn new() -> Self {
        Self {
            next: 1,
            pending: None,
            quarantined: false,
        }
    }

    pub(crate) fn begin(&mut self, job: ReadJob, window: Word) -> Result<Word, RequestError> {
        if self.quarantined || self.next == 0 || self.pending.is_some() || !job.valid(window) {
            return Err(RequestError::InvalidArgument);
        }
        let sequence = self.next;
        self.next = self.next.checked_add(1).unwrap_or(0);
        self.pending = Some((sequence, job));
        Ok(sequence)
    }

    pub(crate) fn pending(&self) -> Option<(Word, ReadJob)> {
        self.pending
    }

    pub(crate) fn quarantine(&mut self) {
        // No implicit retry/reset. A failed transport can have executed a read;
        // worker death alone does not fence provider writes to the data view.
        self.quarantined = true;
    }

    pub(crate) fn complete(
        &mut self,
        sequence: Word,
        status: Word,
        bytes: Word,
        identity: Word,
    ) -> Result<Result<ReadJob, Word>, RequestError> {
        if self.quarantined {
            return Err(RequestError::Protocol);
        }
        let valid = self.pending.is_some_and(|(expected, job)| {
            sequence == expected
                && bytes <= job.bytes
                && (status != nanami_runtime::OS_RESPONSE_OK
                    || (bytes == job.bytes && identity == job.identity))
        });
        if !valid {
            self.quarantine();
            return Err(RequestError::Protocol);
        }
        let (_, job) = self.pending.take().unwrap();
        if status != nanami_runtime::OS_RESPONSE_OK {
            return Ok(Err(status));
        }
        Ok(Ok(job))
    }
}

#[repr(C)]
pub(crate) struct Mailbox {
    sequence: AtomicUsize,
    grant: Word,
    offset: Word,
    bytes: Word,
    identity: Word,
    window_offset: Word,
}

const _: () = assert!(core::mem::size_of::<Mailbox>() == 6 * core::mem::size_of::<Word>());
const _: () = assert!(core::mem::offset_of!(Mailbox, grant) == core::mem::size_of::<Word>());

impl Mailbox {
    pub(crate) const fn new() -> Self {
        Self {
            sequence: AtomicUsize::new(0),
            grant: 0,
            offset: 0,
            bytes: 0,
            identity: 0,
            window_offset: 0,
        }
    }

    /// # Safety
    /// The caller owns this mapped control page and has confirmed that the
    /// previous descriptor completed (or that no job has ever been published).
    /// It must not update it while the actor can still read the old descriptor.
    /// The data window and pinned file must outlive the matching completion.
    pub(crate) unsafe fn publish(
        &mut self,
        sequence: Word,
        job: ReadJob,
    ) -> Result<(), RequestError> {
        if sequence == 0
            || sequence <= self.sequence.load(Ordering::Relaxed)
            || !job.valid(WINDOW_BYTES)
        {
            return Err(RequestError::InvalidArgument);
        }
        self.grant = job.grant;
        self.offset = job.offset;
        self.bytes = job.bytes;
        self.identity = job.identity;
        self.window_offset = job.window_offset;
        self.sequence.store(sequence, Ordering::Release);
        Ok(())
    }
}

#[cfg(all(target_os = "none", target_arch = "x86_64"))]
mod native {
    use super::*;
    use a9n_abi::capability_call::{ipc_port, notification_port};
    use nanami_runtime::*;

    core::arch::global_asm!(include_str!("read_worker/x86_64.S"),
        kernel_call = const a9n_abi::KernelCallType::CapabilityCall as isize,
        call = const ipc_port::OperationType::Call as Word,
        wait = const notification_port::OperationType::Wait as Word,
        os_port = const OS_PORT_SLOT2_DESCRIPTOR,
        root_port = const ipc::process_slot_descriptor(22),
        wake_port = const ipc::process_slot_descriptor(WAKE_SLOT),
        provider_port = const ipc::process_slot_descriptor(24),
        create = const OS_REQUEST_NOTIFICATION_PORT_CREATE,
        connect = const OS_REQUEST_SERVICE_CONNECT,
        exit = const OS_REQUEST_EXIT,
        open = const nanami_client::vfs::VFS_REQUEST_READ_CHANNEL_OPEN,
        read = const nanami_client::vfs::VFS_REQUEST_READ_CHANNEL_READ,
        hello = const HELLO,
        done = const DONE,
        async_notify_slot = const 25,
        async_notify_port = const ipc::process_slot_descriptor(25),
        attach_notify = const nanami_client::vfs::VFS_REQUEST_READ_CHANNEL_ATTACH_NOTIFY,
        submit = const nanami_client::vfs::VFS_REQUEST_READ_CHANNEL_SUBMIT,
        collect = const nanami_client::vfs::VFS_REQUEST_READ_CHANNEL_COLLECT,
        pending = const nanami_client::vfs::VFS_RESPONSE_READ_CHANNEL_PENDING,
        unsupported = const OS_RESPONSE_ILLEGAL_OPERATION,
        unknown_request = const OS_RESPONSE_INVALID_ARGUMENT,
        fatal = const OS_RESPONSE_FATAL,
        grant_offset = const core::mem::offset_of!(Mailbox, grant),
        source_offset = const core::mem::offset_of!(Mailbox, offset),
        bytes_offset = const core::mem::offset_of!(Mailbox, bytes),
        identity_offset = const core::mem::offset_of!(Mailbox, identity),
        window_offset = const core::mem::offset_of!(Mailbox, window_offset),
    );
    unsafe extern "C" {
        static nanami_read_worker_start: u8;
        static nanami_read_worker_config: u8;
        static nanami_read_worker_end: u8;
    }

    pub(super) fn spawn(controller: Word, provider: Word) -> Result<Word, RequestError> {
        if controller == 0 || provider == 0 || controller == provider {
            return Err(RequestError::InvalidArgument);
        }
        let start = core::ptr::addr_of!(nanami_read_worker_start) as usize;
        let size = core::ptr::addr_of!(nanami_read_worker_end) as usize - start;
        let config = core::ptr::addr_of!(nanami_read_worker_config) as usize - start;
        let mut parameters = [0u8; 72];
        parameters[..11].copy_from_slice(b"alter-linux");
        let provider_name = nanami_client::registry::VFS_SERVICE.as_bytes();
        if provider_name.len() > 24 {
            return Err(RequestError::InvalidArgument);
        }
        parameters[24..24 + provider_name.len()].copy_from_slice(provider_name);
        parameters[48..56].copy_from_slice(&controller.to_le_bytes());
        parameters[56..64].copy_from_slice(&provider.to_le_bytes());
        parameters[64..72].copy_from_slice(&WINDOW_BYTES.to_le_bytes());
        let code = unsafe { core::slice::from_raw_parts(start as *const u8, size) };
        // The worker briefly submits native provider calls on behalf of
        // Alter. Let it run before ordinary Linux guests at priority 4.
        let priority = if option_env!("NANAMI_READ_ACTOR_PRIORITY_8") == Some("1") { 8 } else { 4 };
        super::super::native_actor::Image::new(code, config, &parameters)?.spawn(priority)
    }
}

pub(crate) fn spawn(controller: Word, provider: Word) -> Result<Word, RequestError> {
    #[cfg(all(target_os = "none", target_arch = "x86_64"))]
    {
        native::spawn(controller, provider)
    }
    #[cfg(not(all(target_os = "none", target_arch = "x86_64")))]
    {
        let _ = (controller, provider);
        Err(RequestError::Unsupported)
    }
}

#[cfg(test)]
#[path = "read_worker/tests.rs"]
mod tests;
