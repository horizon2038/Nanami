use super::{
    bounded_len, read_target_memory, write_target_memory, LinuxFile, LinuxFileKind,
    Runtime, Word, EAGAIN, EBADF, EFAULT, EINVAL, EMFILE, EPIPE, LINUX_FD_CLOEXEC, LINUX_O_CLOEXEC,
    LINUX_PIPE_BUF, LINUX_PIPE_BYTES,
};

pub(super) fn sys_pipe_read(
    runtime: &mut Runtime,
    pid: Word,
    pipe_id: Word,
    user_buffer: Word,
    len: Word,
) -> Result<Word, i32> {
    if user_buffer == 0 && len != 0 {
        return Err(EFAULT);
    }
    let max = bounded_len(runtime, len)? as usize;
    if max == 0 {
        return Ok(0);
    }
    let shm = runtime.posix_scratch;
    let pipe = runtime.pipe(pipe_id).ok_or(EBADF)?;
    if pipe.len == 0 {
        return if pipe.writers == 0 {
            Ok(0)
        } else {
            Err(EAGAIN)
        };
    }
    let count = max.min(pipe.len);
    let cursor = if let Some(source) = pipe.contiguous_read(count) {
        super::guest_memory::copyout_owned(runtime, pid, user_buffer, source)?;
        (pipe.read + count) % LINUX_PIPE_BYTES
    } else {
        let target = unsafe { core::slice::from_raw_parts_mut(shm as *mut u8, count) };
        let cursor = pipe.copy_out(target);
        write_target_memory(runtime, pid, user_buffer, count as Word)?;
        cursor
    };
    let pipe = runtime.pipe_mut(pipe_id).ok_or(EBADF)?;
    pipe.read = cursor;
    pipe.len -= count;
    // Atomic writes can remain blocked even while some space is available.
    // Every consuming read must notify writers, but cannot help readers.
    runtime.pipe_wake_targets |= crate::state::pipe_target(pipe_id);
    runtime.readiness_changes |= crate::state::readiness::READY_PIPE_WRITE;
    Ok(count as Word)
}

pub(super) fn sys_pipe_write(
    runtime: &mut Runtime,
    pid: Word,
    pipe_id: Word,
    user_buffer: Word,
    len: Word,
) -> Result<Word, i32> {
    if user_buffer == 0 && len != 0 {
        return Err(EFAULT);
    }
    let max = bounded_len(runtime, len)?;
    if max == 0 {
        return Ok(0);
    }
    let mut pipe = runtime.pipe(pipe_id).ok_or(EBADF)?;
    if pipe.readers == 0 {
        return Err(EPIPE);
    }
    let available = LINUX_PIPE_BYTES - pipe.len;
    // Writes up to PIPE_BUF are atomic; larger writes may return a short count.
    // Judge atomicity using the ORIGINAL write, not a bounded copy quantum.
    // A large write may make partial progress even when this chunk is small.
    if available == 0 || (len <= LINUX_PIPE_BUF && available < max as usize) {
        return Err(EAGAIN);
    }
    let accepted = (max as usize).min(available);
    let direct = if let Some(target) = pipe.contiguous_spare(accepted) {
        super::guest_memory::copyin_owned(runtime, pid, user_buffer, target)?;
        true
    } else {
        read_target_memory(runtime, pid, user_buffer, accepted)?;
        false
    };
    let shm = runtime.posix_scratch;
    let pipe = runtime.pipe_mut(pipe_id).ok_or(EBADF)?;
    if pipe.readers == 0 {
        return Err(EPIPE);
    }
    let became_readable = pipe.len == 0;
    if direct { pipe.commit_write(accepted); }
    else {
        let source = unsafe { core::slice::from_raw_parts(shm as *const u8, accepted) };
        pipe.copy_in(source);
    }
    if became_readable {
        runtime.pipe_wake_targets |= crate::state::pipe_target(pipe_id);
        runtime.readiness_changes |= crate::state::readiness::READY_PIPE_READ;
    }
    Ok(accepted as Word)
}

pub(super) fn sys_pipe(
    runtime: &mut Runtime,
    pid: Word,
    pipefd_ptr: Word,
    flags: Word,
) -> Result<Word, i32> {
    if pipefd_ptr == 0 {
        return Err(EFAULT);
    }
    if (flags & !(LINUX_O_CLOEXEC | super::LINUX_O_NONBLOCK)) != 0 {
        return Err(EINVAL);
    }
    let fd_flags = (flags & super::LINUX_O_NONBLOCK)
        | if (flags & LINUX_O_CLOEXEC) != 0 {
            LINUX_FD_CLOEXEC
        } else {
            0
        };
    let pipe_id = runtime.allocate_pipe().ok_or(EMFILE)?;
    let read_fd = match runtime.allocate_linux_file(pid, LinuxFile::pipe_read(pipe_id, fd_flags), 0)
    {
        Some(fd) => fd,
        None => {
            release_pipe_id(runtime, pipe_id);
            return Err(EMFILE);
        }
    };
    let write_fd =
        match runtime.allocate_linux_file(pid, LinuxFile::pipe_write(pipe_id, fd_flags), 0) {
            Some(fd) => fd,
            None => {
                let _ = runtime.clear_linux_file(pid, read_fd);
                release_pipe_id(runtime, pipe_id);
                return Err(EMFILE);
            }
        };
    let pair = [read_fd as u32, write_fd as u32].map(u32::to_ne_bytes);
    if let Err(error) = super::guest_memory::copyout_owned(runtime, pid, pipefd_ptr, pair.as_flattened()) {
        runtime.clear_linux_file(pid, read_fd);
        runtime.clear_linux_file(pid, write_fd);
        release_pipe_id(runtime, pipe_id);
        return Err(error);
    }
    Ok(0)
}

pub(super) fn release_pipe_file(runtime: &mut Runtime, file: LinuxFile) {
    let Some(pipe) = runtime.pipe_mut(file.posix_fd) else {
        return;
    };
    match file.kind {
        LinuxFileKind::PipeRead => {
            pipe.readers = pipe.readers.saturating_sub(1);
        }
        LinuxFileKind::PipeWrite => {
            pipe.writers = pipe.writers.saturating_sub(1);
        }
        _ => {}
    }
    if pipe.readers == 0 && pipe.writers == 0 {
        release_pipe_id(runtime, file.posix_fd);
    }
    runtime.readiness_changes |= crate::state::readiness::READY_PIPE;
}

pub(super) fn release_pipe_id(runtime: &mut Runtime, pipe_id: Word) {
    runtime.release_pipe(pipe_id);
}
