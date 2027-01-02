//! Production AF_UNIX handlers, with native IPC and guest memory mocked.
#![allow(dead_code, private_interfaces)]
extern crate alloc;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/record_locks.rs"]
mod record_locks;
extern crate self as nanami_runtime;
thread_local! {
    static UNIX_LOG: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}
#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => {
        $crate::UNIX_LOG.with_borrow_mut(|lines| lines.push(format!($($arg)*)))
    };
}
pub type Word = usize;
pub use nanami_uapi::os::ProcessMemoryTransfer;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/owned_gather.rs"]
mod owned_gather;
const LINUX_FD_MAX: usize = 320;
const OS_RESPONSE_INVALID_ARGUMENT: Word = 1;
const OS_RESPONSE_INVALID_DESCRIPTOR: Word = 4;
#[derive(Debug, Clone, Copy)]
enum RequestError {
    Status(Word),
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/constants.rs"]
mod constants;
use constants::*;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/arch/x86_64.rs"]
mod numbers;
use numbers::*;
#[path = "../../nanami/servers/apps/alter/shared/src/common/virtual_fs.rs"]
mod virtual_fs;
use virtual_fs::VirtualNode;
mod arch {
    pub const PROC_VERSION: &[u8] = b"";
}
mod procfs {
    use super::*;

    pub(super) fn node(resource: Word) -> Option<VirtualNode> {
        VirtualNode::from_id(resource as u32 as Word)
    }

    pub(super) fn validate(runtime: &Runtime, caller: Word, resource: Word) -> Result<(), i32> {
        let caller = runtime.managed_process(caller).ok_or(ENOENT)?;
        let target = runtime.managed_process(resource >> 32).ok_or(ENOENT)?;
        (caller.rootfs.leader == target.rootfs.leader).then_some(()).ok_or(ENOENT)
    }
}

struct MeasuredAllocator;
thread_local! { static MAX_ALLOCATION: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) }; }
thread_local! {
    static ALLOCATION_COUNT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static FAIL_ALLOCATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
unsafe impl std::alloc::GlobalAlloc for MeasuredAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        if FAIL_ALLOCATION.try_with(|fail| fail.replace(false)).unwrap_or(false) {
            return core::ptr::null_mut();
        }
        let pointer = std::alloc::System.alloc(layout);
        let _ = ALLOCATION_COUNT.try_with(|count| {
            if let Some(previous) = count.get() {
                count.set(Some(previous + 1));
            }
        });
        let _ = MAX_ALLOCATION.try_with(|max| {
            if let Some(previous) = max.get() {
                max.set(Some(previous.max(layout.size())));
            }
        });
        pointer
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: std::alloc::Layout) {
        std::alloc::System.dealloc(pointer, layout);
    }
}
#[global_allocator]
static ALLOCATOR: MeasuredAllocator = MeasuredAllocator;
#[derive(Clone, Copy)]
struct LinuxSyscallContext {
    number: Word,
    args: [Word; 6],
}
impl LinuxSyscallContext {
    const EMPTY: Self = Self {
        number: 0,
        args: [0; 6],
    };
}
#[derive(Debug, PartialEq)]
enum EmulationAction {
    Return(isize),
    Park,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LinuxFileKind {
    PtyMaster,
    PtySlave,
    Empty,
    Posix,
    Terminal,
    PipeRead,
    PipeWrite,
    SocketUnix,
    SocketUdp,
    SocketTcp,
    SocketTcpListener,
    SocketIcmp,
    SocketNetlink,
    EventFd,
    Inotify,
    PidFd,
    TimerFd,
    SignalFd,
    MemoryFile,
    DmaBuf,
    Drm,
    DrmSync,
    DrmFence,
    IoUring,
    Epoll,
    VirtualDirectory,
    VirtualFile,
    EvdevKeyboard,
    EvdevMouse,
    Framebuffer,
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/user_ids.rs"]
#[allow(dead_code)]
mod user_ids;
#[derive(Clone, Copy, Debug)]
struct LinuxFile {
    kind: LinuxFileKind,
    posix_fd: Word,
    resource: Word,
    flags: Word,
}
impl LinuxFile {
    const EMPTY: Self = Self {
        kind: LinuxFileKind::Empty,
        posix_fd: 0,
        resource: 0,
        flags: 0,
    };
    fn has_posix_backend(self) -> bool {
        self.kind == LinuxFileKind::Posix
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/id_slots.rs"]
mod id_slots;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/poll_objects.rs"]
pub mod poll_objects;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/readiness.rs"]
pub mod readiness;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/unix_sockets.rs"]
pub mod unix_sockets;
mod abi {
    pub const A9N_FAULT_INVALID_KERNEL_CALL: usize = 5;
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/diagnostics.rs"]
mod diagnostics;
mod state {
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum OsPersonality { Linux, FreeBsd }
    pub(crate) use crate::Process as ManagedProcess;
    pub const LINUX_FD_MAX: usize = crate::LINUX_FD_MAX;
    pub use crate::{poll_objects, readiness, unix_sockets};
}
use readiness::*;
#[path = "../../nanami/servers/apps/alter/shared/src/common/pid_namespace.rs"]
mod pid_model;
struct Rootfs {
    pid_namespace: pid_model::PidNamespace,
    pub user_ids: crate::user_ids::UserIds,
    credentials: nanami_uapi::vfs::PathCredentials,
    leader: Word,
}
mod filesystem {
    use super::*;
    pub(super) fn creation_mode(_: &Runtime, _: Word, mode: Word) -> Result<Word, i32> {
        Ok((1 << 16) | (mode & !0o022))
    }
}
struct Process {
    personality: state::OsPersonality,
    pid: Word,
    tgid: Word,
    image_name: [u8; 4],
    image_name_len: usize,
    diagnostics_enabled: bool,
    trace_enabled: bool,
    last_syscall: Word,
    last_syscall_return: isize,
    exited: bool,
    files: [LinuxFile; LINUX_FD_MAX],
    rootfs: Rootfs,
    readiness_wait: Option<ReadinessWait>,
}
struct Runtime {
    unix_sockets: unix_sockets::Sockets,
    poll_objects: poll_objects::Objects,
    managed: Vec<Process>,
    scratch: Box<[u8]>,
    posix_scratch: Word,
    posix_scratch_size: Word,
    posix: Word,
    readiness_changes: Word,
    record_locks: record_locks::Table,
    readiness_waiters: WaiterSlots,
    unix_wake_targets: UnixWakeTargets,
    bad_read: Word,
    bad_write: Word,
    released: Vec<LinuxFile>,
    direct_input: std::cell::Cell<usize>,
    direct_output: std::cell::Cell<usize>,
    last_output_source: std::cell::Cell<Word>,
    output_requests: std::cell::Cell<usize>,
    fd_lookups: std::cell::Cell<usize>,
    signals: Vec<Word>,
}
impl Runtime {
    fn managed_slot(&self, pid: Word) -> Option<usize> {
        self.managed.iter().position(|process| process.pid == pid)
    }
    fn thread_group(&self, pid: Word) -> Word {
        pid
    }
    fn new() -> Self {
        FS.with(|fs| fs.borrow_mut().clear());
        let mut scratch = vec![0; 65536].into_boxed_slice();
        let address = scratch.as_mut_ptr() as Word;
        Self {
            unix_sockets: unix_sockets::Sockets::new(),
            poll_objects: poll_objects::Objects::new(),
            managed: [10, 20]
                .into_iter()
                .map(|pid| Process {
                    personality: state::OsPersonality::Linux,
                    pid,
                    tgid: pid,
                    image_name: *b"surf",
                    image_name_len: 4,
                    diagnostics_enabled: false,
                    trace_enabled: false,
                    last_syscall: Word::MAX,
                    last_syscall_return: 0,
                    exited: false,
                    files: [LinuxFile::EMPTY; LINUX_FD_MAX],
                    rootfs: Rootfs { pid_namespace: Default::default(), leader: 0, credentials: Default::default(), user_ids: Default::default() },
                    readiness_wait: None,
                })
                .collect(),
            scratch,
            posix_scratch: address,
            posix_scratch_size: 65536,
            posix: address,
            readiness_changes: 0,
            record_locks: record_locks::Table::default(),
            readiness_waiters: WaiterSlots::new(),
            unix_wake_targets: UnixWakeTargets::default(),
            bad_read: Word::MAX,
            bad_write: Word::MAX,
            released: vec![],
            direct_input: std::cell::Cell::new(0),
            direct_output: std::cell::Cell::new(0),
            last_output_source: std::cell::Cell::new(0),
            output_requests: std::cell::Cell::new(0),
            fd_lookups: std::cell::Cell::new(0),
            signals: vec![],
        }
    }
    fn managed_process(&self, pid: Word) -> Option<&Process> {
        self.managed.iter().find(|p| p.pid == pid)
    }
    fn managed_process_mut(&mut self, pid: Word) -> Option<&mut Process> {
        self.managed.iter_mut().find(|p| p.pid == pid)
    }
    fn linux_file(&self, pid: Word, fd: Word) -> Option<LinuxFile> {
        self.fd_lookups.set(self.fd_lookups.get() + 1);
        self.managed_process(pid)?
            .files
            .get(fd)
            .copied()
            .filter(|f| f.kind != LinuxFileKind::Empty)
    }
    fn linux_files_at(&self, index: usize) -> Option<(&[LinuxFile], Word)> {
        Some((&self.managed.get(index)?.files, 0))
    }
    fn allocate_linux_file(&mut self, pid: Word, file: LinuxFile, from: Word) -> Option<Word> {
        let process = self.managed_process_mut(pid)?;
        let fd = (from..LINUX_FD_MAX).find(|fd| process.files[*fd].kind == LinuxFileKind::Empty)?;
        process.files[fd] = file;
        Some(fd)
    }
    fn clear_linux_file(&mut self, pid: Word, fd: Word) -> Option<LinuxFile> {
        Some(core::mem::replace(
            self.managed_process_mut(pid)?.files.get_mut(fd)?,
            LinuxFile::EMPTY,
        ))
    }
}
fn read_message_words(r: &Runtime, pid: Word, address: Word) -> Result<[Word; 6], i32> {
    read_target_memory(r, pid, address, 56)?;
    Ok(core::array::from_fn(|i| read_shm_u64(r, i * 8)))
}
fn read_target_memory(r: &Runtime, _: Word, pointer: Word, len: Word) -> Result<(), i32> {
    copyin_into(r, 0, pointer, r.posix_scratch, len)
}
fn copyin_into(
    r: &Runtime,
    _: Word,
    pointer: Word,
    destination: Word,
    len: Word,
) -> Result<(), i32> {
    if len == 0 {
        return Ok(());
    }
    if pointer == 0 || pointer == r.bad_read || len > r.posix_scratch_size {
        return Err(EFAULT);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(pointer as *const u8, destination as *mut u8, len);
    }
    if destination != r.posix_scratch {
        r.direct_input.set(r.direct_input.get() + 1);
    }
    Ok(())
}
fn write_target_memory(r: &Runtime, _: Word, pointer: Word, len: Word) -> Result<(), i32> {
    copyout_from(r, 0, pointer, r.posix_scratch, len)
}
fn copyout_from(r: &Runtime, _: Word, pointer: Word, source: Word, len: Word) -> Result<(), i32> {
    if len == 0 {
        return Ok(());
    }
    r.output_requests.set(r.output_requests.get() + 1);
    let end = pointer.checked_add(len).ok_or(EFAULT)?;
    if pointer == 0 || (pointer <= r.bad_write && r.bad_write < end) || len > r.posix_scratch_size {
        return Err(EFAULT);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(source as *const u8, pointer as *mut u8, len);
    }
    if source != r.posix_scratch {
        r.direct_output.set(r.direct_output.get() + 1);
        r.last_output_source.set(source);
    }
    Ok(())
}
fn write_u32_to_target(r: &mut Runtime, pid: Word, pointer: Word, value: u32) -> Result<(), i32> {
    unsafe {
        write_u32(r.posix_scratch, value);
    }
    write_target_memory(r, pid, pointer, 4)
}
mod guest_memory {
    use super::*;
    pub(super) fn copyin_owned_gather(
        r: &Runtime, pid: Word, bases: &[Word], lengths: &[Word],
        destination: &mut [core::mem::MaybeUninit<u8>],
    ) -> Option<Result<(), i32>> {
        let plan = owned_gather::plan(bases, lengths, destination, r.posix_scratch_size, 16384)?;
        let before = r.direct_input.get();
        for entry in plan.entries() {
            let result = copyin_into(r, pid, entry.target, entry.local, entry.bytes);
            r.direct_input.set(before + 1);
            if result.is_err() { return Some(result); }
        }
        Some(Ok(()))
    }
    pub(super) fn copyout_owned(
        r: &Runtime,
        pid: Word,
        pointer: Word,
        source: &[u8],
    ) -> Result<(), i32> {
        copyout_from(r, pid, pointer, source.as_ptr() as Word, source.len())
    }
    pub(super) fn copyin_owned(
        r: &Runtime,
        pid: Word,
        pointer: Word,
        destination: &mut [core::mem::MaybeUninit<u8>],
    ) -> Result<(), i32> {
        copyin_into(
            r,
            pid,
            pointer,
            destination.as_mut_ptr() as Word,
            destination.len(),
        )
    }
    pub(super) fn copyout_many(
        r: &Runtime,
        pid: Word,
        transfers: &[ProcessMemoryTransfer],
    ) -> Result<(), i32> {
        let before = r.output_requests.get();
        for range in transfers {
            let result = copyout_from(r, pid, range.target, range.local, range.bytes);
            // The checked transfer entries share one modeled Alpha request.
            r.output_requests.set(before + 1);
            result?;
        }
        Ok(())
    }
    pub(super) fn copyout_owned_many<const N: usize>(
        r: &Runtime,
        pid: Word,
        buffers: &[(Word, &[u8]); N],
    ) -> Result<(), i32> {
        let transfers = buffers.map(|(target, source)| ProcessMemoryTransfer {
            target,
            local: source.as_ptr() as Word,
            bytes: source.len(),
        });
        copyout_many(r, pid, &transfers)
    }
}
unsafe fn write_u32(pointer: Word, value: u32) {
    (pointer as *mut u32).write_unaligned(value);
}
unsafe fn write_u64(pointer: Word, value: Word) {
    (pointer as *mut u64).write_unaligned(value as u64);
}
fn read_shm_u32(r: &Runtime, offset: usize) -> u32 {
    unsafe { ((r.posix_scratch + offset) as *const u32).read_unaligned() }
}
fn read_shm_u64(r: &Runtime, offset: usize) -> Word {
    unsafe { ((r.posix_scratch + offset) as *const u64).read_unaligned() as Word }
}
fn read_shm_u16(r: &Runtime, offset: usize) -> u16 {
    unsafe { ((r.posix_scratch + offset) as *const u16).read_unaligned() }
}
fn read_linux_iovecs<const N: usize>(
    r: &mut Runtime,
    pid: Word,
    pointer: Word,
    count: Word,
    bases: &mut [Word; N],
    lengths: &mut [Word; N],
) -> Result<(), i32> {
    if count > LINUX_IOV_MAX || count > N {
        return Err(EINVAL);
    }
    read_target_memory(r, pid, pointer, count * 16)?;
    for i in 0..count {
        bases[i] = read_shm_u64(r, i * 16);
        lengths[i] = read_shm_u64(r, i * 16 + 8);
    }
    Ok(())
}
fn resolve_current_shm_path(_: &mut Runtime, _: Word, len: Word) -> Result<Word, i32> {
    Ok(len)
}
fn translate_guest_path_for_vfs(_: &mut Runtime, _: Word, len: Word) -> Result<Word, i32> {
    Ok(len)
}
fn reject_virtual_fs_mutation(_: &Runtime, _: Word, _: Word, _: Word) -> Result<(), i32> {
    Ok(())
}
fn map_path_request_error(error: RequestError) -> i32 {
    match error {
        RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR) => ENOENT,
        _ => EIO,
    }
}
type Nodes = std::collections::BTreeMap<Vec<u8>, (Word, Word)>;
thread_local! { static FS: std::cell::RefCell<Nodes> = const { std::cell::RefCell::new(Nodes::new()) }; }
mod namespace {
    use super::*;
    pub fn bind_socket(r: &mut Runtime, _: Word, len: Word, mode: Word) -> Result<(Word, Word), i32> {
        assert_eq!(mode & 0o777, 0o755);
        let name = unsafe { core::slice::from_raw_parts(r.posix_scratch as *const u8, len) }.to_vec();
        FS.with(|fs| {
            let mut fs = fs.borrow_mut();
            if fs.contains_key(&name) {
                return Err(EEXIST);
            }
            let inode = fs.len() + 1;
            fs.insert(name, (inode, posix::POSIX_FILE_TYPE_SOCKET));
            Ok((inode, inode + 1000))
        })
    }
}
mod posix {
    use super::*;
    pub const POSIX_FILE_TYPE_SOCKET: Word = 5;
    pub fn posix_close(_: &Word, _: Word) -> Result<(), RequestError> {
        Ok(())
    }
    pub fn posix_stat(
        &shm: &Word,
        _: Word,
        len: Word,
    ) -> Result<(Word, Word, Word, Word, Word), RequestError> {
        let name = unsafe { core::slice::from_raw_parts(shm as *const u8, len) };
        FS.with(|fs| {
            fs.borrow()
                .get(name)
                .map(|(inode, kind)| (*inode, 0, *kind, 0, 0))
                .ok_or(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR))
        })
    }
}
fn duplicate_linux_file(_: &mut Runtime, file: LinuxFile) -> Result<LinuxFile, i32> {
    Ok(file)
}
fn close_linux_fd(r: &mut Runtime, pid: Word, fd: Word) -> Result<(), i32> {
    let file = r.clear_linux_file(pid, fd).ok_or(EBADF)?;
    if file.kind == LinuxFileKind::SocketUnix {
        unix::collect(r);
    } else {
        descriptors::release_file_description(r, file);
    }
    Ok(())
}
mod descriptors {
    use super::*;
    pub(super) fn release_file_description(r: &mut Runtime, file: LinuxFile) {
        r.released.push(file);
        if matches!(file.kind, LinuxFileKind::EventFd | LinuxFileKind::PidFd | LinuxFileKind::DmaBuf | LinuxFileKind::Drm) {
            eventfd::release(r, file);
        }
    }
}
mod epoll {
    use super::*;
    pub(super) fn forget_closed(_: &mut Runtime, _: Word, _: LinuxFile) {}
}
mod common {
    pub mod signals {
        pub struct Info;
        impl Info {
            pub fn new(_: usize, _: i32, _: usize) -> Self {
                Self
            }
        }
    }
}
mod signals_runtime {
    use super::*;
    pub(super) fn queue(r: &mut Runtime, pid: Word, _: common::signals::Info) -> Result<(), i32> {
        r.signals.push(pid);
        Ok(())
    }
}
fn result_to_linux_return(result: Result<Word, i32>) -> isize {
    result.map_or_else(|e| -(e as isize), |v| v as isize)
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/eventfd.rs"]
mod eventfd;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/unix.rs"]
mod unix;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/unix_message.rs"]
mod unix_message;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/local_readiness.rs"]
mod local_readiness;
use unix::*;
fn call(r: &mut Runtime, pid: Word, nr: Word, args: [Word; 6]) -> EmulationAction {
    unix::dispatch(r, pid, LinuxSyscallContext { number: nr, args }).unwrap()
}
fn value(action: EmulationAction) -> Word {
    match action {
        EmulationAction::Return(v) if v >= 0 => v as Word,
        other => panic!("{other:?}"),
    }
}
fn pair(r: &mut Runtime, kind: Word) -> [i32; 2] {
    let mut out = [-1; 2];
    assert_eq!(
        call(
            r,
            10,
            SYS_SOCKETPAIR,
            [1, kind, 0, out.as_mut_ptr() as Word, 0, 0]
        ),
        EmulationAction::Return(0)
    );
    out
}
fn send(r: &mut Runtime, fd: i32, bytes: &[u8]) -> EmulationAction {
    call(
        r,
        10,
        SYS_WRITE,
        [fd as Word, bytes.as_ptr() as Word, bytes.len(), 0, 0, 0],
    )
}
fn receive(r: &mut Runtime, fd: i32, bytes: &mut [u8]) -> EmulationAction {
    call(
        r,
        10,
        SYS_READ,
        [fd as Word, bytes.as_mut_ptr() as Word, bytes.len(), 0, 0, 0],
    )
}

#[test]
fn socket_lookup_relinks_the_tail_within_one_bucket() {
    use unix_sockets::{Credentials, Kind, Sockets, SOCKET_LIMIT};
    let mut sockets = Sockets::new();
    let create = |s: &mut Sockets| s.create(Kind::Stream, Credentials::default(), false).unwrap();
    let mut ids = Vec::new();
    for i in 0..=3 * SOCKET_LIMIT {
        let id = create(&mut sockets);
        if i % SOCKET_LIMIT == 0 {
            ids.push(id);
        } else {
            sockets.remove(id).unwrap();
        }
    }
    // Moving the newest socket over the second oldest changes their
    // relative slot order. Then move its successor over the head.
    for position in [1, 3, 0, 2] {
        let id = core::mem::take(&mut ids[position]);
        assert_eq!(sockets.remove(id).unwrap().id(), id);
        assert!(sockets.get(id).is_none());
        for &other in ids.iter().filter(|&&id| id != 0) {
            assert_eq!(sockets.get_mut(other).unwrap().id(), other);
        }
    }
    assert!(sockets.is_empty());
}

#[test]
fn socket_lookup_survives_capacity_collisions_swap_removal_and_id_churn() {
    use unix_sockets::{Credentials, Kind, Sockets, SOCKET_LIMIT};
    let mut sockets = Sockets::new();
    let mut live = Vec::new();
    let mut retired = Vec::new();
    let mut last = 0;
    for round in 0..5 {
        while live.len() < SOCKET_LIMIT {
            let id = sockets.create(Kind::Stream, Credentials::default(), false).unwrap();
            assert!(id > last);
            last = id;
            sockets.get_mut(id).unwrap().queued_bytes = id;
            live.push(id);
        }
        assert!(sockets.create(Kind::Stream, Credentials::default(), false).is_none());
        // Keep older sockets in every colliding bucket through repeated
        // tail moves. A retired ID must never alias a replacement.
        for id in &live {
            assert_eq!(sockets.get(*id).unwrap().queued_bytes, *id);
            assert_eq!(sockets.get_mut(*id).unwrap().id(), *id);
        }
        for id in &retired {
            assert!(sockets.get(*id).is_none());
            assert!(sockets.get_mut(*id).is_none());
            assert!(sockets.remove(*id).is_none());
        }
        assert!(sockets.get(0).is_none());
        assert!(sockets.get(Word::MAX).is_none());
        let mut survivors = Vec::new();
        for (index, id) in live.drain(..).enumerate() {
            if index % 2 == round % 2 {
                assert_eq!(sockets.remove(id).unwrap().id(), id);
                retired.push(id);
            } else {
                survivors.push(id);
            }
        }
        live = survivors;
    }
    for id in live {
        assert_eq!(sockets.remove(id).unwrap().queued_bytes, id);
    }
    assert!(sockets.is_empty());
}

#[test]
fn socket_lookup_keeps_mark_sweep_and_accept_rights_roots_consistent() {
    use unix_sockets::{Credentials, Kind, Packet, Sockets, Address};
    let mut sockets = Sockets::new();
    let ids: Vec<_> = (0..128).map(|_| sockets.create(Kind::Stream, Credentials::default(), false).unwrap()).collect();
    let held = LinuxFile { kind: LinuxFileKind::SocketUnix, resource: ids[125], ..LinuxFile::EMPTY };
    sockets.get_mut(ids[0]).unwrap().pending.push_back(ids[127]);
    sockets.get_mut(ids[127]).unwrap().packets.push_back(Packet {
        sender: Default::default(),
        data: vec![1], offset: 0, rights: vec![held], source: Address::UNNAMED,
    });
    sockets.get_mut(ids[127]).unwrap().queued_rights = 1;
    sockets.reset_marks();
    assert!(sockets.mark(ids[0]));
    sockets.trace_marks();
    let roots = [ids[0], ids[127], ids[125]];
    let mut removed = Vec::new();
    while let Some(socket) = sockets.take_unmarked() {
        assert!(!roots.contains(&socket.id()));
        removed.push(socket.id());
        assert!(sockets.get(socket.id()).is_none());
        for id in roots { assert_eq!(sockets.get(id).unwrap().id(), id); }
    }
    assert_eq!(removed.len(), 125);
    for _ in 0..125 { sockets.create(Kind::Stream, Credentials::default(), false).unwrap(); }
    for id in removed { assert!(sockets.get(id).is_none()); }
    for id in roots { assert_eq!(sockets.get(id).unwrap().id(), id); }
    sockets.reset_marks();
    for _ in 0..128 { assert!(sockets.take_unmarked().is_some()); }
    assert!(sockets.is_empty());
    assert!(sockets.take_unmarked().is_none());
}

#[test]
fn empty_rights_queues_skip_payload_walks_and_keep_live_rights_visible() {
    use unix_sockets::{Credentials, Kind, Packet, Sockets, Address};
    let mut sockets = Sockets::new();
    let ids: Vec<_> = (0..32).map(|_| sockets.create(Kind::Datagram, Credentials::default(), false).unwrap()).collect();
    for id in &ids {
        let socket = sockets.get_mut(*id).unwrap();
        for _ in 0..64 { socket.packets.push_back(Packet {
            sender: Default::default(),
            data: vec![1], offset: 0, rights: Vec::new(), source: Address::UNNAMED,
        }); }
        socket.queued_bytes = 64;
    }
    let file = LinuxFile { kind: LinuxFileKind::SocketUnix, resource: ids[31], ..LinuxFile::EMPTY };
    Sockets::take_rights_packet_visits();
    assert!(!sockets.references(file));
    let references = Sockets::take_rights_packet_visits();
    sockets.update_flags(file, 0x80, 0x80);
    let flags = Sockets::take_rights_packet_visits();
    for id in &ids { sockets.mark(*id); }
    sockets.trace_marks();
    let trace = Sockets::take_rights_packet_visits();
    println!("ordinary packet visits references/flags/trace: {:?}", [references, flags, trace]);
    assert_eq!([references, flags, trace], [0, 0, 0]);
    let first = sockets.get_mut(ids[0]).unwrap();
    first.packets.push_back(Packet { sender: Default::default(), data: vec![2], offset: 0, rights: vec![file], source: Address::UNNAMED });
    first.queued_bytes += 1; first.queued_rights = 1;
    assert!(sockets.references(file));
    sockets.update_flags(file, 0x80, 0x80);
    assert_eq!(sockets.get(ids[0]).unwrap().packets.back().unwrap().rights[0].flags & 0x80, 0x80);
    sockets.reset_marks(); sockets.mark(ids[0]); sockets.trace_marks();
    assert!(sockets.get(ids[31]).unwrap().marked);
    let first = sockets.get_mut(ids[0]).unwrap();
    first.packets.back_mut().unwrap().rights.clear(); first.queued_rights = 0;
    assert!(!sockets.references(file));
    sockets.reset_marks(); sockets.mark(ids[0]); sockets.trace_marks();
    assert!(!sockets.get(ids[31]).unwrap().marked);
}

#[test]
fn mark_worklist_traces_a_full_reverse_chain_without_allocating_and_accepts_all_roots() {
    use unix_sockets::{Credentials, Kind, Packet, Sockets, Address, SOCKET_LIMIT};
    let mut sockets = Sockets::new();
    let ids: Vec<_> = (0..SOCKET_LIMIT).map(|_| sockets.create(Kind::Stream, Credentials::default(), false).unwrap()).collect();
    for i in 1..ids.len() {
        if i % 2 == 0 {
            sockets.get_mut(ids[i]).unwrap().pending.push_back(ids[i-1]);
        } else {
            sockets.get_mut(ids[i]).unwrap().packets.push_back(Packet {
                sender: Default::default(),
                data: vec![], offset: 0, source: Address::UNNAMED,
                rights: vec![LinuxFile { kind: LinuxFileKind::SocketUnix, resource: ids[i-1], ..LinuxFile::EMPTY }],
            });
            sockets.get_mut(ids[i]).unwrap().queued_rights = 1;
        }
    }
    sockets.mark(*ids.last().unwrap());
    ALLOCATION_COUNT.with(|count| count.set(Some(0)));
    sockets.trace_marks();
    let allocations = ALLOCATION_COUNT.with(|count| count.replace(None).unwrap());
    assert_eq!(allocations, 0);
    for id in &ids { assert!(sockets.get(*id).unwrap().marked); }
    assert!(sockets.take_unmarked().is_none());
    sockets.reset_marks();
    sockets.get_mut(ids[0]).unwrap().pending.extend(ids.iter().copied());
    sockets.mark(ids[0]);
    sockets.trace_marks(); // One root discovers all127 other endpoints at once.
    assert!(sockets.take_unmarked().is_none());
    sockets.reset_marks();
    for id in &ids { sockets.mark(*id); }
    sockets.trace_marks(); // All128 initial roots fill the entire bounded list.
    assert!(sockets.take_unmarked().is_none());
}

#[test]
fn mark_worklist_matches_independent_reachability_after_slot_and_id_churn() {
    use unix_sockets::{Credentials, Kind, Packet, Sockets, Address, SOCKET_LIMIT};
    let mut rng = 0x827435_u64;
    for round in 0..32 {
        let mut sockets = Sockets::new();
        let mut ids: Vec<_> = (0..SOCKET_LIMIT).map(|_| sockets.create(Kind::Stream, Credentials::default(), false).unwrap()).collect();
        for i in (0..ids.len()).step_by(3) {
            sockets.remove(ids[i]).unwrap();
            ids[i] = sockets.create(Kind::Stream, Credentials::default(), false).unwrap();
        }
        let mut edges = vec![Vec::new(); ids.len()];
        for i in 0..ids.len() {
            let mut rights = Vec::new();
            for edge in 0..6 {
                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                let target = ((rng >> 32) as usize) % ids.len();
                if edge < 2 {
                    sockets.get_mut(ids[i]).unwrap().pending.push_back(ids[target]);
                    edges[i].push(target);
                } else {
                    let strong = edge != 5;
                    rights.push(LinuxFile { kind: if strong { LinuxFileKind::SocketUnix } else { LinuxFileKind::Posix }, resource: ids[target], ..LinuxFile::EMPTY });
                    if strong { edges[i].push(target); }
                }
            }
            // Missing endpoints and weak peers must never introduce a root.
            rights.push(LinuxFile { kind: LinuxFileKind::SocketUnix, resource: Word::MAX, ..LinuxFile::EMPTY });
            sockets.get_mut(ids[i]).unwrap().peer = Some(ids[(i+1)%ids.len()]);
            sockets.get_mut(ids[i]).unwrap().queued_rights = rights.len();
            sockets.get_mut(ids[i]).unwrap().packets.push_back(Packet { sender: Default::default(), data: vec![], offset: 0, rights, source: Address::UNNAMED });
        }
        let roots = [round, (round+53)%ids.len()];
        let mut reachable = vec![false; ids.len()];
        let mut pending = roots.to_vec();
        while let Some(i) = pending.pop() {
            if reachable[i] { continue; }
            reachable[i] = true;
            pending.extend_from_slice(&edges[i]);
        }
        sockets.reset_marks();
        for root in roots { sockets.mark(ids[root]); }
        sockets.trace_marks();
        for (i,id) in ids.iter().enumerate() { assert_eq!(sockets.get(*id).unwrap().marked, reachable[i]); }
        while let Some(socket) = sockets.take_unmarked() {
            let i = ids.iter().position(|id| *id == socket.id()).unwrap();
            assert!(!reachable[i]);
        }
        sockets.trace_marks(); // Repeated tracing must still cover current roots.
        for (i,id) in ids.iter().enumerate() { assert_eq!(sockets.get(*id).is_some(), reachable[i]); }
    }
}

#[test]
fn mark_worklist_ignores_weak_peers_non_socket_rights_and_unrooted_cycles() {
    use unix_sockets::{Credentials, Kind, Packet, Sockets, Address};
    let mut sockets = Sockets::new();
    let ids: Vec<_> = (0..6).map(|_| sockets.create(Kind::Stream, Credentials::default(), false).unwrap()).collect();
    sockets.get_mut(ids[0]).unwrap().peer = Some(ids[1]);
    sockets.get_mut(ids[0]).unwrap().packets.push_back(Packet { sender: Default::default(), data: vec![], offset: 0, source: Address::UNNAMED,
        rights: vec![LinuxFile { kind: LinuxFileKind::Posix, resource: ids[2], ..LinuxFile::EMPTY }] });
    sockets.get_mut(ids[0]).unwrap().queued_rights = 1;
    sockets.get_mut(ids[3]).unwrap().pending.push_back(ids[4]);
    sockets.get_mut(ids[4]).unwrap().pending.push_back(ids[3]);
    sockets.mark(ids[0]);sockets.trace_marks();
    for (i,id) in ids.iter().enumerate() { assert_eq!(sockets.get(*id).unwrap().marked,i==0); }
    sockets.reset_marks();sockets.trace_marks();
    for id in ids { assert!(!sockets.get(id).unwrap().marked); }
}

#[test]
fn sweep_cursor_keeps_scalar_removal_order_and_live_lookup_after_every_swap() {
    use unix_sockets::{Credentials, Kind, Sockets, SOCKET_LIMIT};
    for pattern in 0..8 {
        let mut sockets = Sockets::new();
        let ids: Vec<_> = (0..SOCKET_LIMIT).map(|_| sockets.create(Kind::Stream, Credentials::default(), false).unwrap()).collect();
        let mut model = Vec::new();
        for (i,id) in ids.iter().copied().enumerate() {
            let marked = match pattern { 0=>false,1=>true,2=>i<64,3=>i>=64,4=>i%2==0,5=>i%3!=0,6=>i==0,_=>i==127 };
            sockets.get_mut(id).unwrap().marked = marked;
            model.push((id,marked));
        }
        let mut cursor=0;
        loop {
            let expected = model.iter().position(|(_,marked)|!*marked).map(|i|model.swap_remove(i).0);
            assert_eq!(sockets.take_unmarked_from(&mut cursor).map(|s|s.id()),expected);
            for (id,marked) in &model { assert_eq!(sockets.get(*id).unwrap().marked,*marked); }
            if expected.is_none() { break; }
        }
        assert!(sockets.take_unmarked_from(&mut cursor).is_none());
    }
}

#[test]
fn unrelated_syscalls_are_declined_without_guest_memory_access_or_signals() {
    let mut r = Runtime::new();
    let [socket, _] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    for number in [
        SYS_GETPID,
        SYS_GETUID,
        SYS_CLOCK_GETTIME,
        SYS_MMAP,
        SYS_CLOSE,
        SYS_POLL,
        SYS_PPOLL,
        SYS_SELECT,
        SYS_PSELECT6,
        SYS_EPOLL_WAIT,
        SYS_EPOLL_PWAIT,
        SYS_IOCTL,
        SYS_FCNTL,
        Word::MAX,
    ] {
        for fd in [socket as Word, 0, Word::MAX] {
            let context = LinuxSyscallContext {
                number,
                args: [fd, 0, 0, 0, 0, 0],
            };
            r.direct_input.set(0);
            r.output_requests.set(0);
            r.fd_lookups.set(0);
            assert_eq!(unix::dispatch(&mut r, 10, context), None);
            assert_eq!(unix::retry(&mut r, 10, context), None);
            assert_eq!(r.direct_input.get(), 0);
            assert_eq!(r.output_requests.get(), 0);
            assert_eq!(
                r.fd_lookups.get(),
                if option_env!("NANAMI_UNIX_DISPATCH_FILTER") != Some("0") { 0 } else { 2 },
            );
            assert!(r.signals.is_empty());
        }
    }
}

#[test]
fn unix_operations_leave_foreign_or_reused_descriptors_to_their_own_handlers() {
    let mut r = Runtime::new();
    let [socket, _] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    // Empty/foreign descriptors must fall through without touching guest pointers.
    let foreign = r
        .allocate_linux_file(
            10,
            LinuxFile {
                kind: LinuxFileKind::Posix,
                ..LinuxFile::EMPTY
            },
            0,
        )
        .unwrap();
    for number in [
        SYS_BIND,
        SYS_LISTEN,
        SYS_CONNECT,
        SYS_ACCEPT,
        SYS_ACCEPT4,
        SYS_SHUTDOWN,
        SYS_GETSOCKNAME,
        SYS_GETPEERNAME,
        SYS_SETSOCKOPT,
        SYS_GETSOCKOPT,
        SYS_READ,
        SYS_WRITE,
        SYS_READV,
        SYS_WRITEV,
        SYS_SENDTO,
        SYS_RECVFROM,
        SYS_SENDMSG,
        SYS_RECVMSG,
    ] {
        for fd in [foreign, Word::MAX] {
            let context = LinuxSyscallContext {
                number,
                args: [fd, 0, 0, 0, 0, 0],
            };
            assert_eq!(unix::dispatch(&mut r, 10, context), None);
        }
    }
    // Descriptor reuse is live state, never a cached classification.
    r.managed_process_mut(10).unwrap().files[socket as usize].kind = LinuxFileKind::Posix;
    assert_eq!(
        unix::retry(
            &mut r,
            10,
            LinuxSyscallContext {
                number: SYS_READ,
                args: [socket as Word, 0, 0, 0, 0, 0]
            }
        ),
        None
    );
}

#[test]
fn blocked_unix_reader_subscribes_to_data_and_last_close_state_changes() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    let mut out = [0xa5];
    assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Park);
    let wait = r.managed[0].readiness_wait.unwrap();
    assert_eq!(wait.sources, READY_UNIX | READY_UNIX_READ);
    r.readiness_changes = 0;
    assert_eq!(send(&mut r, a, b"x"), EmulationAction::Return(1));
    assert_eq!(r.readiness_changes, READY_UNIX_READ);
    assert_eq!(unix::retry(&mut r, 10, wait.context), Some(Ok(1)));
    assert_eq!(&out, b"x");
    r.clear_readiness_wait(10);
    out[0] = 0xa5;
    assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Park);
    let wait = r.managed[0].readiness_wait.unwrap();
    r.readiness_changes = 0;
    close_linux_fd(&mut r, 10, a as Word).unwrap();
    assert_ne!(r.readiness_changes & READY_UNIX, 0);
    assert_eq!(unix::retry(&mut r, 10, wait.context), Some(Ok(0)));
    assert_eq!(out, [0xa5]);
}

#[test]
fn parked_read_owns_the_original_description_after_fd_reuse_and_final_close() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    let [next_a, next_b] = pair(&mut r, 1);
    let mut out = [0xa5];
    assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Park);
    let wait = r.managed[0].readiness_wait.unwrap();
    let original = unix::file(wait.unix_io_resource, 0);
    assert_eq!(original.resource, r.linux_file(10, b as Word).unwrap().resource);
    close_linux_fd(&mut r, 10, b as Word).unwrap();
    assert!(r.unix_sockets.get(original.resource).is_some());
    r.managed[0].files[b as usize] = r.linux_file(10, next_b as Word).unwrap();
    assert_eq!(send(&mut r, a, b"O"), EmulationAction::Return(1));
    assert_eq!(send(&mut r, next_a, b"N"), EmulationAction::Return(1));
    r.fd_lookups.set(0);
    assert_eq!(unix::retry_file(&mut r, 10, wait.context, original), Some(Ok(1)));
    assert_eq!(r.fd_lookups.get(), 0);
    assert_eq!(&out, b"O");
    r.readiness_changes = 0;
    r.clear_readiness_wait(10);
    assert_eq!(r.readiness_changes, READY_UNIX_COLLECT);
    unix::collect(&mut r);
    assert!(r.unix_sockets.get(original.resource).is_none());
    assert_ne!(unix::readiness(&r, r.linux_file(10, a as Word).unwrap().resource).unwrap()
        & LINUX_POLLHUP, 0);
    assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(1));
    assert_eq!(&out, b"N");
}

