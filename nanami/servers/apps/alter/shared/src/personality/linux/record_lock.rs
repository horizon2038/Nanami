//! Linux traditional and open-file-description byte range locks. The Linux supervisor owns the
//! guest file tables. Its POSIX session currently exposes one ext2 mount.
use super::*;
use crate::state::readiness::{PollFd, ReadinessWait, READY_RECORD_LOCK};
use crate::state::record_locks::{Kind, Record};

const F_RDLCK: i16 = 0;
const F_WRLCK: i16 = 1;
const F_UNLCK: i16 = 2;
const O_PATH: Word = 0o10000000;

// Both supported 64-bit Linux ABIs. Explicit padding is copied from the
// caller, never from uninitialized supervisor memory.
#[repr(C)]
#[derive(Default)]
struct Flock {
    kind: i16,
    whence: i16,
    reserved: u32,
    start: i64,
    len: i64,
    pid: i32,
    tail: u32,
}
const BYTES: usize = core::mem::size_of::<Flock>();
const _: () = assert!(BYTES == 32);

fn stat(runtime: &mut Runtime, file: LinuxFile) -> Result<(Word, Word), i32> {
    let (inode, size, kind, _, _) = runtime
        .with_file_reader(file, |r| {
            r.file_reader.fstat(&r.posix, file.posix_fd, 0)
        })
        .map_err(map_request_error)?;
    Ok((
        if kind == posix::POSIX_FILE_TYPE_REGULAR {
            inode
        } else {
            0
        },
        size,
    ))
}

pub(super) fn fcntl(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Result<Option<Word>, i32> {
    let [fd, command, address, ..] = context.args;
    let (fd, command) = (fd as u32 as Word, command as u32 as Word);
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if file.kind != LinuxFileKind::Posix {
        return Err(EOPNOTSUPP);
    }
    if file.resource & O_PATH != 0 {
        return Err(EBADF);
    }
    // All fields are integer types and both padding fields are explicit.
    // Convert only the owned snapshot, never a live guest pointer.
    let bytes = read_guest_bytes::<BYTES>(runtime, pid, address)?;
    let mut user = unsafe { core::mem::transmute::<[u8; BYTES], Flock>(bytes) };
    let ofd = matches!(command, LINUX_F_OFD_GETLK | LINUX_F_OFD_SETLK | LINUX_F_OFD_SETLKW);
    let query = matches!(command, LINUX_F_GETLK | LINUX_F_OFD_GETLK);
    if ofd && user.pid != 0 {
        return Err(EINVAL);
    }
    let kind = match user.kind {
        F_RDLCK => Kind::Read,
        F_WRLCK => Kind::Write,
        F_UNLCK if !query => Kind::Unlock,
        _ => return Err(EINVAL),
    };
    if !query {
        let access = file.resource & LINUX_O_ACCMODE;
        if (kind == Kind::Read && !matches!(access, LINUX_O_RDONLY | LINUX_O_RDWR))
            || (kind == Kind::Write && !matches!(access, LINUX_O_WRONLY | LINUX_O_RDWR))
        {
            return Err(EBADF);
        }
    }
    let (inode, size) = stat(runtime, file)?;
    if inode == 0 {
        return Err(EOPNOTSUPP);
    }
    let base = match user.whence {
        0 => 0,
        1 => sys_lseek(runtime, pid, fd, 0, posix::POSIX_SEEK_CUR)?,
        2 => size,
        _ => return Err(EINVAL),
    };
    let owner = runtime
        .managed_process(pid)
        .ok_or(ESRCH)?
        .files
        .lock_owner();
    let request = Record::new(
        owner,
        runtime.thread_group(pid),
        inode,
        kind,
        base,
        user.start,
        user.len,
    )?;
    let request = if ofd {
        let id = posix::posix_description(&runtime.posix, file.posix_fd).map_err(map_request_error)?;
        request.for_description(id)
    } else {
        request
    };
    if query {
        if let Some(lock) = runtime.record_locks.conflict(request) {
            user.kind = if lock.kind == Kind::Read {
                F_RDLCK
            } else {
                F_WRLCK
            };
            user.whence = 0;
            user.start = lock.first as i64;
            user.len = lock.linux_len() as i64;
            user.pid = lock.pid as i32;
        } else {
            user.kind = F_UNLCK;
        }
        let bytes = unsafe { core::mem::transmute::<Flock, [u8; BYTES]>(user) };
        copyout_owned(runtime, pid, address, &bytes)?;
        return Ok(Some(0));
    }
    if runtime.record_locks.apply(request)? {
        // Unlock and write-to-read conversions can both unblock waiters.
        runtime.readiness_changes |= READY_RECORD_LOCK;
        return Ok(Some(0));
    }
    if matches!(command, LINUX_F_SETLK | LINUX_F_OFD_SETLK) {
        return Err(EAGAIN);
    }
    runtime.record_locks.wait(pid, fd, request)?;
    if !runtime.park_readiness_wait(
        pid,
        ReadinessWait {
            context,
            unix_io_resource: 0,
            entries: [PollFd::EMPTY; PollFd::INLINE],
            count: 0,
            sources: READY_RECORD_LOCK,
            files_generation: 0,
            unix_interests: Default::default(),
            deadline: None,
            select: false,
        },
    ) {
        runtime.record_locks.cancel(pid);
        return Err(ESRCH);
    }
    Ok(None)
}

// Resolve aliases before relinquishing the backend FD, including independent
// opens and hard links. Never use a pathname or an FD number as file identity.
pub(super) fn closing(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
) -> Result<Option<(Word, Word)>, i32> {
    if file.kind != LinuxFileKind::Posix || runtime.record_locks.is_empty() {
        return Ok(None);
    }
    let owner = runtime
        .managed_process(pid)
        .ok_or(ESRCH)?
        .files
        .lock_owner();
    let inode = if runtime.record_locks.has_locks(owner) {
        stat(runtime, file)?.0
    } else {
        0
    };
    Ok(Some((owner, inode)))
}

pub(super) fn closed(runtime: &mut Runtime, fd: Word, identity: Option<(Word, Word)>) {
    if let Some((owner, inode)) = identity {
        if runtime.record_locks.close(owner, fd, inode) {
            runtime.readiness_changes |= READY_RECORD_LOCK;
        }
    }
}
