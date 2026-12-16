use nanami_client::posix::*;
use nanami_runtime::ipc::ServiceRequest;
use nanami_runtime::Word;

use super::state::*;

fn vacant_open_file(runtime: &mut Runtime) -> Option<usize> {
    if let Some(index) = runtime.open_files.iter().position(|file| !file.active) {
        return Some(index);
    }
    let index = runtime.open_files.len();
    if index == MAX_OPEN_FILES { return None; }
    runtime.open_files.try_reserve(1).ok()?;
    runtime.open_files.push(OpenFile::EMPTY);
    Some(index)
}

pub(crate) fn can_allocate_open_file_and_fd(runtime: &mut Runtime, session_index: usize) -> bool {
    vacant_open_file(runtime).is_some()
        && runtime.sessions.get_mut(session_index).and_then(|session| lowest_free_fd(session, 3)).is_some()
}

pub(crate) fn alloc_open_file_and_fd(
    runtime: &mut Runtime,
    session_index: usize,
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
    match alloc_fd(&mut runtime.sessions[session_index], open_index) {
        (nanami_runtime::OS_RESPONSE_OK, fd, detail) => {
            (nanami_runtime::OS_RESPONSE_OK, fd, detail)
        }
        _ => {
            release_open_file(runtime, open_index);
            (nanami_runtime::OS_RESPONSE_FATAL, 0, 0)
        }
    }
}

pub(crate) fn inherit_fds(runtime: &mut Runtime, parent_index: usize, child_index: usize) -> Option<()> {
    // Allocate before retiring a previous session or taking any references.
    let len = runtime.sessions[parent_index].fds.len();
    if child_index == parent_index || !runtime.sessions[child_index].ensure_fds(len) {
        return None;
    }
    release_session_fds(runtime, child_index);
    let mut fd = 0usize;
    while fd < len {
        let parent_fd = runtime.sessions[parent_index].fds[fd];
        if parent_fd.active && (parent_fd.flags & POSIX_FD_CLOEXEC) == 0 {
            let open_index = parent_fd.open_file;
            if open_index < runtime.open_files.len() && runtime.open_files[open_index].active {
                runtime.open_files[open_index].ref_count =
                    runtime.open_files[open_index].ref_count.saturating_add(1);
                runtime.sessions[child_index].fds[fd] = parent_fd;
            }
        }
        fd += 1;
    }
    Some(())
}

pub(crate) fn release_session_fds(runtime: &mut Runtime, session_index: usize) {
    let mut fd = 0usize;
    while fd < runtime.sessions[session_index].fds.len() {
        if runtime.sessions[session_index].fds[fd].active {
            let open_index = runtime.sessions[session_index].fds[fd].open_file;
            runtime.sessions[session_index].fds[fd] = FileDescriptor::EMPTY;
            release_open_file(runtime, open_index);
        }
        fd += 1;
    }
}

pub(crate) fn release_cloexec_session_fds(runtime: &mut Runtime, session_index: usize) {
    let mut fd = 0usize;
    while fd < runtime.sessions[session_index].fds.len() {
        if runtime.sessions[session_index].fds[fd].active
            && (runtime.sessions[session_index].fds[fd].flags & POSIX_FD_CLOEXEC) != 0
        {
            let open_index = runtime.sessions[session_index].fds[fd].open_file;
            runtime.sessions[session_index].fds[fd] = FileDescriptor::EMPTY;
            release_open_file(runtime, open_index);
        }
        fd += 1;
    }
}