#[test]
fn cancelling_a_retained_wait_avoids_gc_but_replacing_its_last_hold_requests_gc() {
    let mut r = Runtime::new();
    let [_, b] = pair(&mut r, 1);
    let mut out = [0xa5];
    assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Park);
    let mut wait = r.managed[0].readiness_wait.unwrap();
    r.readiness_changes = 0;
    assert!(r.clear_readiness_wait(10).is_some());
    assert_eq!(r.readiness_changes, 0);
    assert!(r.park_readiness_wait(10, wait));
    close_linux_fd(&mut r, 10, b as Word).unwrap();
    let original = wait.unix_io_resource;
    r.readiness_changes = 0;
    wait.unix_io_resource = 0;
    assert!(r.park_readiness_wait(10, wait));
    assert_eq!(r.readiness_changes, READY_UNIX_COLLECT);
    unix::collect(&mut r);
    assert!(r.unix_sockets.get(original).is_none());
    assert!(r.clear_readiness_wait(999).is_none());
    assert!(r.clear_readiness_wait_at(999).is_none());
}

#[test]
fn exited_tasks_do_not_keep_a_stale_unix_wait_root_alive() {
    let mut r = Runtime::new();
    let [_, b] = pair(&mut r, 1);
    let mut out = [0xa5];
    assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Park);
    let original = r.managed[0].readiness_wait.unwrap().unix_io_resource;
    close_linux_fd(&mut r, 10, b as Word).unwrap();
    assert!(r.unix_sockets.get(original).is_some());
    r.managed[0].exited = true;
    unix::collect(&mut r);
    assert!(r.unix_sockets.get(original).is_none());
}

#[test]
fn unix_payload_notifications_identify_receivers_and_only_stream_capacity_has_one_sender() {
    for kind in [1, 2, 5] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, kind | LINUX_SOCK_NONBLOCK);
        let sender = r.linux_file(10, a as Word).unwrap().resource;
        let receiver = r.linux_file(10, b as Word).unwrap().resource;
        r.unix_sockets.get_mut(receiver).unwrap().receive_limit = 8;
        r.readiness_changes = 0;
        assert_eq!(send(&mut r, a, b"12345678"), EmulationAction::Return(8));
        assert!(r.unix_wake_targets.matches(READY_UNIX_READ, receiver, true, false));
        assert!(!r.unix_wake_targets.matches(READY_UNIX_READ, receiver + 1, true, false));
        r.unix_wake_targets = UnixWakeTargets::default();
        r.readiness_changes = 0;
        let mut out = [0; 8];
        assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(8));
        assert_eq!(out, *b"12345678");
        assert_ne!(r.readiness_changes & READY_UNIX_WRITE, 0);
        assert!(r.unix_wake_targets.matches(READY_UNIX_WRITE, sender, false, true));
        assert_eq!(r.unix_wake_targets.matches(READY_UNIX_WRITE, sender + 1, false, true), kind != 1);
    }
}

