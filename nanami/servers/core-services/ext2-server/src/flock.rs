//! One advisory lock per open description. Only VFS can see handles opened
//! by different native clients. A waiter never blocks the VFS dispatch loop.
use super::*;
use alloc::vec::Vec;
use nanami_client::vfs::{
    VFS_FLOCK_EXCLUSIVE, VFS_FLOCK_NOTIFICATION, VFS_FLOCK_SHARED, VFS_FLOCK_UNLOCK,
};

// Slots 32..48 are reserved for watch streams. Each primary session gets
// at most one notification capability, installed on first external contention.
const NOTIFICATION_BASE: Word = 48;
const _: () = assert!(MAX_SESSIONS <= u16::BITS as usize);

struct Lock {
    handle: Word,
    owner: Word,
    inode: u32,
    exclusive: bool,
    waiters: u16,
}

pub(super) struct Locks {
    held: Vec<Lock>,
    attached: u16,
}

impl Locks {
    pub(super) fn new() -> Self {
        Self {
            held: Vec::new(),
            attached: 0,
        }
    }

    pub(super) fn detach(&mut self, session: usize) {
        let bit = 1 << session;
        if self.attached & bit != 0 {
            self.attached &= !bit;
            for lock in &mut self.held {
                lock.waiters &= !bit;
            }
        }
    }

    fn remove(&mut self, index: usize) {
        let mut waiters = self.held.swap_remove(index).waiters;
        while waiters != 0 {
            let slot = NOTIFICATION_BASE + waiters.trailing_zeros() as usize;
            waiters &= waiters - 1;
            let port = nanami_runtime::ipc::process_slot_descriptor(slot);
            let _ = nanami_runtime::ipc::notification_notify(port);
        }
    }

    pub(super) fn release(&mut self, handle: Word) {
        if let Some(index) = self.held.iter().position(|lock| lock.handle == handle) {
            self.remove(index);
        }
    }

    fn change(
        &mut self,
        sessions: &[ClientSession],
        file: &FileHandle,
        handle: Word,
        op: Word,
        wake: bool,
    ) -> Result<bool, RequestError> {
        let exclusive = op == VFS_FLOCK_EXCLUSIVE;
        if let Some(index) = self.held.iter().position(|lock| lock.handle == handle) {
            if op != VFS_FLOCK_UNLOCK && self.held[index].exclusive == exclusive {
                return Ok(true);
            }
            // A failed conversion also relinquishes the previous lock.
            self.remove(index);
        }
        if op == VFS_FLOCK_UNLOCK {
            return Ok(true);
        }
        while let Some(index) = self
            .held
            .iter()
            .position(|lock| lock.inode == file.inode && (exclusive || lock.exclusive))
        {
            let lock = &mut self.held[index];
            if lock.owner == file.owner_pid {
                // The local controller observes its own unlocks and closes.
                return Ok(false);
            }
            if nanami_runtime::request_process_alive(lock.owner) == Ok(false) {
                self.remove(index);
                continue;
            }
            if wake {
                let session = sessions
                    .iter()
                    .position(|s| s.active && s.pid == file.owner_pid)
                    .ok_or(RequestError::InvalidArgument)?;
                let bit = 1 << session;
                if self.attached & bit == 0 {
                    nanami_runtime::request_notification_port_copy(
                        file.owner_pid,
                        nanami_runtime::PROCESS_SLOT_NOTIFICATION,
                        NOTIFICATION_BASE + session,
                        VFS_FLOCK_NOTIFICATION,
                    )?;
                    self.attached |= bit;
                }
                // Retrying after the first blocker leaves can arm another wait.
                lock.waiters |= bit;
            }
            return Ok(false);
        }
        self.held
            .try_reserve(1)
            .map_err(|_| RequestError::Status(nanami_runtime::OS_RESPONSE_FATAL))?;
        self.held.push(Lock {
            handle,
            owner: file.owner_pid,
            inode: file.inode,
            exclusive,
            waiters: 0,
        });
        Ok(true)
    }
}

pub(super) fn handle(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    let Some(file) = runtime
        .handles
        .get(request.arg0)
        .filter(|file| file.active && file.owner_pid == request.identifier)
    else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    if !matches!(file.mode & EXT2_S_IFMT, EXT2_S_IFREG | EXT2_S_IFDIR) {
        return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    }
    if !matches!(
        request.arg1,
        VFS_FLOCK_SHARED | VFS_FLOCK_EXCLUSIVE | VFS_FLOCK_UNLOCK
    ) || request.arg2 > 1
    {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    match runtime.flocks.change(
        &runtime.sessions,
        file,
        request.arg0,
        request.arg1,
        request.arg2 != 0,
    ) {
        Ok(acquired) => (nanami_runtime::OS_RESPONSE_OK, acquired as Word, 0),
        Err(e) => (map_request_error_to_status(e), 0, 0),
    }
}
