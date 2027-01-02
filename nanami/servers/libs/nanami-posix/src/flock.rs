//! Advisory locks belong to open descriptions, including dup/fork aliases.
use super::{constants::*, state::*};
use nanami_runtime::{RequestError, Word};

pub(crate) fn notify(runtime: &mut Runtime) {
    runtime.locks_changed = true;
}

pub(crate) fn flock(
    runtime: &mut Runtime,
    fd: Word,
    op: Word,
    wake: bool,
) -> Result<bool, RequestError> {
    let descriptor = runtime
        .session
        .fds
        .get(fd)
        .filter(|entry| entry.active)
        .ok_or(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR,
        ))?;
    if !matches!(
        op,
        POSIX_FLOCK_SHARED | POSIX_FLOCK_EXCLUSIVE | POSIX_FLOCK_UNLOCK
    ) {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        ));
    }
    let file = &mut runtime.open_files[descriptor.open_file];
    if !matches!(file.kind, FdKind::Regular | FdKind::Directory) {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
        ));
    }
    let wanted = if op == POSIX_FLOCK_UNLOCK {
        0
    } else {
        op as u8
    };
    if file.lock == wanted {
        return Ok(true);
    }
    let previous = file.lock;
    let result = nanami_client::vfs::vfs_flock(runtime.vfs_port, file.vfs_handle, op, wake);
    file.lock = match result {
        Ok(true) => wanted,
        Ok(false) => 0,    // A failed conversion relinquishes the old lock.
        Err(_) => u8::MAX, // The provider may already have applied the change.
    };
    if previous != 0 {
        notify(runtime);
    }
    result
}