#[test]
fn unix_one_way_channel_stays_quiet_until_data_arrives() {
    for kind in [LINUX_SOCK_STREAM, SOCK_SEQPACKET, LINUX_SOCK_DGRAM] {
        let mut r = Runtime::new();
        let [tx, rx] = pair(&mut r, kind | LINUX_SOCK_NONBLOCK);
        let id = r.linux_file(10, rx as Word).unwrap().resource;
        let read_interest = LINUX_POLLIN | LINUX_POLLERR | LINUX_POLLHUP | LINUX_POLLRDHUP;
        assert_eq!(call(&mut r, 10, SYS_SHUTDOWN, [tx as Word, 0, 0, 0, 0, 0]),
            EmulationAction::Return(0));
        assert_eq!(unix::readiness(&r, id).unwrap() & read_interest, 0);
        assert_eq!(call(&mut r, 10, SYS_SHUTDOWN, [rx as Word, 1, 0, 0, 0, 0]),
            EmulationAction::Return(0));
        assert_eq!(unix::readiness(&r, id).unwrap(), LINUX_POLLOUT | LINUX_POLLWRNORM);
        assert_eq!(send(&mut r, tx, b"x"), EmulationAction::Return(1));
        assert_eq!(unix::readiness(&r, id).unwrap() & read_interest, LINUX_POLLIN);
        let mut byte = [0];
        assert_eq!(receive(&mut r, rx, &mut byte), EmulationAction::Return(1));
        assert_eq!(byte, *b"x");
        assert_eq!(unix::readiness(&r, id).unwrap() & read_interest, 0);
        assert_eq!(call(&mut r, 10, SYS_SENDTO, [rx as Word, b"x".as_ptr() as Word, 1,
            MSG_NOSIGNAL, 0, 0]), EmulationAction::Return(-(EPIPE as isize)));
    }
}

#[test]
fn unix_poll_distinguishes_half_close_from_full_hangup() {
    let write = LINUX_POLLOUT | LINUX_POLLWRNORM;
    let read = LINUX_POLLIN | LINUX_POLLRDNORM | LINUX_POLLRDHUP;
    for kind in [LINUX_SOCK_STREAM, SOCK_SEQPACKET, LINUX_SOCK_DGRAM] {
        for how in 0..=3 {
            let mut r = Runtime::new();
            let [a, b] = pair(&mut r, kind | LINUX_SOCK_NONBLOCK);
            let peer = r.linux_file(10, b as Word).unwrap().resource;
            if how == 3 {
                close_linux_fd(&mut r, 10, a as Word).unwrap();
            } else {
                assert_eq!(call(&mut r, 10, SYS_SHUTDOWN, [a as Word, how, 0, 0, 0, 0]),
                    EmulationAction::Return(0));
            }
            let expected = if kind == LINUX_SOCK_DGRAM || how == 0 {
                write
            } else if how == 1 {
                write | read
            } else {
                write | read | LINUX_POLLHUP
            };
            assert_eq!(unix::readiness(&r, peer).unwrap(), expected, "kind={kind} how={how}");
            if kind != LINUX_SOCK_DGRAM && how < 2 {
                assert_eq!(call(&mut r, 10, SYS_SHUTDOWN, [b as Word, how, 0, 0, 0, 0]),
                    EmulationAction::Return(0));
                assert_eq!(unix::readiness(&r, peer).unwrap(), write | read | LINUX_POLLHUP);
            }
        }
    }
}

#[test]
fn disconnect_reports_are_per_endpoint_and_distinguish_eof_from_empty_io() {
    for (debug, trace) in [(false, false), (true, false), (false, true)] {
        let mut r = Runtime::new();
        r.managed[0].diagnostics_enabled = debug;
        r.managed[0].trace_enabled = trace;
        r.managed[0].tgid = 9;
        let [a, b] = pair(&mut r, LINUX_SOCK_STREAM | LINUX_SOCK_NONBLOCK);
        let id = r.linux_file(10, a as Word).unwrap().resource;
        let peer = r.linux_file(10, b as Word).unwrap().resource;
        assert_eq!(receive(&mut r, a, &mut []), EmulationAction::Return(0));
        assert_eq!(receive(&mut r, a, &mut [0]), EmulationAction::Return(-(EAGAIN as isize)));
        close_linux_fd(&mut r, 10, b as Word).unwrap();
        assert_eq!(receive(&mut r, a, &mut []), EmulationAction::Return(0));
        UNIX_LOG.with_borrow(|log| assert!(log.is_empty()));
        for _ in 0..2 {
            assert_eq!(receive(&mut r, a, &mut [0]), EmulationAction::Return(0));
            assert_eq!(call(&mut r, 10, SYS_SENDTO,
                [a as Word, b"x".as_ptr() as Word, 1, MSG_NOSIGNAL, 0, 0]),
                EmulationAction::Return(-(EPIPE as isize)));
        }
        assert!(r.signals.is_empty());
        UNIX_LOG.with_borrow_mut(|log| {
            if !trace && !diagnostics::verbose(&r.managed[0]) {
                assert!(log.is_empty());
                return;
            }
            assert_eq!(log.len(), 2);
            assert!(log[0].contains("event=EOF"));
            let last = log.last().unwrap();
            assert!(last.contains("pid=10 tgid=9 image=\"surf\""));
            assert!(last.contains(&format!("fd={a} socket={id} peer={peer} syscall={SYS_SENDTO} event=EPIPE")));
            log.clear();
        });
    }
}

#[test]
fn untraced_disconnect_leaves_the_first_verbose_report_available() {
    let mut r = Runtime::new();
    r.managed[0].image_name_len = 0;
    if diagnostics::verbose(&r.managed[0]) { return; } // Build traces every image.
    let [a, b] = pair(&mut r, LINUX_SOCK_STREAM);
    close_linux_fd(&mut r, 10, b as Word).unwrap();
    assert_eq!(receive(&mut r, a, &mut [0]), EmulationAction::Return(0));
    UNIX_LOG.with_borrow(|log| assert!(log.is_empty()));
    r.managed[0].diagnostics_enabled = true;
    for _ in 0..2 {
        assert_eq!(receive(&mut r, a, &mut [0]), EmulationAction::Return(0));
    }
    UNIX_LOG.with_borrow_mut(|log| {
        assert_eq!(log.len(), 1);
        assert!(log[0].contains("event=EOF"));
        log.clear();
    });
}

#[test]
fn unix_poll_reports_unread_peer_close_until_reset_is_consumed() {
    for kind in [LINUX_SOCK_STREAM, SOCK_SEQPACKET] {
        for via_option in [false, true] {
            let mut r = Runtime::new();
            r.managed[0].diagnostics_enabled = via_option;
            let [a, b] = pair(&mut r, kind | LINUX_SOCK_NONBLOCK);
            let id = r.linux_file(10, b as Word).unwrap().resource;
            assert_eq!(send(&mut r, b, b"pending"), EmulationAction::Return(7));
            close_linux_fd(&mut r, 10, a as Word).unwrap();
            let ready = unix::readiness(&r, id).unwrap();
            assert_eq!(ready & (LINUX_POLLERR | LINUX_POLLHUP), LINUX_POLLERR | LINUX_POLLHUP);
            if via_option {
                let mut error = 0i32;
                let mut len = 4u32;
                assert_eq!(call(&mut r, 10, SYS_GETSOCKOPT,
                    [b as Word, LINUX_SOL_SOCKET, 4, &mut error as *mut _ as Word,
                     &mut len as *mut _ as Word, 0]), EmulationAction::Return(0));
                assert_eq!(error, 104);
            } else {
                assert_eq!(receive(&mut r, b, &mut [0]), EmulationAction::Return(-104));
            }
            assert_eq!(unix::readiness(&r, id).unwrap(), ready & !LINUX_POLLERR);
            assert_eq!(receive(&mut r, b, &mut [0]), EmulationAction::Return(0));
            UNIX_LOG.with_borrow_mut(|log| {
                let number = if via_option { SYS_GETSOCKOPT } else { SYS_READ };
                if !diagnostics::verbose(&r.managed[0]) {
                    assert!(log.is_empty());
                    return;
                }
                assert_eq!(log.len(), 2);
                assert!(log[0].contains(&format!("syscall={number} event=ECONNRESET")));
                log.clear();
            });
        }
    }
}

#[test]
fn unix_seqpacket_send_consumes_reset_while_stream_send_keeps_it_pending() {
    for kind in [LINUX_SOCK_STREAM, SOCK_SEQPACKET] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, kind | LINUX_SOCK_NONBLOCK);
        let file = r.linux_file(10, b as Word).unwrap();
        assert_eq!(send(&mut r, b, b"pending"), EmulationAction::Return(7));
        close_linux_fd(&mut r, 10, a as Word).unwrap();
        let result = call(&mut r, 10, SYS_SENDTO, [b as Word, b"z".as_ptr() as Word, 1,
            MSG_NOSIGNAL, 0, 0]);
        let error = if kind == SOCK_SEQPACKET { 104 } else { EPIPE };
        assert_eq!(result, EmulationAction::Return(-(error as isize)));
        let ready = unix::readiness(&r, file.resource).unwrap();
        assert_eq!(ready & LINUX_POLLERR != 0, kind == LINUX_SOCK_STREAM);
    }
}

#[test]
fn quiet_stream_edges_publish_read_half_close_for_shutdown_and_last_peer_close() {
    use poll_objects::{Epoll, Object, Watch, EPOLL_EDGE};
    for how in [0, 1, 2, 3] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
        let watched = if how == 0 { a } else { b };
        let file = r.linux_file(10, watched as Word).unwrap();
        let id = r.poll_objects.insert(Object::Epoll(Epoll {
            watches: vec![Watch { fd: watched as Word, file, terminal: 0,
                events: EPOLL_EDGE | LINUX_POLLRDHUP as u32, data: 7,
                armed: true, pending: 0 }],
            cursor: 0, source_mask: core::cell::Cell::new(None),
        })).unwrap();
        assert_eq!(unix::readiness(&r, file.resource).unwrap() & LINUX_POLLRDHUP, 0);
        if how == 3 {
            close_linux_fd(&mut r, 10, a as Word).unwrap();
        } else {
            assert_eq!(call(&mut r, 10, SYS_SHUTDOWN, [a as Word, how, 0, 0, 0, 0]),
                EmulationAction::Return(0));
        }
        let watch = r.poll_objects.epoll_mut(id).unwrap().watches[0];
        assert_ne!(watch.pending & LINUX_POLLRDHUP as u32, 0, "how={how}");
        let ready = unix::readiness(&r, file.resource).unwrap();
        assert_ne!(ready & LINUX_POLLRDHUP, 0);
        if how < 2 { assert_eq!(ready & LINUX_POLLHUP, 0); }
        assert_ne!(r.readiness_changes & READY_UNIX, 0);
    }
}

#[test]
fn level_stream_traffic_does_not_walk_epoll_edge_lists() {
    use poll_objects::{Epoll, Object, Watch};
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let file = r.linux_file(10, b as Word).unwrap();
    r.poll_objects.insert(Object::Epoll(Epoll {
        watches: vec![Watch {
            fd: b as Word, file, terminal: 0, events: LINUX_POLLIN as u32,
            data: 9, armed: true, pending: 0,
        }],
        cursor: 0,
        source_mask: core::cell::Cell::new(None),
    })).unwrap();
    r.readiness_changes = 0;
    assert_eq!(send(&mut r, a, b"ab"), EmulationAction::Return(2));
    assert_ne!(r.readiness_changes & READY_UNIX_READ, 0);
    assert_ne!(unix::readiness(&r, file.resource).unwrap() & LINUX_POLLIN, 0);
    let mut data = [0; 2];
    assert_eq!(receive(&mut r, b, &mut data), EmulationAction::Return(2));
    assert_eq!(&data, b"ab");
    assert_eq!(r.poll_objects.edge_watch_visits, 0);
}

#[test]
fn stream_edges_skip_unrelated_watch_lists_but_preserve_collisions_and_close() {
    use poll_objects::{Epoll, EpollSources, Object, Watch, EPOLL_EDGE};
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let file = r.linux_file(10, b as Word).unwrap();
    let other = r.linux_file(10, a as Word).unwrap().resource;
    unix::note_edge_interest(&mut r, file.resource, LINUX_POLLRDNORM as u16);
    let mut interests = UnixWakeTargets::EMPTY;
    interests.note_read(file.resource);
    let id = r.poll_objects.insert(Object::Epoll(Epoll {
        watches: vec![Watch {
            fd: b as Word, file, terminal: 0, events: EPOLL_EDGE | LINUX_POLLRDNORM as u32,
            data: 7, armed: true, pending: 0,
        }],
        cursor: 0,
        source_mask: core::cell::Cell::new(Some(EpollSources {
            sources: READY_UNIX_READ, endpoints: interests.masks(),
        })),
    })).unwrap();

    assert!(!unix::notify_edge(&mut r, other, LINUX_POLLIN));
    assert!(!unix::notify_edge(&mut r, file.resource, LINUX_POLLOUT));
    assert_eq!(r.poll_objects.edge_watch_visits, 0);
    assert!(!unix::notify_edge(&mut r, file.resource + Word::BITS as Word, LINUX_POLLIN));
    assert_eq!(r.poll_objects.edge_watch_visits, 1);
    assert_eq!(r.poll_objects.epoll_mut(id).unwrap().watches[0].pending, 0);
    assert!(unix::notify_edge(&mut r, file.resource, LINUX_POLLIN));
    let epoll = r.poll_objects.epoll_mut(id).unwrap();
    assert_eq!(epoll.watches[0].pending, LINUX_POLLRDNORM as u32);

    epoll.watches[0].pending = 0;
    epoll.source_mask.set(None);
    assert!(!unix::notify_edge(&mut r, file.resource, LINUX_POLLOUT));
    assert_eq!(r.poll_objects.edge_watch_visits, 2);
    unix::note_edge_interest(&mut r, file.resource, LINUX_POLLWRNORM as u16);
    r.poll_objects.epoll_mut(id).unwrap().watches[0].events = EPOLL_EDGE | LINUX_POLLWRNORM as u32;
    assert!(unix::notify_edge(&mut r, file.resource, LINUX_POLLOUT));
    let epoll = r.poll_objects.epoll_mut(id).unwrap();
    assert_eq!(epoll.watches[0].pending, LINUX_POLLWRNORM as u32);
    interests = UnixWakeTargets::EMPTY;
    interests.note_write(Some(file.resource));
    epoll.source_mask.set(Some(EpollSources { sources: READY_UNIX_WRITE, endpoints: interests.masks() }));
    assert!(!unix::notify_edge(&mut r, file.resource, LINUX_POLLIN));
    assert_eq!(r.poll_objects.edge_watch_visits, 3);
    assert!(unix::notify_edge(&mut r, file.resource, LINUX_POLLHUP));
    assert_ne!(r.poll_objects.epoll_mut(id).unwrap().watches[0].pending & LINUX_POLLHUP as u32, 0);
}

#[test]
fn stream_edges_notify_new_appended_payload_but_not_partial_reads_and_signal_peer_close() {
    use poll_objects::{Epoll, Object, Watch, EPOLL_EDGE};
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let file = r.linux_file(10, b as Word).unwrap();
    let id = r
        .poll_objects
        .insert(Object::Epoll(Epoll {
            watches: vec![Watch {
                fd: b as Word,
                file,
                terminal: 0,
                events: EPOLL_EDGE | LINUX_POLLIN as u32,
                data: 7,
                armed: true,
                pending: 0,
            }],
            cursor: 0,
            source_mask: core::cell::Cell::new(None),
        }))
        .unwrap();
    assert!(unix::supports_edge(&r, file));
    unix::note_edge_interest(&mut r, file.resource, LINUX_POLLIN as u16);
    assert_eq!(send(&mut r, a, b"abc"), EmulationAction::Return(3));
    assert_eq!(r.poll_objects.epoll_mut(id).unwrap().watches[0].pending, 1);
    r.poll_objects.epoll_mut(id).unwrap().watches[0].pending = 0;
    let mut byte = [0];
    assert_eq!(receive(&mut r, b, &mut byte), EmulationAction::Return(1));
    assert_eq!(r.poll_objects.epoll_mut(id).unwrap().watches[0].pending, 0);
    r.readiness_changes = 0;
    assert_eq!(send(&mut r, a, b"def"), EmulationAction::Return(3));
    assert_eq!(r.poll_objects.epoll_mut(id).unwrap().watches[0].pending, 1);
    assert_ne!(r.readiness_changes & READY_UNIX_READ, 0);
    r.poll_objects.epoll_mut(id).unwrap().watches[0].pending = 0;
    close_linux_fd(&mut r, 10, a as Word).unwrap();
    assert_ne!(
        r.poll_objects.epoll_mut(id).unwrap().watches[0].pending & LINUX_POLLHUP as u32,
        0
    );
}
#[test]
fn queued_stream_sends_coalesce_readable_notifications_without_losing_bytes() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let receiver = r.linux_file(10, b as Word).unwrap().resource;
    r.readiness_changes = READY_PIPE;
    assert_eq!(send(&mut r, a, b"abc"), EmulationAction::Return(3));
    assert_eq!(r.readiness_changes, READY_PIPE | READY_UNIX_READ);
    r.readiness_changes = READY_PIPE;
    assert_eq!(send(&mut r, a, b"def"), EmulationAction::Return(3));
    assert_eq!(r.readiness_changes, READY_PIPE);
    assert_ne!(unix::readiness(&r, receiver).unwrap() & LINUX_POLLIN, 0);
    let mut first = [0; 3];
    assert_eq!(receive(&mut r, b, &mut first), EmulationAction::Return(3));
    assert_eq!(&first, b"abc");
    assert_eq!(r.readiness_changes, READY_PIPE);
    r.readiness_changes = 0;
    assert_eq!(send(&mut r, a, b"ghi"), EmulationAction::Return(3));
    assert_eq!(r.readiness_changes, 0);
    let mut rest = [0; 6];
    assert_eq!(receive(&mut r, b, &mut rest), EmulationAction::Return(6));
    assert_eq!(&rest, b"defghi");
    assert_eq!(unix::readiness(&r, receiver).unwrap() & LINUX_POLLIN, 0);
    r.readiness_changes = 0;
    assert_eq!(send(&mut r, a, b"new"), EmulationAction::Return(3));
    assert_eq!(r.readiness_changes, READY_UNIX_READ);
}

#[test]
fn zero_length_records_notify_by_packet_presence_not_queued_bytes() {
    for kind in [2, 5] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, kind | LINUX_SOCK_NONBLOCK);
        let receiver = r.linux_file(10, b as Word).unwrap().resource;
        r.readiness_changes = 0;
        assert_eq!(send(&mut r, a, b""), EmulationAction::Return(0));
        assert_eq!(r.readiness_changes, READY_UNIX_READ);
        assert_eq!(r.unix_sockets.get(receiver).unwrap().queued_bytes, 0);
        assert_ne!(unix::readiness(&r, receiver).unwrap() & LINUX_POLLIN, 0);
        r.readiness_changes = 0;
        assert_eq!(send(&mut r, a, b""), EmulationAction::Return(0));
        assert_eq!(r.readiness_changes, 0);
        let mut out = [0; 1];
        assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(0));
        assert_ne!(r.readiness_changes & READY_UNIX_WRITE, 0);
        assert_ne!(unix::readiness(&r, receiver).unwrap() & LINUX_POLLIN, 0);
        assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(0));
        assert_eq!(unix::readiness(&r, receiver).unwrap() & LINUX_POLLIN, 0);
        r.readiness_changes = 0;
        assert_eq!(send(&mut r, a, b""), EmulationAction::Return(0));
        assert_eq!(r.readiness_changes, READY_UNIX_READ);
    }
}

#[test]
fn record_capacity_release_notifies_a_writer_even_if_pollout_was_already_set() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 5);
    let receiver = r.linux_file(10, b as Word).unwrap().resource;
    let sender = r.linux_file(10, a as Word).unwrap().resource;
    r.unix_sockets.get_mut(receiver).unwrap().receive_limit = 16;
    assert_eq!(send(&mut r, a, &[1; 12]), EmulationAction::Return(12));
    assert_ne!(unix::readiness(&r, sender).unwrap() & LINUX_POLLOUT, 0);
    let pending = [2; 8];
    assert_eq!(send(&mut r, a, &pending), EmulationAction::Park);
    let context = r.managed[0].readiness_wait.unwrap().context;
    r.readiness_changes = 0;
    let mut out = [0; 4];
    assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(4));
    assert_ne!(r.readiness_changes & READY_UNIX_WRITE, 0);
    assert_eq!(unix::retry(&mut r, 10, context), Some(Ok(8)));
    let mut rest = [0; 8];
    assert_eq!(receive(&mut r, b, &mut rest), EmulationAction::Return(8));
    assert_eq!(rest, pending);
}

#[test]
fn send_burst_has_one_readability_transition_and_preserves_every_packet() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let mut notifications = 0;
    for sequence in 0..128u64 {
        r.readiness_changes = 0;
        assert_eq!(
            send(&mut r, a, &sequence.to_ne_bytes()),
            EmulationAction::Return(8)
        );
        notifications += usize::from(r.readiness_changes & READY_UNIX_READ != 0);
    }
    assert_eq!(notifications, 1);
    let mut bytes = [0; 128 * 8];
    assert_eq!(
        receive(&mut r, b, &mut bytes),
        EmulationAction::Return(bytes.len() as isize)
    );
    for (sequence, record) in bytes.chunks_exact(8).enumerate() {
        assert_eq!(record, (sequence as u64).to_ne_bytes());
    }
}

#[test]
fn small_stream_receive_cycles_preserve_writability_without_capacity_pressure() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let sender = r.linux_file(10, a as Word).unwrap().resource;
    let mut notifications = 0;
    for sequence in 0..128u64 {
        assert_eq!(send(&mut r, a, &sequence.to_ne_bytes()), EmulationAction::Return(8));
        assert_ne!(unix::readiness(&r, sender).unwrap() & LINUX_POLLOUT, 0);
        r.readiness_changes = READY_PIPE;
        let mut out = [0u8; 8];
        assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(8));
        assert_eq!(out, sequence.to_ne_bytes());
        assert_ne!(r.readiness_changes & READY_PIPE, 0);
        notifications += usize::from(r.readiness_changes & READY_UNIX_WRITE != 0);
        assert_ne!(unix::readiness(&r, sender).unwrap() & LINUX_POLLOUT, 0);
    }
    println!("unpressured-stream write-notifications={notifications}");
}

