//! Read-only rooted open fusion and legacy/virtual open fallbacks.
use super::*;
include!("io_scope_macros.rs");

pub(super) fn sys_open(
    runtime: &mut Runtime,
    pid: Word,
    path_ptr: Word,
    linux_flags: Word,
    mode: Word,
) -> Result<Word, i32> {
    sys_openat(runtime, pid, super::LINUX_AT_FDCWD, path_ptr, linux_flags, mode)
}

fn open_current_path(
    runtime: &mut Runtime,
    pid: Word,
    len: Word,
    kind: Word,
    linux_flags: Word,
    mode: Word,
) -> Result<Word, i32> {
    use nanami_client::vfs::{VFS_FILE_TYPE_DIRECTORY, VFS_FILE_TYPE_REGULAR, VFS_FILE_TYPE_UNKNOWN};

    if linux_flags & (super::LINUX_O_ACCMODE | LINUX_O_CREAT | LINUX_O_TRUNC) != 0
        && runtime
            .managed_process(pid)
            .is_some_and(|process| process.rootfs.readonly)
        && !super::is_linux_virtual_path(runtime.posix_scratch, len)
    {
        return Err(super::EROFS);
    }
    if let Some(fd) = io_stage!(runtime, OpenVirtual, open_virtual_path(runtime, pid, len, linux_flags))? {
        return Ok(fd);
    }
    // A directory probe can resolve a non-directory without acquiring an FD.
    // Retrying via the legacy open loses the distinction between ENOTDIR and ENOENT.
    if linux_flags & LINUX_O_DIRECTORY != 0
        && !matches!(kind, VFS_FILE_TYPE_UNKNOWN | VFS_FILE_TYPE_DIRECTORY)
    {
        return Err(ENOTDIR);
    }
    if linux_flags & LINUX_O_DIRECTORY == 0
        && linux_flags & (LINUX_O_ACCMODE | LINUX_O_CREAT | LINUX_O_TRUNC) != 0
    {
        return open_disk_file(runtime, pid, len, linux_flags, mode, false);
    }
    let path = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, len) };
    let fallback = super::virtual_fs::fallback_file(path);
    // An unsupported rooted operation, missing leaf or exhausted proxy
    // must not reopen the canonical path under the session owner's identity.
    if runtime.managed_process(pid).ok_or(ESRCH)?.rootfs.credentials != Default::default() {
        if kind != VFS_FILE_TYPE_UNKNOWN {
            if linux_flags & (LINUX_O_ACCMODE | LINUX_O_TRUNC) != 0 {
                return Err(EISDIR);
            }
            return Err(if matches!(kind, VFS_FILE_TYPE_REGULAR | VFS_FILE_TYPE_DIRECTORY) {
                EMFILE
            } else { EOPNOTSUPP });
        }
        if let Some(node) = fallback {
            if linux_flags & (LINUX_O_ACCMODE | LINUX_O_CREAT | LINUX_O_TRUNC) == 0 {
                return super::open_virtual_node(runtime, pid, node, linux_flags);
            }
        }
        return Err(ENOENT);
    }
    let flags = translate_open_flags(linux_flags);
    let vfs_len = translate_guest_path_for_vfs(runtime, pid, len)?;
    let mode = super::filesystem::creation_mode(runtime, pid, mode)?;
    let fd = match (
        io_stage!(runtime, OpenProvider, posix::posix_open_mode(&runtime.posix, 0, vfs_len, flags, mode)),
        fallback,
    ) {
        (
            Err(nanami_runtime::RequestError::Status(
                nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR,
            )),
            Some(node),
        ) if linux_flags & (super::LINUX_O_ACCMODE | LINUX_O_CREAT | LINUX_O_TRUNC) == 0 => {
            return super::open_virtual_node(runtime, pid, node, linux_flags);
        }
        (result, _) => result.map_err(map_path_request_error)?,
    };
    allocate_posix_file(runtime, pid, fd, linux_flags, 0, false)
}

