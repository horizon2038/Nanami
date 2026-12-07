use super::{map_request_error, posix, Runtime, Word};

pub(crate) fn duplicate_posix_backend_fd(runtime: &mut Runtime, old_fd: Word) -> Result<Word, i32> {
    // Backend descriptors and Linux descriptor numbers are separate domains.
    // An active POSIX FD 0/1/2 is a real open-file reference, not a console
    // placeholder. Accept the first duplicate rather than make and close
    // three extra references on every fork/dup/SCM_RIGHTS transfer.
    posix::posix_dup(runtime.posix_port, old_fd).map_err(map_request_error)
}
