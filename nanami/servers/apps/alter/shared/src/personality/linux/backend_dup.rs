use super::{map_request_error, posix, Runtime, Word};

pub(crate) fn duplicate_posix_backend_fd(runtime: &mut Runtime, old_fd: Word) -> Result<Word, i32> {
    // Backend descriptors and Linux descriptor numbers are separate domains.
    // An active POSIX FD 0/1/2 is a real open-file reference.
    posix::posix_dup(&runtime.posix, old_fd).map_err(map_request_error)
}

pub(crate) fn close_posix_reference(runtime: &mut Runtime, fd: Word) -> Result<(), i32> {
    let retired = posix::posix_close_description(&runtime.posix, fd).map_err(map_request_error)?;
    if retired.is_some_and(|id| runtime.record_locks.dropped(id)) {
        runtime.readiness_changes |= crate::state::readiness::READY_RECORD_LOCK;
    }
    Ok(())
}
