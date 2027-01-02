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
) -> Result<Word, RequestError> {
    let Some(open_index) = alloc_open_file(runtime, kind, vfs_handle) else {
        if matches!(kind, FdKind::Regular | FdKind::Directory) {
            let _ = nanami_client::vfs::vfs_close(runtime.vfs_port, vfs_handle);
        }
        return Err(RequestError::Status(nanami_runtime::OS_RESPONSE_FATAL));
    };
    runtime.open_files[open_index].status_flags =
        status_flags & (POSIX_O_APPEND | POSIX_O_NONBLOCK | POSIX_O_SYNC | POSIX_O_WRITABLE);
    let Some(fd) = lowest_free_fd(&mut runtime.session, 3) else {
        release_open_file(runtime, open_index);
        return Err(RequestError::Status(nanami_runtime::OS_RESPONSE_FATAL));
    };
    runtime.session.first_free = fd + 1;
    runtime.session.fds[fd] = FileDescriptor {
        active: true,
        open_file: open_index,
        flags: 0,
    };
    Ok(fd)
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
    runtime
        .session
        .fds
        .get(fd)
        .filter(|entry| entry.active)
        .map(|entry| entry.open_file)
        .filter(|&index| {
            runtime
                .open_files
                .get(index)
                .is_some_and(|file| file.active)
        })
        .ok_or(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR,
        ))
}

pub(crate) fn private_file(runtime: &Runtime, fd: Word) -> Option<(Word, Option<Word>)> {
    let file = runtime.open_files.get(description(runtime, fd).ok()?)?;
    if !file.active
        || file.kind != FdKind::Regular
        || file.ref_count != 1
        || file.pins != 0
        || file.cursor_busy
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

pub(crate) fn descriptor_flags(runtime: &Runtime, fd: Word) -> Result<Word, RequestError> {
    description(runtime, fd)?;
    Ok(Word::from(runtime.session.fds[fd].flags))
}

pub(crate) fn set_descriptor_flags(
    runtime: &mut Runtime,
    fd: Word,
    flags: Word,
) -> Result<(), RequestError> {
    description(runtime, fd)?;
    if flags & !POSIX_FD_CLOEXEC != 0 {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        ));
    }
    runtime.session.fds[fd].flags = flags as u8;
    Ok(())
}

pub(crate) fn status_flags(
    runtime: &mut Runtime,
    fd: Word,
    set: Option<Word>,
) -> Result<Word, RequestError> {
    let index = description(runtime, fd)?;
    let file = &mut runtime.open_files[index];
    if let Some(flags) = set {
        file.status_flags = (file.status_flags & (POSIX_O_SYNC | POSIX_O_WRITABLE))
            | (flags & (POSIX_O_APPEND | POSIX_O_NONBLOCK));
        Ok(0)
    } else {
        Ok(file.status_flags)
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

pub(crate) fn duplicate(
    runtime: &mut Runtime,
    old_fd: Word,
    new_fd: Option<Word>,
) -> Result<Word, RequestError> {
    let open_index = description(runtime, old_fd)?;
    let target_fd = match new_fd {
        Some(fd) => {
            if fd >= MAX_FDS {
                return Err(RequestError::Status(
                    nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
                ));
            }
            if !runtime.session.ensure_fds(fd + 1) {
                return Err(RequestError::Status(nanami_runtime::OS_RESPONSE_FATAL));
            }
            fd
        }
        None => match lowest_free_fd(&mut runtime.session, 0) {
            Some(fd) => fd,
            None => return Err(RequestError::Status(nanami_runtime::OS_RESPONSE_FATAL)),
        },
    };

    if target_fd == old_fd {
        return Ok(target_fd);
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
    Ok(target_fd)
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
    runtime.read_window.forget(open_index);
    runtime.metadata.forget(open_index);
    runtime.open_files[open_index] = OpenFile::EMPTY;
    runtime.first_open = runtime.first_open.min(open_index);
    if entry.lock != 0 {
        super::flock::notify(runtime);
    }
}
