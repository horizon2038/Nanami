//! Descriptor-table separation for unshare and close_range.
use super::descriptors::{close_linux_fd, duplicate_linux_file, release_file_description};
use super::*;

pub(super) fn close(
    runtime: &mut Runtime,
    pid: Word,
    first: Word,
    last: Word,
    flags: Word,
) -> Result<Word, i32> {
    const UNSHARE: u32 = 2;
    const CLOEXEC: u32 = 4;
    let (first, last, flags) = (first as u32, last as u32, flags as u32);
    if first > last || flags & !(UNSHARE | CLOEXEC) != 0 {
        return Err(EINVAL);
    }
    if flags & UNSHARE != 0 {
        detach_files(runtime, pid)?;
    }
    let len = runtime.managed_process(pid).ok_or(ESRCH)?.files.len();
    for fd in first as usize..len.min((last as usize).saturating_add(1)) {
        if flags & CLOEXEC != 0 {
            if let Some(mut file) = runtime.linux_file(pid, fd) {
                file.flags |= LINUX_FD_CLOEXEC;
                runtime.set_linux_file(pid, fd, file);
            }
        } else {
            close_linux_fd(runtime, pid, fd)?;
        }
    }
    Ok(0)
}

pub(super) fn unshare(runtime: &mut Runtime, pid: Word, flags: Word) -> Result<Word, i32> {
    // Reject unsupported namespaces before detaching either resource.
    if flags & !(LINUX_CLONE_FS | LINUX_CLONE_FILES) != 0 {
        return Err(EINVAL);
    }
    runtime.managed_process(pid).ok_or(ESRCH)?;
    // Duplicate descriptions first. A failure leaves the cwd and umask shared.
    if flags & LINUX_CLONE_FILES != 0 {
        detach_files(runtime, pid)?;
    }
    if flags & LINUX_CLONE_FS != 0 {
        runtime.unshare_fs(pid);
    }
    Ok(0)
}

fn detach_files(runtime: &mut Runtime, pid: Word) -> Result<(), i32> {
    if runtime.files_shared_with_live_task(pid) {
        let original = runtime.managed_process(pid).ok_or(ESRCH)?.files;
        let mut private = crate::state::FileTable::new([]);
        if !private.ensure_len(original.len()) {
            private.release();
            return Err(EMFILE);
        }
        for (index, file) in original.iter().copied().enumerate() {
            if file.kind == LinuxFileKind::Empty {
                continue;
            }
            match duplicate_linux_file(runtime, file) {
                Ok(file) => private[index] = file,
                Err(error) => {
                    for file in private.iter().copied() {
                        release_file_description(runtime, file);
                    }
                    private.release();
                    return Err(error);
                }
            }
        }
        runtime.managed_process_mut(pid).ok_or(ESRCH)?.files = private;
    }
    Ok(())
}
