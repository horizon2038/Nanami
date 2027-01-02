use super::*;

pub fn posix_getpid(posix: &Posix) -> Word {
    posix.state.borrow().session.posix_pid
}

pub fn posix_getppid(posix: &Posix) -> Word {
    posix.state.borrow().session.posix_ppid
}

pub fn posix_get_native_pid(posix: &Posix) -> Word {
    posix.state.borrow().session.owner_pid
}

pub fn posix_getuid(posix: &Posix) -> Word {
    posix.state.borrow().session.uid
}

pub fn posix_geteuid(posix: &Posix) -> Word {
    posix.state.borrow().session.euid
}

pub fn posix_getgid(posix: &Posix) -> Word {
    posix.state.borrow().session.gid
}

pub fn posix_getegid(posix: &Posix) -> Word {
    posix.state.borrow().session.egid
}

fn check_self(session: &Session, pid: Word) -> Result<(), RequestError> {
    if pid != 0 && pid != session.posix_pid {
        return Err(RequestError::InvalidArgument);
    }
    Ok(())
}

pub fn posix_getpgid(posix: &Posix, pid: Word) -> Result<Word, RequestError> {
    let s = posix.state.borrow();
    check_self(&s.session, pid)?;
    Ok(s.session.posix_pgid)
}

pub fn posix_getsid(posix: &Posix, pid: Word) -> Result<Word, RequestError> {
    let s = posix.state.borrow();
    check_self(&s.session, pid)?;
    Ok(s.session.posix_sid)
}

pub fn posix_setpgid(posix: &Posix, pid: Word, pgid: Word) -> Result<(), RequestError> {
    let session = &mut posix.state.borrow_mut().session;
    check_self(session, pid)?;
    session.posix_pgid = if pgid == 0 { session.posix_pid } else { pgid };
    Ok(())
}

pub fn posix_setsid(posix: &Posix) -> Result<Word, RequestError> {
    let s = &mut posix.state.borrow_mut().session;
    if s.posix_pgid == s.posix_pid {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
        ));
    }
    s.posix_sid = s.posix_pid;
    s.posix_pgid = s.posix_pid;
    Ok(s.posix_pid)
}
