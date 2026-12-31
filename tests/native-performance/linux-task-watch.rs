//! Production inotify/pidfd descriptions and queue decoding; only native IPC
//! and guest-memory boundaries are mocked. The Debian client covers real VFS.
#![allow(dead_code, private_interfaces)]
extern crate alloc;
extern crate self as nanami_client;
extern crate self as nanami_runtime;
type Word = usize;
const LINUX_FD_MAX: usize = 16;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/constants.rs"]
mod constants;
use constants::*;
const SYS_CAPGET: Word = 125;
const SYS_CAPSET: Word = 126;
struct LinuxSyscallContext {
    number: Word,
    args: [Word; 6],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxFileKind {
    SocketTcp,
    SocketTcpListener,
    Empty,
    Terminal,
    Inotify,
    PidFd,
}
#[derive(Clone, Copy)]
struct LinuxFile {
    kind: LinuxFileKind,
    resource: Word,
    posix_fd: Word,
    flags: Word,
}
impl LinuxFile {
    const EMPTY: Self = Self {
        kind: LinuxFileKind::Empty,
        resource: 0,
        posix_fd: 0,
        flags: 0,
    };
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/id_slots.rs"]
mod id_slots;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/poll_objects.rs"]
pub mod poll_objects;
mod state {
    pub use super::poll_objects;
    pub const LINUX_FD_MAX: usize = super::LINUX_FD_MAX;
    pub mod readiness {
        pub const READY_OBJECT: usize = 1;
    }
}
thread_local! {
    static QUEUE: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    static REMOVED: core::cell::RefCell<Vec<usize>> = const { core::cell::RefCell::new(Vec::new()) };
}
#[derive(Clone, Copy, Debug)]
pub enum RequestError {
    Fault,
}
pub const PROCESS_SLOT_NOTIFICATION: Word = 18;
mod vfs {
    pub use nanami_uapi::vfs::watch;
    pub fn vfs_watch_attach(
        _: usize,
        notification: usize,
    ) -> Result<(usize, usize), super::RequestError> {
        assert_eq!(notification, super::PROCESS_SLOT_NOTIFICATION);
        Ok((super::QUEUE.with(|base| base.get()), watch::BYTES))
    }
    pub fn vfs_watch_remove(_: usize, cookie: usize) -> Result<(), super::RequestError> {
        super::REMOVED.with(|removed| removed.borrow_mut().push(cookie));
        Ok(())
    }
}
struct Channel;
impl Channel {
    fn port(&mut self, _: usize) -> Option<usize> {
        Some(1)
    }
    fn watch_path(
        &mut self,
        _: usize,
        _: &[u8],
        cookie: usize,
        _: u32,
    ) -> Result<(usize, bool), i32> {
        Ok((cookie, false))
    }
}
struct Process {
    rootfs: Root,
    pid: Word,
    tgid: Word,
    domain: Word,
    exited: bool,
    files: Vec<LinuxFile>,
}
struct UnixSockets;
impl UnixSockets {
    fn references(&self, _: LinuxFile) -> bool {
        false
    }
}
struct Runtime {
    managed: Vec<Process>,
    poll_objects: poll_objects::Objects,
    posix_port: Word,
    rooted_channel: Channel,
    vfs_watch_queue: Word,
    readiness_changes: Word,
    unix_sockets: UnixSockets,
    posix_shm: Word,
    scratch: Box<[u8]>,
    queue: Box<[usize]>,
}
impl Runtime {
    fn thread_group(&self, pid: Word) -> Word {
        self.managed_process(pid)
            .map_or(pid, |process| process.tgid)
    }
    fn new() -> Self {
        let mut queue = vec![0usize; vfs::watch::BYTES / 8].into_boxed_slice();
        let base = queue.as_mut_ptr() as usize;
        unsafe {
            vfs::watch::Queue::new(base).init();
        }
        QUEUE.with(|value| value.set(base));
        REMOVED.with(|removed| removed.borrow_mut().clear());
        let mut scratch = vec![0; 4096].into_boxed_slice();
        Self {
            managed: vec![
                Process {
                    rootfs: Root::default(),
                    pid: 1,
                    tgid: 1,
                    domain: 1,
                    exited: false,
                    files: vec![LinuxFile::EMPTY; LINUX_FD_MAX],
                },
                Process {
                    rootfs: Root::default(),
                    pid: 2,
                    tgid: 2,
                    domain: 1,
                    exited: false,
                    files: vec![LinuxFile::EMPTY; LINUX_FD_MAX],
                },
            ],
            poll_objects: poll_objects::Objects::new(),
            posix_port: 1,
            rooted_channel: Channel,
            vfs_watch_queue: 0,
            readiness_changes: 0,
            unix_sockets: UnixSockets,
            posix_shm: scratch.as_mut_ptr() as usize,
            scratch,
            queue,
        }
    }
    fn managed_process_mut(&mut self, pid: Word) -> Option<&mut Process> {
        self.managed.iter_mut().find(|p| p.pid == pid)
    }
    fn managed_process(&self, pid: Word) -> Option<&Process> {
        self.managed.iter().find(|process| process.pid == pid)
    }
    fn visible_job_process(&self, caller: Word, target: Word) -> Result<&Process, i32> {
        let current = self.managed_process(caller).ok_or(ESRCH)?;
        self.managed_process(target)
            .filter(|process| process.domain == current.domain)
            .ok_or(ESRCH)
    }
    fn has_live_threads(&self, pid: Word) -> bool {
        self.managed
            .iter()
            .any(|process| process.pid != pid && process.tgid == pid && !process.exited)
    }
    fn linux_file(&self, pid: Word, fd: Word) -> Option<LinuxFile> {
        self.managed_process(pid)?
            .files
            .get(fd)
            .copied()
            .filter(|file| file.kind != LinuxFileKind::Empty)
    }
}
fn map_request_error(_: RequestError) -> i32 {
    EIO
}
fn read_target_memory(runtime: &mut Runtime, _: Word, input: Word, bytes: Word) -> Result<(), i32> {
    if input == 0 || bytes > runtime.scratch.len() {
        return Err(EFAULT);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(input as *const u8, runtime.posix_shm as *mut u8, bytes);
    }
    Ok(())
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/credentials.rs"]
mod credentials;
#[test]
fn credentials_report_fixed_state_and_never_grant_capabilities() {
    let mut runtime = Runtime::new();
    assert_eq!(credentials::getgroups(&runtime, 1, 0, 0), Ok(0));
    assert_eq!(credentials::getgroups(&runtime, 1, Word::MAX, 0), Err(EINVAL));
    assert_eq!(credentials::setgroups(&mut runtime, 1, 1, 0), Err(EPERM));
    let mut header = [0x2008_0522u32, 0];
    let mut data = [u32::MAX; 6];
    let mut context = LinuxSyscallContext {
        number: SYS_CAPGET,
        args: [0; 6],
    };
    context.args[0] = header.as_mut_ptr() as Word;
    context.args[1] = data.as_mut_ptr() as Word;
    assert_eq!(credentials::capabilities(&mut runtime, 1, context), Ok(0));
    assert_eq!(data, [0; 6]);
    data[0] = 1;
    let context = LinuxSyscallContext {
        number: SYS_CAPSET,
        args: [
            header.as_mut_ptr() as Word,
            data.as_mut_ptr() as Word,
            0,
            0,
            0,
            0,
        ],
    };
    assert_eq!(
        credentials::capabilities(&mut runtime, 1, context),
        Err(EPERM)
    );
}
#[test]
fn capget_version_query_and_v1_do_not_overwrite_unrequested_data() {
    let mut runtime = Runtime::new();
    let mut header = [0u32; 2];
    let context = LinuxSyscallContext {
        number: SYS_CAPGET,
        args: [header.as_mut_ptr() as Word, 0, 0, 0, 0, 0],
    };
    assert_eq!(credentials::capabilities(&mut runtime, 1, context), Ok(0));
    assert_eq!(header[0], 0x2008_0522);
    header[0] = 0x1998_0330;
    let mut data = [u32::MAX; 6];
    let context = LinuxSyscallContext {
        number: SYS_CAPGET,
        args: [
            header.as_mut_ptr() as Word,
            data.as_mut_ptr() as Word,
            0,
            0,
            0,
            0,
        ],
    };
    assert_eq!(credentials::capabilities(&mut runtime, 1, context), Ok(0));
    assert_eq!(data, [0, 0, 0, u32::MAX, u32::MAX, u32::MAX]);
}
fn current_virtual_node(_: &Runtime, _: Word, _: Word) -> Option<()> {
    None
}
fn translate_guest_path_for_vfs(_: &mut Runtime, _: Word, bytes: Word) -> Result<Word, i32> {
    Ok(bytes)
}
fn read_c_string(runtime: &Runtime, _: Word, pointer: Word) -> Result<Word, i32> {
    let text = unsafe { std::ffi::CStr::from_ptr(pointer as *const _) }.to_bytes();
    runtime
        .scratch
        .len()
        .checked_sub(text.len())
        .ok_or(EFAULT)?;
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), runtime.posix_shm as *mut u8, text.len());
    }
    Ok(text.len())
}
fn write_u32_to_target(_: &Runtime, _: Word, address: Word, value: u32) -> Result<(), i32> {
    if address == 0 {
        return Err(EFAULT);
    }
    unsafe {
        (address as *mut u32).write_unaligned(value);
    }
    Ok(())
}
fn sys_kill(runtime: &mut Runtime, _: Word, target: Word, _: Word) -> Result<Word, i32> {
    runtime
        .managed_process(target)
        .filter(|process| !process.exited)
        .ok_or(ESRCH)?;
    Ok(0)
}
mod namespace {
    use super::*;
    pub(super) fn resolve_at(
        _: &mut Runtime,
        _: Word,
        _: Word,
        bytes: Word,
        _: bool,
    ) -> Result<Word, i32> {
        Ok(bytes)
    }
    pub(super) fn path_error(error: i32) -> i32 {
        error
    }
}
mod job_control {
    pub(super) fn errno(error: i32) -> i32 {
        error
    }
}
mod guest_memory {
    use super::*;
    pub(super) fn copyout_owned(
        _: &Runtime,
        _: Word,
        output: Word,
        data: &[u8],
    ) -> Result<(), i32> {
        if output == 0 {
            return Err(EFAULT);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), output as *mut u8, data.len());
        }
        Ok(())
    }
}
mod eventfd {
    use super::*;
    pub(super) fn same_file(left: LinuxFile, right: LinuxFile) -> bool {
        left.kind == right.kind && left.resource == right.resource
    }
    pub(super) fn allocate(
        runtime: &mut Runtime,
        pid: Word,
        kind: LinuxFileKind,
        object: poll_objects::Object,
        flags: Word,
    ) -> Result<Word, i32> {
        let process = runtime
            .managed
            .iter()
            .position(|process| process.pid == pid)
            .ok_or(ESRCH)?;
        let fd = runtime.managed[process]
            .files
            .iter()
            .position(|file| file.kind == LinuxFileKind::Empty)
            .ok_or(EMFILE)?;
        let resource = runtime.poll_objects.insert(object).ok_or(ENOMEM)?;
        runtime.managed[process].files[fd] = LinuxFile {
            kind,
            resource,
            posix_fd: resource,
            flags: flags & LINUX_O_NONBLOCK
                | if flags & LINUX_O_CLOEXEC != 0 {
                    LINUX_FD_CLOEXEC
                } else {
                    0
                },
        };
        Ok(fd)
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/inotify.rs"]
mod inotify;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/pidfd.rs"]
mod pidfd;

#[test]
fn inotify_preserves_faulted_events_and_linux_name_padding() {
    let mut runtime = Runtime::new();
    assert_eq!(inotify::create(&mut runtime, 1, 1), Err(EINVAL));
    let fd = inotify::create(&mut runtime, 1, LINUX_O_NONBLOCK | LINUX_O_CLOEXEC).unwrap();
    let file = runtime.linux_file(1, fd).unwrap();
    let watch = inotify::add(
        &mut runtime,
        1,
        fd,
        c"/tmp".as_ptr() as usize,
        vfs::watch::CREATE as usize,
    )
    .unwrap();
    let mut event = vfs::watch::Event {
        watch: (file.resource as u64) << 32 | watch as u64,
        mask: vfs::watch::CREATE,
        cookie: 42,
        name_len: 3,
        ..vfs::watch::Event::EMPTY
    };
    event.name[..3].copy_from_slice(b"new");
    unsafe {
        vfs::watch::Queue::new(runtime.vfs_watch_queue).push(event);
    }
    assert!(inotify::ready(&mut runtime, file.resource));
    let mut bytes = [0u8; 64];
    assert_eq!(
        inotify::read(&mut runtime, 1, file, bytes.as_mut_ptr() as usize, 16),
        Err(EINVAL)
    );
    assert_eq!(inotify::read(&mut runtime, 1, file, 0, 64), Err(EFAULT));
    assert_eq!(
        inotify::read(&mut runtime, 1, file, bytes.as_mut_ptr() as usize, 64),
        Ok(32)
    );
    assert_eq!(
        u32::from_le_bytes(bytes[..4].try_into().unwrap()),
        watch as u32
    );
    assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 16);
    assert_eq!(&bytes[16..20], b"new\0");
    assert!(!inotify::ready(&mut runtime, file.resource));
}

#[test]
fn inotify_aliases_keep_the_native_watch_until_final_close() {
    let mut runtime = Runtime::new();
    let fd = inotify::create(&mut runtime, 1, 0).unwrap();
    inotify::add(
        &mut runtime,
        1,
        fd,
        c"/tmp".as_ptr() as usize,
        vfs::watch::MODIFY as usize,
    )
    .unwrap();
    let file = runtime.linux_file(1, fd).unwrap();
    runtime.managed[1].files[3] = file;
    runtime.managed[0].files[fd] = LinuxFile::EMPTY;
    inotify::release(&mut runtime, file);
    assert!(runtime.poll_objects.get(file.resource).is_some());
    assert!(REMOVED.with(|removed| removed.borrow().is_empty()));
    runtime.managed[1].files[3] = LinuxFile::EMPTY;
    inotify::release(&mut runtime, file);
    assert!(runtime.poll_objects.get(file.resource).is_none());
    assert_eq!(REMOVED.with(|removed| removed.borrow().len()), 1);
}

#[test]
fn pidfd_checks_context_and_survives_reaping_and_process_slot_reuse() {
    let mut runtime = Runtime::new();
    runtime.managed[1].domain = 2;
    assert_eq!(pidfd::open(&mut runtime, 1, 2, 0), Err(ESRCH));
    runtime.managed[1].domain = 1;
    let fd = pidfd::open(&mut runtime, 1, 2, 0).unwrap();
    let file = runtime.linux_file(1, fd).unwrap();
    assert_ne!(file.flags & LINUX_FD_CLOEXEC, 0);
    assert_eq!(pidfd::readiness(&mut runtime, file), Ok(0));
    runtime.managed[1].exited = true;
    pidfd::notify_exit(&mut runtime, 2);
    assert_eq!(pidfd::readiness(&mut runtime, file), Ok(LINUX_POLLIN));
    runtime.managed[1].pid = 3;
    runtime.managed[1].tgid = 3;
    runtime.managed[1].exited = false;
    assert_eq!(
        pidfd::readiness(&mut runtime, file),
        Ok(LINUX_POLLIN | LINUX_POLLHUP)
    );
    assert_eq!(
        pidfd::send_signal(&mut runtime, 1, [fd, 0, 0, 0, 0, 0]),
        Err(ESRCH)
    );
}

#[path = "../../nanami/servers/apps/alter/shared/src/common/pid_namespace.rs"]
mod pid_model;
#[derive(Clone, Copy, Debug, Default)]
struct Root {
    root_len: usize,
    user_ids: user_ids::UserIds,
    credentials: nanami_uapi::vfs::PathCredentials,
    groups: [u32; 16],
    group_count: u8,
    ns_caps: ns_caps::NamespaceCaps,
    proc_root: usize,
    pid_namespace: pid_model::PidNamespace,
}

#[allow(dead_code)]
#[path = "../../nanami/servers/apps/alter/shared/src/common/namespace_caps.rs"]
mod ns_caps;
#[path = "../../nanami/servers/apps/alter/shared/src/common/user_ids.rs"]
mod user_ids;

#[test]
fn supplementary_groups_belong_to_one_rooted_task() {
    let mut runtime = Runtime::new();
    runtime.managed_process_mut(1).unwrap().rootfs.root_len = 10;
    let groups = [55u32, 34];
    let ptr = groups.as_ptr() as Word;
    assert_eq!(credentials::setgroups(&mut runtime, 1, 2, ptr), Ok(0));
    assert_eq!(credentials::getgroups(&runtime, 1, 0, 0), Ok(2));
    assert_eq!(credentials::getgroups(&runtime, 1, 1, 0), Err(EINVAL));
    assert_eq!(credentials::getgroups(&runtime, 1, 2, 0), Err(EFAULT));
    assert_eq!(credentials::setgroups(&mut runtime, 1, 17, 0), Err(EINVAL));
    let mut out = [0u32; 2];
    assert_eq!(credentials::getgroups(&runtime, 1, 2, out.as_mut_ptr() as Word), Ok(2));
    assert_eq!(out, [34, 55]);
    runtime.managed_process_mut(1).unwrap().rootfs.credentials.uid = 1000;
    assert_eq!(credentials::setgroups(&mut runtime, 1, 1, ptr), Err(EPERM));
    assert_eq!(credentials::setgroups(&mut runtime, 1, 0, 0), Err(EPERM));
}