#[test]
fn stream_receive_wakes_writers_at_either_byte_limit_and_packet_limit() {
    for (send_limit, receive_limit) in [(8, 64), (64, 8)] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, 1);
        let sender = r.linux_file(10, a as Word).unwrap().resource;
        let receiver = r.linux_file(10, b as Word).unwrap().resource;
        r.unix_sockets.get_mut(sender).unwrap().send_limit = send_limit;
        r.unix_sockets.get_mut(receiver).unwrap().receive_limit = receive_limit;
        assert_eq!(send(&mut r, a, &[1; 8]), EmulationAction::Return(8));
        assert_eq!(send(&mut r, a, b"x"), EmulationAction::Park);
        let context = r.managed[0].readiness_wait.unwrap().context;
        r.readiness_changes = 0;
        assert_eq!(receive(&mut r, b, &mut [0; 1]), EmulationAction::Return(1));
        assert_ne!(r.readiness_changes & READY_UNIX_WRITE, 0);
        assert_eq!(unix::retry(&mut r, 10, context), Some(Ok(1)));
    }
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    let receiver = r.linux_file(10, b as Word).unwrap().resource;
    let socket = r.unix_sockets.get_mut(receiver).unwrap();
    for _ in 0..unix_sockets::QUEUE_MESSAGES {
        socket.packets.push_back(unix_sockets::Packet {
            sender: Default::default(),
            data: vec![1], offset: 0, rights: Vec::new(), source: unix_sockets::Address::UNNAMED,
        });
    }
    socket.queued_bytes = unix_sockets::QUEUE_MESSAGES;
    assert_eq!(send(&mut r, a, b"x"), EmulationAction::Park);
    let context = r.managed[0].readiness_wait.unwrap().context;
    r.readiness_changes = 0;
    assert_eq!(receive(&mut r, b, &mut [0; 1]), EmulationAction::Return(1));
    assert_ne!(r.readiness_changes & READY_UNIX_WRITE, 0);
    assert_eq!(unix::retry(&mut r, 10, context), Some(Ok(1)));
}

#[test]
fn small_payload_large_receive_buffer_avoids_full_capacity_allocation_and_staging() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    assert_eq!(r.direct_output.replace(0), 1, "socketpair should copy the two FDs directly");
    assert_eq!(send(&mut r, a, b"eight123"), EmulationAction::Return(8));
    assert_eq!(r.direct_input.get(), 1);
    let socket = r.linux_file(10, b as Word).unwrap().resource;
    let source = r.unix_sockets.get(socket).unwrap().packets[0].data.as_ptr() as Word;
    let mut out = vec![0; 65536];
    MAX_ALLOCATION.with(|max| max.set(Some(0)));
    let result = receive(&mut r, b, &mut out);
    let largest = MAX_ALLOCATION.with(|max| max.replace(None).unwrap());
    assert_eq!(result, EmulationAction::Return(8));
    assert_eq!(&out[..8], b"eight123");
    assert_eq!(
        largest, 0,
        "single-packet receive should borrow the queued bytes without allocating"
    );
    assert_eq!(r.direct_output.get(), 1);
    assert_eq!(r.last_output_source.get(), source);
}

#[test]
fn peek_copy_fault_and_partial_receive_preserve_independent_queued_payloads() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let [c, d] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let mut output = [0; 32];
    assert_eq!(send(&mut r, a, &[0x73; 32]), EmulationAction::Return(32));
    assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(32));
    assert_eq!(send(&mut r, a, b"abcdefgh"), EmulationAction::Return(8));
    let socket = r.linux_file(10, b as Word).unwrap().resource;
    let address = r.unix_sockets.get(socket).unwrap().packets[0].data.as_ptr();
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_RECVFROM,
            [b as Word, output.as_mut_ptr() as Word, 8, MSG_PEEK, 0, 0]
        ),
        EmulationAction::Return(8)
    );
    r.bad_write = output.as_mut_ptr() as Word;
    assert_eq!(
        receive(&mut r, b, &mut output),
        EmulationAction::Return(-(EFAULT as isize))
    );
    let packet = &r.unix_sockets.get(socket).unwrap().packets[0];
    assert_eq!(packet.data.as_ptr(), address);
    assert_eq!(
        (packet.offset, packet.data.as_slice()),
        (0, b"abcdefgh".as_slice())
    );
    assert_eq!(send(&mut r, c, b"other"), EmulationAction::Return(5));
    let other = r.linux_file(10, d as Word).unwrap().resource;
    assert_ne!(
        r.unix_sockets.get(other).unwrap().packets[0].data.as_ptr(),
        address
    );
    r.bad_write = Word::MAX;
    assert_eq!(
        receive(&mut r, b, &mut output[..3]),
        EmulationAction::Return(3)
    );
    assert_eq!(&output[..3], b"abc");
    let packet = &r.unix_sockets.get(socket).unwrap().packets[0];
    assert_eq!((packet.offset, packet.data.as_ptr()), (3, address));
    assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(5));
    assert_eq!(&output[..5], b"defgh");
    assert_eq!(r.unix_sockets.get(socket).unwrap().queued_bytes, 0);
    assert_eq!(receive(&mut r, d, &mut output), EmulationAction::Return(5));
    assert_eq!(&output[..5], b"other");
}

#[test]
fn short_payload_lengths_and_following_bytes_remain_exact_after_prior_transfers() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    for len in [64, 1, 63, 8, 512, 3, 4096, 15] {
        let input = vec![len as u8; len];
        assert_eq!(
            send(&mut r, a, &input),
            EmulationAction::Return(len as isize)
        );
        let socket = r.linux_file(10, b as Word).unwrap().resource;
        assert_eq!(r.unix_sockets.get(socket).unwrap().queued_bytes, len);
        let mut output = vec![0xa5; len + 17];
        assert_eq!(
            receive(&mut r, b, &mut output),
            EmulationAction::Return(len as isize)
        );
        assert_eq!(&output[..len], input.as_slice());
        assert!(output[len..].iter().all(|&byte| byte == 0xa5));
        assert_eq!(r.unix_sockets.get(socket).unwrap().queued_bytes, 0);
    }
}

#[test]
fn vector_payload_batches_owned_chunks_without_allocation_and_keeps_alias_order() {
    for count in 2..=5 {
        for alias in [false, true] {
            let mut r = Runtime::new(); let [a, b] = pair(&mut r, 1);
            let payload: Vec<u8> = (1..=count * 3).map(|n| n as u8).collect();
            assert_eq!(send(&mut r, a, &payload), EmulationAction::Return(payload.len() as isize));
            let mut output = vec![0xabu8; count * 3 + 16]; let base = output.as_mut_ptr() as Word + 8;
            let mut iov = vec![Iov { pointer: 0, len: 0 }];
            for i in 0..count { iov.push(Iov { pointer: base + i * if alias { 2 } else { 3 }, len: 3 }); }
            let before = r.output_requests.get(); MAX_ALLOCATION.with(|n| n.set(Some(0)));
            let result = call(&mut r, 10, SYS_READV, [b as Word, iov.as_ptr() as Word, iov.len(), 0, 0, 0]);
            let largest = MAX_ALLOCATION.with(|n| n.replace(None).unwrap());
            assert_eq!(result, EmulationAction::Return(payload.len() as isize)); assert_eq!(largest, 0);
            assert_eq!(r.output_requests.get() - before, if count <= 4 { 1 } else { count });
            let mut expected = vec![0xabu8; output.len()];
            for i in 0..count { let start = 8 + i * if alias { 2 } else { 3 }; expected[start..start + 3].copy_from_slice(&payload[i * 3..i * 3 + 3]); }
            assert_eq!(output, expected);
        }
    }
}

#[test]
fn vector_payload_fault_at_each_field_keeps_prefix_and_entire_queue_for_retry() {
    for failed in 0..4 {
        let mut r = Runtime::new(); let [a, b] = pair(&mut r, 1);
        let payload = *b"abcdefghijkl";
        assert_eq!(send(&mut r, a, &payload), EmulationAction::Return(12));
        let id = r.linux_file(10, b as Word).unwrap().resource;
        let mut output = [0u8; 12]; let base = output.as_mut_ptr() as Word;
        let iov = core::array::from_fn::<_, 4, _>(|i| Iov { pointer: base + i * 3, len: 3 });
        r.bad_write = base + failed * 3 + 1;
        assert_eq!(call(&mut r, 10, SYS_READV, [b as Word, iov.as_ptr() as Word, 4, 0, 0, 0]), EmulationAction::Return(-(EFAULT as isize)));
        assert_eq!(&output[..failed * 3], &payload[..failed * 3]); assert!(output[failed * 3..].iter().all(|b| *b == 0));
        let socket = r.unix_sockets.get(id).unwrap(); assert_eq!(socket.queued_bytes, 12); assert_eq!(socket.packets[0].offset, 0);
        r.bad_write = Word::MAX;
        assert_eq!(call(&mut r, 10, SYS_READV, [b as Word, iov.as_ptr() as Word, 4, 0, 0, 0]), EmulationAction::Return(12));
        assert_eq!(output, payload); assert_eq!(r.unix_sockets.get(id).unwrap().queued_bytes, 0);
    }
}

#[test]
fn vector_payload_retains_large_iovec_chunk_fault_prefix() {
    let mut r = Runtime::new(); let [a, b] = pair(&mut r, 1);
    let payload = [7u8; 96]; assert_eq!(send(&mut r, a, &payload), EmulationAction::Return(96));
    let mut output = [0u8; 96]; let base = output.as_mut_ptr() as Word;
    let iov = [Iov { pointer: base, len: 80 }, Iov { pointer: base + 80, len: 16 }];
    r.posix_scratch_size = 64; r.bad_write = base + 70;
    assert_eq!(call(&mut r, 10, SYS_READV, [b as Word, iov.as_ptr() as Word, 2, 0, 0, 0]), EmulationAction::Return(-(EFAULT as isize)));
    assert_eq!(&output[..64], &[7u8; 64]); assert_eq!(&output[64..], &[0u8; 32]);
}

#[test]
fn borrowed_payload_survives_partial_reads_and_a_later_iovec_copy_fault() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    assert_eq!(send(&mut r, a, b"abcdef"), EmulationAction::Return(6));
    let mut prefix = [0; 2];
    assert_eq!(receive(&mut r, b, &mut prefix), EmulationAction::Return(2));
    assert_eq!(&prefix, b"ab");
    let socket = r.linux_file(10, b as Word).unwrap().resource;
    let source = r.unix_sockets.get(socket).unwrap().packets[0].data.as_ptr() as Word;
    let mut first = [0; 1];
    let mut rest = [0; 8];
    let iov = [
        Iov {
            pointer: first.as_mut_ptr() as Word,
            len: first.len(),
        },
        Iov {
            pointer: rest.as_mut_ptr() as Word,
            len: rest.len(),
        },
    ];
    r.bad_write = rest.as_mut_ptr() as Word;
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_READV,
            [b as Word, iov.as_ptr() as Word, 2, 0, 0, 0]
        ),
        EmulationAction::Return(-(EFAULT as isize))
    );
    assert_eq!(first, *b"c");
    let queued = r.unix_sockets.get(socket).unwrap();
    assert_eq!((queued.queued_bytes, queued.packets[0].offset), (4, 2));
    r.bad_write = Word::MAX;
    let before = r.direct_output.get();
    MAX_ALLOCATION.with(|max| max.set(Some(0)));
    let result = call(
        &mut r,
        10,
        SYS_READV,
        [b as Word, iov.as_ptr() as Word, 2, 0, 0, 0],
    );
    let largest = MAX_ALLOCATION.with(|max| max.replace(None).unwrap());
    assert_eq!(result, EmulationAction::Return(4));
    assert_eq!(largest, 0);
    assert_eq!(first, *b"c");
    assert_eq!(&rest[..3], b"def");
    assert_eq!(r.direct_output.get() - before, 2);
    assert_eq!(r.last_output_source.get(), source + 3);
    assert_eq!(r.unix_sockets.get(socket).unwrap().queued_bytes, 0);
}

#[test]
fn fionread_counts_remaining_stream_bytes_and_respects_record_boundaries() {
    let mut r = Runtime::new();
    for (kind, queued, after_short_read) in [
        (LINUX_SOCK_STREAM, 8, 6),
        (LINUX_SOCK_DGRAM, 5, 3),
        (SOCK_SEQPACKET, 8, 3),
    ] {
        let [a, b] = pair(&mut r, kind);
        let id = r.linux_file(10, b as Word).unwrap().resource;
        assert_eq!(inq_len(&r, id), Ok(0));
        assert_eq!(send(&mut r, a, b"abcde"), EmulationAction::Return(5));
        assert_eq!(send(&mut r, a, b"xyz"), EmulationAction::Return(3));
        assert_eq!(inq_len(&r, id), Ok(queued));
        let mut first = [0; 2];
        assert_eq!(receive(&mut r, b, &mut first), EmulationAction::Return(2));
        assert_eq!(&first, b"ab");
        assert_eq!(inq_len(&r, id), Ok(after_short_read));
        let mut rest = [0; 8];
        assert_eq!(value(receive(&mut r, b, &mut rest)), after_short_read as Word);
        assert_eq!(inq_len(&r, id), Ok(0));
    }
}

#[test]
fn stream_pair_coalesces_writes_supports_short_reads_and_half_close() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    assert_eq!(
        receive(&mut r, b, &mut [0; 4]),
        EmulationAction::Return(-(EAGAIN as isize))
    );
    assert_eq!(send(&mut r, a, b"ab"), EmulationAction::Return(2));
    assert_eq!(send(&mut r, a, b"cde"), EmulationAction::Return(3));
    let mut out = [0; 3];
    let before = r.output_requests.get();
    assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(3));
    assert_eq!(&out, b"abc");
    assert_eq!(
        r.output_requests.get() - before,
        1,
        "coalescing must not add copyout calls"
    );
    assert_eq!(
        call(&mut r, 10, SYS_SHUTDOWN, [a as Word, 1, 0, 0, 0, 0]),
        EmulationAction::Return(0)
    );
    assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(2));
    assert_eq!(&out[..2], b"de");
    assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(0));
    assert_eq!(send(&mut r, b, b"x"), EmulationAction::Return(1));
    assert_eq!(
        send(&mut r, a, b"x"),
        EmulationAction::Return(-(EPIPE as isize))
    );
    assert_eq!(r.signals, [10]);
}

#[test]
fn records_preserve_boundaries_and_zero_length_datagrams() {
    for kind in [2, 5] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, kind | LINUX_SOCK_NONBLOCK);
        assert_eq!(send(&mut r, a, b"abcdef"), EmulationAction::Return(6));
        assert_eq!(send(&mut r, a, b"xy"), EmulationAction::Return(2));
        let mut out = [0; 3];
        assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(3));
        assert_eq!(&out, b"abc");
        assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(2));
        assert_eq!(&out[..2], b"xy");
        assert_eq!(send(&mut r, a, b""), EmulationAction::Return(0));
        assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(0));
    }
}

#[repr(C)]
struct Iov {
    pointer: Word,
    len: Word,
}
#[repr(C)]
struct Header {
    name: Word,
    name_len: u32,
    pad: u32,
    iov: Word,
    count: Word,
    control: Word,
    control_len: Word,
    flags: u32,
    tail: u32,
}
fn header(iov: &mut [Iov], control: &mut [u8]) -> Header {
    Header {
        name: 0,
        name_len: 0,
        pad: 0,
        iov: iov.as_mut_ptr() as Word,
        count: iov.len(),
        control: control.as_mut_ptr() as Word,
        control_len: control.len(),
        flags: 0,
        tail: 0,
    }
}
#[test]
fn dbus_credentials_authentication_accepts_only_the_actual_sender_identity() {
    for (uid, gid) in [(0, 0), (70001, 70002)] {
        check_sender_identity(uid, gid);
    }
}

fn check_sender_identity(uid: u32, gid: u32) {
    let mut r = Runtime::new();
    r.managed_process_mut(10).unwrap().rootfs.credentials = nanami_uapi::vfs::PathCredentials { uid, gid };
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let mut control = [0u8; 32];
    control[..8].copy_from_slice(&28u64.to_ne_bytes());
    control[8..12].copy_from_slice(&1u32.to_ne_bytes());
    control[12..16].copy_from_slice(&2u32.to_ne_bytes());
    let byte = [0u8];
    let mut iov = [Iov {
        pointer: byte.as_ptr() as Word,
        len: 1,
    }];
    for (identity, expected) in [
        ([11u32, uid, gid], -EPERM as isize),
        ([10, uid ^ 1, gid], -EPERM as isize),
        ([10, uid, gid ^ 1], -EPERM as isize),
        ([10, uid, gid], 1),
    ] {
        for (index, value) in identity.iter().enumerate() {
            control[16 + index * 4..20 + index * 4].copy_from_slice(&value.to_ne_bytes());
        }
        let mut msg = header(&mut iov, &mut control);
        assert_eq!(
            call(
                &mut r,
                10,
                SYS_SENDMSG,
                [a as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0]
            ),
            EmulationAction::Return(expected)
        );
    }
    let mut out = [1];
    assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(1));
    assert_eq!(out, [0]);
    assert_eq!(
        receive(&mut r, b, &mut out),
        EmulationAction::Return(-(EAGAIN as isize))
    );
}
fn send_rights(r: &mut Runtime, socket: i32, fds: &[i32], bytes: &[u8]) -> EmulationAction {
    let mut control = vec![0; (16 + fds.len() * 4 + 7) & !7];
    control[..8].copy_from_slice(&((16 + fds.len() * 4) as u64).to_ne_bytes());
    control[8..12].copy_from_slice(&1u32.to_ne_bytes());
    control[12..16].copy_from_slice(&1u32.to_ne_bytes());
    for (index, fd) in fds.iter().enumerate() {
        control[16 + index * 4..20 + index * 4].copy_from_slice(&fd.to_ne_bytes());
    }
    let mut iov = [Iov {
        pointer: bytes.as_ptr() as Word,
        len: bytes.len(),
    }];
    let mut msg = header(&mut iov, &mut control);
    call(
        r,
        10,
        SYS_SENDMSG,
        [socket as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0],
    )
}
fn addr(bytes: &[u8]) -> Vec<u8> {
    [vec![1, 0], bytes.to_vec()].concat()
}
#[test]
fn seqpacket_accepts_linux_scm_max_fd_with_aligned_credentials() {
    let mut r = Runtime::new();
    let [tx, rx] = pair(&mut r, SOCK_SEQPACKET | LINUX_SOCK_NONBLOCK);
    enable_passcred(&mut r, rx);
    let event = eventfd::create(&mut r, 10, 1, 0).unwrap();
    let original = r.linux_file(10, event).unwrap().resource;
    assert_eq!(send_rights(&mut r, tx, &[event as i32; 254], b"x"),
        EmulationAction::Return(-(EINVAL as isize)));
    assert_eq!(send_rights(&mut r, tx, &[event as i32; 253], b"y"),
        EmulationAction::Return(1));
    close_linux_fd(&mut r, 10, event).unwrap();
    let mut out = [0u8; 1];
    let mut iov = [Iov { pointer: out.as_mut_ptr() as Word, len: 1 }];
    let mut control = [0xffu8; 1065];
    let mut msg = header(&mut iov, &mut control[..1064]);
    assert_eq!(call(&mut r, 10, SYS_RECVMSG,
        [rx as Word, &mut msg as *mut _ as Word, MSG_CMSG_CLOEXEC, 0, 0, 0]),
        EmulationAction::Return(1));
    assert_eq!(out, *b"y");
    assert_eq!(msg.control_len, 1064);
    assert_eq!(msg.flags & MSG_CTRUNC as u32, 0);
    assert_eq!(&control[32..40], &1028u64.to_ne_bytes());
    assert_eq!(&control[1060..], &[0, 0, 0, 0, 0xff]);
    for value in control[48..1060].chunks_exact(4) {
        let fd = u32::from_ne_bytes(value.try_into().unwrap()) as Word;
        let file = r.linux_file(10, fd).unwrap();
        assert_eq!(file.resource, original);
        assert_ne!(file.flags & LINUX_FD_CLOEXEC, 0);
        close_linux_fd(&mut r, 10, fd).unwrap();
    }
    assert!(r.poll_objects.get(original).is_none());
}

#[test]
fn seqpacket_recvmsg_ignores_nosignal_on_nonblocking_reads() {
    let mut r = Runtime::new();
    let [tx, rx] = pair(&mut r, SOCK_SEQPACKET | LINUX_SOCK_NONBLOCK);
    let mut out = [0u8; 1];
    let mut iov = [Iov { pointer: out.as_mut_ptr() as Word, len: 1 }];
    let mut msg = header(&mut iov, &mut []);
    let args = [rx as Word, &mut msg as *mut _ as Word, MSG_NOSIGNAL, 0, 0, 0];
    assert_eq!(call(&mut r, 10, SYS_RECVMSG, args), EmulationAction::Return(-(EAGAIN as isize)));
    assert_eq!(send(&mut r, tx, b"z"), EmulationAction::Return(1));
    assert_eq!(call(&mut r, 10, SYS_RECVMSG, args), EmulationAction::Return(1));
    assert_eq!(out, *b"z");
    assert_eq!(msg.flags, 0);
}

