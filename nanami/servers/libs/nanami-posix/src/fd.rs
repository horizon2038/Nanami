use super::constants::*;
use nanami_runtime::{RequestError, Word};

use super::state::*;

fn vacant_open_file(runtime: &mut Runtime) -> Option<usize> {
    // A preflight may be followed by an error. Keep the candidate available
    // until alloc_open_file actually publishes it.
    let index = (runtime.first_open..runtime.open_files.len())
        .find(|&i| !runtime.open_files[i].active)
        .unwrap_or(runtime.open_files.len());
    runtime.first_open = index;
    if index < runtime.open_files.len() {
        return Some(index);
    }
    if index == MAX_OPEN_FILES {
        return None;
    }
    runtime.open_files.try_reserve(1).ok()?;
    runtime.open_files.push(OpenFile::EMPTY);
    Some(index)
}

pub(crate) fn can_allocate_open_file_and_fd(runtime: &mut Runtime) -> bool {
    vacant_open_file(runtime).is_some() && lowest_free_fd(&mut runtime.session, 3).is_some()
}

pub(crate) fn alloc_open_file_and_fd(
    runtime: &mut Runtime,
    kind: FdKind,
    vfs_handle: Word,
    status_flags: Word,
) -> (Word, Word, Word) {
    let Some(open_index) = alloc_open_file(runtime, kind, vfs_handle) else {
        if matches!(kind, FdKind::Regular | FdKind::Directory) {
            let _ = nanami_client::vfs::vfs_close(runtime.vfs_port, vfs_handle);
        }
        return (nanami_runtime::OS_RESPONSE_FATAL, 0, 0);
    };
    runtime.open_files[open_index].status_flags =
        status_flags & (POSIX_O_APPEND | POSIX_O_NONBLOCK | POSIX_O_SYNC | POSIX_O_WRITABLE);
    match alloc_fd(&mut runtime.session, open_index) {
        (nanami_runtime::OS_RESPONSE_OK, fd, detail) => {
            (nanami_runtime::OS_RESPONSE_OK, fd, detail)
        }
        _ => {
            release_open_file(runtime, open_index);
            (nanami_runtime::OS_RESPONSE_FATAL, 0, 0)
        }
    }
}

pub(crate) fn release_session_fds(runtime: &mut Runtime) {
    runtime.session.first_free = 3;
    for fd in 0..runtime.session.fds.len() {
        if runtime.session.fds[fd].active {
            let index = runtime.session.fds[fd].open_file;
            runtime.session.fds[fd] = FileDescriptor::EMPTY;
            release_open_file(runtime, index);
        }
    }
}

pub(crate) fn description(runtime: &Runtime, fd: Word) -> Result<Word, RequestError> {
    runtime.session.fds.get(fd).filter(|entry| entry.active)
        .map(|entry| entry.open_file)
        .ok_or(RequestError::Status(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR))
}

pub(crate) fn private_file(runtime: &Runtime, fd: Word) -> Option<(Word, Option<Word>)> {
    let file = runtime.open_files.get(description(runtime, fd).ok()?)?;
    if !file.active || file.kind != FdKind::Regular || file.ref_count != 1
        || file.pins != 0 || file.cursor_busy
    {
        return None;
    }
    Some((file.status_flags, (!file.vfs_cursor).then_some(file.offset)))
}

pub(crate) fn close(runtime: &mut Runtime, fd: Word) -> Result<Option<Word>, RequestError> {
    let open_index = description(runtime, fd)?;
    let file = &runtime.open_files[open_index];
    let last = file.ref_count == file.pins + 1;
    runtime.session.fds[fd] = FileDescriptor::EMPTY;
    if fd >= 3 {
        runtime.session.first_free = runtime.session.first_free.min(fd);
    }
    release_open_file(runtime, open_index);
    Ok(last.then_some(open_index))
}

pub(crate) fn dup(runtime: &mut Runtime, old_fd: Word) -> (Word, Word, Word) {
    duplicate_fd(runtime, old_fd, None)
}

pub(crate) fn dup2(runtime: &mut Runtime, old_fd: Word, new_fd: Word) -> (Word, Word, Word) {
    duplicate_fd(runtime, old_fd, Some(new_fd))
}

