//! Resolve namespace operations using owned VFS handles for directory FDs.
use super::{alloc_open_file_and_fd, can_allocate_open_file_and_fd, constants::*, state::*};
use nanami_client::vfs::*;
use nanami_runtime::{RequestError, Word};

const ROOT_OFFSET: Word = 128;
const PATH_OFFSET: Word = ROOT_OFFSET + 4096;
const TARGET_OFFSET: Word = PATH_OFFSET + 4096;
const OUTPUT_OFFSET: Word = TARGET_OFFSET + 4096;
// Read-only opens need just one input word in the target region. Reserve
// the tail for a VFS-only prefix, preserving the entire guest output limit.
const OPEN_STAT_BYTES: Word = core::mem::size_of::<PathStat>();
const OPEN_STAT_OFFSET: Word = OUTPUT_OFFSET - OPEN_STAT_BYTES;
const _: () = assert!(TARGET_OFFSET + core::mem::size_of::<Word>() <= OPEN_STAT_OFFSET);

fn copy_input(
    runtime: &Runtime,
    session: &Session,
    offset: Word,
    bytes: Word,
    destination: Word,
) -> bool {
    if bytes > 4096
        || offset
            .checked_add(bytes)
            .is_none_or(|end| end > session.shm_size)
        || destination
            .checked_add(bytes)
            .is_none_or(|end| end > runtime.vfs_shm_size)
    {
        return false;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(
            (session.shm_local + offset) as *const u8,
            (runtime.vfs_shm + destination) as *mut u8,
            bytes,
        );
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Open {
    Query,
    File,
    Grant,
    Cursor,
}

pub(crate) fn rooted(
    runtime: &mut Runtime,
    descriptor: Word,
    mode: Open,
) -> Result<(Word, Word), PathError> {
    let invalid = Err(PathError::Filesystem(VFS_PATH_ERROR_INVALID));
    let session = &runtime.session;
    if descriptor
        .checked_add(core::mem::size_of::<PathRequest>())
        .is_none_or(|end| end > session.shm_size)
    {
        return invalid;
    }
    let original = unsafe {
        core::ptr::read_unaligned((session.shm_local + descriptor) as *const PathRequest)
    };
    // A root supervisor may narrow individual lookups. A non-root
    // session always uses its own IDs, including for legacy requests.
    let credentials = if session.euid != 0 {
        let (Ok(uid), Ok(gid)) = (u32::try_from(session.euid), u32::try_from(session.egid)) else {
            return invalid;
        };
        Some(PathCredentials { uid, gid })
    } else if original.flags & VFS_PATH_WITH_CREDENTIALS != 0 {
        let Some(offset) = PathCredentials::offset(descriptor, session.shm_size) else {
            return invalid;
        };
        Some(unsafe {
            core::ptr::read_unaligned((session.shm_local + offset) as *const PathCredentials)
        })
    } else {
        None
    };
    // A guest with only execute permission cannot request the image as
    // ordinary file data. Only a supervisor loading for explicit IDs may.
    if original.operation == VFS_PATH_OPEN_EXECUTABLE
        && (session.euid != 0 || credentials.is_none())
    {
        return Err(PathError::Filesystem(VFS_PATH_ERROR_ACCESS));
    }
    let cursor_open = mode == Open::Cursor;
    let granted = cursor_open || mode == Open::Grant;
    let file_open = PathCreate::opens_file(original.operation);
    if (mode == Open::File || granted)
        != (original.operation == VFS_PATH_OPEN_READONLY || file_open)
        || (file_open && granted)
    {
        // Queries must never publish raw VFS handles.
        return Err(PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED));
    }
    if !copy_input(
        runtime,
        session,
        original.root_offset,
        original.root_bytes,
        ROOT_OFFSET,
    ) || !copy_input(
        runtime,
        session,
        original.path_offset,
        original.path_bytes,
        PATH_OFFSET,
    ) || !copy_input(
        runtime,
        session,
        original.target_offset,
        original.target_bytes,
        TARGET_OFFSET,
    ) || original
        .output_offset
        .checked_add(original.output_bytes)
        .is_none_or(|end| end > session.shm_size)
    {
        return invalid;
    }
    let absolute = original.path_bytes != 0
        && unsafe { *((runtime.vfs_shm + PATH_OFFSET) as *const u8) == b'/' };
    let handle_name = original.operation == VFS_PATH_HANDLE_NAME;
    if handle_name
        && (absolute
            || original.directory == VFS_PATH_DIRECTORY_ROOT
            || original.path_bytes != 1
            || unsafe { *((runtime.vfs_shm + PATH_OFFSET) as *const u8) } != b'.'
            || original.flags & !VFS_PATH_WITH_CREDENTIALS != 0
            || original.target_bytes != 0)
    {
        return invalid;
    }
    let directory = if absolute || original.directory == VFS_PATH_DIRECTORY_ROOT {
        VFS_PATH_DIRECTORY_ROOT
    } else {
        let Some(fd) = session.fds.get(original.directory).filter(|fd| fd.active) else {
            return invalid;
        };
        let Some(file) = runtime
            .open_files
            .get(fd.open_file)
            .filter(|file| file.active)
        else {
            return invalid;
        };
        if file.kind != FdKind::Directory && !(handle_name && file.kind == FdKind::Regular) {
            return Err(PathError::Filesystem(VFS_PATH_ERROR_NOT_DIRECTORY));
        }
        file.vfs_handle
    };
    let mut request = PathRequest {
        directory,
        root_offset: ROOT_OFFSET,
        path_offset: PATH_OFFSET,
        target_offset: TARGET_OFFSET,
        output_offset: OUTPUT_OFFSET,
        output_bytes: original
            .output_bytes
            .min(runtime.vfs_shm_size.saturating_sub(OUTPUT_OFFSET)),
        ..original
    };
    let client_output = session.shm_local + original.output_offset;
    let open_prefix = core::mem::size_of::<PathOpenResult>();
    let image_stat = PathImageStat::requested(&original);
    let mut file_status = if file_open {
        if original.target_bytes != core::mem::size_of::<Word>()
            || (original.output_bytes != 0 && !image_stat)
            || request.output_bytes != original.output_bytes
        {
            return invalid;
        }
        let bits =
            unsafe { core::ptr::read_unaligned((runtime.vfs_shm + TARGET_OFFSET) as *const Word) };
        let Some(options) =
            PathCreate::from_request(original.operation, original.flags, Word::from_le(bits))
        else {
            return invalid;
        };
        // Unavailable descriptor space must not leave a new file behind.
        // This dispatch owns both tables until the provider replies.
        if !can_allocate_open_file_and_fd(runtime) {
            return Err(PathError::Filesystem(VFS_PATH_ERROR_FD_LIMIT));
        }
        if image_stat {
            // A provider that omits the output must not leave a stale
            // version from another open in the shared filesystem window.
            unsafe {
                core::ptr::write_unaligned(
                    (runtime.vfs_shm + OUTPUT_OFFSET) as *mut PathImageStat,
                    PathImageStat::default(),
                );
            }
        }
        let mut flags = 0;
        if options.writable {
            flags |= POSIX_O_WRITABLE;
        }
        if options.append {
            flags |= POSIX_O_APPEND;
        }
        if options.nonblocking {
            flags |= POSIX_O_NONBLOCK;
        }
        if options.sync {
            flags |= POSIX_O_SYNC;
        }
        flags
    } else {
        0
    };
    let requested_open = request.operation == VFS_PATH_OPEN_READONLY;
    let output_limit = request.output_bytes;
    let resolve_only = requested_open && !can_allocate_open_file_and_fd(runtime);
    let mut open_revision = 0;
    if requested_open {
        if request.output_bytes < open_prefix
            || request.target_bytes != core::mem::size_of::<Word>()
            || request.flags
                & !(VFS_PATH_FOLLOW_FINAL | VFS_PATH_ALLOW_MISSING | VFS_PATH_WITH_CREDENTIALS)
                != 0
        {
            return invalid;
        }
        let options =
            unsafe { core::ptr::read_unaligned((runtime.vfs_shm + TARGET_OFFSET) as *const Word) };
        let options = Word::from_le(options);
        if options & !(POSIX_O_DIRECTORY | POSIX_ROOTED_READ_STATUS) != 0 {
            return invalid;
        }
        file_status = options & POSIX_ROOTED_READ_STATUS;
        // The two protocols use overlapping bits, e.g. POSIX_O_APPEND
        // must never become VFS_OPEN_WRITABLE. Translate our private copy.
        let vfs = if options & POSIX_O_DIRECTORY != 0 {
            VFS_OPEN_DIRECTORY
        } else {
            0
        };
        unsafe {
            core::ptr::write_unaligned((runtime.vfs_shm + TARGET_OFFSET) as *mut Word, vfs.to_le());
        }
        // A malformed reply must not expose an old descriptor left in SHM.
        unsafe {
            core::ptr::write_unaligned(
                (runtime.vfs_shm + OUTPUT_OFFSET) as *mut PathOpenResult,
                PathOpenResult {
                    descriptor: VFS_PATH_OPEN_NONE,
                },
            );
        }
        if resolve_only {
            // Preserve virtual/fallback opens even when the table cannot hold
            // another FD. No VFS handle may be acquired on this route.
            request.operation = VFS_PATH_RESOLVE;
            request.output_offset += open_prefix;
            request.output_bytes -= open_prefix;
        } else if runtime.vfs_features & VFS_FEATURE_OPEN_STAT != 0 {
            open_revision = runtime.metadata.revision();
            if open_revision != 0 {
                request.flags |= VFS_PATH_WITH_METADATA | VFS_PATH_WITH_ATTRIBUTES;
                request.output_offset = OPEN_STAT_OFFSET;
                request.output_bytes += OPEN_STAT_BYTES;
                unsafe {
                    core::ptr::write_unaligned(
                        (runtime.vfs_shm + OPEN_STAT_OFFSET) as *mut PathStat, PathStat::default(),
                    );
                }
            }
        }
    }
    if let Some(ids) = credentials {
        let Some(offset) = PathCredentials::offset(0, runtime.vfs_shm_size.min(ROOT_OFFSET)) else {
            return invalid;
        };
        unsafe {
            core::ptr::write_unaligned((runtime.vfs_shm + offset) as *mut PathCredentials, ids);
        }
        request.flags |= VFS_PATH_WITH_CREDENTIALS;
    }
    let lookup = if original.operation == VFS_PATH_RESOLVE
        && directory == VFS_PATH_DIRECTORY_ROOT && original.target_bytes == 0
        && request.flags & VFS_PATH_WITH_METADATA != 0
    {
        // copy_input checked these ranges. Use the caller's scratch, which
        // stays private across the VFS call until we copy out the result.
        let revision = runtime.metadata.revision();
        (revision != 0).then(|| {
            let input = |offset, len| unsafe {
                core::slice::from_raw_parts((runtime.session.shm_local + offset) as *const u8, len)
            };
            super::metadata::Lookup {
                revision, credentials, flags: request.flags, capacity: request.output_bytes,
                root: input(original.root_offset, original.root_bytes),
                path: input(original.path_offset, original.path_bytes),
            }
        })
    } else { None };
    if let Some((kind, bytes)) = lookup.and_then(|key| runtime.metadata.resolved(key)) {
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), client_output as *mut u8, bytes.len()); }
        return Ok((bytes.len(), kind));
    }
    unsafe {
        core::ptr::write_unaligned(runtime.vfs_shm as *mut PathRequest, request);
    }
    let result = if granted && !resolve_only {
        let mut delegated = request;
        delegated.flags |= runtime.session.direct_vfs_delegate << VFS_DELEGATE_ID_SHIFT;
        unsafe {
            core::ptr::write_unaligned(runtime.vfs_shm as *mut PathRequest, delegated);
        }
        let result = if cursor_open {
            match vfs_rooted_open_cursor_granted_request(runtime.vfs_port, 0) {
                Err(PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED)) => {
                    vfs_rooted_open_granted_request(runtime.vfs_port, 0)
                }
                result => result,
            }
        } else {
            vfs_rooted_open_granted_request(runtime.vfs_port, 0)
        };
        match result {
            Err(PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED)) => {
                unsafe {
                    core::ptr::write_unaligned(runtime.vfs_shm as *mut PathRequest, request);
                }
                vfs_path_request(runtime.vfs_port, 0)
            }
            other => other,
        }
    } else {
        vfs_path_request(runtime.vfs_port, 0)
    };
    match result {
        Ok((handle, detail)) if file_open => {
            let valid = if original.operation == VFS_PATH_CREATE_SOCKET {
                detail != 0 && detail <= u32::MAX as Word
            } else {
                detail == VFS_FILE_TYPE_REGULAR
            };
            if handle == VFS_PATH_OPEN_NONE || !valid {
                if handle != VFS_PATH_OPEN_NONE {
                    let _ = vfs_close(runtime.vfs_port, handle);
                }
                return invalid;
            }
            if image_stat {
                let stat = unsafe {
                    core::ptr::read_unaligned(
                        (runtime.vfs_shm + OUTPUT_OFFSET) as *const PathImageStat,
                    )
                };
                if !stat.valid() {
                    let _ = vfs_close(runtime.vfs_port, handle);
                    return Err(PathError::Filesystem(VFS_PATH_ERROR_IO));
                }
                unsafe {
                    core::ptr::write_unaligned(client_output as *mut PathImageStat, stat);
                }
            }
            let fd = alloc_open_file_and_fd(runtime, FdKind::Regular, handle, file_status)
                .map_err(PathError::Transport)?;
            Ok((fd, detail))
        }
        Ok((mut detail0, wire_type)) => {
            let cursor = cursor_open && wire_type & VFS_OPEN_CURSOR_TYPE_FLAG != 0;
            let detail1 = if granted {
                wire_type & VFS_OPEN_GRANT_TYPE_MASK
            } else {
                wire_type
            };
            let detail1 = if cursor_open {
                detail1 & !VFS_OPEN_CURSOR_TYPE_FLAG
            } else {
                detail1
            };
            if resolve_only {
                let Some(total) = detail0.checked_add(open_prefix) else {
                    return invalid;
                };
                detail0 = total;
            }
            if requested_open {
                let opened = unsafe {
                    core::ptr::read_unaligned(
                        (runtime.vfs_shm + OUTPUT_OFFSET) as *const PathOpenResult,
                    )
                };
                if open_revision != 0 {
                    // A truncated reply follows the same close-on-error path.
                    detail0 = detail0.saturating_sub(OPEN_STAT_BYTES);
                }
                if detail0 <= open_prefix
                    || detail0 > output_limit
                    || unsafe { *((runtime.vfs_shm + OUTPUT_OFFSET + open_prefix) as *const u8) }
                        != b'/'
                    || (opened.descriptor != VFS_PATH_OPEN_NONE
                        && !matches!(detail1, VFS_FILE_TYPE_REGULAR | VFS_FILE_TYPE_DIRECTORY))
                    || (cursor
                        && (opened.descriptor == VFS_PATH_OPEN_NONE
                            || detail1 != VFS_FILE_TYPE_REGULAR
                            || wire_type >> VFS_OPEN_GRANT_TYPE_BITS == 0))
                {
                    if opened.descriptor != VFS_PATH_OPEN_NONE {
                        let _ = vfs_close(runtime.vfs_port, opened.descriptor);
                    }
                    return invalid;
                }
                let descriptor = if opened.descriptor == VFS_PATH_OPEN_NONE {
                    VFS_PATH_OPEN_NONE
                } else {
                    let kind = if detail1 == VFS_FILE_TYPE_DIRECTORY {
                        FdKind::Directory
                    } else {
                        FdKind::Regular
                    };
                    // The allocator closes the VFS handle on either failure.
                    let fd = alloc_open_file_and_fd(runtime, kind, opened.descriptor, file_status)
                        .map_err(PathError::Transport)?;
                    let open_index = runtime.session.fds[fd].open_file;
                    runtime.open_files[open_index].vfs_cursor = cursor;
                    if open_revision != 0 {
                        let stat = unsafe {
                            core::ptr::read_unaligned((runtime.vfs_shm + OPEN_STAT_OFFSET) as *const PathStat)
                        };
                        runtime.metadata.opened(open_revision, open_index, detail1, stat);
                    }
                    fd
                };
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        (runtime.vfs_shm + OUTPUT_OFFSET) as *const u8,
                        client_output as *mut u8,
                        detail0,
                    );
                    core::ptr::write_unaligned(
                        client_output as *mut PathOpenResult,
                        PathOpenResult { descriptor },
                    );
                }
            } else if matches!(
                request.operation,
                VFS_PATH_RESOLVE | VFS_PATH_READLINK | VFS_PATH_HANDLE_NAME
            ) {
                if detail0 > request.output_bytes {
                    return invalid;
                }
                if let Some(key) = lookup {
                    let bytes = unsafe {
                        core::slice::from_raw_parts((runtime.vfs_shm + OUTPUT_OFFSET) as *const u8, detail0)
                    };
                    runtime.metadata.remember(key, detail1, bytes);
                }
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        (runtime.vfs_shm + OUTPUT_OFFSET) as *const u8,
                        client_output as *mut u8,
                        detail0,
                    );
                }
            }
            Ok((detail0, if granted { wire_type } else { detail1 }))
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn setattr(
    runtime: &mut Runtime,
    fd: Word,
    op: Word,
    value: Word,
    credentials: Option<PathCredentials>,
) -> Result<(), PathError> {
    let Some(file) = runtime
        .session
        .fds
        .get(fd)
        .filter(|fd| fd.active)
        .and_then(|fd| runtime.open_files.get(fd.open_file))
        .filter(|file| file.active)
    else {
        return Err(PathError::Transport(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR,
        )));
    };
    if !matches!(file.kind, FdKind::Regular | FdKind::Directory) {
        return Err(PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED));
    }
    let invalid = Err(PathError::Transport(RequestError::Status(
        nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
    )));
    if !matches!(op, VFS_PATH_CHMOD | VFS_PATH_CHOWN) {
        return invalid;
    }
    let mut caller = credentials.unwrap_or_default();
    let owner = &runtime.session;
    if owner.euid != 0 {
        let (Ok(uid), Ok(gid)) = (u32::try_from(owner.euid), u32::try_from(owner.egid)) else {
            return invalid;
        };
        caller = PathCredentials { uid, gid };
    }
    if credentials.is_some() || caller.uid != 0 {
        vfs_fsetattr_as(runtime.vfs_port, file.vfs_handle, op, value, caller)
    } else if op == VFS_PATH_CHMOD {
        vfs_fchmod(runtime.vfs_port, file.vfs_handle, value)
    } else {
        vfs_fchown(runtime.vfs_port, file.vfs_handle, value)
    }
}