#[test]
fn pidfd_rights_survive_sender_close_and_keep_the_same_process_reference() {
    let mut runtime = Runtime::new();
    let [sender, receiver] = pair(&mut runtime, 1);
    let fd = eventfd::allocate(&mut runtime, 10, LinuxFileKind::PidFd,
        poll_objects::Object::PidFd(poll_objects::PidFd {
            pid: 123, exited: false, reaped: false, nonblocking: false,
        }), 0).unwrap();
    let id = runtime.linux_file(10, fd).unwrap().resource;
    assert_eq!(send_rights(&mut runtime, sender, &[fd as i32], b"p"), EmulationAction::Return(1));
    close_linux_fd(&mut runtime, 10, fd).unwrap();
    assert!(runtime.poll_objects.get(id).is_some());
    let mut payload = [0; 1];
    let mut control = [0; 24];
    let mut iov = [Iov { pointer: payload.as_mut_ptr() as Word, len: payload.len() }];
    let mut message = header(&mut iov, &mut control);
    assert_eq!(call(&mut runtime, 10, SYS_RECVMSG,
        [receiver as Word, &mut message as *mut _ as Word, MSG_CMSG_CLOEXEC, 0, 0, 0]),
        EmulationAction::Return(1));
    let received = i32::from_ne_bytes(control[16..20].try_into().unwrap()) as Word;
    let file = runtime.linux_file(10, received).unwrap();
    assert_eq!((file.kind, file.resource, file.flags & LINUX_FD_CLOEXEC),
        (LinuxFileKind::PidFd, id, LINUX_FD_CLOEXEC));
    assert!(matches!(runtime.poll_objects.get(id), Some(poll_objects::Object::PidFd(reference)) if reference.pid == 123));
    close_linux_fd(&mut runtime, 10, received).unwrap();
    assert!(runtime.poll_objects.get(id).is_none());
}
#[test]
fn dri3_can_transfer_only_render_nodes_and_retains_the_open_description() {
    use poll_objects::{drm::Device, virtgpu::Render, Object};
    let mut r = Runtime::new();
    let [tx, rx] = pair(&mut r, 1);
    for master in [false, true] {
        let card = eventfd::allocate(&mut r, 10, LinuxFileKind::Drm, Object::Drm(Device::new(10, master)), 0).unwrap();
        assert_eq!(send_rights(&mut r, tx, &[card as i32], b"x"),
            EmulationAction::Return(-(EOPNOTSUPP as isize)));
        close_linux_fd(&mut r, 10, card).unwrap();
    }
    let mut render = Device::new(10, false);
    render.render = Some(Box::new(Render {
        driver: None,
        broker: Default::default(),
        context: 0,
        rings: 0,
        resources: Default::default(),
        lost: Default::default(),
    }));
    let fd = eventfd::allocate(&mut r, 10, LinuxFileKind::Drm, Object::Drm(render), 0).unwrap();
    let id = r.linux_file(10, fd).unwrap().resource;
    assert_eq!(send_rights(&mut r, tx, &[fd as i32], b"r"), EmulationAction::Return(1));
    close_linux_fd(&mut r, 10, fd).unwrap();
    let mut payload = [0; 1];
    let mut control = [0; 24];
    let mut iov = [Iov { pointer: payload.as_mut_ptr() as Word, len: payload.len() }];
    let mut message = header(&mut iov, &mut control);
    assert_eq!(call(&mut r, 10, SYS_RECVMSG,
        [rx as Word, &mut message as *mut _ as Word, MSG_CMSG_CLOEXEC, 0, 0, 0]),
        EmulationAction::Return(1));
    assert_eq!(payload, *b"r");
    let received = i32::from_ne_bytes(control[16..20].try_into().unwrap()) as Word;
    let file = r.linux_file(10, received).unwrap();
    assert_eq!((file.kind, file.resource, file.flags & LINUX_FD_CLOEXEC),
        (LinuxFileKind::Drm, id, LINUX_FD_CLOEXEC));
    assert!(matches!(r.poll_objects.get(id), Some(Object::Drm(device)) if device.render.is_some()));
    close_linux_fd(&mut r, 10, received).unwrap();
    assert!(r.poll_objects.get(id).is_none());
}
#[test]
fn dma_buf_rights_retain_the_export_window_across_sender_close() {
    let mut runtime = Runtime::new();
    let [sender, receiver] = pair(&mut runtime, 1);
    let fd = eventfd::allocate(&mut runtime, 10, LinuxFileKind::DmaBuf,
        poll_objects::Object::DmaBuf(poll_objects::DmaBuf {
            memory: 123, offset: 4096, bytes: 8192, writable: true,
        }), 0).unwrap();
    let id = runtime.linux_file(10, fd).unwrap().resource;
    assert_eq!(send_rights(&mut runtime, sender, &[fd as i32], b"p"), EmulationAction::Return(1));
    close_linux_fd(&mut runtime, 10, fd).unwrap();
    assert!(runtime.poll_objects.get(id).is_some());
    let mut payload = [0; 1];
    let mut control = [0; 24];
    let mut iov = [Iov { pointer: payload.as_mut_ptr() as Word, len: payload.len() }];
    let mut message = header(&mut iov, &mut control);
    assert_eq!(call(&mut runtime, 10, SYS_RECVMSG,
        [receiver as Word, &mut message as *mut _ as Word, MSG_CMSG_CLOEXEC, 0, 0, 0]),
        EmulationAction::Return(1));
    let received = i32::from_ne_bytes(control[16..20].try_into().unwrap()) as Word;
    let file = runtime.linux_file(10, received).unwrap();
    assert_eq!((file.kind, file.resource, file.flags & LINUX_FD_CLOEXEC),
        (LinuxFileKind::DmaBuf, id, LINUX_FD_CLOEXEC));
    assert!(matches!(runtime.poll_objects.get(id), Some(poll_objects::Object::DmaBuf(reference)) if (reference.memory, reference.offset, reference.bytes) == (123, 4096, 8192)));
    close_linux_fd(&mut runtime, 10, received).unwrap();
    assert!(runtime.poll_objects.get(id).is_none());
}
#[test]
fn stateless_null_and_zero_devices_are_transferable_but_process_relative_views_are_not() {
    for node in [4, 5, 13] {
        let mut runtime = Runtime::new();
        let [sender, _receiver] = pair(&mut runtime, 1);
        let fd = runtime.allocate_linux_file(10, LinuxFile {
            kind: LinuxFileKind::VirtualFile, resource: node, ..LinuxFile::EMPTY
        }, 0).unwrap();
        let expected = if node == 13 { -(EOPNOTSUPP as isize) } else { 1 };
        assert_eq!(send_rights(&mut runtime, sender, &[fd as i32], b"x"), EmulationAction::Return(expected));
    }
}
#[test]
fn proc_sample_rights_require_a_bound_visible_pid_and_keep_the_target() {
    let mut r = Runtime::new();
    let [sender, receiver] = pair(&mut r, 1);
    let mut open = |pid: Word, node: VirtualNode| {
        r.allocate_linux_file(10, LinuxFile {
            kind: LinuxFileKind::VirtualFile,
            resource: (pid << 32) | node.id(),
            ..LinuxFile::EMPTY
        }, 0).unwrap() as i32
    };
    let files = [open(20, VirtualNode::ProcStatm), open(20, VirtualNode::ProcStatus)];
    let invalid = [
        open(0, VirtualNode::ProcStatm), open(0, VirtualNode::ProcStatus),
        open(20, VirtualNode::ProcMaps), open(20, VirtualNode::DevNull),
        open(30, VirtualNode::ProcStatus),
    ];
    for fd in invalid {
        assert_eq!(send_rights(&mut r, sender, &[files[0], fd], b"x"),
            EmulationAction::Return(-(EOPNOTSUPP as isize)));
    }
    r.managed_process_mut(20).unwrap().rootfs.leader = 1;
    assert_eq!(send_rights(&mut r, sender, &files, b"x"),
        EmulationAction::Return(-(EOPNOTSUPP as isize)));
    r.managed_process_mut(20).unwrap().rootfs.leader = 0;
    assert_eq!(send_rights(&mut r, sender, &files, b"p"), EmulationAction::Return(1));
    for fd in files {
        close_linux_fd(&mut r, 10, fd as Word).unwrap();
    }
    let mut payload = [0; 1];
    let mut control = [0; 24];
    let mut iov = [Iov { pointer: payload.as_mut_ptr() as Word, len: payload.len() }];
    let mut message = header(&mut iov, &mut control);
    assert_eq!(call(&mut r, 10, SYS_RECVMSG,
        [receiver as Word, &mut message as *mut _ as Word, MSG_CMSG_CLOEXEC, 0, 0, 0]),
        EmulationAction::Return(1));
    assert_eq!(payload, *b"p");
    for (bytes, node) in control[16..].chunks_exact(4).zip([VirtualNode::ProcStatm, VirtualNode::ProcStatus]) {
        let fd = i32::from_ne_bytes(bytes.try_into().unwrap()) as Word;
        let file = r.linux_file(10, fd).unwrap();
        assert_eq!(file.kind, LinuxFileKind::VirtualFile);
        assert_eq!(file.resource, (20 << 32) | node.id());
        assert_eq!(file.flags & LINUX_FD_CLOEXEC, LINUX_FD_CLOEXEC);
    }
}
fn create_socket(r: &mut Runtime, pid: Word, kind: Word) -> Word {
    value(call(r, pid, SYS_SOCKET, [1, kind, 0, 0, 0, 0]))
}
fn bind_socket(r: &mut Runtime, pid: Word, fd: Word, address: &[u8]) -> EmulationAction {
    call(
        r,
        pid,
        SYS_BIND,
        [fd, address.as_ptr() as Word, address.len(), 0, 0, 0],
    )
}
fn connect_socket(r: &mut Runtime, pid: Word, fd: Word, address: &[u8]) -> EmulationAction {
    call(
        r,
        pid,
        SYS_CONNECT,
        [fd, address.as_ptr() as Word, address.len(), 0, 0, 0],
    )
}

#[test]
fn ancillary_fd_survives_sender_close_peek_and_receiver_copy_fault() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    let event = eventfd::create(&mut r, 10, 7, 0).unwrap();
    let object = r.linux_file(10, event).unwrap().resource;
    assert_eq!(
        send_rights(&mut r, a, &[event as i32], b"xy"),
        EmulationAction::Return(2)
    );
    close_linux_fd(&mut r, 10, event).unwrap();
    assert!(r.poll_objects.get(object).is_some());
    let mut bytes = [0; 1];
    let mut control = [0; 24];
    let mut iov = [Iov {
        pointer: bytes.as_mut_ptr() as Word,
        len: bytes.len(),
    }];
    let mut msg = header(&mut iov, &mut control);
    let ptr = &mut msg as *mut _ as Word;
    r.bad_write = ptr + 48;
    assert_eq!(
        call(&mut r, 10, SYS_RECVMSG, [b as Word, ptr, 0, 0, 0, 0]),
        EmulationAction::Return(-(EFAULT as isize))
    );
    r.bad_write = Word::MAX;
    let count = r.managed[0]
        .files
        .iter()
        .filter(|f| f.kind == LinuxFileKind::EventFd)
        .count();
    assert_eq!(count, 0);
    msg.control_len = 24;
    let ptr = std::hint::black_box(&mut msg as *mut _ as Word);
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_RECVMSG,
            [b as Word, ptr, MSG_PEEK | MSG_CMSG_CLOEXEC, 0, 0, 0]
        ),
        EmulationAction::Return(1)
    );
    let peek_fd = i32::from_ne_bytes(control[16..20].try_into().unwrap()) as Word;
    assert_eq!(
        r.linux_file(10, peek_fd).unwrap().flags & LINUX_FD_CLOEXEC,
        LINUX_FD_CLOEXEC
    );
    close_linux_fd(&mut r, 10, peek_fd).unwrap();
    assert!(r.poll_objects.get(object).is_some());
    msg.control_len = 24;
    let ptr = std::hint::black_box(&mut msg as *mut _ as Word);
    assert_eq!(
        call(&mut r, 10, SYS_RECVMSG, [b as Word, ptr, 0, 0, 0, 0]),
        EmulationAction::Return(1)
    );
    let received = i32::from_ne_bytes(control[16..20].try_into().unwrap()) as Word;
    assert_eq!(
        r.linux_file(10, received).unwrap().flags & LINUX_FD_CLOEXEC,
        0
    );
    assert_eq!(bytes, *b"x");
    let mut counter = 0u64;
    let file = r.linux_file(10, received).unwrap();
    assert_eq!(
        eventfd::read(&mut r, 10, file, &mut counter as *mut _ as Word, 8),
        Ok(8)
    );
    assert_eq!(counter, 7);
    close_linux_fd(&mut r, 10, received).unwrap();
    assert!(r.poll_objects.get(object).is_none());
    assert_eq!(receive(&mut r, b, &mut bytes), EmulationAction::Return(1));
    assert_eq!(bytes, *b"y");
}

#[test]
fn control_truncation_and_plain_read_close_undelivered_descriptors() {
    for space in [0, 16, 20] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, 1);
        let x = eventfd::create(&mut r, 10, 1, 0).unwrap();
        let y = eventfd::create(&mut r, 10, 1, 0).unwrap();
        let ids = [
            r.linux_file(10, x).unwrap().resource,
            r.linux_file(10, y).unwrap().resource,
        ];
        send_rights(&mut r, a, &[x as i32, y as i32], b"x");
        close_linux_fd(&mut r, 10, x).unwrap();
        close_linux_fd(&mut r, 10, y).unwrap();
        let mut data = [0];
        let mut control = vec![0; space];
        let mut iov = [Iov {
            pointer: data.as_mut_ptr() as Word,
            len: 1,
        }];
        let mut msg = header(&mut iov, &mut control);
        assert_eq!(
            call(
                &mut r,
                10,
                SYS_RECVMSG,
                [b as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0]
            ),
            EmulationAction::Return(1)
        );
        assert_eq!(msg.flags & MSG_CTRUNC as u32, MSG_CTRUNC as u32);
        assert!(r.poll_objects.get(ids[1]).is_none());
        if space == 20 {
            assert!(r.poll_objects.get(ids[0]).is_some());
            let fd = i32::from_ne_bytes(control[16..20].try_into().unwrap()) as Word;
            close_linux_fd(&mut r, 10, fd).unwrap();
        }
        assert!(r.poll_objects.get(ids[0]).is_none());
    }
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    let fd = eventfd::create(&mut r, 10, 1, 0).unwrap();
    let id = r.linux_file(10, fd).unwrap().resource;
    send_rights(&mut r, a, &[fd as i32], b"x");
    close_linux_fd(&mut r, 10, fd).unwrap();
    assert_eq!(receive(&mut r, b, &mut [0]), EmulationAction::Return(1));
    assert!(r.poll_objects.get(id).is_none());
}

#[test]
fn cyclic_unix_rights_and_external_resources_are_collected_without_recursion() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    let [c, d] = pair(&mut r, 1);
    let counter = eventfd::create(&mut r, 10, 1, 0).unwrap();
    let id = r.linux_file(10, counter).unwrap().resource;
    send_rights(&mut r, a, &[d, counter as i32], b"x");
    send_rights(&mut r, c, &[b], b"y");
    for fd in [a, b, c, d, counter as i32] {
        close_linux_fd(&mut r, 10, fd as Word).unwrap();
    }
    assert!(r.unix_sockets.is_empty());
    assert!(r.poll_objects.get(id).is_none());
}

#[test]
fn a_parked_description_traces_queued_rights_until_cancellation_breaks_the_cycle() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    let [c, d] = pair(&mut r, 1);
    let mut out = [0xa5];
    assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Park);
    let original = r.managed[0].readiness_wait.unwrap().unix_io_resource;
    let held = r.linux_file(10, d as Word).unwrap().resource;
    let counter = eventfd::create(&mut r, 10, 7, 0).unwrap();
    let counter_id = r.linux_file(10, counter).unwrap().resource;
    assert_eq!(send_rights(&mut r, a, &[d, counter as i32], b"x"), EmulationAction::Return(1));
    assert_eq!(send_rights(&mut r, c, &[b], b"y"), EmulationAction::Return(1));
    for fd in [a, b, c, d, counter as i32] {
        close_linux_fd(&mut r, 10, fd as Word).unwrap();
    }
    assert!(r.unix_sockets.get(original).is_some());
    assert!(r.unix_sockets.get(held).is_some());
    assert!(r.poll_objects.get(counter_id).is_some());
    r.clear_readiness_wait(10);
    unix::collect(&mut r);
    assert!(r.unix_sockets.is_empty());
    assert!(r.poll_objects.get(counter_id).is_none());
}

#[test]
fn parked_writer_survives_close_then_preserves_eagain_and_sigpipe_semantics() {
    for flags in [0, MSG_NOSIGNAL] {
        let mut r = Runtime::new();
        r.managed[0].diagnostics_enabled = true;
        let [a, b] = pair(&mut r, 1);
        let receiver = r.linux_file(10, b as Word).unwrap().resource;
        r.unix_sockets.get_mut(receiver).unwrap().receive_limit = 1;
        assert_eq!(send(&mut r, a, b"F"), EmulationAction::Return(1));
        let payload = b"W";
        assert_eq!(call(&mut r, 10, SYS_SENDTO,
            [a as Word, payload.as_ptr() as Word, 1, flags, 0, 0]), EmulationAction::Park);
        let wait = r.managed[0].readiness_wait.unwrap();
        let original = unix::file(wait.unix_io_resource, 0);
        close_linux_fd(&mut r, 10, a as Word).unwrap();
        assert_eq!(unix::retry_file(&mut r, 10, wait.context, original), Some(Err(EAGAIN)));
        let mut out = [0xa5];
        assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(1));
        assert_eq!(&out, b"F");
        assert_eq!(unix::retry_file(&mut r, 10, wait.context, original), Some(Ok(1)));
        assert_eq!(receive(&mut r, b, &mut out), EmulationAction::Return(1));
        assert_eq!(&out, b"W");
        close_linux_fd(&mut r, 10, b as Word).unwrap();
        let [reused, new_peer] = pair(&mut r, LINUX_SOCK_STREAM);
        assert_eq!(reused, a);
        assert_eq!(unix::retry_file(&mut r, 10, wait.context, original), Some(Err(EPIPE)));
        assert_eq!(r.signals.is_empty(), flags == MSG_NOSIGNAL);
        UNIX_LOG.with_borrow_mut(|log| {
            assert_eq!(log.len(), 1);
            assert!(log[0].contains(&format!("socket={} peer={receiver} ", original.resource)));
            log.clear();
        });
        close_linux_fd(&mut r, 10, reused as Word).unwrap();
        close_linux_fd(&mut r, 10, new_peer as Word).unwrap();
        r.clear_readiness_wait(10);
        unix::collect(&mut r);
        assert!(r.unix_sockets.is_empty());
    }
}

#[test]
fn abstract_addresses_are_length_sensitive_and_scope_execution_contexts() {
    let mut r = Runtime::new();
    let a = create_socket(&mut r, 10, 1);
    let b = create_socket(&mut r, 20, 1 | LINUX_SOCK_NONBLOCK);
    let name = addr(b"\0wayland\0test");
    assert_eq!(
        bind_socket(&mut r, 10, a, &name),
        EmulationAction::Return(0)
    );
    assert_eq!(
        call(&mut r, 10, SYS_LISTEN, [a, 1, 0, 0, 0, 0]),
        EmulationAction::Return(0)
    );
    assert_eq!(
        connect_socket(&mut r, 20, b, &addr(b"\0wayland")),
        EmulationAction::Return(-(ECONNREFUSED as isize))
    );
    r.managed[1].rootfs.leader = 20;
    assert_eq!(
        connect_socket(&mut r, 20, b, &name),
        EmulationAction::Return(-(ECONNREFUSED as isize))
    );
    r.managed[1].rootfs.leader = 0;
    assert_eq!(
        connect_socket(&mut r, 20, b, &name),
        EmulationAction::Return(0)
    );
    let accepted = value(call(
        &mut r,
        10,
        SYS_ACCEPT4,
        [a, 0, 0, LINUX_SOCK_CLOEXEC | LINUX_SOCK_NONBLOCK, 0, 0],
    ));
    let accepted_file = r.linux_file(10, accepted).unwrap();
    assert!(unix::nonblocking(&r, accepted_file));
    assert_eq!(accepted_file.flags, LINUX_FD_CLOEXEC);
    let mut peer = [0u32; 3];
    let mut len = 12u32;
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_GETSOCKOPT,
            [
                accepted,
                1,
                17,
                peer.as_mut_ptr() as Word,
                &mut len as *mut _ as Word,
                0
            ]
        ),
        EmulationAction::Return(0)
    );
    assert_eq!(peer, [20, 0, 0]);
}

#[test]
fn pathname_outlives_close_but_rename_and_unlink_follow_inode_identity() {
    let mut r = Runtime::new();
    let server = create_socket(&mut r, 10, 1);
    let name = addr(b"/tmp/wayland-0\0");
    assert_eq!(
        bind_socket(&mut r, 10, server, &name),
        EmulationAction::Return(0)
    );
    call(&mut r, 10, SYS_LISTEN, [server, 1, 0, 0, 0, 0]);
    let renamed = addr(b"/tmp/wayland-new\0");
    FS.with(|fs| {
        let mut fs = fs.borrow_mut();
        let entry = fs.remove(b"/tmp/wayland-0".as_slice()).unwrap();
        fs.insert(b"/tmp/wayland-new".to_vec(), entry);
    });
    let client = create_socket(&mut r, 20, 1);
    assert_eq!(
        connect_socket(&mut r, 20, client, &renamed),
        EmulationAction::Return(0)
    );
    close_linux_fd(&mut r, 10, server).unwrap();
    let replacement = create_socket(&mut r, 10, 1);
    assert_eq!(
        bind_socket(&mut r, 10, replacement, &renamed),
        EmulationAction::Return(-(EADDRINUSE as isize))
    );
    let another_client = create_socket(&mut r, 20, 1);
    assert_eq!(
        connect_socket(&mut r, 20, another_client, &renamed),
        EmulationAction::Return(-(ECONNREFUSED as isize))
    );
}

#[test]
fn backpressure_parks_without_polling_and_nosignal_suppresses_sigpipe() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    let data = vec![7; unix_sockets::QUEUE_BYTES + 1];
    assert_eq!(
        send(&mut r, a, &data),
        EmulationAction::Return(unix_sockets::QUEUE_BYTES as isize)
    );
    assert_eq!(send(&mut r, a, b"x"), EmulationAction::Park);
    assert_eq!(
        r.managed[0].readiness_wait.unwrap().sources,
        READY_UNIX | READY_UNIX_WRITE
    );
    let mut out = [0];
    receive(&mut r, b, &mut out);
    let wait = r.managed[0].readiness_wait.unwrap();
    assert_eq!(unix::retry(&mut r, 10, wait.context), Some(Ok(1)));
    close_linux_fd(&mut r, 10, b as Word).unwrap();
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_SENDTO,
            [a as Word, data.as_ptr() as Word, 1, MSG_NOSIGNAL, 0, 0]
        ),
        EmulationAction::Return(-(EPIPE as isize))
    );
    assert!(r.signals.is_empty());
}