pub(crate) fn fcntl(
    runtime: &mut Runtime,
    fd: Word,
    command: Word,
    value: Word,
) -> (Word, Word, Word) {
    if !runtime
        .session
        .fds
        .get(fd)
        .is_some_and(|entry| entry.active)
    {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }
    match command {
        POSIX_F_GETFD => (
            nanami_runtime::OS_RESPONSE_OK,
            Word::from(runtime.session.fds[fd].flags),
            0,
        ),
        POSIX_F_SETFD => {
            if (value & !POSIX_FD_CLOEXEC) != 0 {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            }
            runtime.session.fds[fd].flags = (value & POSIX_FD_CLOEXEC) as u8;
            (nanami_runtime::OS_RESPONSE_OK, 0, 0)
        }
        POSIX_F_GETFL | POSIX_F_SETFL => {
            let open_index = runtime.session.fds[fd].open_file;
            if open_index >= runtime.open_files.len() || !runtime.open_files[open_index].active {
                return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
            }
            if command == POSIX_F_SETFL {
                runtime.open_files[open_index].status_flags = (runtime.open_files[open_index]
                    .status_flags
                    & (POSIX_O_SYNC | POSIX_O_WRITABLE))
                    | (value & (POSIX_O_APPEND | POSIX_O_NONBLOCK));
                (nanami_runtime::OS_RESPONSE_OK, 0, 0)
            } else {
                (
                    nanami_runtime::OS_RESPONSE_OK,
                    runtime.open_files[open_index].status_flags,
                    0,
                )
            }
        }
        _ => (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
    }
}

fn alloc_open_file(runtime: &mut Runtime, kind: FdKind, vfs_handle: Word) -> Option<usize> {
    let i = vacant_open_file(runtime)?;
    runtime.first_open = i + 1;
    runtime.open_files[i] = OpenFile {
        active: true,
        vfs_cursor: false,
        kind,
        offset: 0,
        status_flags: 0,
        vfs_handle,
        ref_count: 1,
        pins: 0,
        lock: 0,
        cursor_busy: false,
    };
    Some(i)
}

fn alloc_fd(session: &mut Session, open_file: usize) -> (Word, Word, Word) {
    let Some(fd) = lowest_free_fd(session, 3) else {
        return (nanami_runtime::OS_RESPONSE_FATAL, 0, 0);
    };
    session.first_free = fd + 1;
    session.fds[fd] = FileDescriptor {
        active: true,
        open_file,
        flags: 0,
    };
    (nanami_runtime::OS_RESPONSE_OK, fd as Word, 0)
}

fn lowest_free_fd(session: &mut Session, first: usize) -> Option<usize> {
    // Normal opens reserve standard descriptors. Dup must still return the
    // lowest vacant number, including holes in a native child's table.
    for fd in first..3 {
        if !session.fds.get(fd).is_some_and(|entry| entry.active) {
            return session.ensure_fds(fd + 1).then_some(fd);
        }
    }
    let fd = (session.first_free..session.fds.len())
        .find(|&fd| !session.fds[fd].active)
        .unwrap_or(session.fds.len().max(3));
    session.first_free = fd;
    session.ensure_fds(fd + 1).then_some(fd)
}

fn duplicate_fd(runtime: &mut Runtime, old_fd: usize, new_fd: Option<usize>) -> (Word, Word, Word) {
    if !runtime
        .session
        .fds
        .get(old_fd)
        .is_some_and(|entry| entry.active)
    {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }
    let open_index = runtime.session.fds[old_fd].open_file;
    if open_index >= runtime.open_files.len() || !runtime.open_files[open_index].active {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }

    let target_fd = match new_fd {
        Some(fd) => {
            if fd >= MAX_FDS {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            }
            if !runtime.session.ensure_fds(fd + 1) {
                return (nanami_runtime::OS_RESPONSE_FATAL, 0, 0);
            }
            fd
        }
        None => match lowest_free_fd(&mut runtime.session, 0) {
            Some(fd) => fd,
            None => return (nanami_runtime::OS_RESPONSE_FATAL, 0, 0),
        },
    };

    if target_fd == old_fd {
        return (nanami_runtime::OS_RESPONSE_OK, target_fd as Word, 0);
    }
    if runtime.session.fds[target_fd].active {
        let old_target_open = runtime.session.fds[target_fd].open_file;
        runtime.session.fds[target_fd] = FileDescriptor::EMPTY;
        release_open_file(runtime, old_target_open);
    }

    runtime.open_files[open_index].ref_count =
        runtime.open_files[open_index].ref_count.saturating_add(1);
    if target_fd == runtime.session.first_free {
        runtime.session.first_free += 1;
    }
    runtime.session.fds[target_fd] = FileDescriptor {
        active: true,
        open_file: open_index,
        flags: 0,
    };
    (nanami_runtime::OS_RESPONSE_OK, target_fd as Word, 0)
}

pub(super) fn release_pin(runtime: &mut Runtime, index: usize) {
    runtime.open_files[index].pins -= 1;
    release_open_file(runtime, index);
}

fn release_open_file(runtime: &mut Runtime, open_index: usize) {
    if open_index >= runtime.open_files.len() || !runtime.open_files[open_index].active {
        return;
    }
    if runtime.open_files[open_index].ref_count > 1 {
        runtime.open_files[open_index].ref_count -= 1;
        return;
    }
    let entry = runtime.open_files[open_index];
    if matches!(entry.kind, FdKind::Regular | FdKind::Directory) {
        let _ = nanami_client::vfs::vfs_close(runtime.vfs_port, entry.vfs_handle);
    }
    runtime.open_files[open_index] = OpenFile::EMPTY;
    runtime.first_open = runtime.first_open.min(open_index);
    if entry.lock != 0 {
        super::flock::notify(runtime);
    }
}
