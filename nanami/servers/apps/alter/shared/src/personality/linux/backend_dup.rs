use super::{map_request_error, posix, Runtime, Word};

pub(crate) fn duplicate_posix_backend_fd(runtime: &mut Runtime, old_fd: Word) -> Result<Word, i32> {
    // Backend descriptors and Linux descriptor numbers are separate domains.
    // An active POSIX FD 0/1/2 is a real open-file reference, not a console
    // placeholder. Accept the first duplicate rather than make and close
    // three extra references on every fork/dup/SCM_RIGHTS transfer.
    let fd = posix::posix_dup(runtime.posix_port, old_fd).map_err(map_request_error)?;
    if let Err(error) = runtime.record_locks.duplicate(old_fd, fd) {
        let _ = posix::posix_close(runtime.posix_port, fd);
        return Err(error);
    }
    Ok(fd)
}

pub(crate) fn close_posix_reference(runtime: &mut Runtime, fd: Word) -> Result<(), i32> {
    posix::posix_close(runtime.posix_port, fd).map_err(map_request_error)?;
    if runtime.record_locks.dropped(fd) {
        runtime.readiness_changes |= crate::state::readiness::READY_RECORD_LOCK;
    }
    Ok(())
}