#[test]
fn failed_socketpair_copyout_does_not_leak_endpoints_or_descriptors() {
    let mut r = Runtime::new();
    assert_eq!(
        call(&mut r, 10, SYS_SOCKETPAIR, [1, 1, 0, 0, 0, 0]),
        EmulationAction::Return(-(EFAULT as isize))
    );
    assert!(r.unix_sockets.is_empty());
    assert!(r.managed[0]
        .files
        .iter()
        .all(|file| file.kind == LinuxFileKind::Empty));
    assert_eq!(
        call(&mut r, 10, SYS_SOCKET, [1, 1, 17, 0, 0, 0]),
        EmulationAction::Return(-(EPROTONOSUPPORT as isize))
    );
}

#[test]
fn accept_copy_fault_retains_pending_connection_even_after_client_closes() {
    let mut r = Runtime::new();
    let server = create_socket(&mut r, 10, 1 | LINUX_SOCK_NONBLOCK);
    let client = create_socket(&mut r, 20, 1);
    let name = addr(b"\0accept-rollback");
    assert_eq!(
        bind_socket(&mut r, 10, server, &name),
        EmulationAction::Return(0)
    );
    call(&mut r, 10, SYS_LISTEN, [server, 0, 0, 0, 0, 0]);
    assert_eq!(
        connect_socket(&mut r, 20, client, &name),
        EmulationAction::Return(0)
    );
    close_linux_fd(&mut r, 20, client).unwrap();
    let mut output = [0u8; 16];
    let mut length = output.len() as u32;
    r.bad_write = output.as_mut_ptr() as Word;
    let args = [
        server,
        output.as_mut_ptr() as Word,
        &mut length as *mut _ as Word,
        LINUX_SOCK_NONBLOCK,
        0,
        0,
    ];
    assert_eq!(
        call(&mut r, 10, SYS_ACCEPT4, args),
        EmulationAction::Return(-(EFAULT as isize))
    );
    r.bad_write = Word::MAX;
    let fd = value(call(&mut r, 10, SYS_ACCEPT4, args));
    assert_eq!(length, 2);
    assert_eq!(
        receive(&mut r, fd as i32, &mut [0]),
        EmulationAction::Return(0)
    );
    assert_eq!(
        call(&mut r, 10, SYS_ACCEPT, [server, 0, 0, 0, 0, 0]),
        EmulationAction::Return(-(EAGAIN as isize))
    );
}

#[test]
fn full_listener_backlog_parks_connect_and_retries_after_accept() {
    let mut r = Runtime::new();
    let server = create_socket(&mut r, 10, 1);
    let name = addr(b"\0backlog");
    bind_socket(&mut r, 10, server, &name);
    call(&mut r, 10, SYS_LISTEN, [server, 0, 0, 0, 0, 0]);
    let first = create_socket(&mut r, 20, 1);
    let second = create_socket(&mut r, 20, 1);
    assert_eq!(
        connect_socket(&mut r, 20, first, &name),
        EmulationAction::Return(0)
    );
    assert_eq!(
        connect_socket(&mut r, 20, second, &name),
        EmulationAction::Park
    );
    let wait = r.managed[1].readiness_wait.unwrap();
    value(call(&mut r, 10, SYS_ACCEPT, [server, 0, 0, 0, 0, 0]));
    assert_eq!(unix::retry(&mut r, 20, wait.context), Some(Ok(0)));
}

#[test]
fn descriptor_limit_truncates_rights_and_releases_the_queued_description() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    let event = eventfd::create(&mut r, 10, 1, 0).unwrap();
    let id = r.linux_file(10, event).unwrap().resource;
    assert_eq!(
        send_rights(&mut r, a, &[event as i32], b"x"),
        EmulationAction::Return(1)
    );
    close_linux_fd(&mut r, 10, event).unwrap();
    for slot in &mut r.managed[0].files {
        if slot.kind == LinuxFileKind::Empty {
            *slot = LinuxFile {
                kind: LinuxFileKind::Posix,
                ..LinuxFile::EMPTY
            };
        }
    }
    let mut bytes = [0];
    let mut control = [0; 24];
    let mut iov = [Iov {
        pointer: bytes.as_mut_ptr() as Word,
        len: 1,
    }];
    let mut msg = header(&mut iov, &mut control);
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_RECVMSG,
            [b as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0]
        ),
        EmulationAction::Return(1)
    );
    assert_eq!(msg.flags, MSG_CTRUNC as u32);
    assert_eq!(msg.control_len, 0);
    assert!(r.poll_objects.get(id).is_none());
}

#[test]
fn invalid_rights_do_not_enqueue_payload_or_duplicate_valid_descriptors() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let event = eventfd::create(&mut r, 10, 1, 0).unwrap();
    assert_eq!(
        send_rights(&mut r, a, &[event as i32, 63], b"x"),
        EmulationAction::Return(-(EBADF as isize))
    );
    assert_eq!(
        receive(&mut r, b, &mut [0]),
        EmulationAction::Return(-(EAGAIN as isize))
    );
    assert!(r.released.is_empty());
    let process_relative = r
        .allocate_linux_file(
            10,
            LinuxFile {
                kind: LinuxFileKind::Framebuffer,
                ..LinuxFile::EMPTY
            },
            0,
        )
        .unwrap();
    assert_eq!(
        send_rights(&mut r, a, &[process_relative as i32], b"x"),
        EmulationAction::Return(-(EOPNOTSUPP as isize))
    );
    let network = r
        .allocate_linux_file(
            10,
            LinuxFile {
                kind: LinuxFileKind::SocketTcp,
                ..LinuxFile::EMPTY
            },
            0,
        )
        .unwrap();
    assert_eq!(
        send_rights(&mut r, a, &[network as i32], b"x"),
        EmulationAction::Return(-(EOPNOTSUPP as isize))
    );
}

#[test]
fn bounded_coalesced_recvmsg_reuses_owned_scratch_without_payload_allocation() {
    for (size, scratch_bytes) in [(64, 65536), (256, 65536), (257, 65536), (4097, 65536), (65535, 65536), (257, 256)] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, 1);
        let input: Vec<u8> = (0..size + 1).map(|index| (index % 251) as u8).collect();
        let split = input.len() / 2;
        assert_eq!(send(&mut r, a, &input[..split]), EmulationAction::Return(split as isize));
        assert_eq!(send(&mut r, a, &input[split..]), EmulationAction::Return((input.len() - split) as isize));
        // Exercise the coalesced route even when stream append is enabled.
        let socket = r.linux_file(10, b as Word).unwrap().resource;
        let queue = r.unix_sockets.get_mut(socket).unwrap();
        if queue.packets.len() == 1 {
            let mut first = queue.packets.pop_front().unwrap();
            let second = first.data.split_off(split);
            let source = first.source;
            queue.packets.push_back(first);
            queue.packets.push_back(unix_sockets::Packet { sender: Default::default(), data: second, offset: 0, rights: Vec::new(), source });
        }
        let mut prefix = [255u8];
        assert_eq!(call(&mut r, 10, SYS_READ,
                       [b as Word, prefix.as_mut_ptr() as Word, 1, 0, 0, 0]), EmulationAction::Return(1));
        assert_eq!(prefix[0], input[0]);
        r.posix_scratch_size = scratch_bytes;
        let mut bytes = vec![0; size];
        let mut iov = [Iov { pointer: bytes.as_mut_ptr() as Word, len: size }];
        let mut control = [0; 24];
        let mut msg = header(&mut iov, &mut control);
        MAX_ALLOCATION.with(|max| max.set(Some(0)));
        let result = call(&mut r, 10, SYS_RECVMSG,
                          [b as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0]);
        let largest = MAX_ALLOCATION.with(|max| max.replace(None).unwrap());
        assert_eq!(result, EmulationAction::Return(size as isize));
        assert_eq!(bytes, input[1..]);
        assert_eq!(largest, if size <= scratch_bytes { 0 } else { size });
        assert_eq!((msg.name_len, msg.control_len, msg.flags), (0, 0, 0));
    }
}

#[test]
fn scratch_gather_preserves_large_payload_fault_prefix_peek_and_queue_commit() {
    for bad in [None, Some(usize::MAX), Some(8), Some(43), Some(51)] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, 1);
        let input: Vec<u8> = (0..4097).map(|i| (i % 251) as u8).collect();
        assert_eq!(send(&mut r, a, &input), EmulationAction::Return(4097));
        let socket = r.linux_file(10, b as Word).unwrap().resource;
        let queue = r.unix_sockets.get_mut(socket).unwrap();
        let mut first = queue.packets.pop_front().unwrap();
        let second = first.data.split_off(2048);
        let source = first.source;
        queue.packets.push_back(first);
        queue.packets.push_back(unix_sockets::Packet { sender: Default::default(), data: second, offset: 0, rights: Vec::new(), source });
        let mut bytes = vec![0; 4096];
        let mut control = [0; 24];
        let mut iov = [Iov { pointer: bytes.as_mut_ptr() as Word, len: bytes.len() }];
        let mut msg = header(&mut iov, &mut control);
        msg.name_len = 99;
        msg.flags = 123;
        msg.pad = 456;
        msg.tail = 789;
        let pointer = &mut msg as *mut _ as Word;
        r.bad_write = match bad {
            Some(usize::MAX) => bytes.as_mut_ptr() as Word + 1024,
            Some(offset) => pointer + offset,
            None => Word::MAX,
        };
        assert_eq!(call(&mut r, 10, SYS_RECVMSG, [b as Word, pointer, 2, 0, 0, 0]),
            EmulationAction::Return(if bad.is_some() { -(EFAULT as isize) } else { 4096 }));
        if bad == Some(usize::MAX) {
            assert!(bytes.iter().all(|b| *b == 0));
        } else {
            assert_eq!(bytes, input[..4096]);
        }
        let fields = match bad {
            Some(usize::MAX) | Some(8) => (99, 24, 123),
            Some(43) => (0, 24, 123),
            Some(51) => (0, 0, 123),
            None => (0, 0, 0),
            _ => unreachable!(),
        };
        assert_eq!((msg.name_len, msg.control_len, msg.flags), fields);
        assert_eq!((msg.pad, msg.tail), (456, 789));
        assert_eq!(r.unix_sockets.get(socket).unwrap().queued_bytes, 4097);
        r.bad_write = Word::MAX;
        assert_eq!(call(&mut r, 10, SYS_RECVMSG, [b as Word, pointer, 0, 0, 0, 0]), EmulationAction::Return(4096));
        assert_eq!(r.unix_sockets.get(socket).unwrap().queued_bytes, 1);
        assert_eq!(bytes, input[..4096]);
    }
}

#[test]
fn coalesced_recvmsg_preserves_fault_order_peek_and_queue_transaction() {
    for bad in [None, Some(usize::MAX), Some(8), Some(43), Some(51)] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, 1);
        for data in [b"abc", b"def", b"ghi"] {
            assert_eq!(send(&mut r, a, data), EmulationAction::Return(3));
        }
        let socket = r.linux_file(10, b as Word).unwrap().resource;
        let mut bytes = [0; 7];
        let mut control = [0; 24];
        let mut iov = [Iov { pointer: bytes.as_mut_ptr() as Word, len: bytes.len() }];
        let mut msg = header(&mut iov, &mut control);
        msg.name_len = 99;
        msg.flags = 123;
        msg.pad = 456;
        msg.tail = 789;
        let pointer = &mut msg as *mut _ as Word;
        r.bad_write = match bad {
            Some(usize::MAX) => bytes.as_mut_ptr() as Word + 4,
            Some(offset) => pointer + offset,
            None => Word::MAX,
        };
        let before = r.output_requests.get();
        let result = call(&mut r, 10, SYS_RECVMSG, [b as Word, pointer, 2, 0, 0, 0]);
        assert_eq!(result, EmulationAction::Return(if bad.is_some() { -(EFAULT as isize) } else { 7 }));
        assert_eq!(bytes, if bad == Some(usize::MAX) { [0; 7] } else { *b"abcdefg" });
        let fields = match bad {
            Some(usize::MAX) | Some(8) => (99, 24, 123),
            Some(43) => (0, 24, 123),
            Some(51) => (0, 0, 123),
            None => (0, 0, 0),
            _ => unreachable!(),
        };
        assert_eq!((msg.name_len, msg.control_len, msg.flags), fields);
        assert_eq!((msg.pad, msg.tail), (456, 789));
        let appended = option_env!("NANAMI_UNIX_STREAM_APPEND") != Some("0");
        let expected = if appended || option_env!("NANAMI_UNIX_COALESCED_RECVMSG")
            .is_none_or(|value| value == "1") || bad == Some(usize::MAX) { 1 } else { 2 };
        assert_eq!(r.output_requests.get() - before, expected);
        let queued = r.unix_sockets.get(socket).unwrap();
        assert_eq!((queued.queued_bytes, queued.packets.len(), queued.packets[0].offset), (9, if appended { 1 } else { 3 }, 0));
        r.bad_write = Word::MAX;
        assert_eq!(call(&mut r, 10, SYS_RECVMSG, [b as Word, pointer, 0, 0, 0, 0]), EmulationAction::Return(7));
        let queued = r.unix_sockets.get(socket).unwrap();
        assert_eq!((queued.queued_bytes, queued.packets.len(), queued.packets[0].offset), (2, 1, if appended { 7 } else { 1 }));
    }
}

#[test]
fn recvmsg_batches_result_fields_without_allocation_or_padding_writes() {
    for kind in [1, 2, 5] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, kind);
        assert_eq!(send(&mut r, a, b"abc"), EmulationAction::Return(3));
        let mut bytes = [0; 8];
        let mut control = [0; 24];
        let mut iov = [Iov {
            pointer: bytes.as_mut_ptr() as Word,
            len: bytes.len(),
        }];
        let mut msg = header(&mut iov, &mut control);
        msg.name_len = 99;
        msg.flags = 0x11223344;
        msg.pad = 0x55667788;
        msg.tail = 0x99aabbcc;
        let inputs = (msg.name, msg.iov, msg.count, msg.control, msg.pad, msg.tail);
        let before = r.output_requests.get();
        MAX_ALLOCATION.with(|max| max.set(Some(0)));
        let result = call(
            &mut r,
            10,
            SYS_RECVMSG,
            [b as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0],
        );
        let largest = MAX_ALLOCATION.with(|max| max.replace(None).unwrap());
        assert_eq!(result, EmulationAction::Return(3));
        assert_eq!(&bytes[..3], b"abc");
        assert_eq!((msg.name_len, msg.control_len, msg.flags), (0, 0, 0));
        assert_eq!(
            (msg.name, msg.iov, msg.count, msg.control, msg.pad, msg.tail),
            inputs
        );
        assert_eq!(
            r.output_requests.get() - before,
            1,
            "one ordered request for payload and metadata"
        );
        assert_eq!(largest, 0);
    }
}

#[test]
fn recvmsg_payload_fault_does_not_write_metadata_or_consume_the_packet() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    assert_eq!(send(&mut r, a, b"abc"), EmulationAction::Return(3));
    let socket = r.linux_file(10, b as Word).unwrap().resource;
    let mut bytes = [0; 3];
    let mut control = [0; 24];
    let mut iov = [Iov {
        pointer: bytes.as_mut_ptr() as Word,
        len: bytes.len(),
    }];
    let mut msg = header(&mut iov, &mut control);
    msg.name_len = 99;
    msg.flags = 123;
    r.bad_write = bytes.as_mut_ptr() as Word + 1;
    let before = r.output_requests.get();
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_RECVMSG,
            [b as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0]
        ),
        EmulationAction::Return(-(EFAULT as isize))
    );
    assert_eq!(r.output_requests.get() - before, 1);
    assert_eq!(bytes, [0; 3]);
    assert_eq!((msg.name_len, msg.control_len, msg.flags), (99, 24, 123));
    assert_eq!(r.unix_sockets.get(socket).unwrap().queued_bytes, 3);
    assert_eq!(r.unix_sockets.get(socket).unwrap().packets[0].offset, 0);
}

#[test]
fn recvmsg_keeps_large_payload_chunk_fault_order() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    let payload = [7; 64];
    assert_eq!(
        send(&mut r, a, &payload),
        EmulationAction::Return(payload.len() as isize)
    );
    let socket = r.linux_file(10, b as Word).unwrap().resource;
    let mut bytes = [0; 64];
    let mut control = [0; 24];
    let mut iov = [Iov {
        pointer: bytes.as_mut_ptr() as Word,
        len: bytes.len(),
    }];
    let mut msg = header(&mut iov, &mut control);
    msg.name_len = 99;
    msg.flags = 123;
    // Header input is 56 bytes. Use a 56-byte chunk, then fail in its suffix.
    r.posix_scratch_size = 56;
    r.bad_write = bytes.as_mut_ptr() as Word + 60;
    let before = r.output_requests.get();
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_RECVMSG,
            [b as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0]
        ),
        EmulationAction::Return(-(EFAULT as isize))
    );
    assert_eq!(r.output_requests.get() - before, 2);
    assert_eq!(&bytes[..56], &payload[..56]);
    assert_eq!(&bytes[56..], &[0; 8]);
    assert_eq!((msg.name_len, msg.control_len, msg.flags), (99, 24, 123));
    assert_eq!(
        r.unix_sockets.get(socket).unwrap().queued_bytes,
        payload.len()
    );
    r.bad_write = Word::MAX;
    let before = r.output_requests.get();
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_RECVMSG,
            [b as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0]
        ),
        EmulationAction::Return(payload.len() as isize)
    );
    assert_eq!(r.output_requests.get() - before, 3);
    assert_eq!(bytes, payload);
    assert_eq!((msg.name_len, msg.control_len, msg.flags), (0, 0, 0));
    assert_eq!(r.unix_sockets.get(socket).unwrap().queued_bytes, 0);
}

#[test]
fn recvmsg_metadata_faults_preserve_whole_field_order_and_the_queued_packet() {
    for (bad_offset, expected_name, expected_control, attempts) in [
        (8, 99, 24, 1),
        (10, 99, 24, 1),
        (40, 0, 24, 1),
        (43, 0, 24, 1),
        (44, 0, 24, 1),
        (47, 0, 24, 1),
        (48, 0, 0, 1),
        (51, 0, 0, 1),
    ] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, 1);
        assert_eq!(send(&mut r, a, b"abc"), EmulationAction::Return(3));
        let socket = r.linux_file(10, b as Word).unwrap().resource;
        let mut bytes = [0; 3];
        let mut control = [0; 24];
        let mut iov = [Iov {
            pointer: bytes.as_mut_ptr() as Word,
            len: bytes.len(),
        }];
        let mut msg = header(&mut iov, &mut control);
        msg.name_len = 99;
        msg.flags = 0x11223344;
        msg.pad = 0x55667788;
        msg.tail = 0x99aabbcc;
        let pointer = &mut msg as *mut _ as Word;
        r.bad_write = pointer + bad_offset;
        let before = r.output_requests.get();
        assert_eq!(
            call(&mut r, 10, SYS_RECVMSG, [b as Word, pointer, 0, 0, 0, 0]),
            EmulationAction::Return(-(EFAULT as isize))
        );
        assert_eq!(bytes, *b"abc");
        assert_eq!(
            (msg.name_len, msg.control_len, msg.flags),
            (expected_name, expected_control, 0x11223344),
            "offset={bad_offset}"
        );
        assert_eq!((msg.pad, msg.tail), (0x55667788, 0x99aabbcc));
        assert_eq!(r.output_requests.get() - before, attempts);
        let queued = r.unix_sockets.get(socket).unwrap();
        assert_eq!((queued.queued_bytes, queued.packets[0].offset), (3, 0));
        r.bad_write = Word::MAX;
        assert_eq!(
            call(&mut r, 10, SYS_RECVMSG, [b as Word, pointer, 0, 0, 0, 0]),
            EmulationAction::Return(3)
        );
        assert_eq!(r.unix_sockets.get(socket).unwrap().queued_bytes, 0);
    }
}

#[test]
fn eof_clears_recvmsg_output_metadata_without_installing_rights() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    close_linux_fd(&mut r, 10, a as Word).unwrap();
    let mut bytes = [0];
    let mut control = [0; 24];
    let mut iov = [Iov {
        pointer: bytes.as_mut_ptr() as Word,
        len: 1,
    }];
    let mut msg = header(&mut iov, &mut control);
    msg.name_len = 100;
    msg.flags = u32::MAX;
    msg.pad = 0x11223344;
    msg.tail = 0x55667788;
    let before = r.output_requests.get();
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_RECVMSG,
            [b as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0]
        ),
        EmulationAction::Return(0)
    );
    assert_eq!((msg.name_len, msg.control_len, msg.flags), (0, 0, 0));
    assert_eq!((msg.pad, msg.tail), (0x11223344, 0x55667788));
    assert_eq!(r.output_requests.get() - before, 1);
}

#[test]
fn full_length_pathname_reports_appended_nul_and_truncates_sockaddr_output() {
    let mut r = Runtime::new();
    let fd = create_socket(&mut r, 10, 1);
    let name = addr(&[b'x'; 108]);
    assert_eq!(
        bind_socket(&mut r, 10, fd, &name),
        EmulationAction::Return(0)
    );
    let mut output = [0; 4];
    let mut length = output.len() as u32;
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_GETSOCKNAME,
            [
                fd,
                output.as_mut_ptr() as Word,
                &mut length as *mut _ as Word,
                0,
                0,
                0
            ]
        ),
        EmulationAction::Return(0)
    );
    assert_eq!(length, 111);
    assert_eq!(output, [1, 0, b'x', b'x']);
}

