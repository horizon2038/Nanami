//! Advisory locks belong to open descriptions, including dup/fork aliases.
use super::constants::*;
use super::{io::map_request_error_to_status, state::*};
use nanami_runtime::Word;

pub(crate) fn notify(runtime: &mut Runtime) {
    runtime.locks_changed = true;
}

pub(crate) fn flock(runtime: &mut Runtime, fd: Word, op: Word) -> (Word, Word, Word) {
    if !runtime
        .session
        .fds
        .get(fd)
        .is_some_and(|entry| entry.active)
    {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }
    if !matches!(
        op,
        POSIX_FLOCK_SHARED | POSIX_FLOCK_EXCLUSIVE | POSIX_FLOCK_UNLOCK
    ) {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    let index = runtime.session.fds[fd].open_file;
    if !matches!(
        runtime.open_files[index].kind,
        FdKind::Regular | FdKind::Directory
    ) {
        return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    }
    if runtime.open_files[index].lock == op {
        return (nanami_runtime::OS_RESPONSE_OK, 0, 0);
    }
    if runtime.open_files[index].lock != 0 {
        runtime.open_files[index].lock = 0;
        notify(runtime);
    }
    if op == POSIX_FLOCK_UNLOCK {
        return (nanami_runtime::OS_RESPONSE_OK, 0, 0);
    }
    if runtime.open_files[index].lock_inode == 0 {
        match nanami_client::vfs::vfs_fstat(runtime.vfs_port, runtime.open_files[index].vfs_handle)
        {
            Ok((inode, _, _)) => runtime.open_files[index].lock_inode = inode,
            Err(error) => return (map_request_error_to_status(error), 0, 0),
        }
    }
    let inode = runtime.open_files[index].lock_inode;
    if runtime.open_files.iter().enumerate().any(|(other, file)| {
        other != index
            && file.active
            && file.lock_inode == inode
            && file.lock != 0
            && (op == POSIX_FLOCK_EXCLUSIVE || file.lock == POSIX_FLOCK_EXCLUSIVE)
    }) {
        return (POSIX_FLOCK_WOULD_BLOCK, 0, 0);
    }
    runtime.open_files[index].lock = op;
    (nanami_runtime::OS_RESPONSE_OK, 0, 0)
}
