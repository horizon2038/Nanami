//! Real Linux sync handlers and SDK calls; only fd lookup and IPC are mocked.
use super::*;
const EBADF: i32 = 9;
const EINVAL: i32 = 22;
const EFBIG: i32 = 27;
const ENODEV: i32 = 19;
const EOPNOTSUPP: i32 = 95;
const LINUX_O_RDONLY: Word = 0;
const LINUX_O_ACCMODE: Word = 3;
#[derive(Clone, Copy, PartialEq, Eq)]
enum LinuxFileKind {
    MemoryFile,
    Posix,
    VirtualDirectory,
    VirtualFile,
}
mod memfd {
    use super::*;
    pub(super) fn allocate(_: &mut Runtime, _: LinuxFile, _: Word, _: Word, _: bool) -> Result<Word, i32> {
        Err(EINVAL)
    }
    pub(super) fn truncate(_: &mut Runtime, _: LinuxFile, _: Word) -> Result<Word, i32> {
        Err(EINVAL)
    }
}
enum VirtualNode {
    Root,
}
impl VirtualNode {
    fn id(self) -> Word {
        1
    }
}
#[derive(Clone, Copy)]
struct LinuxFile {
    kind: LinuxFileKind,
    posix_fd: Word,
    resource: Word,
}
struct Runtime {
    posix_port: Word,
    file: LinuxFile,
}
impl Runtime {
    fn linux_file(&self, pid: Word, fd: Word) -> Option<LinuxFile> {
        if (pid, fd) == (42, 7) {
            Some(self.file)
        } else {
            None
        }
    }
}
fn map_request_error(_error: RequestError) -> i32 {
    5
}
#[path = "../../../nanami/servers/apps/alter/shared/src/personality/linux/sync.rs"]
mod production;
#[path = "../../../nanami/servers/apps/alter/shared/src/personality/linux/truncate.rs"]
mod truncate;

#[test]
fn ftruncate_validates_access_and_signed_length_before_ipc() {
    let mut runtime = runtime(LinuxFileKind::Posix, 0);
    assert_eq!(truncate::sys_ftruncate(&mut runtime, 42, 99, 1), Err(EBADF));
    assert_eq!(truncate::sys_ftruncate(&mut runtime, 42, 7, 1), Err(EINVAL));
    runtime.file.resource = 2;
    assert_eq!(
        truncate::sys_ftruncate(&mut runtime, 42, 7, usize::MAX),
        Err(EINVAL)
    );
    runtime.file.kind = LinuxFileKind::VirtualFile;
    assert_eq!(truncate::sys_ftruncate(&mut runtime, 42, 7, 1), Err(EINVAL));
    BACKEND.with(|backend| assert!(backend.borrow().calls.is_empty()));
    runtime.file.kind = LinuxFileKind::Posix;
    assert_eq!(truncate::sys_ftruncate(&mut runtime, 42, 7, 1234), Ok(0));
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.calls[0].code, posix::POSIX_REQUEST_FTRUNCATE);
        assert_eq!(backend.calls[0].handle, 8);
        assert_eq!(backend.calls[0].buffer, 1234);
    });
    BACKEND.with(|backend| backend.borrow_mut().result = Some(Err(RequestError::Transport)));
    assert_eq!(truncate::sys_ftruncate(&mut runtime, 42, 7, 0), Err(5));
}

#[test]
fn fallocate_rejects_bad_arguments_and_forwards_the_native_reservation() {
    let mut runtime = runtime(LinuxFileKind::Posix, 2);
    assert_eq!(truncate::sys_fallocate(&mut runtime, 42, 99, 0, 0, 1), Err(EBADF));
    assert_eq!(truncate::sys_fallocate(&mut runtime, 42, 7, 0, 0, 0), Err(EINVAL));
    assert_eq!(truncate::sys_fallocate(&mut runtime, 42, 7, 0, usize::MAX, 1), Err(EINVAL));
    assert_eq!(truncate::sys_fallocate(&mut runtime, 42, 7, 0, isize::MAX as usize, 1), Err(EFBIG));
    assert_eq!(truncate::sys_fallocate(&mut runtime, 42, 7, 2, 0, 1), Err(EOPNOTSUPP));
    runtime.file.resource = 0;
    assert_eq!(truncate::sys_fallocate(&mut runtime, 42, 7, 0, 0, 1), Err(EBADF));
    BACKEND.with(|backend| assert!(backend.borrow().calls.is_empty()));
    runtime.file.resource = 2;
    assert_eq!(truncate::sys_fallocate(&mut runtime, 42, 7, 1, 31, 1024), Ok(0));
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.calls[0].code, posix::POSIX_REQUEST_FALLOCATE);
        // call_port's arguments are captured before any server conversion.
        assert_eq!(backend.calls[0].handle, 8);
    });
}