#[test]
fn pipe_status_updates_include_inflight_aliases_without_copying_cloexec() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1);
    let pipe = LinuxFile {
        kind: LinuxFileKind::PipeRead,
        posix_fd: 77,
        resource: 0,
        flags: LINUX_FD_CLOEXEC,
    };
    let fd = r.allocate_linux_file(10, pipe, 0).unwrap();
    assert_eq!(
        send_rights(&mut r, a, &[fd as i32], b"p"),
        EmulationAction::Return(1)
    );
    r.unix_sockets
        .update_flags(pipe, LINUX_O_NONBLOCK, LINUX_O_NONBLOCK);
    let mut data = [0];
    let mut control = [0; 24];
    let mut iov = [Iov {
        pointer: data.as_mut_ptr() as Word,
        len: 1,
    }];
    let mut msg = header(&mut iov, &mut control);
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_RECVMSG,
            [b as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0]
        ),
        EmulationAction::Return(1)
    );
    let received = i32::from_ne_bytes(control[16..20].try_into().unwrap()) as Word;
    assert_eq!(r.linux_file(10, received).unwrap().flags, LINUX_O_NONBLOCK);
}

#[test]
fn vectored_io_preserves_zero_maximum_and_over_limit_counts() {
    for (write, read) in [(SYS_WRITEV, SYS_READV), (SYS_SENDMSG, SYS_RECVMSG)] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
        let source = [0x5au8; LINUX_IOV_MAX];
        let mut destination = [0u8; LINUX_IOV_MAX];
        let mut input: Vec<Iov> = source
            .iter()
            .map(|byte| Iov {
                pointer: byte as *const _ as Word,
                len: 1,
            })
            .collect();
        let mut output: Vec<Iov> = destination
            .iter_mut()
            .map(|byte| Iov {
                pointer: byte as *mut _ as Word,
                len: 1,
            })
            .collect();
        let mut send_header = header(&mut input, &mut []);
        let mut recv_header = header(&mut output, &mut []);
        for count in [0, 1, 2, LINUX_IOV_MAX + 1, LINUX_IOV_MAX] {
            destination.fill(0);
            send_header.count = count;
            recv_header.count = count;
            let mut input_args = [a as Word, input.as_ptr() as Word, count, 0, 0, 0];
            let mut output_args = [b as Word, output.as_ptr() as Word, count, 0, 0, 0];
            if write == SYS_SENDMSG {
                input_args = [a as Word, &mut send_header as *mut _ as Word, 0, 0, 0, 0];
                output_args = [b as Word, &mut recv_header as *mut _ as Word, 0, 0, 0, 0];
            }
            if count > LINUX_IOV_MAX {
                assert_eq!(
                    call(&mut r, 10, write, input_args),
                    EmulationAction::Return(-(EINVAL as isize))
                );
                assert_eq!(
                    call(&mut r, 10, read, output_args),
                    EmulationAction::Return(-(EINVAL as isize))
                );
            } else {
                assert_eq!(
                    call(&mut r, 10, write, input_args),
                    EmulationAction::Return(count as isize)
                );
                assert_eq!(
                    call(&mut r, 10, read, output_args),
                    EmulationAction::Return(count as isize)
                );
                assert_eq!(&destination[..count], &source[..count]);
                assert!(destination[count..].iter().all(|&byte| byte == 0));
            }
        }
        assert_eq!(source, destination);
    }
}

#[test]
fn late_vectored_input_fault_does_not_publish_a_partial_packet() {
    for number in [SYS_WRITEV, SYS_SENDMSG] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
        let bytes = *b"ab";
        let mut iov = [
            Iov {
                pointer: bytes.as_ptr() as Word,
                len: 1,
            },
            Iov {
                pointer: bytes[1..].as_ptr() as Word,
                len: 1,
            },
        ];
        let mut msg = header(&mut iov, &mut []);
        let mut args = [a as Word, iov.as_ptr() as Word, 2, 0, 0, 0];
        if number == SYS_SENDMSG {
            args = [a as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0];
        }
        r.bad_read = iov[1].pointer;
        assert_eq!(
            call(&mut r, 10, number, args),
            EmulationAction::Return(-(EFAULT as isize))
        );
        let mut output = [0; 2];
        assert_eq!(
            receive(&mut r, b, &mut output),
            EmulationAction::Return(-(EAGAIN as isize))
        );
        r.bad_read = Word::MAX;
        assert_eq!(call(&mut r, 10, number, args), EmulationAction::Return(2));
        assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(2));
        assert_eq!(output, bytes);
    }
}

#[test]
fn stream_burst_reuses_payload_storage_and_avoids_receive_gather_allocation() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    ALLOCATION_COUNT.with(|count| count.set(Some(0)));
    for sequence in 0..128u64 {
        assert_eq!(send(&mut r, a, &sequence.to_ne_bytes()), EmulationAction::Return(8));
    }
    let sends = ALLOCATION_COUNT.with(|count| count.replace(None).unwrap());
    let receiver = r.linux_file(10, b as Word).unwrap().resource;
    let appended = option_env!("NANAMI_UNIX_STREAM_APPEND") != Some("0");
    assert_eq!(r.unix_sockets.get(receiver).unwrap().packets.len(), if appended { 1 } else { 128 });
    let mut output = [0u8; 1024];
    ALLOCATION_COUNT.with(|count| count.set(Some(0)));
    assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(1024));
    let reads = ALLOCATION_COUNT.with(|count| count.replace(None).unwrap());
    for (sequence, bytes) in output.chunks_exact(8).enumerate() {
        assert_eq!(bytes, &(sequence as u64).to_ne_bytes());
    }
    eprintln!("128 stream sends: allocations={sends}; receive allocations={reads}");
    if appended {
        assert!(sends <= 12, "send allocations={sends}");
        assert_eq!(reads, 0);
    } else {
        assert!(sends >= 128);
        assert_eq!(reads, 0, "coalesced receive reuses owned scratch");
    }
}

#[test]
fn drained_stream_roundtrips_preserve_payloads_at_varying_lengths() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let mut input = [0x31u8; 4096];
    let mut output = [0u8; 4096];
    // Warm the packet deque and largest small payload in both directions.
    for [sender, receiver] in [[a, b], [b, a]] {
        assert_eq!(send(&mut r, sender, &input), EmulationAction::Return(4096));
        assert_eq!(receive(&mut r, receiver, &mut output), EmulationAction::Return(4096));
    }
    ALLOCATION_COUNT.with(|count| count.set(Some(0)));
    for length in [8, 24, 64, 512, 4096] {
        for sequence in 0..32 {
            input.fill(sequence);
            for [sender, receiver] in [[a, b], [b, a]] {
                output.fill(0xcc);
                assert_eq!(send(&mut r, sender, &input[..length]), EmulationAction::Return(length as isize));
                assert_eq!(receive(&mut r, receiver, &mut output[..length]), EmulationAction::Return(length as isize));
                assert_eq!(&output[..length], &input[..length]);
                assert!(output[length..].iter().all(|byte| *byte == 0xcc));
                let id = r.linux_file(10, receiver as Word).unwrap().resource;
                let socket = r.unix_sockets.get(id).unwrap();
                assert!(socket.packets.is_empty());
                assert_eq!((socket.queued_bytes, socket.queued_rights), (0, 0));
            }
        }
    }
    let allocations = ALLOCATION_COUNT.with(|count| count.replace(None).unwrap());
    println!("UNIX-DRAINED-ROUNDTRIPS messages=320 allocations={allocations}");
    assert_eq!(allocations, 0);
}

#[test]
fn drained_stream_growing_messages_amortize_spare_allocation() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let input = [0x5a; 4096];
    let mut output = [0xcc; 4096];
    ALLOCATION_COUNT.with(|count| count.set(Some(0)));
    for length in (8..=4096).step_by(8) {
        assert_eq!(send(&mut r, a, &input[..length]), EmulationAction::Return(length as isize));
        assert_eq!(receive(&mut r, b, &mut output[..length]), EmulationAction::Return(length as isize));
        assert_eq!(&output[..length], &input[..length]);
        let id = r.linux_file(10, b as Word).unwrap().resource;
        let socket = r.unix_sockets.get(id).unwrap();
        assert!(socket.packets.is_empty());
        assert_eq!(socket.queued_bytes, 0);
    }
    let allocations = ALLOCATION_COUNT.with(|count| count.replace(None).unwrap());
    println!("UNIX-GROWING-SPARE messages=512 allocations={allocations}");
    assert!(allocations <= 12, "growing spare allocations={allocations}");
}

#[test]
fn drained_spare_growth_failures_publish_neither_payload_nor_readiness() {
    for allocation_failure in [true, false] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
        assert_eq!(send(&mut r, a, b"oldbytes"), EmulationAction::Return(8));
        assert_eq!(receive(&mut r, b, &mut [0; 8]), EmulationAction::Return(8));
        let input = [0x37; 10];
        let iov = [Iov { pointer: input.as_ptr() as Word, len: 9 },
            Iov { pointer: input[9..].as_ptr() as Word, len: 1 }];
        let args = [a as Word, iov.as_ptr() as Word, 2, 0, 0, 0];
        r.readiness_changes = 0;
        if allocation_failure {
            FAIL_ALLOCATION.with(|fail| fail.set(true));
        } else {
            r.bad_read = iov[1].pointer;
        }
        let errno = if allocation_failure { ENOMEM } else { EFAULT };
        assert_eq!(call(&mut r, 10, SYS_WRITEV, args), EmulationAction::Return(-(errno as isize)));
        assert!(!FAIL_ALLOCATION.with(|fail| fail.get()));
        assert_eq!(r.readiness_changes, 0);
        let id = r.linux_file(10, b as Word).unwrap().resource;
        let socket = r.unix_sockets.get_mut(id).unwrap();
        assert!(socket.packets.is_empty());
        assert_eq!((socket.queued_bytes, socket.queued_rights), (0, 0));
        let spare = socket.take_stream_buffer();
        assert!(spare.is_empty());
        assert_eq!(spare.capacity(), if allocation_failure { 8 } else { 16 });
        socket.recycle_stream_buffer(spare);
        r.bad_read = Word::MAX;
        assert_eq!(call(&mut r, 10, SYS_WRITEV, args), EmulationAction::Return(10));
        let mut output = [0; 10];
        assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(10));
        assert_eq!(output, input);
    }
}

#[test]
fn stream_spare_retains_one_small_allocation_and_rejects_large_or_closed_buffers() {
    use unix_sockets::{Credentials, Kind, Sockets, STREAM_SPARE_BYTES};
    let mut sockets = Sockets::new();
    for kind in [Kind::Stream, Kind::Datagram, Kind::SeqPacket] {
        let id = sockets.create(kind, Credentials::default(), false).unwrap();
        let socket = sockets.get_mut(id).unwrap();
        socket.recycle_stream_buffer(vec![0xa5; 64]);
        socket.recycle_stream_buffer(vec![0x5a; STREAM_SPARE_BYTES]);
        socket.recycle_stream_buffer(vec![0xee; STREAM_SPARE_BYTES + 1]);
        let spare = socket.take_stream_buffer();
        assert_eq!(spare.len(), 0);
        assert_eq!(spare.capacity(), if kind == Kind::Stream { STREAM_SPARE_BYTES } else { 0 });
        assert_eq!(socket.take_stream_buffer().capacity(), 0);
        socket.read_closed = true;
        socket.recycle_stream_buffer(spare);
        assert_eq!(socket.take_stream_buffer().capacity(), 0);
    }
}

#[test]
fn drained_stream_survives_late_copyin_peek_and_copyout_faults() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    assert_eq!(send(&mut r, a, b"oldbytes"), EmulationAction::Return(8));
    assert_eq!(receive(&mut r, b, &mut [0; 8]), EmulationAction::Return(8));
    let input = *b"ab";
    let mut iov = [Iov { pointer: input.as_ptr() as Word, len: 1 },
        Iov { pointer: input[1..].as_ptr() as Word, len: 1 }];
    let mut msg = header(&mut iov, &mut []);
    let args = [a as Word, &mut msg as *mut _ as Word, MSG_DONTWAIT, 0, 0, 0];
    r.bad_read = iov[1].pointer;
    r.readiness_changes = 0;
    assert_eq!(call(&mut r, 10, SYS_SENDMSG, args), EmulationAction::Return(-(EFAULT as isize)));
    assert_eq!(r.readiness_changes, 0);
    let id = r.linux_file(10, b as Word).unwrap().resource;
    assert!(r.unix_sockets.get(id).unwrap().packets.is_empty());
    r.bad_read = Word::MAX;
    assert_eq!(call(&mut r, 10, SYS_SENDMSG, args), EmulationAction::Return(2));
    let mut output = [0xcc; 8];
    let peek = [b as Word, output.as_mut_ptr() as Word, output.len(), MSG_PEEK, 0, 0];
    assert_eq!(call(&mut r, 10, SYS_RECVFROM, peek), EmulationAction::Return(2));
    assert_eq!(&output[..2], b"ab");
    assert_eq!(r.unix_sockets.get(id).unwrap().queued_bytes, 2);
    r.bad_write = output.as_mut_ptr() as Word;
    assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(-(EFAULT as isize)));
    assert_eq!(r.unix_sockets.get(id).unwrap().queued_bytes, 2);
    assert_eq!(r.unix_sockets.get_mut(id).unwrap().take_stream_buffer().capacity(), 0);
    r.bad_write = Word::MAX;
    assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(2));
    assert_eq!(&output[..2], b"ab");
    assert!(output[2..].iter().all(|byte| *byte == 0xcc));
    assert_eq!(send(&mut r, a, b"safe"), EmulationAction::Return(4));
    assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(4));
    assert_eq!(&output[..4], b"safe");
    assert_eq!(call(&mut r, 10, SYS_SHUTDOWN, [b as Word, 0, 0, 0, 0, 0]), EmulationAction::Return(0));
    assert_eq!(r.unix_sockets.get_mut(id).unwrap().take_stream_buffer().capacity(), 0);
}

#[test]
fn failed_append_restores_existing_payload_and_offset_after_a_late_iovec_fault() {
    for number in [SYS_WRITEV, SYS_SENDMSG] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
        assert_eq!(send(&mut r, a, b"prefix"), EmulationAction::Return(6));
        assert_eq!(receive(&mut r, b, &mut [0u8; 2]), EmulationAction::Return(2));
        let bytes = *b"ab";
        let mut iov = [Iov { pointer: bytes.as_ptr() as Word, len: 1 }, Iov { pointer: bytes[1..].as_ptr() as Word, len: 1 }];
        let mut msg = header(&mut iov, &mut []);
        let args = if number == SYS_WRITEV {
            [a as Word, iov.as_ptr() as Word, 2, 0, 0, 0]
        } else {
            [a as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0]
        };
        r.bad_read = iov[1].pointer;
        assert_eq!(call(&mut r, 10, number, args), EmulationAction::Return(-(EFAULT as isize)));
        let receiver = r.linux_file(10, b as Word).unwrap().resource;
        let queue = r.unix_sockets.get(receiver).unwrap();
        assert_eq!(queue.queued_bytes, 4);
        assert_eq!(queue.packets.len(), 1);
        assert_eq!(queue.packets[0].offset, 2);
        assert_eq!(queue.packets[0].data, b"prefix");
        r.bad_read = Word::MAX;
        assert_eq!(call(&mut r, 10, number, args), EmulationAction::Return(2));
        let mut output = [0; 6];
        assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(6));
        assert_eq!(&output, b"efixab");
    }
}

#[test]
fn bulk_vector_sends_gather_once_and_keep_queue_truncation_and_record_bytes() {
    for kind in [1, 2, 5] {
        for number in [SYS_WRITEV, SYS_SENDMSG] {
            for sizes in [vec![20000, 19000], vec![20000, 7, 19000], vec![20000, 7, 19000, 11]] {
                let mut r = Runtime::new();
                let [a, b] = pair(&mut r, kind | LINUX_SOCK_NONBLOCK);
                let sources: Vec<Vec<u8>> = sizes.iter().enumerate()
                    .map(|(i, &n)| vec![i as u8 + 1; n]).collect();
                let mut iov = vec![Iov { pointer: 0, len: 0 }];
                iov.extend(sources.iter().map(|s| Iov { pointer: s.as_ptr() as Word, len: s.len() }));
                let mut msg = header(&mut iov, &mut []);
                let args = if number == SYS_WRITEV {
                    [a as Word, iov.as_ptr() as Word, iov.len(), 0, 0, 0]
                } else { [a as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0] };
                let bytes = sizes.iter().sum::<usize>();
                r.direct_input.set(0);
                assert_eq!(call(&mut r, 10, number, args), EmulationAction::Return(bytes as isize));
                assert_eq!(r.direct_input.get(), 1);
                let mut output = vec![0xcc; bytes + 8];
                assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(bytes as isize));
                let expected: Vec<u8> = sources.iter().flatten().copied().collect();
                assert_eq!(&output[..bytes], expected);
                assert!(output[bytes..].iter().all(|b| *b == 0xcc));
            }
        }
    }
    // Stream backpressure accepts only part of the final field. An unread
    // trailing bad pointer must not change that accepted-prefix result.
    let mut r = Runtime::new(); let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let prefix = vec![0x55; 40000];
    assert_eq!(send(&mut r, a, &prefix), EmulationAction::Return(40000));
    let first = vec![0x61; 20000]; let second = vec![0x62; 20000];
    let iov = [Iov { pointer: first.as_ptr() as Word, len: first.len() },
        Iov { pointer: second.as_ptr() as Word, len: second.len() },
        Iov { pointer: Word::MAX - 1, len: 1 }];
    r.direct_input.set(0);
    assert_eq!(call(&mut r, 10, SYS_WRITEV, [a as Word, iov.as_ptr() as Word, 3, 0, 0, 0]),
        EmulationAction::Return(25536));
    assert_eq!(r.direct_input.get(), 1);
    let mut output = vec![0; 65536];
    assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(65536));
    assert_eq!(&output[..40000], prefix);
    assert_eq!(&output[40000..60000], first);
    assert_eq!(&output[60000..], &second[..5536]);
}

#[test]
fn failed_bulk_append_restores_payload_offset_and_rights_before_retry() {
    for rights in [false, true] {
        for number in [SYS_WRITEV, SYS_SENDMSG] {
            if rights && number == SYS_WRITEV { continue; }
            let mut r = Runtime::new(); let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
            assert_eq!(send(&mut r, a, b"prefix"), EmulationAction::Return(6));
            assert_eq!(receive(&mut r, b, &mut [0; 2]), EmulationAction::Return(2));
            let first = vec![0x61; 20000]; let second = vec![0x62; 19000];
            let mut iov = [Iov { pointer: first.as_ptr() as Word, len: first.len() },
                Iov { pointer: second.as_ptr() as Word, len: second.len() }];
            let event = eventfd::create(&mut r, 10, 7, 0).unwrap();
            let mut control = [0; 24];
            control[..8].copy_from_slice(&20u64.to_ne_bytes());
            control[8..12].copy_from_slice(&1u32.to_ne_bytes());
            control[12..16].copy_from_slice(&1u32.to_ne_bytes());
            control[16..20].copy_from_slice(&(event as i32).to_ne_bytes());
            let mut msg = header(&mut iov, if rights { &mut control } else { &mut [] });
            let args = if number == SYS_WRITEV { [a as Word, iov.as_ptr() as Word, 2, 0, 0, 0] }
                else { [a as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0] };
            r.bad_read = iov[1].pointer; r.readiness_changes = 0;
            let receiver = r.linux_file(10, b as Word).unwrap().resource;
            assert_eq!(call(&mut r, 10, number, args), EmulationAction::Return(-(EFAULT as isize)));
            let queue = r.unix_sockets.get(receiver).unwrap();
            assert_eq!((queue.queued_bytes, queue.queued_rights, queue.packets.len()), (4, 0, 1));
            assert_eq!(queue.packets[0].offset, 2);
            assert_eq!(queue.packets[0].data, b"prefix");
            assert_eq!(r.readiness_changes, 0);
            r.bad_read = Word::MAX; r.direct_input.set(0);
            assert_eq!(call(&mut r, 10, number, args), EmulationAction::Return(39000));
            assert_eq!(r.direct_input.get(), 1);
            let queue = r.unix_sockets.get(receiver).unwrap();
            assert_eq!(queue.queued_bytes, 39004);
            assert_eq!(queue.queued_rights, usize::from(rights));
            assert_eq!(queue.packets.len(), if rights { 2 } else { 1 });
            let mut output = vec![0; 39004];
            assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(39004));
            assert_eq!(&output[..4], b"efix");
            assert_eq!(&output[4..20004], first);
            assert_eq!(&output[20004..], second);
        }
    }
}

#[test]
fn failed_append_allocation_keeps_the_original_queue_readable() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    assert_eq!(send(&mut r, a, b"original"), EmulationAction::Return(8));
    FAIL_ALLOCATION.with(|fail| fail.set(true));
    assert_eq!(send(&mut r, a, b"extra"), EmulationAction::Return(-(ENOMEM as isize)));
    assert!(!FAIL_ALLOCATION.with(|fail| fail.get()));
    let receiver = r.linux_file(10, b as Word).unwrap().resource;
    assert_eq!(r.unix_sockets.get(receiver).unwrap().queued_bytes, 8);
    let mut output = [0; 8];
    assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(8));
    assert_eq!(&output, b"original");
}