pub(crate) fn handle_close(runtime: &mut Runtime, request: ServiceRequest) -> (Word, Word, Word) {
    let Some(index) = super::process::find_session(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let fd = request.arg0 as usize;
    if !runtime.sessions[index].fds.get(fd).is_some_and(|entry| entry.active) {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }
    let open_index = runtime.sessions[index].fds[fd].open_file;
    runtime.sessions[index].fds[fd] = FileDescriptor::EMPTY;
    release_open_file(runtime, open_index);
    (nanami_runtime::OS_RESPONSE_OK, 0, 0)
}

pub(crate) fn handle_dup(runtime: &mut Runtime, request: ServiceRequest) -> (Word, Word, Word) {
    let Some(index) = super::process::find_session(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    duplicate_fd(runtime, index, request.arg0 as usize, None)
}

pub(crate) fn handle_dup2(runtime: &mut Runtime, request: ServiceRequest) -> (Word, Word, Word) {
    let Some(index) = super::process::find_session(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    duplicate_fd(
        runtime,
        index,
        request.arg0 as usize,
        Some(request.arg1 as usize),
    )
}

pub(crate) fn handle_fcntl(runtime: &mut Runtime, request: ServiceRequest) -> (Word, Word, Word) {
    let Some(index) = super::process::find_session(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let fd = request.arg0 as usize;
    if !runtime.sessions[index].fds.get(fd).is_some_and(|entry| entry.active) {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }
    match request.arg1 {
        POSIX_F_GETFD => (
            nanami_runtime::OS_RESPONSE_OK,
            runtime.sessions[index].fds[fd].flags,
            0,
        ),
        POSIX_F_SETFD => {
            if (request.arg2 & !POSIX_FD_CLOEXEC) != 0 {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            }
            runtime.sessions[index].fds[fd].flags = request.arg2 & POSIX_FD_CLOEXEC;
            (nanami_runtime::OS_RESPONSE_OK, 0, 0)
        }
        POSIX_F_GETFL | POSIX_F_SETFL => {
            let open_index = runtime.sessions[index].fds[fd].open_file;
            if open_index >= runtime.open_files.len() || !runtime.open_files[open_index].active {
                return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
            }
            if request.arg1 == POSIX_F_SETFL {
                runtime.open_files[open_index].status_flags =
                    (runtime.open_files[open_index].status_flags & (POSIX_O_SYNC | POSIX_O_WRITABLE))
                        | (request.arg2 & (POSIX_O_APPEND | POSIX_O_NONBLOCK));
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
    runtime.open_files[i] = OpenFile {
        active: true,
        vfs_cursor: false,
        kind,
        offset: 0,
        status_flags: 0,
        vfs_handle,
        ref_count: 1,
        lock_inode: 0,
        lock: 0,
    };
    Some(i)
}

fn alloc_fd(session: &mut Session, open_file: usize) -> (Word, Word, Word) {
    let Some(fd) = lowest_free_fd(session, 3) else {
        return (nanami_runtime::OS_RESPONSE_FATAL, 0, 0);
    };
    session.fds[fd] = FileDescriptor { active: true, open_file, flags: 0 };
    (nanami_runtime::OS_RESPONSE_OK, fd as Word, 0)
}

fn lowest_free_fd(session: &mut Session, first: usize) -> Option<usize> {
    if let Some(fd) = (first..session.fds.len()).find(|&fd| !session.fds[fd].active) {
        return Some(fd);
    }
    let fd = first.max(session.fds.len());
    session.ensure_fds(fd + 1).then_some(fd)
}

fn duplicate_fd(
    runtime: &mut Runtime,
    session_index: usize,
    old_fd: usize,
    new_fd: Option<usize>,
) -> (Word, Word, Word) {
    if !runtime.sessions[session_index].fds.get(old_fd).is_some_and(|entry| entry.active) {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }
    let open_index = runtime.sessions[session_index].fds[old_fd].open_file;
    if open_index >= runtime.open_files.len() || !runtime.open_files[open_index].active {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }

    let target_fd = match new_fd {
        Some(fd) => {
            if fd >= MAX_FDS {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            }
            if !runtime.sessions[session_index].ensure_fds(fd + 1) {
                return (nanami_runtime::OS_RESPONSE_FATAL, 0, 0);
            }
            fd
        }
        None => match lowest_free_fd(&mut runtime.sessions[session_index], 0) {
            Some(fd) => fd,
            None => return (nanami_runtime::OS_RESPONSE_FATAL, 0, 0),
        },
    };

    if target_fd == old_fd {
        return (nanami_runtime::OS_RESPONSE_OK, target_fd as Word, 0);
    }
    if runtime.sessions[session_index].fds[target_fd].active {
        let old_target_open = runtime.sessions[session_index].fds[target_fd].open_file;
        runtime.sessions[session_index].fds[target_fd] = FileDescriptor::EMPTY;
        release_open_file(runtime, old_target_open);
    }

    runtime.open_files[open_index].ref_count =
        runtime.open_files[open_index].ref_count.saturating_add(1);
    runtime.sessions[session_index].fds[target_fd] = FileDescriptor {
        active: true,
        open_file: open_index,
        flags: 0,
    };
    (nanami_runtime::OS_RESPONSE_OK, target_fd as Word, 0)
}

pub(super) fn release_open_file(runtime: &mut Runtime, open_index: usize) {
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
    if entry.lock != 0 {
        super::flock::notify(runtime);
    }
}