fn runtime(kind: LinuxFileKind, resource: Word) -> Runtime {
    reset();
    Runtime {
        posix_port: 20,
        file: LinuxFile {
            kind,
            posix_fd: 8,
            resource,
        },
    }
}

#[test]
fn sync_file_range_validates_ranges_and_encodes_all_arguments() {
    let runtime = runtime(LinuxFileKind::Posix, 0);
    for args in [[7, 0, 0, 8, 0, 0], [7, usize::MAX, 1, 2, 0, 0],
        [7, 0, usize::MAX, 2, 0, 0], [7, isize::MAX as usize, 1, 2, 0, 0]]
    {
        assert_eq!(production::sync_file_range(&runtime, 42, args), Err(EINVAL));
    }
    assert_eq!(production::sync_file_range(&runtime, 42, [99, 0, 1, 2, 0, 0]), Err(EBADF));
    BACKEND.with(|backend| assert!(backend.borrow().calls.is_empty()));
    assert_eq!(production::sync_file_range(&runtime, 42, [7, 17, 4095, 7, 0, 0]), Ok(0));
    BACKEND.with(|backend| {
        assert_eq!(backend.borrow().calls, vec![Call { code: posix::POSIX_REQUEST_SYNC_RANGE,
            handle: 8, buffer: 17, len: 4095, offset: 7, delegate: 0 }]);
    });
    BACKEND.with(|backend| backend.borrow_mut().result = Some(Err(RequestError::Transport)));
    assert_eq!(production::sync_file_range(&runtime, 42, [7, 0, 0, 7, 0, 0]), Err(5));
}

#[test]
fn regular_file_uses_the_posix_fd_and_bad_fds_never_issue_ipc() {
    let mut runtime = runtime(LinuxFileKind::Posix, 0);
    assert_eq!(
        production::sys_fsync(&mut runtime, 42, usize::MAX),
        Err(EBADF)
    );
    assert_eq!(production::sys_fsync(&mut runtime, 41, 7), Err(EBADF));
    BACKEND.with(|backend| assert!(backend.borrow().calls.is_empty()));
    assert_eq!(production::sys_fsync(&mut runtime, 42, 7), Ok(0));
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.calls[0].code, posix::POSIX_REQUEST_FSYNC);
        assert_eq!(backend.calls[0].handle, 8);
    });
}

#[test]
fn syncfs_checks_the_fd_and_synchronizes_the_mount() {
    let mut runtime = runtime(LinuxFileKind::Posix, 0);
    assert_eq!(production::sys_syncfs(&runtime, 42, 99), Err(EBADF));
    runtime.file.kind = LinuxFileKind::MemoryFile;
    assert_eq!(production::sys_syncfs(&runtime, 42, 7), Err(EINVAL));
    BACKEND.with(|backend| assert!(backend.borrow().calls.is_empty()));

    runtime.file.kind = LinuxFileKind::Posix;
    assert_eq!(production::sys_syncfs(&runtime, 42, 7), Ok(0));
    BACKEND.with(|backend| {
        assert_eq!(backend.borrow().calls.len(), 1);
        assert_eq!(backend.borrow().calls[0].code, posix::POSIX_REQUEST_SYNC);
        backend.borrow_mut().result = Some(Err(RequestError::Transport));
    });
    assert_eq!(production::sys_syncfs(&runtime, 42, 7), Err(5));
}

#[test]
fn overlay_root_synchronizes_real_directory_entries_but_not_arbitrary_virtual_nodes() {
    let mut runtime = runtime(LinuxFileKind::VirtualDirectory, VirtualNode::Root.id());
    assert_eq!(production::sys_fsync(&mut runtime, 42, 7), Ok(0));
    BACKEND.with(|backend| assert_eq!(backend.borrow().calls[0].code, posix::POSIX_REQUEST_SYNC));
    runtime.file.resource = 10; // /proc, not the real guest-root overlay.
    assert_eq!(production::sys_fsync(&mut runtime, 42, 7), Err(EINVAL));
    runtime.file.kind = LinuxFileKind::VirtualFile;
    assert_eq!(production::sys_fsync(&mut runtime, 42, 7), Err(EINVAL));
    BACKEND.with(|backend| assert_eq!(backend.borrow().calls.len(), 1));
}

#[test]
fn fd_sync_reports_errors_while_linux_sync_has_no_error_return() {
    let mut runtime = runtime(LinuxFileKind::Posix, 0);
    BACKEND.with(|backend| backend.borrow_mut().result = Some(Err(RequestError::Transport)));
    assert_eq!(production::sys_fsync(&mut runtime, 42, 7), Err(5));
    assert_eq!(production::sys_sync(&mut runtime), Ok(0));
    runtime.file.kind = LinuxFileKind::VirtualDirectory;
    runtime.file.resource = VirtualNode::Root.id();
    assert_eq!(production::sys_fsync(&mut runtime, 42, 7), Err(5));
}