fn open_disk_file(
    runtime: &mut Runtime, pid: Word, len: Word, flags: Word, mode: Word, exclusive: bool,
) -> Result<Word, i32> {
    use nanami_client::vfs::*;
    let options = PathCreate {
        mode: super::filesystem::creation_mode(runtime, pid, mode)? as u16,
        writable: flags & LINUX_O_ACCMODE != 0,
        append: flags & LINUX_O_APPEND != 0,
        nonblocking: flags & LINUX_O_NONBLOCK != 0,
        sync: flags & (LINUX_O_SYNC | LINUX_O_DSYNC) != 0,
    };
    runtime.prepare_linux_file(pid).ok_or(EMFILE)?;
    let fd = if exclusive {
        super::namespace::create_current(runtime, pid, len, options, false)?
    } else {
        let mut policy = 0;
        if flags & LINUX_O_CREAT != 0 { policy |= VFS_PATH_ALLOW_MISSING; }
        if flags & LINUX_O_TRUNC != 0 { policy |= VFS_PATH_TRUNCATE; }
        let op = match flags & LINUX_O_ACCMODE {
            LINUX_O_RDONLY => VFS_PATH_OPEN_RDONLY,
            LINUX_O_WRONLY => VFS_PATH_OPEN_WRONLY,
            LINUX_O_RDWR => VFS_PATH_OPEN_RDWR,
            _ => return Err(EINVAL),
        };
        super::namespace::open_current(runtime, pid, len, options, op, policy)?
    };
    allocate_posix_file(runtime, pid, fd, flags, 0, false)
}

fn allocate_posix_file(runtime: &mut Runtime, pid: Word, fd: Word, linux_flags: Word, grant: Word, cursor: bool) -> Result<Word, i32> {
    let fd_flags = if (linux_flags & LINUX_O_CLOEXEC) != 0 {
        LINUX_FD_CLOEXEC
    } else {
        0
    };
    io_stage!(runtime, OpenInstall, { match runtime.allocate_linux_file(pid, LinuxFile::posix(fd, fd_flags, linux_flags)
        .with_posix_read_grant(grant).with_posix_read_cursor(cursor), 0) {
        Some(local) => Ok(local),
        None => {
            let _ = posix::posix_close(&runtime.posix, fd);
            Err(EMFILE)
        }
    } })
}