#[test]
fn repeated_partial_reads_and_appends_keep_storage_and_byte_backpressure_bounded() {
    use state::unix_sockets::QUEUE_BYTES;
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let input = vec![0x31; QUEUE_BYTES];
    assert_eq!(send(&mut r, a, &input), EmulationAction::Return(QUEUE_BYTES as isize));
    let receiver = r.linux_file(10, b as Word).unwrap().resource;
    let mut output = vec![0u8; QUEUE_BYTES / 2];
    for _ in 0..32 {
        assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(output.len() as isize));
        assert!(output.iter().all(|byte| *byte == 0x31));
        assert_eq!(send(&mut r, a, &input[..output.len()]), EmulationAction::Return(output.len() as isize));
        let queue = r.unix_sockets.get(receiver).unwrap();
        assert_eq!(queue.queued_bytes, QUEUE_BYTES);
        for packet in &queue.packets {
            assert!(packet.data.len() <= 2 * QUEUE_BYTES);
            assert!(packet.data.capacity() <= 2 * QUEUE_BYTES);
        }
    }
    assert_eq!(send(&mut r, a, b"x"), EmulationAction::Return(-(EAGAIN as isize)));
}

#[test]
fn tiny_interleaved_reads_and_appends_do_not_compact_the_whole_live_queue() {
    if option_env!("NANAMI_UNIX_STREAM_APPEND") == Some("0") {
        return;
    }
    use state::unix_sockets::QUEUE_BYTES;
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    assert_eq!(send(&mut r, a, &vec![0x31; QUEUE_BYTES]), EmulationAction::Return(QUEUE_BYTES as isize));
    for _ in 0..16 {
        let mut byte = [0u8];
        assert_eq!(receive(&mut r, b, &mut byte), EmulationAction::Return(1));
        assert_eq!(byte, [0x31]);
        assert_eq!(send(&mut r, a, &[0x31]), EmulationAction::Return(1));
    }
    let receiver = r.linux_file(10, b as Word).unwrap().resource;
    let queue = r.unix_sockets.get(receiver).unwrap();
    assert_eq!(queue.queued_bytes, QUEUE_BYTES);
    assert_eq!(queue.packets.len(), 1);
    assert_eq!(queue.packets[0].offset, 16);
    assert_eq!(queue.packets[0].data.len(), QUEUE_BYTES + 16);
}

#[test]
fn large_consumed_prefix_compaction_is_transactional_on_oom_and_guest_fault() {
    use state::unix_sockets::QUEUE_BYTES;
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let input = vec![0x31; QUEUE_BYTES];
    assert_eq!(send(&mut r, a, &input), EmulationAction::Return(QUEUE_BYTES as isize));
    assert_eq!(receive(&mut r, b, &mut vec![0; QUEUE_BYTES / 2]), EmulationAction::Return((QUEUE_BYTES / 2) as isize));
    assert_eq!(send(&mut r, a, &input[..QUEUE_BYTES / 2]), EmulationAction::Return((QUEUE_BYTES / 2) as isize));
    assert_eq!(receive(&mut r, b, &mut vec![0; QUEUE_BYTES - 1]), EmulationAction::Return((QUEUE_BYTES - 1) as isize));
    let receiver = r.linux_file(10, b as Word).unwrap().resource;
    let queue = r.unix_sockets.get(receiver).unwrap();
    assert_eq!(queue.queued_bytes, 1);
    let old_data = queue.packets[0].data.clone();
    let old_offset = queue.packets[0].offset;
    if option_env!("NANAMI_UNIX_STREAM_APPEND") != Some("0") {
        assert!(old_data.len() + QUEUE_BYTES - 1 > 2 * QUEUE_BYTES);
    }
    FAIL_ALLOCATION.with(|fail| fail.set(true));
    assert_eq!(send(&mut r, a, &input[..QUEUE_BYTES - 1]), EmulationAction::Return(-(ENOMEM as isize)));
    let iov = [Iov { pointer: input.as_ptr() as Word, len: QUEUE_BYTES - 2 }, Iov { pointer: 1, len: 1 }];
    r.bad_read = 1;
    assert_eq!(call(&mut r, 10, SYS_WRITEV, [a as Word, iov.as_ptr() as Word, 2, 0, 0, 0]), EmulationAction::Return(-(EFAULT as isize)));
    let queue = r.unix_sockets.get(receiver).unwrap();
    assert_eq!(queue.queued_bytes, 1);
    assert_eq!(queue.packets[0].offset, old_offset);
    assert_eq!(queue.packets[0].data, old_data);
    r.bad_read = Word::MAX;
    assert_eq!(send(&mut r, a, &input[..QUEUE_BYTES - 1]), EmulationAction::Return((QUEUE_BYTES - 1) as isize));
    let mut output = vec![0; QUEUE_BYTES];
    assert_eq!(receive(&mut r, b, &mut output), EmulationAction::Return(QUEUE_BYTES as isize));
    assert!(output.iter().all(|byte| *byte == 0x31));
}

#[test]
fn vectored_stream_receive_stops_at_rights_barrier_without_framing_plain_writes() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    let event = eventfd::create(&mut r, 10, 1, 0).unwrap();
    let first = b"ab";
    let second = b"c";
    let iov = [
        Iov {
            pointer: first.as_ptr() as Word,
            len: first.len(),
        },
        Iov {
            pointer: second.as_ptr() as Word,
            len: second.len(),
        },
    ];
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_WRITEV,
            [a as Word, iov.as_ptr() as Word, 2, 0, 0, 0]
        ),
        EmulationAction::Return(3)
    );
    assert_eq!(
        send_rights(&mut r, a, &[event as i32], b"de"),
        EmulationAction::Return(2)
    );
    assert_eq!(send(&mut r, a, b"fghi"), EmulationAction::Return(4));
    let mut head = [0];
    let mut tail = [0; 16];
    let mut iov = [
        Iov {
            pointer: head.as_mut_ptr() as Word,
            len: 1,
        },
        Iov {
            pointer: tail.as_mut_ptr() as Word,
            len: tail.len(),
        },
    ];
    let mut control = [0; 24];
    let mut msg = header(&mut iov, &mut control);
    assert_eq!(
        call(
            &mut r,
            10,
            SYS_RECVMSG,
            [b as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0]
        ),
        EmulationAction::Return(5)
    );
    assert_eq!(&head, b"a");
    assert_eq!(&tail[..4], b"bcde");
    assert_eq!(msg.control_len, 24);
    assert_eq!(receive(&mut r, b, &mut tail), EmulationAction::Return(4));
    assert_eq!(&tail[..4], b"fghi");
}

#[test]
fn malformed_or_unsupported_control_headers_never_enqueue_data() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, 1 | LINUX_SOCK_NONBLOCK);
    for (length, level, kind, error) in [
        (8u64, 1u32, 1u32, EINVAL),
        (25, 1, 1, EINVAL),
        (17, 1, 1, EINVAL),
        (16, 2, 1, EOPNOTSUPP),
        (16, 1, 2, EINVAL),
        (16, 1, 3, EOPNOTSUPP),
    ] {
        let mut control = [0; 24];
        control[..8].copy_from_slice(&length.to_ne_bytes());
        control[8..12].copy_from_slice(&level.to_ne_bytes());
        control[12..16].copy_from_slice(&kind.to_ne_bytes());
        let bytes = b"x";
        let mut iov = [Iov {
            pointer: bytes.as_ptr() as Word,
            len: 1,
        }];
        let mut msg = header(&mut iov, &mut control);
        assert_eq!(
            call(
                &mut r,
                10,
                SYS_SENDMSG,
                [a as Word, &mut msg as *mut _ as Word, 0, 0, 0, 0]
            ),
            EmulationAction::Return(-(error as isize))
        );
        assert_eq!(
            receive(&mut r, b, &mut [0]),
            EmulationAction::Return(-(EAGAIN as isize))
        );
    }
}

fn enable_passcred(r: &mut Runtime, receiver: i32) {
    let on = 1u32;
    assert_eq!(call(r, 10, SYS_SETSOCKOPT, [
        receiver as Word, 1, 16, &on as *const _ as Word, 4, 0,
    ]), EmulationAction::Return(0));
}

#[test]
fn stream_passcred_stops_at_a_change_of_sender_and_preserves_peek() {
    let mut r = Runtime::new();
    let [a,b] = pair(&mut r, 1);
    enable_passcred(&mut r, b);
    let file = r.linux_file(10, a as Word).unwrap();
    let other = r.allocate_linux_file(20, file, 0).unwrap();
    assert_eq!(send(&mut r, a, b"ab"), EmulationAction::Return(2));
    assert_eq!(call(&mut r, 20, SYS_WRITE, [other, b"cd".as_ptr() as Word, 2, 0, 0, 0]),
        EmulationAction::Return(2));
    for (flags, expected, pid) in [(MSG_PEEK, b"ab", 10u32), (0, b"ab", 10), (0, b"cd", 20)] {
        let mut out = [0u8; 4];
        let mut control = [0u8; 32];
        let mut iov = [Iov { pointer: out.as_mut_ptr() as Word, len: out.len() }];
        let mut msg = header(&mut iov, &mut control);
        assert_eq!(call(&mut r, 10, SYS_RECVMSG,
            [b as Word, &mut msg as *mut _ as Word, flags, 0, 0, 0]), EmulationAction::Return(2));
        assert_eq!(&out[..2], expected);
        assert_eq!(msg.control_len, 32);
        assert_eq!(msg.flags, 0);
        assert_eq!(&control[16..20], &pid.to_ne_bytes());
    }
}

#[test]
fn passcred_budgets_aligned_control_space_before_installing_rights() {
    for size in [0, 15, 16, 19, 27, 28, 31, 32, 51, 52, 56] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, 5);
        enable_passcred(&mut r, b);
        let [other, _] = pair(&mut r, 1);
        assert_eq!(send_rights(&mut r, a, &[other], b"z"), EmulationAction::Return(1));
        let mut out = [0u8; 1];
        let mut control = [0xffu8; 60];
        let mut iov = [Iov { pointer: out.as_mut_ptr() as Word, len: out.len() }];
        let mut msg = header(&mut iov, &mut control[..size]);
        assert_eq!(call(&mut r, 10, SYS_RECVMSG,
            [b as Word, &mut msg as *mut _ as Word, MSG_CMSG_CLOEXEC, 0, 0, 0]),
            EmulationAction::Return(1));
        assert_eq!(out, *b"z");
        assert_eq!(msg.flags & 8 != 0, size < 52);
        assert_eq!(msg.control_len, if size < 16 { 0 } else if size < 52 { size.min(32) } else { size });
        assert!(control[size..].iter().all(|&byte| byte == 0xff));
        if size >= 16 {
            assert_eq!(&control[..8], &(size.min(28) as u64).to_ne_bytes());
            assert_eq!(&control[12..16], &2u32.to_ne_bytes());
        }
        if size >= 52 {
            assert_eq!(&control[44..48], &1u32.to_ne_bytes());
            let fd = u32::from_ne_bytes(control[48..52].try_into().unwrap()) as Word;
            let got = r.linux_file(10, fd).unwrap();
            assert_eq!(got.resource, r.linux_file(10, other as Word).unwrap().resource);
            assert_ne!(got.flags & LINUX_FD_CLOEXEC, 0);
        }
    }
}

#[path = "guest-record-transport.rs"]
mod guest_records;
use guest_records::*;

#[test]
fn freebsd_rights_use_32bit_lengths_and_leave_the_next_word_untouched() {
    let mut r = Runtime::new();
    r.managed_process_mut(10).unwrap().personality = state::OsPersonality::FreeBsd;
    let [sender, receiver] = pair(&mut r, 1);
    let fd = eventfd::allocate(&mut r, 10, LinuxFileKind::DmaBuf,
        poll_objects::Object::DmaBuf(poll_objects::DmaBuf {
            memory: 123, offset: 4096, bytes: 8192, writable: true,
        }), 0).unwrap();
    let id = r.linux_file(10, fd).unwrap().resource;
    let mut byte = 42u8;
    let mut vector = Iov { pointer: &mut byte as *mut u8 as Word, len: 1 };
    let mut control = [20u32, 0xffff, 1, 0, fd as u32, 0];
    let mut header = [0, 0, &mut vector as *mut _ as Word, 0xdead_beef_0000_0001,
        control.as_mut_ptr() as Word, 0xffff_ffff_0000_0018, Word::MAX];
    let pointer = header.as_mut_ptr() as Word;
    control[0] = 15;
    assert_eq!(call(&mut r, 10, SYS_SENDMSG, [sender as Word, pointer, 0, 0, 0, 0]),
               EmulationAction::Return(-(EINVAL as isize)));
    control[0] = 20;
    assert_eq!(call(&mut r, 10, SYS_SENDMSG, [sender as Word, pointer, 0, 0, 0, 0]),
               EmulationAction::Return(1));
    close_linux_fd(&mut r, 10, fd).unwrap();
    control.fill(u32::MAX);
    byte = 0;
    assert_eq!(call(&mut r, 10, SYS_RECVMSG, [receiver as Word, pointer, MSG_CMSG_CLOEXEC, 0, 0, 0]),
               EmulationAction::Return(1));
    assert_eq!((byte, header[5], header[6]), (42, 24, Word::MAX));
    assert_eq!(&control[..4], &[20, 0xffff, 1, 0]);
    let received = control[4] as Word;
    let file = r.linux_file(10, received).unwrap();
    assert_eq!((file.resource, file.flags & LINUX_FD_CLOEXEC), (id, LINUX_FD_CLOEXEC));
    close_linux_fd(&mut r, 10, received).unwrap();
    assert!(r.poll_objects.get(id).is_none());
}

#[test]
fn queued_sender_and_peer_credentials_use_the_receivers_pid_namespace() {
    let mut rt = Runtime::new();
    let original = credentials(&rt, 10).unwrap();
    rt.managed[1].rootfs.pid_namespace = pid_model::PidNamespace::INITIAL.child(20);
    let inside = credentials(&rt, 20).unwrap();
    assert_eq!(visible_credentials(&rt, 20, inside).unwrap().pid, 1);
    assert_eq!(visible_credentials(&rt, 20, original).unwrap().pid, 0);
    assert_eq!(visible_credentials(&rt, 10, inside).unwrap().pid, 20);
    rt.managed[0].rootfs.pid_namespace = rt.managed[1].rootfs.pid_namespace;
    rt.managed.pop();
    assert_eq!(visible_credentials(&rt, 10, inside).unwrap().pid, 1);
}

#[test]
fn waitall_rearms_partial_stream_reads_including_appends() {
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, LINUX_SOCK_STREAM);
    let mut output = [0u8; 4];
    let args = [b as Word, output.as_mut_ptr() as Word, output.len(), 0x100, 0, 0];
    assert_eq!(send(&mut r, a, b"a"), EmulationAction::Return(1));
    assert_eq!(call(&mut r, 10, SYS_RECVFROM, args), EmulationAction::Park);
    let wait = r.managed[0].readiness_wait.unwrap();
    r.readiness_changes = 0;
    assert_eq!(send(&mut r, a, b"bc"), EmulationAction::Return(2));
    assert_ne!(r.readiness_changes & READY_UNIX_READ, 0);
    assert_eq!(unix::retry(&mut r, 10, wait.context), Some(Err(EAGAIN)));
    assert_eq!(output, [0; 4]);
    r.readiness_changes = 0;
    assert_eq!(send(&mut r, a, b"d"), EmulationAction::Return(1));
    assert_ne!(r.readiness_changes & READY_UNIX_READ, 0);
    assert_eq!(unix::retry(&mut r, 10, wait.context), Some(Ok(4)));
    assert_eq!(&output, b"abcd");
}

#[test]
fn waitall_returns_a_short_read_at_eof_or_on_nonblocking_and_message_sockets() {
    for (kind, flags, eof) in [
        (LINUX_SOCK_STREAM, 0, true),
        (LINUX_SOCK_STREAM, MSG_DONTWAIT, false),
        (LINUX_SOCK_STREAM | LINUX_SOCK_NONBLOCK, 0, false),
        (LINUX_SOCK_DGRAM, 0, false),
        (SOCK_SEQPACKET, 0, false),
    ] {
        let mut r = Runtime::new();
        let [a, b] = pair(&mut r, kind);
        let mut output = [0u8; 4];
        let args = [b as Word, output.as_mut_ptr() as Word, output.len(), 0x100 | flags, 0, 0];
        assert_eq!(send(&mut r, a, b"ok"), EmulationAction::Return(2));
        if eof {
            assert_eq!(call(&mut r, 10, SYS_SHUTDOWN, [a as Word, 1, 0, 0, 0, 0]),
                EmulationAction::Return(0));
        }
        assert_eq!(call(&mut r, 10, SYS_RECVFROM, args), EmulationAction::Return(2));
        assert_eq!(&output, b"ok\0\0");
    }
}

#[test]
fn private_readiness_excludes_remote_fds_and_queued_rights_on_either_end() {
    use unix_sockets::{Address, Packet};
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, LINUX_SOCK_STREAM);
    let input = r.linux_file(10, b as Word).unwrap();
    let output = r.linux_file(10, a as Word).unwrap();
    let initial = unix::readiness(&r, input.resource).unwrap();
    assert_eq!(local_readiness::poll_mask(&r, 10, b), Some(initial));
    for held in [input, output] {
        let remote = r.allocate_linux_file(20, held, 0).unwrap();
        assert_eq!(local_readiness::poll_mask(&r, 10, b), None);
        r.clear_linux_file(20, remote).unwrap();
        let socket = r.unix_sockets.get_mut(output.resource).unwrap();
        socket.packets.push_back(Packet {
            sender: Default::default(), data: vec![1], offset: 0,
            rights: vec![held], source: Address::UNNAMED,
        });
        socket.queued_bytes = 1;
        socket.queued_rights = 1;
        assert_eq!(local_readiness::poll_mask(&r, 10, b), None);
        let socket = r.unix_sockets.get_mut(output.resource).unwrap();
        socket.packets.clear();
        socket.queued_bytes = 0;
        socket.queued_rights = 0;
        assert_eq!(local_readiness::poll_mask(&r, 10, b), Some(initial));
    }
    let [_, d] = pair(&mut r, LINUX_SOCK_DGRAM);
    assert_eq!(local_readiness::poll_mask(&r, 10, d), None);
    assert_eq!(local_readiness::poll_mask(&r, 10, -1), Some(0));
    assert_eq!(local_readiness::poll_mask(&r, 10, i32::MAX), Some(LINUX_POLLNVAL));
}

#[test]
fn local_epoll_requires_private_ownership_and_quiet_level_triggered_sources() {
    use poll_objects::{Epoll, Object, Watch, EPOLL_EDGE};
    let mut r = Runtime::new();
    let [a, b] = pair(&mut r, LINUX_SOCK_STREAM);
    let input = r.linux_file(10, b as Word).unwrap();
    let output = r.linux_file(10, a as Word).unwrap();
    let id = r.poll_objects.insert(Object::Epoll(Epoll {
        watches: vec![Watch {
            fd: b as Word, file: input, terminal: 0, events: LINUX_POLLIN as u32,
            data: 1, armed: true, pending: u32::MAX,
        }],
        cursor: 0, source_mask: core::cell::Cell::new(None),
    })).unwrap();
    let epoll = LinuxFile { kind: LinuxFileKind::Epoll, resource: id, ..LinuxFile::EMPTY };
    let fd = r.allocate_linux_file(10, epoll, 0).unwrap();
    assert!(local_readiness::empty_epoll(&r, 10, fd));
    for file in [output, input, epoll] {
        let other = r.allocate_linux_file(20, file, 0).unwrap();
        assert!(!local_readiness::empty_epoll(&r, 10, fd));
        r.clear_linux_file(20, other).unwrap();
    }
    for events in [EPOLL_EDGE, 1 << 30, LINUX_POLLOUT as u32] {
        let Some(Object::Epoll(obj)) = r.poll_objects.get_mut(id) else { unreachable!() };
        obj.watches[0].events = events;
        assert!(!local_readiness::empty_epoll(&r, 10, fd));
    }
    let Some(Object::Epoll(obj)) = r.poll_objects.get_mut(id) else { unreachable!() };
    obj.watches[0].events = LINUX_POLLIN as u32;
    assert!(local_readiness::empty_epoll(&r, 10, fd));
    assert_eq!(send(&mut r, a, b"x"), EmulationAction::Return(1));
    assert!(!local_readiness::empty_epoll(&r, 10, fd));
    assert_ne!(local_readiness::poll_mask(&r, 10, b).unwrap() & LINUX_POLLIN, 0);
}

#[test]
fn empty_receive_requires_exclusive_connected_pair_without_eof_reset_or_packets() {
    use unix_sockets::{Address, Packet};
    let mut r = Runtime::new();
    for kind in [LINUX_SOCK_STREAM, SOCK_SEQPACKET] {
        let [a, b] = pair(&mut r, kind);
        let input = r.linux_file(10, b as Word).unwrap();
        let output = r.linux_file(10, a as Word).unwrap();
        let empty = |r: &Runtime| local_readiness::empty_socket(r, 10, b as Word);
        assert!(empty(&r));
        for held in [input, output] {
            let remote = r.allocate_linux_file(20, held, 0).unwrap();
            assert!(!empty(&r));
            r.clear_linux_file(20, remote).unwrap();
        }
        r.unix_sockets.get_mut(input.resource).unwrap().reset_pending = true;
        assert!(!empty(&r));
        r.unix_sockets.get_mut(input.resource).unwrap().reset_pending = false;
        r.unix_sockets.get_mut(output.resource).unwrap().write_closed = true;
        assert!(!empty(&r));
        r.unix_sockets.get_mut(output.resource).unwrap().write_closed = false;
        r.unix_sockets.get_mut(input.resource).unwrap().read_closed = true;
        assert!(!empty(&r));
        r.unix_sockets.get_mut(input.resource).unwrap().read_closed = false;
        assert!(empty(&r));
        r.unix_sockets.get_mut(input.resource).unwrap().packets.push_back(Packet {
            sender: Default::default(), data: vec![1], offset: 0,
            rights: Vec::new(), source: Address::UNNAMED,
        });
        assert!(!empty(&r));
    }
    let [_, d] = pair(&mut r, LINUX_SOCK_DGRAM);
    assert!(!local_readiness::empty_socket(&r, 10, d as Word));
    assert!(!local_readiness::empty_socket(&r, 10, Word::MAX));
}