pub(super) fn sys_openat(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    path_ptr: Word,
    linux_flags: Word,
    mode: Word,
) -> Result<Word, i32> {
    let raw_len = io_stage!(runtime, OpenPath, read_c_string(runtime, pid, path_ptr))?;
    // O_TMPFILE is not an ordinary directory open. Reject it so callers can
    // use their create/unlink fallback instead of receiving a directory FD.
    if linux_flags & super::LINUX_O_TMPFILE_BIT != 0 {
        return Err(super::EOPNOTSUPP);
    }
    if linux_flags & LINUX_O_CREAT != 0 && linux_flags & LINUX_O_DIRECTORY != 0 {
        return Err(EINVAL);
    }
    let exclusive = LINUX_O_CREAT | LINUX_O_EXCL;
    if linux_flags & exclusive == exclusive {
        // An existing link (even a dangling one) must cause EEXIST. Never
        // follow the leaf or retry via a separate non-exclusive open.
        let len = super::resolve_at(runtime, pid, dirfd, raw_len, false)?;
        if super::current_virtual_node(runtime, pid, len).is_some() { return Err(EEXIST); }
        if super::is_linux_virtual_path(runtime.posix_scratch, len)
            || runtime.managed_process(pid).is_some_and(|p| p.rootfs.readonly)
        {
            return Err(EROFS);
        }
        return open_disk_file(runtime, pid, len, linux_flags, mode, true);
    }
    // A session-wide open cannot carry a per-task identity. A rooted
    // read returns an owned descriptor and preserves POSIX status flags.
    let readonly = linux_flags & (LINUX_O_ACCMODE | LINUX_O_CREAT | LINUX_O_TRUNC) == LINUX_O_RDONLY;
    let eligible = readonly && (option_env!("NANAMI_ROOTED_READONLY_OPEN") != Some("0")
        || runtime.managed_process(pid).ok_or(ESRCH)?.rootfs.credentials != Default::default());
    let follow = linux_flags & super::LINUX_O_NOFOLLOW == 0;
    let resolved = if eligible {
        let flags = translate_open_flags(linux_flags);
        let resolved = io_stage!(runtime, OpenResolve,
            super::namespace::resolve_for_open(runtime, pid, dirfd, raw_len, follow, flags))?;
        if let Some(fd) = resolved.opened {
            // Personality-owned mounts take precedence even when a disk path
            // (including a symlink) resolves into one. Release before delegating.
            if super::current_virtual_node(runtime, pid, resolved.bytes).is_some()
                || super::is_linux_virtual_path(runtime.posix_scratch, resolved.bytes)
            {
                posix::posix_close(&runtime.posix, fd).map_err(map_request_error)?;
                return open_current_path(runtime, pid, resolved.bytes, resolved.file_type, linux_flags, mode);
            }
            #[cfg(target_os = "none")]
            if option_env!("NANAMI_ROOTED_OPEN_DIAG") == Some("1") {
                use core::sync::atomic::{AtomicBool, Ordering};
                static FIRST: AtomicBool = AtomicBool::new(false);
                if !FIRST.swap(true, Ordering::Relaxed) {
                    nanami_runtime::println!("[linux.open] rooted-readonly pid={}", pid);
                }
                static FILES: AtomicBool = AtomicBool::new(false);
                if runtime.managed_process(pid).is_some_and(|process| {
                    process.image_name[..process.image_name_len].rsplit(|byte| *byte == b'/').next()
                        == Some(&b"xfe"[..])
                }) && !FILES.swap(true, Ordering::Relaxed) {
                    nanami_runtime::println!("[linux.open] rooted-readonly-files pid={}", pid);
                }
            }
            return allocate_posix_file(runtime, pid, fd, linux_flags, resolved.read_grant, resolved.read_cursor);
        }
        resolved
    } else if readonly && follow {
        io_stage!(runtime, OpenResolve, super::namespace::resolve_read_path(runtime, pid, dirfd, raw_len))?
    } else {
        io_stage!(runtime, OpenResolve,
            super::namespace::resolve_for_check(runtime, pid, dirfd, raw_len, follow))?
    };
    let len = resolved.bytes;
    if linux_flags & super::LINUX_O_NOFOLLOW != 0 {
        check_no_follow(runtime, pid, len)?;
    }
    open_current_path(runtime, pid, len, resolved.file_type, linux_flags, mode)
}

pub(super) fn translate_open_flags(flags: Word) -> Word {
    let mut out = 0;
    if flags & super::LINUX_O_ACCMODE != super::LINUX_O_RDONLY {
        out |= posix::POSIX_O_WRITABLE;
    }
    let _ignored = flags & LINUX_O_LARGEFILE;
    if (flags & LINUX_O_CREAT) != 0 {
        out |= posix::POSIX_O_CREAT;
    }
    if (flags & LINUX_O_TRUNC) != 0 {
        out |= posix::POSIX_O_TRUNC;
    }
    if (flags & LINUX_O_DIRECTORY) != 0 {
        out |= posix::POSIX_O_DIRECTORY;
    }
    if flags & LINUX_O_APPEND != 0 {
        out |= posix::POSIX_O_APPEND;
    }
    if flags & LINUX_O_NONBLOCK != 0 {
        out |= posix::POSIX_O_NONBLOCK;
    }
    if flags & (LINUX_O_SYNC | LINUX_O_DSYNC) != 0 {
        out |= posix::POSIX_O_SYNC;
    }
    out
}

fn check_no_follow(runtime: &mut Runtime, pid: Word, bytes: Word) -> Result<(), i32> {
    // Both rooted and lexical resolution limit canonical paths to CWD_MAX-1.
    // stat may translate/overwrite SHM, so retain the path until it returns.
    let mut path = [0u8; super::LINUX_CWD_MAX];
    path[..bytes].copy_from_slice(unsafe {
        core::slice::from_raw_parts(runtime.posix_scratch as *const u8, bytes)
    });
    let stat = super::stat_current_path(runtime, pid, bytes);
    unsafe {
        core::ptr::copy_nonoverlapping(path.as_ptr(), runtime.posix_scratch as *mut u8, bytes);
    }
    if stat.is_ok_and(|stat| stat.2 == posix::POSIX_FILE_TYPE_SYMLINK) {
        return Err(super::ELOOP);
    }
    Ok(())
}

