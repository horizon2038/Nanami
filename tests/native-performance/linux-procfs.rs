//! Production procfs lookup, enumeration and Linux text formats; only IPC is mocked.
#![allow(dead_code)]
#[allow(dead_code)]
#[path = "../../nanami/servers/libs/nanami-posix/src/constants.rs"]
mod posix_constants;
extern crate self as nanami_runtime;
extern crate self as nanami_client;
#[path = "../../nanami/servers/uapi/src/vfs.rs"]
mod vfs;
mod inotify {
    pub const PENDING_LIMIT: usize = 37;
}
extern crate alloc;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/syscall_filters.rs"]
mod syscall_filters;
use std::cell::RefCell;
thread_local! {
    static PROCESS_QUERIES: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    static SMP_QUERIES: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    static SMP_ERROR: core::cell::Cell<Option<i32>> = const { core::cell::Cell::new(None) };
}
type Word = usize;
struct SmpInfo { online_cores: Word }
fn map_request_error(error: i32) -> i32 { error }
fn request_nanami_info_smp() -> Result<SmpInfo, i32> {
    SMP_QUERIES.set(SMP_QUERIES.get() + 1);
    if let Some(error) = SMP_ERROR.take() { return Err(error); }
    Ok(SmpInfo { online_cores: 4 })
}
const EACCES: i32 = 13;
const ENOENT: i32 = 2;
const EBADF: i32 = 9;
const EIO: i32 = 5;
const EINVAL: i32 = 22;
const ESRCH: i32 = 3;
const ENOTDIR: i32 = 20;
const EOPNOTSUPP: i32 = 95;
const LINUX_PAGE_SIZE: usize = 4096;
const LINUX_STACK_TOP: usize = usize::MAX;
const LINUX_SIGCHLD: usize = 17;
const LINUX_FD_MAX: usize = 64;
#[path = "../../nanami/servers/apps/alter/shared/src/common/arch.rs"]
mod arch;
// Exercise x86 feature decoding on ARM hosts too, without executing x86 code.
#[cfg(not(target_arch = "x86_64"))]
#[path = "../../nanami/servers/apps/alter/shared/src/common/arch/x86_cpu_info.rs"]
mod x86_cpu_info;
mod posix {
    pub const POSIX_FILE_TYPE_DIRECTORY: usize = 2;
    pub const POSIX_FILE_TYPE_REGULAR: usize = 1;
    pub const POSIX_FILE_TYPE_SYMLINK: usize = crate::posix_constants::POSIX_FILE_TYPE_SYMLINK;
    pub const POSIX_SEEK_CUR: usize = 1;
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/fdinfo.rs"]
mod fdinfo;

const LINUX_F_GETFL: Word = 3;
const LINUX_FD_CLOEXEC: Word = 1;
const LINUX_O_CLOEXEC: Word = 0o2000000;
const ESPIPE: i32 = 29;
#[derive(PartialEq)]
enum LinuxFileKind { Drm, MemoryFile, Terminal }
struct LinuxFile { kind: LinuxFileKind, resource: Word, flags: Word, offset: Word }
impl LinuxFile {
    fn has_posix_backend(&self) -> bool { false }
}
fn sys_fcntl(_: &mut Runtime, _: Word, _: Word, op: Word, _: Word) -> Result<Word, i32> {
    assert_eq!(op, LINUX_F_GETFL);
    Ok(2)
}
fn sys_lseek(_: &mut Runtime, _: Word, _: Word, offset: Word, whence: Word) -> Result<Word, i32> {
    assert_eq!((offset, whence), (0, posix::POSIX_SEEK_CUR));
    Ok(112)
}
mod virtgpu {
    pub fn write_fdinfo(_: &super::Runtime, id: usize, out: &mut impl core::fmt::Write) -> Result<(), i32> {
        writeln!(out, "drm-client-id:\t{id}").map_err(|_| super::EIO)
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/virtual_fs.rs"]
mod virtual_fs;
use virtual_fs::VirtualNode;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/procfs.rs"]
mod procfs;

#[test]
fn cpuinfo_streams_all_native_cpus_with_short_reads_eof_and_seek_offsets() {
    SMP_QUERIES.set(0);
    let mut runtime = Runtime::new();
    let value = virtual_fs::lookup(b"/proc/cpuinfo", false).unwrap().id();
    assert!(virtual_fs::static_file(VirtualNode::ProcCpuInfo).is_none());
    let mut full = vec![0; 16384];
    let len = procfs::read(&mut runtime, 9, value, 0, &mut full).unwrap();
    full.truncate(len);
    let text = core::str::from_utf8(&full).unwrap();
    for cpu in 0..4 {
        assert!(text.contains(&format!("processor\t: {cpu}\n")));
    }
    assert!(!text.contains("processor\t: 4\n"));
    #[cfg(target_arch = "x86_64")]
    {
        let supported = core::arch::x86_64::__cpuid(1).ecx & 1 != 0;
        for line in text.lines().filter(|line| line.starts_with("flags")) {
            assert_eq!(line.split_whitespace().any(|flag| flag == "pni"), supported);
        }
        assert_eq!(text.lines().filter(|line| line.starts_with("flags")).count(), 4);
    }
    for size in [1, 7, 63, 512, 4096] {
        let mut actual = Vec::new();
        let mut chunk = vec![0; size];
        loop {
            let count = procfs::read(&mut runtime, 9, value, actual.len(), &mut chunk).unwrap();
            if count == 0 { break; }
            actual.extend_from_slice(&chunk[..count]);
        }
        assert_eq!(actual, full);
    }
    for offset in [len, len + 1, usize::MAX] {
        assert_eq!(procfs::read(&mut runtime, 9, value, offset, &mut [0; 8]), Ok(0));
    }
    assert_eq!(procfs::read(&mut runtime, 9, value, 0, &mut []), Ok(0));
    assert_eq!(SMP_QUERIES.get(), 1);
    assert_eq!(runtime.proc_cpu_info, full);
}

#[test]
fn cpuinfo_streams_on_allocation_failure_and_retries_after_a_short_cache() {
    let mut runtime = Runtime::new();
    runtime.online_cores = 2;
    SMP_QUERIES.set(0);
    let mut full = String::new();
    arch::write_cpu_info(&mut full, 2).unwrap();
    let mut data = [0; 1024];
    for size in [usize::MAX, 8, 512] {
        let len = procfs::cpu_info(&mut runtime, size, 17, &mut data).unwrap();
        assert_eq!(&data[..len], &full.as_bytes()[17..]);
        assert_eq!(runtime.proc_cpu_info.is_empty(), size != 512);
    }
    assert_eq!(runtime.proc_cpu_info, full.as_bytes());
    assert_eq!(SMP_QUERIES.get(), 0);
}

#[test]
fn sysfs_cpu_directories_coexist_with_graphics_and_render_entries() {
    use virtual_fs::{directory_entry, lookup, render_entry};
    let mut path = String::from("/sys");
    let mut parent = lookup(path.as_bytes(), false).unwrap();
    for (index, name) in [(1, "devices"), (0, "system"), (0, "cpu")] {
        path.push('/');
        path.push_str(name);
        let next = lookup(path.as_bytes(), false).unwrap();
        assert!(next.is_directory());
        assert!(VirtualNode::from_id(next.id()) == Some(next));
        for graphics in [false, true] {
            let child = directory_entry(parent, index, graphics).unwrap();
            assert!(child.node == next);
            assert_eq!(child.name, name.as_bytes());
            assert!(render_entry(parent, index).is_none());
        }
        parent = next;
    }
    for (index, name) in ["online", "possible", "present", "offline"].iter().enumerate() {
        let file = lookup(format!("{path}/{name}").as_bytes(), true).unwrap();
        assert!(file.is_regular_file() && !file.is_directory() && file.is_cpu_list());
        assert!(VirtualNode::from_id(file.id()) == Some(file));
        let child = directory_entry(parent, index, false).unwrap();
        assert!(child.node == file);
        assert_eq!(child.name, name.as_bytes());
    }
    assert!(lookup(format!("{path}/online2").as_bytes(), false).is_none());
    assert!(directory_entry(parent, 4, false).is_none());
    assert!(directory_entry(VirtualNode::Sys, 2, true).is_none());
    let dev = render_entry(VirtualNode::Sys, 2).unwrap();
    assert_eq!(dev.name, b"dev");
    assert!(dev.node == VirtualNode::SysDev);
}

#[test]
fn sysfs_clocksource_reads_follow_the_selected_clock_without_sampling_it() {
    use virtual_fs::{directory_entry, lookup};
    let mut path = String::from("/sys/devices/system");
    let mut parent = lookup(path.as_bytes(), false).unwrap();
    for (index, name) in [(1, "clocksource"), (0, "clocksource0")] {
        path.push('/');
        path.push_str(name);
        let node = lookup(path.as_bytes(), false).unwrap();
        assert!(node.is_directory() && VirtualNode::from_id(node.id()) == Some(node));
        let child = directory_entry(parent, index, false).unwrap();
        assert_eq!(child.name, name.as_bytes());
        assert!(child.node == node);
        parent = node;
    }
    let mut r = Runtime::new();
    for (index, name) in ["current_clocksource", "available_clocksource"].iter().enumerate() {
        let file = lookup(format!("{path}/{name}").as_bytes(), true).unwrap();
        assert!(file.is_regular_file() && !file.is_directory());
        assert!(VirtualNode::from_id(file.id()) == Some(file));
        let child = directory_entry(parent, index, true).unwrap();
        assert!(child.node == file);
        assert_eq!(child.name, name.as_bytes());
        assert!(file.is_clocksource_file());
        let (inode, bytes, kind, _, _) = procfs::read_only_stat(file.id());
        assert_eq!((inode & 0xffff_ffff, inode >> 32, bytes, kind),
            (file.id(), 1 << 16 | 0o100444, 0, posix::POSIX_FILE_TYPE_REGULAR));
        for source in ["timer-server", "hpet", "tsc"] {
            r.clock_reader.0 = source;
            let expected = format!("{source}\n");
            for offset in 0..=expected.len() + 1 {
                let mut out = [0xa5; 3];
                let n = procfs::read(&mut r, 9, file.id(), offset, &mut out).unwrap();
                let suffix = &expected.as_bytes()[offset.min(expected.len())..];
                assert_eq!(&out[..n], &suffix[..3.min(suffix.len())]);
                assert!(out[n..].iter().all(|&b| b == 0xa5));
            }
        }
    }
    assert!(directory_entry(parent, 2, false).is_none());
}

#[test]
fn sysfs_cpu_lists_cover_the_machine_even_when_a_thread_has_a_smaller_mask() {
    for (cores, expected) in [(1, "0\n"), (2, "0-1\n"), (4, "0-3\n"), (64, "0-63\n")] {
        let mut runtime = Runtime::new();
        runtime.online_cores = cores;
        runtime.managed[0].cpu_mask = 1;
        let mut shm = [0xa5u8; 32];
        runtime.posix_scratch = shm.as_mut_ptr() as Word;
        runtime.posix_scratch_size = shm.len();
        SMP_QUERIES.set(0);
        for name in ["online", "present", "possible", "offline"] {
            let path = format!("/sys/devices/system/cpu/{name}");
            let file = virtual_fs::lookup(path.as_bytes(), false).unwrap().id();
            let bytes = if name == "offline" { b"\n".as_slice() } else { expected.as_bytes() };
            for offset in [0, 1, 2, 3, 4, 5, usize::MAX] {
                for len in [0, 1, 3, usize::MAX] {
                    shm.fill(0xa5);
                    let tail = &bytes[offset.min(bytes.len())..];
                    let n = tail.len().min(len);
                    assert_eq!(procfs::try_read_current_shm(&mut runtime, 9, file, offset, len), Some(Ok(n)));
                    assert_eq!(&shm[..n], &tail[..n]);
                    assert!(shm[n..].iter().all(|&c| c == 0xa5));
                }
            }
        }
        assert_eq!(SMP_QUERIES.get(), 0);
    }
}

#[test]
fn proc_retries_failed_cpu_count_then_shares_it_across_files_and_refreshes_tasks() {
    let mut runtime = Runtime::new();
    let info = virtual_fs::lookup(b"/proc/cpuinfo", false).unwrap().id();
    let stat = virtual_fs::lookup(b"/proc/stat", false).unwrap().id();
    let mut data = [0; 2048];
    SMP_QUERIES.set(0);
    SMP_ERROR.set(Some(EIO));
    assert_eq!(procfs::read(&mut runtime, 9, info, 0, &mut data), Err(EIO));
    assert_eq!(runtime.online_cores, 0);
    assert!(runtime.proc_cpu_info.is_empty());
    for running in [3, 2] {
        let len = procfs::read(&mut runtime, 9, stat, 0, &mut data).unwrap();
        let text = core::str::from_utf8(&data[..len]).unwrap();
        assert!(text.contains(&format!("procs_running {running}\n")));
        runtime.managed[1].stopped = true;
    }
    assert_eq!(runtime.online_cores, 4);
    assert!(procfs::read(&mut runtime, 9, info, 0, &mut data).unwrap() > 0);
    assert_eq!(SMP_QUERIES.get(), 2);
}

#[test]
fn system_stat_lists_native_cpus_without_fabricating_cpu_time_and_is_enumerated() {
    let mut runtime = Runtime::new();
    let value = virtual_fs::lookup(b"/proc/stat", false).unwrap().id();
    assert!(matches!(procfs::node(value), Some(VirtualNode::ProcSystemStat)));
    let mut data = [0; 2048];
    let len = procfs::read(&mut runtime, 9, value, 0, &mut data).unwrap();
    let text = core::str::from_utf8(&data[..len]).unwrap();
    assert!(text.starts_with("cpu  0 0 0 0 0 0 0 0 0 0\n"));
    for cpu in 0..4 {
        assert!(text.contains(&format!("cpu{cpu} 0 0 0 0 0 0 0 0 0 0\n")));
    }
    assert!(!text.contains("cpu4 "));
    assert!(text.contains("procs_running 3\n"));
    let mut tail = [0; 8];
    assert_eq!(procfs::read(&mut runtime, 9, value, len, &mut tail), Ok(0));
    for name in [b"mounts".as_slice(), b"stat"] {
        assert!((0..virtual_fs::PROC_ROOT_ENTRIES).any(|cookie| {
            virtual_fs::directory_entry(VirtualNode::Proc, cookie, false).unwrap().name == name
        }));
    }
}

#[test]
fn inotify_directories_and_limits_match_the_provider_and_support_short_reads() {
    let mut runtime = Runtime::new();
    let mut directory = VirtualNode::Proc;
    let mut path = String::from("/proc");
    for name in ["sys", "fs", "inotify"] {
        path.push('/');
        path.push_str(name);
        let node = virtual_fs::lookup(path.as_bytes(), false).unwrap();
        assert!(node.is_directory());
        assert!((0..virtual_fs::PROC_ROOT_ENTRIES).any(|index| {
            virtual_fs::directory_entry(directory, index, false)
                .is_some_and(|e| e.name == name.as_bytes() && e.node == node)
        }));
        directory = node;
    }
    for (index, (name, limit)) in [
        ("max_user_watches", vfs::watch::WATCH_LIMIT),
        ("max_user_instances", state::poll_objects::OBJECT_LIMIT),
        ("max_queued_events", inotify::PENDING_LIMIT),
    ].into_iter().enumerate() {
        let entry = virtual_fs::directory_entry(directory, index, false).unwrap();
        assert_eq!(entry.name, name.as_bytes());
        let node = virtual_fs::lookup(format!("{path}/{name}").as_bytes(), false).unwrap();
        assert!(node.is_regular_file() && entry.node == node);
        let expected = format!("{limit}\n");
        for (offset, byte) in expected.bytes().enumerate() {
            let mut buf = [0];
            assert_eq!(procfs::read(&mut runtime, 9, node.id(), offset, &mut buf), Ok(1));
            assert_eq!(buf[0], byte);
        }
        for offset in [expected.len(), usize::MAX] {
            assert_eq!(procfs::read(&mut runtime, 9, node.id(), offset, &mut [0; 8]), Ok(0));
        }
    }
    assert!(virtual_fs::directory_entry(directory, 3, false).is_none());
}

mod state {
    pub use super::Process as ManagedProcess;
    pub mod poll_objects {
        pub const OBJECT_LIMIT: usize = 123;
    }
    pub mod pty {
        pub const TERMINAL_TAG: usize = 1 << 63;
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/user_ids.rs"]
#[allow(dead_code)]
mod user_ids;
#[derive(Default)]
struct Root {
    ns_caps: ns_caps::NamespaceCaps,
    proc_root: usize,
    pid_namespace: pid_model::PidNamespace,
    pub user_ids: crate::user_ids::UserIds,
    credentials: nanami_uapi::vfs::PathCredentials,
    real_credentials: nanami_uapi::vfs::PathCredentials,
    saved_credentials: nanami_uapi::vfs::PathCredentials,
    groups: [u32; 16],
    group_count: u8,
    leader: usize,
    root_len: usize,
    executable: Vec<u8>,
    executable_len: usize,
}
#[derive(Default)]
struct Job {
    nice: i32,
    controlling_terminal: usize,
    group: usize,
    session: usize,
}
#[derive(Default)]
struct Mapping {
    base: usize,
    size: usize,
    prot: usize,
}
#[derive(Default)]
pub struct Process {
    no_new_privs: bool,
    dumpable: bool,
    pid: usize,
    tgid: usize,
    parent_pid: usize,
    rootfs: Root,
    exited: bool,
    stopped: bool,
    signal_waiting: bool,
    terminal_read_waiting: bool,
    device_read_waiting: bool,
    network_waiting: bool,
    sleep_waiting: bool,
    readiness_wait: Option<()>,
    image_name: [u8; 32],
    image_name_len: usize,
    comm: [u8; 16],
    mappings: Vec<Mapping>,
    job: Job,
    cpu: Option<Word>,
    cpu_mask: Word,
    started_at: usize,
    exit_status: usize,
    open_fds: Vec<Word>,
    argument_bounds: [usize; 2],
}
impl Process {
    fn signal_stopped(&self) -> bool {
        self.stopped
    }
    fn new(pid: usize, group: usize, leader: usize) -> Self {
        let mut process = Self {
            pid,
            tgid: group,
            dumpable: true,
            rootfs: Root { leader, ..Root::default() },
            ..Self::default()
        };
        process.image_name[..8].copy_from_slice(b"foo) bar");
        process.image_name_len = 8;
        process.comm[..8].copy_from_slice(b"foo) bar");
        process
    }
}
struct Task {
    wait: Option<()>,
}
impl Task {
    fn wait(&self) -> Option<()> {
        self.wait
    }
}
struct Tasks;
impl Tasks {
    fn get(&self, _: usize) -> Option<&Task> {
        None
    }
}
struct Pty {
    number: u32,
}
struct Ptys;
impl Ptys {
    fn get(&self, _: usize) -> Result<&Pty, ()> {
        Err(())
    }
}
struct Terminal {
    id: usize,
    foreground: usize,
}
struct TestClock(&'static str);
impl TestClock {
    fn clocksource(&self) -> &'static str { self.0 }
}

struct Runtime {
    online_cores: Word,
    clock_reader: TestClock,
    proc_cpu_info: Vec<u8>,
    syscall_filters: syscall_filters::Filters,
    managed: Vec<Process>,
    tasks: Tasks,
    ptys: Ptys,
    terminal_controls: Vec<Terminal>,
    monotonic_ticks: usize,
    monotonic_tick_hz: usize,
    posix_scratch: usize,
    posix_scratch_size: usize,
    _shm: Box<[u8; 4096]>,
    memory_maps: Vec<memfd::Mapping>,
}
impl Runtime {
    fn new() -> Self {
        let mut shm = Box::new([0u8; 4096]);
        Self {
            online_cores: 0,
            clock_reader: TestClock("timer-server"),
            proc_cpu_info: Vec::new(),
            syscall_filters: syscall_filters::Filters::new(),
            managed: vec![
                Process::new(9, 9, 9),
                Process::new(3, 3, 9),
                Process::new(8, 3, 9),
                Process::new(7, 7, 7),
            ],
            tasks: Tasks,
            ptys: Ptys,
            terminal_controls: vec![],
            monotonic_ticks: 1245,
            monotonic_tick_hz: 100,
            posix_scratch: shm.as_mut_ptr() as usize,
            posix_scratch_size: 4096,
            _shm: shm,
            memory_maps: Vec::new(),
        }
    }
    fn fd_table_len(&self, _: Word) -> Word { LINUX_FD_MAX }
    fn linux_file(&self, pid: Word, fd: Word) -> Option<LinuxFile> {
        self.managed_process(pid)?.open_fds.contains(&fd).then_some(LinuxFile {
            kind: match fd {
                0 => LinuxFileKind::Terminal,
                14 => LinuxFileKind::Drm,
                _ => LinuxFileKind::MemoryFile,
            },
            offset: 0,
            flags: if fd == 14 { LINUX_FD_CLOEXEC } else { 0 },
            resource: pid * 100 + fd,
        })
    }
    fn managed_process(&self, pid: usize) -> Option<&Process> {
        PROCESS_QUERIES.with(|count| count.set(count.get() + 1));
        self.managed.iter().find(|process| process.pid == pid)
    }
    fn guest_cpu(&self, pid: usize) -> Option<Word> {
        self.managed_process(pid)?.cpu
    }
    fn thread_group(&self, pid: usize) -> usize {
        self.managed_process(pid)
            .map_or(pid, |process| process.tgid)
    }
}
mod memfd {
    #[derive(Clone, Copy)]
    pub struct Mapping {
        pub base: usize,
        pub bytes: usize,
        pub shared: bool,
        pub offset: usize,
    }
    thread_local! {
        pub static WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    pub fn mappings(runtime: &super::Runtime, _: usize) -> impl Iterator<Item = (usize, Mapping)> + '_ {
        WALKS.set(WALKS.get() + 1);
        runtime.memory_maps.iter().copied().map(|mapping| (1, mapping))
    }
}
mod clocks {
    pub fn refresh_clock(_: &mut super::Runtime) -> Result<(), i32> {
        Ok(())
    }
}
thread_local! { static MEMORY: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) }; }
fn register(bytes: &[u8]) {
    MEMORY.with(|memory| {
        memory
            .borrow_mut()
            .push((bytes.as_ptr() as usize, bytes.len()))
    });
}
fn copyin_bytes(_: &Runtime, _: Word, address: Word, output: &mut [u8]) -> Result<(), ()> {
    let bytes = output.len();
    let out = output.as_mut_ptr();
    let valid = MEMORY.with(|memory| {
        memory
            .borrow()
            .iter()
            .any(|&(base, len)| address >= base && address + bytes <= base + len)
    });
    if !valid {
        return Err(());
    }
    unsafe {
        std::ptr::copy_nonoverlapping(address as *const u8, out, bytes);
    }
    Ok(())
}
fn entry(runtime: &Runtime, caller: usize, path: &[u8]) -> usize {
    procfs::lookup(runtime, caller, path).unwrap()
}
fn read(runtime: &mut Runtime, value: usize) -> String {
    let mut bytes = [0u8; 2048];
    let count = procfs::read(runtime, 9, value, 0, &mut bytes).unwrap();
    String::from_utf8(bytes[..count].to_vec()).unwrap()
}

#[test]
fn initial_id_maps_belong_to_visible_tasks_and_support_partial_reads() {
    let mut rt = Runtime::new();
    let mut inodes = Vec::new();
    for (name, expected) in [
        ("uid_map", "         0          0 4294967295\n"),
        ("gid_map", "         0          0 4294967295\n"),
        ("setgroups", "allow\n"),
    ] {
        let v = entry(&rt, 9, format!("/proc/self/{name}").as_bytes());
        assert_eq!(entry(&rt, 9, format!("/proc/9/task/9/{name}").as_bytes()), v);
        assert_eq!(read(&mut rt, v), expected);
        assert!(procfs::node(v).unwrap().is_regular_file());
        let (info, size, kind, _, _) = procfs::stat(&rt, 9, v).unwrap();
        assert_eq!((size, kind), (0, posix::POSIX_FILE_TYPE_REGULAR));
        assert!(!inodes.contains(&info));
        inodes.push(info);
        assert!(procfs::lookup(&rt, 7, format!("/proc/9/{name}").as_bytes()).is_none());
        assert_eq!(procfs::read(&mut rt, 7, v, 0, &mut [0; 32]), Err(ENOENT));
        for off in (0..=expected.len()).chain([usize::MAX]) {
            let mut buf = [0xa5; 5];
            let bytes = &expected.as_bytes()[off.min(expected.len())..];
            let n = bytes.len().min(4);
            assert_eq!(procfs::read(&mut rt, 9, v, off, &mut buf[..4]), Ok(n));
            assert_eq!(&buf[..n], &bytes[..n]);
            assert!(buf[n..].iter().all(|&b| b == 0xa5));
        }
    }
}

#[test]
fn maps_orders_vmas_and_intersects_overlapping_permissions_without_reporting_holes() {
    let mut runtime = Runtime::new();
    runtime.managed[0].mappings = vec![
        Mapping { base: 0x4000, size: 0x2000, prot: 3 },
        Mapping { base: 0x1000, size: 0x1000, prot: 5 },
        Mapping { base: 0x5000, size: 0x1000, prot: 1 },
        Mapping { base: 0x9000, size: 0x1000, prot: 0 },
        Mapping { base: 0, size: 0x1000, prot: 7 },
        Mapping { base: 0x8000, size: 0, prot: 7 },
    ];
    let value = entry(&runtime, 9, b"/proc/self/maps");
    assert_eq!(entry(&runtime, 9, b"/proc/9/maps"), value);
    assert_eq!(entry(&runtime, 9, b"/proc/9/task/9/maps"), value);
    assert!(procfs::lookup(&runtime, 9, b"/proc/7/maps").is_none());
    assert!(procfs::lookup(&runtime, 9, b"/proc/3/task/9/maps").is_none());
    assert_eq!(read(&mut runtime, value), concat!(
        "0000000000001000-0000000000002000 r-xp 00000000 00:00 0\n",
        "0000000000004000-0000000000005000 rw-p 00000000 00:00 0\n",
        "0000000000005000-0000000000006000 r--p 00000000 00:00 0\n",
        "0000000000009000-000000000000a000 ---p 00000000 00:00 0\n",
    ));
    assert!(VirtualNode::ProcMaps.is_regular_file());
    assert!(matches!(VirtualNode::from_id(VirtualNode::ProcMaps.id()), Some(VirtualNode::ProcMaps)));
    assert_eq!(procfs::stat(&runtime, 9, value).unwrap().1, 0);
    let directory = entry(&runtime, 9, b"/proc/self");
    let mut name = [0; 32];
    assert!((0..16).any(|cookie| {
        procfs::directory_entry(&runtime, 9, directory, cookie, &mut name)
            .unwrap().is_some_and(|entry| entry.name == b"maps" && entry.resource == value)
    }));
}

#[test]
fn maps_streams_more_than_one_read_window_with_partial_lines_and_eof() {
    let mut runtime = Runtime::new();
    runtime.managed[0].mappings = (0..1100).rev().map(|i| Mapping {
        base: 0x10000 + i * 8192, size: 4096, prot: i % 8,
    }).collect();
    let value = entry(&runtime, 9, b"/proc/self/maps");
    let mut reference = String::new();
    for i in 0..1100 {
        use core::fmt::Write;
        let prot = i % 8;
        writeln!(reference, "{:016x}-{:016x} {}{}{}p 00000000 00:00 0",
            0x10000 + i * 8192, 0x11000 + i * 8192,
            if prot & 1 != 0 { 'r' } else { '-' },
            if prot & 2 != 0 { 'w' } else { '-' },
            if prot & 4 != 0 { 'x' } else { '-' },
        ).unwrap();
    }
    let mut result = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let count = procfs::read(&mut runtime, 9, value, result.len(), &mut buffer).unwrap();
        if count == 0 {
            break;
        }
        result.extend_from_slice(&buffer[..count]);
    }
    assert_eq!(result, reference.as_bytes());
    for offset in [0, 1, 52, 53, 4095, reference.len() - 1, reference.len(), usize::MAX] {
        let count = procfs::read(&mut runtime, 9, value, offset, &mut buffer[..1]).unwrap();
        assert_eq!(count, usize::from(offset < reference.len()));
        if count != 0 {
            assert_eq!(buffer[0], reference.as_bytes()[offset]);
        }
    }
    assert_eq!(procfs::read(&mut runtime, 7, value, 0, &mut buffer), Err(ENOENT));
    runtime.managed[0].exited = true;
    assert_eq!(procfs::read(&mut runtime, 9, value, 0, &mut buffer), Ok(0));
    runtime.managed[0].exited = false;
    runtime.managed[0].mappings.push(Mapping { base: usize::MAX - 1, size: 4096, prot: 3 });
    assert_eq!(procfs::read(&mut runtime, 9, value, 0, &mut buffer), Err(EIO));
}

#[test]
fn maps_reads_the_live_object_list_once_per_window_in_a_large_process() {
    let mut r = Runtime::new();
    r.managed[0].mappings = (0..1100).rev().map(|i| Mapping {
        base: 0x10000 + i * 8192, size: 4096, prot: i % 8,
    }).collect();
    r.memory_maps = (0..1100).rev().step_by(11).map(|i| memfd::Mapping {
        base: 0x10000 + i * 8192, bytes: 4096, shared: true, offset: i * 4096,
    }).collect();
    let value = entry(&r, 9, b"/proc/self/maps");
    let mut out = [0; 4096];
    for offset in [0, 4095, 56 * 1099, 56 * 1100, usize::MAX] {
        memfd::WALKS.set(0);
        let count = procfs::read(&mut r, 9, value, offset, &mut out).unwrap();
        assert_eq!(count, (1100usize * 56).saturating_sub(offset).min(out.len()));
        assert_eq!(memfd::WALKS.get(), 1);
    }
    // No state from the previous read may conceal edits in either table.
    r.managed[0].mappings[0].prot = 5;
    r.memory_maps[0].offset = 0x123456789;
    let n = procfs::read(&mut r, 9, value, 56 * 1099, &mut out).unwrap();
    assert!(out[..n].ends_with(b" r-xs 123456789 00:00 0\n"));
}

#[test]
fn maps_splits_objects_at_gaps_and_preserves_overlapping_object_precedence() {
    let mut r = Runtime::new();
    r.managed[0].mappings = vec![
        Mapping { base: 0x6000, size: 0x3000, prot: 0 },
        Mapping { base: 0x1000, size: 0x3000, prot: 7 },
    ];
    r.memory_maps = vec![
        memfd::Mapping { base: 0x8000, bytes: 0x1000, shared: false, offset: 0x44000 },
        memfd::Mapping { base: 0x2000, bytes: 0x5000, shared: true, offset: 1 << 36 },
    ];
    let value = entry(&r, 9, b"/proc/self/maps");
    let expected = concat!(
        "0000000000001000-0000000000002000 rwxp 00000000 00:00 0\n",
        "0000000000002000-0000000000004000 rwxs 1000000000 00:00 0\n",
        "0000000000006000-0000000000007000 ---s 1000004000 00:00 0\n",
        "0000000000007000-0000000000008000 ---p 00000000 00:00 0\n",
        "0000000000008000-0000000000009000 ---p 00044000 00:00 0\n",
    );
    for offset in 0..=expected.len() {
        let mut out = [0x55; 13];
        let n = procfs::read(&mut r, 9, value, offset, &mut out).unwrap();
        assert_eq!(n, (expected.len() - offset).min(out.len()));
        assert_eq!(&out[..n], &expected.as_bytes()[offset..offset+n]);
        assert!(out[n..].iter().all(|&b| b == 0x55));
    }
    r.memory_maps.push(memfd::Mapping { base: 0x3000, bytes: 0x4000, shared: false, offset: 0x10 });
    let text = read(&mut r, value);
    assert!(text.contains("0000000000003000-0000000000004000 rwxs 00000010 00:00 0\n"));
    assert!(text.contains("0000000000006000-0000000000007000 ---s 00003010 00:00 0\n"));
}

#[test]
fn maps_retains_shared_object_boundaries_and_offsets_within_coalesced_vmas() {
    let mut runtime = Runtime::new();
    runtime.managed[0].mappings = vec![Mapping { base: 0x1000, size: 0x3000, prot: 3 }];
    runtime.memory_maps = vec![memfd::Mapping { base: 0x2000, bytes: 0x1000, shared: true, offset: 0x5000 }];
    let value = entry(&runtime, 9, b"/proc/self/maps");
    assert_eq!(read(&mut runtime, value), concat!(
        "0000000000001000-0000000000002000 rw-p 00000000 00:00 0\n",
        "0000000000002000-0000000000003000 rw-s 00005000 00:00 0\n",
        "0000000000003000-0000000000004000 rw-p 00000000 00:00 0\n",
    ));
}

#[test]
fn executable_links_use_the_visible_process_and_keep_the_bundle_path() {
    let mut runtime = Runtime::new();
    let path = b"/usr/lib/chromium/chromium";
    let root = &mut runtime.managed[1].rootfs;
    root.root_len = 15;
    root.executable = path.to_vec();
    root.executable_len = path.len();
    for link in [b"/proc/self/exe".as_slice(), b"/proc/3/exe"] {
        assert_eq!(procfs::executable_link(&runtime, 8, link), Some((&b""[..], path.as_slice())));
        let resource = entry(&runtime, 8, link);
        assert_eq!(procfs::stat(&runtime, 8, resource).unwrap().2, posix::POSIX_FILE_TYPE_SYMLINK);
    }
    assert_eq!(procfs::executable_link(&runtime, 9, b"/proc/self/exe"),
               Some((&b"/bin/"[..], &b"foo) bar"[..])));
    assert_eq!(procfs::executable_link(&runtime, 9, b"/proc/7/exe"), None);
    assert_eq!(procfs::executable_link(&runtime, 9, b"/proc/3/exe/extra"), None);
}

#[test]
fn pid_lookup_is_context_local_and_task_membership_is_checked() {
    let runtime = Runtime::new();
    assert_eq!(
        entry(&runtime, 8, b"/proc/self/stat"),
        entry(&runtime, 9, b"/proc/3/stat")
    );
    assert!(procfs::lookup(&runtime, 9, b"/proc/7/stat").is_none());
    assert!(procfs::lookup(&runtime, 9, b"/proc/3/task/8/status").is_some());
    assert!(procfs::lookup(&runtime, 9, b"/proc/3/task/9/status").is_none());
    for path in [
        b"/proc/03/stat".as_slice(),
        b"/proc/0/stat",
        b"/proc/+3/stat",
        b"/proc/4294967296/stat",
        b"/proc/9999999999999999999999",
        b"/proc/3/stat/extra",
    ] {
        assert!(procfs::lookup(&runtime, 9, path).is_none());
    }
    assert_eq!(
        procfs::stat(&runtime, 7, entry(&runtime, 9, b"/proc/3/stat")),
        Err(ENOENT)
    );
}

#[test]
fn self_visibility_avoids_reloading_the_same_pid_but_checks_unknown_identity() {
    let r = Runtime::new();
    let mut counts = Vec::new();
    for (caller, target, visible) in [(9, 9, true), (9, 3, true), (9, 7, false), (99, 99, false), (9, 0, true)] {
        PROCESS_QUERIES.with(|count| count.set(0));
        let result = procfs::validate(&r, caller, (target << 32) | VirtualNode::ProcStat.id());
        counts.push(PROCESS_QUERIES.with(|count| count.get()));
        assert_eq!(result, if visible { Ok(()) } else { Err(ENOENT) });
    }
    println!("proc visibility process queries self/same-scope/other-scope/unknown-self/global: {counts:?}");
    assert_eq!(counts, [1, 2, 2, 1, 0]);
}

#[test]
fn pure_proc_shm_output_matches_staged_read_for_limits_offsets_and_scope() {
    let mut cases = 0;
    for node in [VirtualNode::ProcStat, VirtualNode::ProcStatus, VirtualNode::ProcComm,
        VirtualNode::ProcStatm, VirtualNode::ProcMaps, VirtualNode::ProcUidMap,
        VirtualNode::ProcGidMap, VirtualNode::ProcSetgroups] {
        for caller in [9, 3, 7, 99] {
            for subject in [9, 3, 7, 99] {
                for offset in [0, 1, 8, 128, 2048, usize::MAX] {
                    for len in [0, 1, 16, 127, 4096, 4097, usize::MAX] {
                        let mut r = Runtime::new();
                        r.managed[0].mappings.push(Mapping { base: 0x1000, size: 0x2000, prot: 3 });
                        r.posix_scratch_size = if subject == 3 { 128 } else { 4096 };
                        // External SHM ownership stays outside Runtime's borrowed fields.
                        let mut shm = [0xa5u8; 4096];
                        r.posix_scratch = shm.as_mut_ptr() as Word;
                        let value = (subject << 32) | node.id();
                        let limit = len.min(4096).min(r.posix_scratch_size);
                        let mut staged = [0u8; 4096];
                        let expected = procfs::read(&mut r, caller, value, offset, &mut staged[..limit]);
                        let mut expected_shm = shm;
                        if let Ok(amount) = expected { expected_shm[..amount].copy_from_slice(&staged[..amount]); }
                        assert_eq!(procfs::try_read_current_shm(&mut r, caller, value, offset, len), Some(expected));
                        assert_eq!(shm, expected_shm);
                        cases += 1;
                    }
                }
            }
        }
    }
    println!("pure proc direct SHM staged-reference cases: {cases}");
}

#[test]
fn proc_cpu_direct_reads_require_warm_inputs_and_preserve_unwritten_bytes() {
    let mut r = Runtime::new();
    let mut shm = [0xa5u8; 4096];
    r.posix_scratch = shm.as_mut_ptr() as Word;
    let stat = VirtualNode::ProcSystemStat.id();
    let info = VirtualNode::ProcCpuInfo.id();
    SMP_QUERIES.set(0);
    for value in [stat, info, VirtualNode::SysCpuOnline.id()] {
        assert_eq!(procfs::try_read_current_shm(&mut r, 9, value, 0, 512), None);
    }
    r.online_cores = 4;
    assert_eq!(procfs::try_read_current_shm(&mut r, 9, info, 0, 512), None);
    assert_eq!(shm, [0xa5; 4096]);
    assert!(r.proc_cpu_info.is_empty());
    for value in [stat, info] {
        for offset in [0, 5, 63, 4096, usize::MAX] {
            for len in [0, 1, 37, 4096, usize::MAX] {
                r.posix_scratch_size = if offset == 5 { 128 } else { 4096 };
                let mut expected = [0xa5; 4096];
                let out = &mut expected[..len.min(r.posix_scratch_size)];
                let amount = procfs::read(&mut r, 9, value, offset, out).unwrap();
                shm.fill(0xa5);
                assert_eq!(procfs::try_read_current_shm(&mut r, 9, value, offset, len), Some(Ok(amount)));
                assert_eq!(shm, expected);
            }
        }
    }
    assert_eq!(SMP_QUERIES.get(), 0);
}

#[test]
fn proc_shm_route_rejects_scratch_using_or_other_nodes_without_side_effects() {
    for node in [VirtualNode::ProcCmdline, VirtualNode::ProcUptime, VirtualNode::ProcSelfExe,
        VirtualNode::ProcMemInfo, VirtualNode::ProcNetArp, VirtualNode::DevZero] {
        let mut r = Runtime::new();
        let mut shm = [0xa5u8; 4096]; r.posix_scratch = shm.as_mut_ptr() as Word;
        PROCESS_QUERIES.with(|count| count.set(0));
        assert_eq!(procfs::try_read_current_shm(&mut r, 9, (9 << 32) | node.id(), 0, 4096), None);
        assert_eq!(PROCESS_QUERIES.with(|count| count.get()), 0);
        assert_eq!(shm, [0xa5; 4096]);
    }
}

#[test]
fn self_visibility_matches_two_lookup_reference_after_exit_scope_and_pid_reuse() {
    let mut cases = 0;
    for scenario in 0..4 {
        let mut r = Runtime::new();
        match scenario {
            1 => r.managed[0].exited = true,
            2 => r.managed[0].rootfs.leader = 7,
            3 => {
                r.managed[0].pid = 0;
                r.managed.push(Process::new(9, 9, 7));
                r.managed.reverse();
            }
            _ => {},
        }
        for caller in [0, 3, 7, 8, 9, 99] {
            for target in [0, 3, 7, 8, 9, 99] {
                let old = target == 0 || r.managed_process(caller).zip(r.managed_process(target))
                    .is_some_and(|(a,b)| a.rootfs.leader == b.rootfs.leader);
                assert_eq!(procfs::validate(&r, caller, (target << 32) | VirtualNode::ProcStat.id()),
                    if old { Ok(()) } else { Err(ENOENT) });
                cases += 1;
            }
        }
    }
    println!("proc self visibility old-reference cases: {cases}");
}

#[test]
fn enumeration_uses_stable_pid_cookies_not_reusable_process_table_indices() {
    let mut runtime = Runtime::new();
    let mut name = [0; 20];
    let root = VirtualNode::Proc.id();
    let first = procfs::directory_entry(&runtime, 9, root, virtual_fs::PROC_ROOT_ENTRIES, &mut name)
        .unwrap()
        .unwrap();
    assert_eq!(first.name, b"3");
    let cookie = first.next;
    runtime.managed.retain(|process| process.pid != 3);
    runtime.managed.push(Process::new(2, 2, 9));
    let next = procfs::directory_entry(&runtime, 9, root, cookie, &mut name)
        .unwrap()
        .unwrap();
    assert_eq!(next.name, b"9"); // Never repeat a PID or expose thread 8 / context 7.
    let tasks = entry(&runtime, 9, b"/proc/9/task");
    let task = procfs::directory_entry(&runtime, 9, tasks, 0, &mut name)
        .unwrap()
        .unwrap();
    assert_eq!(task.name, b"9");
}

#[test]
fn statm_reads_only_the_requested_bytes_and_tracks_live_mapping_sizes() {
    let mut runtime = Runtime::new();
    let value = entry(&runtime, 9, b"/proc/9/statm");
    runtime.managed[0].mappings.extend([
        Mapping { base: 4096, size: 12 * 4096, prot: 3 },
        Mapping { base: 0, size: 4096, prot: 0 },
    ]);
    let expected = b"12 0 0 0 0 0 0\n";
    for offset in 0..=expected.len() + 1 {
        let mut out = [0xa5; 5];
        let bytes = &expected[offset.min(expected.len())..];
        let n = bytes.len().min(3);
        assert_eq!(procfs::read(&mut runtime, 9, value, offset, &mut out[1..4]), Ok(n));
        assert_eq!(&out[1..1 + n], &bytes[..n]);
        assert_eq!(out[0], 0xa5);
        assert!(out[1 + n..].iter().all(|&b| b == 0xa5));
    }
    runtime.managed[0].mappings[0].size = 4096;
    assert_eq!(read(&mut runtime, value), "1 0 0 0 0 0 0\n");
}

#[test]
fn proc_cpu_sets_track_the_subject_and_cover_sparse_and_full_word_ranges() {
    let mut r = Runtime::new();
    let status = entry(&r, 9, b"/proc/3/task/8/status");
    let stat = entry(&r, 9, b"/proc/3/task/8/stat");
    assert!(!read(&mut r, status).contains("Cpus_allowed"));
    r.managed[1].cpu_mask = 1;
    for (mask, hex, list) in [
        (2, "00000000,00000002", "1"),
        (0b10110111, "00000000,000000b7", "0-2,4-5,7"),
        (0x8000000180000000, "80000001,80000000", "31-32,63"),
        (Word::MAX, "ffffffff,ffffffff", "0-63"),
    ] {
        let cpu = mask.trailing_zeros() as Word;
        r.managed[2].cpu_mask = mask;
        r.managed[2].cpu = Some(cpu);
        let text = read(&mut r, status);
        assert!(text.ends_with(&format!("Cpus_allowed:\t{hex}\nCpus_allowed_list:\t{list}\n")));
        let text = read(&mut r, stat);
        let mut fields = text.rsplit_once(") ").unwrap().1.split_whitespace();
        assert_eq!(fields.nth(39 - 3).unwrap().parse::<Word>(), Ok(cpu));
    }
}

#[test]
fn stat_has_52_linux_fields_correct_units_and_signed_foreground() {
    let mut runtime = Runtime::new();
    runtime.managed[0].parent_pid = 7; // Parent outside the execution context is hidden.
    runtime.managed[0].job.group = 9;
    runtime.managed[0].job.session = 9;
    runtime.managed[0].started_at = 123;
    runtime.managed[0].mappings.push(Mapping {
        base: 4096,
        size: 8192,
        prot: 3,
    });
    let value = entry(&runtime, 9, b"/proc/9/stat");
    let text = read(&mut runtime, value);
    assert!(text.starts_with("9 (foo) bar) R 0 9 9 0 -1 "));
    let fields: Vec<_> = text
        .rsplit_once(") ")
        .unwrap()
        .1
        .split_whitespace()
        .collect();
    assert_eq!(fields.len(), 50);
    assert_eq!(fields[17], "1"); // Linux field 20: threads.
    assert_eq!(fields[19], "123"); // field 22, USER_HZ.
    assert_eq!(fields[20], "8192"); // field 23, bytes (not pages).
    assert_eq!(fields[21], "0"); // No invented RSS or CPU accounting.
    assert_eq!(fields[35], "17"); // field 38, exit_signal.
    let stat = procfs::stat(&runtime, 9, value).unwrap();
    assert_eq!(stat.0 >> 32, 0); // Inode must not be misinterpreted as a mode.
    assert_eq!(stat.1, 0);
    let status = entry(&runtime, 9, b"/proc/9/status");
    assert!(read(&mut runtime, status).contains("VmSize:\t8 kB\n"));
    for (exited, stopped, waiting, expected) in [
        (false, false, true, "S"),
        (false, true, true, "T"),
        (true, true, true, "Z"),
    ] {
        runtime.managed[0].exited = exited;
        runtime.managed[0].stopped = stopped;
        runtime.managed[0].sleep_waiting = waiting;
        assert!(read(&mut runtime, value).contains(&format!(") {expected} ")));
    }
}

#[test]
fn stat_zero_fields_skip_generic_numeric_formatting() {
    let mut r = Runtime::new();
    let value = entry(&r, 9, b"/proc/9/stat");
    procfs::take_stat_numeric_formats();
    let text = read(&mut r, value);
    let formats = procfs::take_stat_numeric_formats();
    let fields: Vec<_> = text[text.rfind(')').unwrap()+2..].split_whitespace().collect();
    assert_eq!(fields.len(), 50); // state plus numeric fields4..52
    let numeric: Vec<isize> = fields[1..].iter().map(|v| v.parse().unwrap()).collect();
    assert_eq!(numeric.iter().filter(|v| **v != 0).count(), 4);
    println!("proc stat generic numeric format calls for49 fields: {formats}");
    assert_eq!(formats, 4);
}

#[test]
fn stat_numeric_field_bytes_match_decimal_reference_and_keep_guards() {
    let mut cases = 0;
    for value in (-1024isize..=1024).chain([isize::MIN, isize::MAX, -1000000000, 1000000000]) {
        let expected = format!(" {value}");
        for alignment in 0..8 {
            let mut out = [0xa5u8; 64];
            let count = procfs::stat_field_for_test(value, &mut out[alignment..48]).unwrap();
            assert_eq!(count, expected.len());
            assert_eq!(&out[alignment..alignment+count], expected.as_bytes());
            assert!(out[..alignment].iter().chain(out[alignment+count..].iter()).all(|b| *b == 0xa5));
            cases += 1;
        }
    }
    println!("proc stat numeric field decimal reference cases: {cases}");
}

#[test]
fn task_directory_link_count_tracks_the_live_threads_in_the_group() {
    let mut runtime = Runtime::new();
    let tasks = entry(&runtime, 9, b"/proc/3/task");
    let stat = procfs::stat(&runtime, 9, tasks).unwrap();
    assert_eq!(stat.2, posix::POSIX_FILE_TYPE_DIRECTORY);
    assert_eq!((stat.0 >> 32) & 0xffff, 0o40555);
    assert_eq!(stat.0 >> 48, 4);
    runtime.managed[2].exited = true;
    assert_eq!(procfs::stat(&runtime, 9, tasks).unwrap().0 >> 48, 3);
    assert_eq!(procfs::stat(&runtime, 7, tasks), Err(ENOENT));
}

#[test]
fn task_directory_links_follow_visible_group_members_on_each_stat() {
    let mut r = Runtime::new();
    let tasks = entry(&r, 8, b"/proc/self/task");
    assert_eq!(tasks, entry(&r, 9, b"/proc/3/task"));
    let stat = |r: &Runtime| procfs::stat(r, 9, tasks).unwrap();
    let (number, size, kind, _, _) = stat(&r);
    assert_eq!(kind, posix::POSIX_FILE_TYPE_DIRECTORY);
    assert_eq!(size, 0);
    assert_eq!((number >> 32) & 0xffff, 0o040555);
    assert_eq!(number >> 48, 4);
    assert_eq!(procfs::stat(&r, 7, tasks), Err(ENOENT));

    // Preserve the low inode bits when the same directory gains a TID.
    r.managed.push(Process::new(10, 3, 9));
    r.managed.push(Process::new(11, 3, 7));
    r.managed.push(Process::new(12, 12, 9));
    assert_eq!(stat(&r).0 >> 48, 5);
    assert_eq!(stat(&r).0 as u32, number as u32);
    r.managed.retain(|p| p.pid != 8 && p.pid != 10);
    assert_eq!(stat(&r).0 >> 48, 3);
    r.managed.retain(|p| p.pid != 3);
    assert_eq!(procfs::stat(&r, 9, tasks), Err(ENOENT));
}

#[test]
fn task_directories_list_all_and_only_the_groups_threads() {
    let mut runtime = Runtime::new();
    let tasks = entry(&runtime, 9, b"/proc/3/task");
    let mut name = [0; 20];
    let first = procfs::directory_entry(&runtime, 9, tasks, 0, &mut name)
        .unwrap()
        .unwrap();
    assert_eq!(first.name, b"3");
    let next = first.next;
    let second = procfs::directory_entry(&runtime, 9, tasks, next, &mut name)
        .unwrap()
        .unwrap();
    assert_eq!(second.name, b"8");
    let next = second.next;
    assert!(procfs::directory_entry(&runtime, 9, tasks, next, &mut name)
        .unwrap()
        .is_none());
    let status = entry(&runtime, 9, b"/proc/3/task/8/status");
    let text = read(&mut runtime, status);
    assert!(text.contains("Tgid:\t3\nPid:\t8\n"));
    assert!(text.contains("Threads:\t2\n"));
}

#[test]
fn status_reads_subject_ids_and_current_per_thread_filter_chain() {
    let mut runtime = Runtime::new();
    let value = entry(&runtime, 9, b"/proc/3/task/8/status");
    let self_status = entry(&runtime, 9, b"/proc/self/status");
    let root = &mut runtime.managed[2].rootfs;
    root.credentials = nanami_uapi::vfs::PathCredentials { uid: 70001, gid: 70002 };
    root.real_credentials = nanami_uapi::vfs::PathCredentials { uid: 1000, gid: 2000 };
    root.saved_credentials = nanami_uapi::vfs::PathCredentials { uid: 0, gid: 42 };
    root.groups[..2].copy_from_slice(&[42, 99]);
    root.group_count = 2;
    let before = read(&mut runtime, value);
    assert!(before.contains("Uid:\t1000\t70001\t0\t70001\n"));
    assert!(before.contains("Gid:\t2000\t70002\t42\t70002\n"));
    assert!(before.contains("Groups:\t42 99 \n"));
    for field in ["CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb"] {
        assert!(before.contains(&format!("{field}:\t0000000000000000\n")));
    }
    assert!(before.contains("NoNewPrivs:\t0\nSeccomp:\t0\nSeccomp_filters:\t0\n"));
    runtime.managed[2].no_new_privs = true;
    for n in 1..=2 {
        let allow = syscall_filters::Instruction {
            code: 6, k: syscall_filters::ALLOW, ..Default::default()
        };
        runtime.syscall_filters.install(8, vec![allow]).unwrap();
        let after = read(&mut runtime, value);
        assert!(after.contains(&format!("NoNewPrivs:\t1\nSeccomp:\t2\nSeccomp_filters:\t{n}\n")));
        let mut copy = Vec::new();
        loop {
            let mut chunk = [0; 7];
            let count = procfs::read(&mut runtime, 9, value, copy.len(), &mut chunk).unwrap();
            if count == 0 { break; }
            copy.extend_from_slice(&chunk[..count]);
        }
        assert_eq!(copy, after.as_bytes());
    }
    let own = read(&mut runtime, self_status);
    assert!(own.contains("Uid:\t0\t0\t0\t0\n"));
    assert!(own.contains("NoNewPrivs:\t0\nSeccomp:\t0\nSeccomp_filters:\t0\n"));
}

#[test]
fn files_support_short_reads_eof_and_removed_subjects() {
    let mut runtime = Runtime::new();
    let value = entry(&runtime, 9, b"/proc/9/comm");
    let mut byte = [0];
    let mut text = vec![];
    for offset in 0..20 {
        let count = procfs::read(&mut runtime, 9, value, offset, &mut byte).unwrap();
        if count == 0 {
            break;
        }
        text.push(byte[0]);
    }
    assert_eq!(text, b"foo) bar\n");
    assert_eq!(
        procfs::read(&mut runtime, 9, value, usize::MAX, &mut byte),
        Ok(0)
    );
    runtime.managed.retain(|process| process.pid != 9);
    assert_eq!(
        procfs::read(&mut runtime, 3, value, 0, &mut byte),
        Err(ENOENT)
    );
}

#[test]
fn comm_reads_do_not_query_parent_or_compute_other_proc_fields() {
    let mut r = Runtime::new();
    let value = entry(&r, 9, b"/proc/9/comm");
    r.managed[0].parent_pid = 3;
    r.managed[0].mappings = (0..1024).map(|i| Mapping { base: 0x10000 + i * 4096, size: 4096, prot: 3 }).collect();
    PROCESS_QUERIES.with(|count| count.set(0));
    let mut out = [0u8; 32];
    assert_eq!(procfs::read(&mut r, 9, value, 0, &mut out), Ok(9));
    let count = PROCESS_QUERIES.with(|count| count.get());
    assert_eq!(&out[..9], b"foo) bar\n");
    println!("proc comm managed-process queries: {count}");
    assert_eq!(count, 2); // One identity lookup for each self visibility check.
}

#[test]
fn task_directory_reuses_one_group_query_per_cookie() {
    let mut r = Runtime::new();
    r.managed = (9..265).rev().map(|pid| Process::new(pid, 9, 9)).collect();
    let value = entry(&r, 9, b"/proc/9/task");
    PROCESS_QUERIES.with(|count| count.set(0));
    let mut cookie = 0;
    let mut pid = 9;
    loop {
        let mut name = [0u8; 20];
        let Some(found) = procfs::directory_entry(&r, 9, value, cookie, &mut name).unwrap() else { break; };
        assert_eq!(found.name, pid.to_string().as_bytes());
        assert_eq!(found.resource >> 32, pid);
        assert_eq!(found.next, pid + 1);
        cookie = found.next; pid += 1;
    }
    assert_eq!(pid, 265);
    let count = PROCESS_QUERIES.with(|count| count.get());
    println!("proc task256 full enumeration managed-process queries: {count}");
    assert_eq!(count, 770);
}

#[test]
fn task_directory_matches_old_group_predicate_across_scope_cookie_and_buffer_cases() {
    let mut r = Runtime::new();
    for pid in 20..32 {
        let mut p = Process::new(pid, if pid % 3 == 0 { 9 } else { 3 }, if pid % 4 == 0 { 7 } else { 9 });
        p.exited = pid % 2 == 0;
        r.managed.push(p);
    }
    r.managed.reverse();
    let mut cases = 0;
    for caller in [9, 3, 7, 99] {
        for subject in [9, 3, 7, 99, 0] {
            for cookie in [0, 9, 10, 23, usize::MAX] {
                for capacity in [0, 1, 20] {
                    let current = r.managed_process(caller);
                    let target = r.managed_process(subject);
                    let expected = if subject != 0 && current.zip(target).is_none_or(|(a,b)| a.rootfs.leader != b.rootfs.leader) {
                        Err(ENOENT)
                    } else if let Some(current) = current {
                        let found = r.managed.iter().filter(|p| p.pid != 0 && p.pid >= cookie
                            && p.rootfs.leader == current.rootfs.leader && p.tgid == r.thread_group(subject)).min_by_key(|p| p.pid);
                        if let Some(p) = found {
                            let name = p.pid.to_string().into_bytes();
                            if name.len() > capacity { Err(EIO) }
                            else { Ok(Some((name, (p.pid << 32) | VirtualNode::ProcProcess.id(), p.pid + 1))) }
                        } else { Ok(None) }
                    } else { Err(ESRCH) };
                    let mut name = [0xa5; 20];
                    let actual = procfs::directory_entry(&r, caller, (subject << 32) | VirtualNode::ProcTask.id(), cookie, &mut name[..capacity])
                        .map(|entry| entry.map(|e| (e.name.to_vec(), e.resource, e.next)));
                    assert_eq!(actual, expected, "caller={caller} subject={subject} cookie={cookie} capacity={capacity}");
                    cases += 1;
                }
            }
        }
    }
    println!("proc task old-predicate reference cases: {cases}");
}

#[test]
fn comm_direct_bytes_match_format_reference_for_all_small_windows() {
    let names: [[u8; 16]; 6] = [
        [0; 16], *b"123456789abcdefg", *b"abc\0xxxxxxxxxxxx",
        *b"bad\xffxxxxxxxxxxxx", *b"a\n()b\0xxxxxxxxxx", *b"\xc3\xa9\0xxxxxxxxxxxxx",
    ];
    let mut cases = 0;
    for comm in names {
        for exited in [false, true] {
            let mut r = Runtime::new();
            let value = entry(&r, 9, b"/proc/9/comm");
            r.managed[0].comm = comm; r.managed[0].exited = exited;
            let name = &comm[..comm.iter().position(|b| *b == 0).unwrap_or(15)];
            let expected = format!("{}\n", core::str::from_utf8(name).unwrap_or("?"));
            for offset in (0..=18).chain([usize::MAX]) {
                for length in 0..=18 {
                    let mut out = [0xa5; 24];
                    let bytes = &expected.as_bytes()[offset.min(expected.len())..];
                    let count = length.min(bytes.len());
                    assert_eq!(procfs::read(&mut r, 9, value, offset, &mut out[..length]), Ok(count));
                    assert_eq!(&out[..count], &bytes[..count]);
                    assert!(out[count..].iter().all(|b| *b == 0xa5));
                    cases += 1;
                }
            }
        }
    }
    println!("proc comm reference windows: {cases}");
}

#[test]
fn cmdline_preserves_nul_separators_live_arguments_and_offsets() {
    let mut runtime = Runtime::new();
    let mut region = [0u8; 8192];
    region[..7].copy_from_slice(b"sh\0\0-i\0");
    region[7..13].copy_from_slice(b"A=123\0");
    register(&region);
    let start = region.as_ptr() as usize;
    runtime.managed[0].argument_bounds = [start, start + 7];
    let value = entry(&runtime, 9, b"/proc/self/cmdline");
    runtime._shm.fill(0x5a);
    let mut text = [0; 32];
    assert_eq!(procfs::read(&mut runtime, 9, value, 0, &mut text), Ok(7));
    assert_eq!(&text[..7], b"sh\0\0-i\0");
    region[5] = b'c';
    assert_eq!(region[5], b'c');
    assert_eq!(procfs::read(&mut runtime, 9, value, 5, &mut text), Ok(2));
    assert_eq!(&text[..2], b"c\0");
    for off in [7, 8, usize::MAX] {
        assert_eq!(procfs::read(&mut runtime, 9, value, off, &mut text), Ok(0));
    }
    // Many small arguments spanning multiple pages. No argv table is needed.
    for i in 0..1500 { region[i*3..i*3+3].copy_from_slice(b"ab\0"); }
    runtime.managed[0].argument_bounds = [start, start + 4500];
    assert_eq!(procfs::read(&mut runtime, 9, value, 4094, &mut text[..6]), Ok(6));
    assert_eq!(&text[..6], b"\0ab\0ab");
    assert_eq!(procfs::read(&mut runtime, 9, value, 4499, &mut text), Ok(1));
    assert_eq!(text[0], 0);
    assert!(runtime._shm.iter().all(|byte| *byte == 0x5a));
    for bounds in [[0, 7], [start + 1, start], [start, start + region.len() + 1]] {
        runtime.managed[0].argument_bounds = bounds;
        assert_eq!(procfs::read(&mut runtime, 9, value, 0, &mut text), Err(EIO));
    }
    runtime.managed[0].exited = true;
    assert_eq!(procfs::read(&mut runtime, 9, value, 0, &mut text), Ok(0));
}

#[test]
fn cmdline_title_stops_at_first_nul_even_when_reading_from_a_later_offset() {
    let mut runtime = Runtime::new();
    let mut region = [b'T'; 8192];
    let start = region.as_ptr() as usize;
    runtime.managed[0].argument_bounds = [start, start + 20];
    register(&region);
    let value = entry(&runtime, 9, b"/proc/self/cmdline");
    let mut text = [0; 42];
    for end in [1, 127, 128, 129, 4095, 4100] {
        region[end] = 0;
        for off in [0, end - 1, end, end + 1, 4096, usize::MAX] {
            let n = (end + 1).min(4096).saturating_sub(off).min(text.len());
            assert_eq!(procfs::read(&mut runtime, 9, value, off, &mut text), Ok(n));
            if n > 0 { assert_eq!(text[..n], region[off..off+n]); }
        }
        region[end] = b'T';
    }
}

#[test]
fn proc_dirfd_paths_and_uptime_have_linux_formats() {
    let mut runtime = Runtime::new();
    for (path, expected) in [
        (b"/proc/self".as_slice(), b"/proc/9".as_slice()),
        (b"/proc/3/task", b"/proc/3/task"),
    ] {
        let value = entry(&runtime, 9, path);
        let mut out = [0; 64];
        let count = procfs::directory_path(value, &mut out).unwrap();
        assert_eq!(&out[..count], expected);
    }
    assert_eq!(
        read(&mut runtime, VirtualNode::ProcUptime.id()),
        "12.45 0.00\n"
    );
}

#[test]
fn mount_info_is_scoped_and_dev_shm_is_enumerated_with_or_without_graphics() {
    let runtime = Runtime::new();
    assert_eq!(entry(&runtime, 8, b"/proc/self/mountinfo"), entry(&runtime, 9, b"/proc/3/mountinfo"));
    assert!(procfs::lookup(&runtime, 9, b"/proc/7/mountinfo").is_none());
    for readonly in [true, false] {
        let text = std::str::from_utf8(virtual_fs::mount_info(readonly)).unwrap();
        let mode = if readonly { "ro" } else { "rw" };
        assert!(text.starts_with(&format!("1 1 0:1 / / {mode} - ext2 nanami {mode}\n")));
        assert!(text.contains("3 1 0:3 / /dev rw - devtmpfs dev rw\n"));
    }
    for gui in [false, true] {
        let node = virtual_fs::lookup(b"/dev/shm", gui).unwrap();
        assert!(node.is_directory());
        assert!((0..).map_while(|i| virtual_fs::directory_entry(VirtualNode::Dev, i, gui))
            .any(|e| e.name == b"shm" && e.node == node));
    }
}

#[test]
fn own_descriptor_link_parser_rejects_other_tasks_and_traversal() {
    assert_eq!(procfs::self_fd(b"/proc/self/fd/0"), Some(0));
    assert_eq!(procfs::self_fd(b"/proc/thread-self/fd/19"), Some(19));
    for path in [b"/proc/2/fd/1".as_slice(), b"/proc/self/fd/1/..", b"/proc/self/fd/-1",
        b"/proc/self/fd/01", b"/proc/self/fd/", b"/proc/self/fd/4294967296"] {
        assert_eq!(procfs::self_fd(path), None);
    }
}

#[test]
fn fdinfo_scopes_directory_entries_and_revalidates_each_read() {
    let mut r = Runtime::new();
    r.managed[0].open_fds = vec![0, 2, 14];
    r.managed[1].open_fds = vec![8];
    let directory = entry(&r, 9, b"/proc/self/fdinfo");
    assert_eq!(entry(&r, 9, b"/proc/thread-self/fdinfo"), directory);
    let mut name = [0; 32];
    let len = procfs::directory_path(directory, &mut name).unwrap();
    assert_eq!(&name[..len], b"/proc/self/fdinfo");
    let value = entry(&r, 9, b"/proc/self/fdinfo/14");
    let last = procfs::directory_entry(&r, 9, directory, 3, &mut name).unwrap().unwrap();
    assert_eq!((last.name, last.resource, last.next), (b"14".as_slice(), value, 15));
    assert_eq!(entry(&r, 9, b"/proc/thread-self/fdinfo/14"), value);
    assert_eq!(entry(&r, 9, b"/proc/9/fdinfo/14"), value);
    for path in [b"/proc/3/fdinfo/8".as_slice(), b"/proc/self/fdinfo/014",
                 b"/proc/self/fdinfo/3", b"/proc/self/fdinfo/14/..", b"/proc/self/fdinfo/-1"] {
        assert!(procfs::lookup(&r, 9, path).is_none());
    }
    let zero = entry(&r, 9, b"/proc/self/fdinfo/0");
    let memory = entry(&r, 9, b"/proc/self/fdinfo/2");
    assert_eq!(read(&mut r, zero), "pos:\t0\nflags:\t02\n");
    assert_eq!(read(&mut r, memory), "pos:\t112\nflags:\t02\n");
    let expected = "pos:\t0\nflags:\t02000002\ndrm-client-id:\t914\n";
    assert_eq!(read(&mut r, value), expected);
    let mut bytes = [0; 7];
    for (index, chunk) in expected.as_bytes().chunks(7).enumerate() {
        let n = procfs::read(&mut r, 9, value, index * 7, &mut bytes).unwrap();
        assert_eq!(&bytes[..n], chunk);
    }
    assert_eq!(procfs::read(&mut r, 3, value, 0, &mut bytes), Err(ENOENT));
    r.managed[0].open_fds.pop();
    assert_eq!(procfs::read(&mut r, 9, value, 0, &mut bytes), Err(ENOENT));
    assert_eq!(procfs::stat(&r, 9, value), Err(ENOENT));
}

#[test]
fn fd_directory_resumes_after_holes_and_never_enumerates_a_peer_table() {
    let mut r = Runtime::new();
    r.managed[0].open_fds = vec![0, 2, 14];
    r.managed[1].open_fds = vec![8];
    let directory = entry(&r, 9, b"/proc/self/fd");
    assert_eq!(entry(&r, 9, b"/proc/thread-self/fd"), directory);
    assert_eq!(entry(&r, 9, b"/proc/9/fd"), directory);
    assert!(procfs::lookup(&r, 9, b"/proc/3/fd").is_none());
    let mut name = [0; 32];
    let first = procfs::directory_entry(&r, 9, directory, 0, &mut name).unwrap().unwrap();
    assert_eq!(first.name, b"0");
    let next = first.next;
    r.managed[0].open_fds.remove(1);
    let second = procfs::directory_entry(&r, 9, directory, next, &mut name).unwrap().unwrap();
    assert_eq!(second.name, b"14");
    assert!(matches!(procfs::node(second.resource), Some(VirtualNode::ProcFdEntry)));
    assert_eq!(second.next, 15);
    assert!(procfs::directory_entry(&r, 9, directory, 15, &mut name).unwrap().is_none());
    let own = procfs::directory_entry(&r, 3, directory, 0, &mut name).unwrap().unwrap();
    assert_eq!(own.name, b"8");
}

#[test]
fn non_dumpable_task_keeps_its_maps_and_executable_private() {
    let mut r = Runtime::new();
    let maps = procfs::lookup(&r, 9, b"/proc/3/maps").unwrap();
    let exe = procfs::lookup(&r, 9, b"/proc/3/exe").unwrap();
    let comm = procfs::lookup(&r, 9, b"/proc/3/comm").unwrap();
    assert_eq!(procfs::validate(&r, 9, maps), Ok(()));
    r.managed[1].dumpable = false;
    for file in [maps, exe] {
        assert_eq!(procfs::validate(&r, 3, file), Ok(()));
        assert_eq!(procfs::validate(&r, 8, file), Ok(()));
        assert_eq!(procfs::validate(&r, 9, file), Err(EACCES));
        assert_eq!(procfs::validate(&r, 7, file), Err(ENOENT));
    }
    assert!(procfs::stat(&r, 9, maps).is_ok());
    assert_eq!(procfs::validate(&r, 9, comm), Ok(()));
    let mut bytes = [0x7f; 64];
    assert_eq!(procfs::read(&mut r, 9, maps, 0, &mut bytes), Err(EACCES));
    assert_eq!(bytes, [0x7f; 64]);
    r.managed[1].dumpable = true;
    assert_eq!(procfs::validate(&r, 9, maps), Ok(()));
}

#[test]
fn watch_limit_matches_the_filesystem_ceiling_and_supports_partial_reads() {
    let mut runtime = Runtime::new();
    let mut parent = VirtualNode::Proc;
    let mut path = b"/proc".to_vec();
    for name in [b"sys".as_slice(), b"fs", b"inotify", b"max_user_watches"] {
        assert!(parent.is_directory());
        path.push(b'/');
        path.extend_from_slice(name);
        let child = virtual_fs::lookup(&path, false).unwrap();
        let entry = (0..virtual_fs::PROC_ROOT_ENTRIES)
            .filter_map(|index| virtual_fs::directory_entry(parent, index, false))
            .find(|entry| entry.name == name).unwrap();
        assert_eq!(entry.node.id(), child.id());
        parent = VirtualNode::from_id(child.id()).unwrap();
    }
    assert!(parent.is_regular_file());
    let expected = format!("{}\n", nanami_uapi::vfs::watch::WATCH_LIMIT);
    let mut data = [0xaa; 2];
    for (idx, byte) in expected.bytes().enumerate() {
        assert_eq!(procfs::read(&mut runtime, 9, parent.id(), idx, &mut data[..1]), Ok(1));
        assert_eq!(data, [byte, 0xaa]);
    }
    assert_eq!(procfs::read(&mut runtime, 9, parent.id(), expected.len(), &mut data), Ok(0));
}

#[test]
fn last_capability_index_is_readable_through_the_kernel_directory() {
    let mut runtime = Runtime::new();
    let dir = virtual_fs::lookup(b"/proc/sys/kernel", false).unwrap();
    assert!(dir.is_directory());
    let ent = virtual_fs::directory_entry(dir, 0, false).unwrap();
    assert_eq!(ent.name, b"cap_last_cap");
    let file = virtual_fs::lookup(b"/proc/sys/kernel/cap_last_cap", false).unwrap();
    assert_eq!(file.id(), ent.node.id());
    let mut out = [0; 8];
    let size = procfs::read(&mut runtime, 9, file.id(), 0, &mut out).unwrap();
    assert_eq!(&out[..size], b"40\n");
}

#[test]
fn user_namespace_link_is_scoped_to_the_task_and_names_the_shared_namespace() {
    let mut rt = Runtime::new();
    let root = procfs::lookup(&rt, 9, b"/proc/self/ns/user").unwrap();
    let link = procfs::lookup(&rt, 9, b"/proc/3/ns/user").unwrap();
    let path = procfs::lookup(&rt, 9, b"/proc/3/ns").unwrap();
    assert!(procfs::lookup(&rt, 7, b"/proc/3/ns/user").is_none());
    assert!(procfs::lookup(&rt, 9, b"/proc/self/ns/net").is_none());
    let mut bytes = [0; 32];
    let len = procfs::directory_path(path, &mut bytes).unwrap();
    assert_eq!(&bytes[..len], b"/proc/3/ns");
    let entry = procfs::directory_entry(&rt, 9, path, 0, &mut bytes).unwrap().unwrap();
    assert_eq!((entry.name, entry.resource), (&b"user"[..], link));
    let pid = procfs::lookup(&rt, 9, b"/proc/3/ns/pid").unwrap();
    let entry = procfs::directory_entry(&rt, 9, path, 1, &mut bytes).unwrap().unwrap();
    assert_eq!((entry.name, entry.resource), (&b"pid"[..], pid));
    assert!(procfs::directory_entry(&rt, 9, path, 2, &mut bytes).unwrap().is_none());
    let initial = procfs::namespace_inode(&rt, 9, pid).unwrap();
    rt.managed[1].rootfs.pid_namespace = pid_model::PidNamespace::INITIAL.child(3);
    let nested = procfs::namespace_inode(&rt, 9, pid).unwrap();
    assert_ne!(initial, nested);
    let len = procfs::namespace_link(nested, &mut bytes).unwrap();
    assert_eq!(&bytes[..len], format!("pid:[{nested}]").as_bytes());
    let original = procfs::namespace_inode(&rt, 9, root).unwrap();
    assert_eq!(procfs::namespace_inode(&rt, 9, link), Ok(original));
    rt.managed[1].rootfs.user_ids = user_ids::UserIds::INITIAL.child(17, 0, 0);
    let child = procfs::namespace_inode(&rt, 9, link).unwrap();
    assert_ne!(child, original);
    let len = procfs::namespace_link(child, &mut bytes).unwrap();
    assert_eq!(&bytes[..len], format!("user:[{child}]").as_bytes());
    assert_eq!(procfs::read_only_stat(child).0 & 0xffff_ffff, child);
    assert_eq!(procfs::stat(&rt, 9, link).unwrap().2, posix::POSIX_FILE_TYPE_SYMLINK);
    rt.managed[1].dumpable = false;
    assert_eq!(procfs::namespace_inode(&rt, 9, link), Err(EACCES));
    assert_eq!(procfs::namespace_inode(&rt, 8, link), Ok(child));
    assert_eq!(procfs::namespace_inode(&rt, 7, link), Err(ENOENT));
    rt.managed[1].dumpable = true;
    rt.managed[1].rootfs.credentials.uid = 11;
    assert_eq!(procfs::namespace_inode(&rt, 9, link), Err(EACCES));
}

#[allow(dead_code)]
#[path = "../../nanami/servers/apps/alter/shared/src/common/pid_namespace.rs"]
mod pid_model;

#[allow(dead_code)]
#[path = "../../nanami/servers/apps/alter/shared/src/common/namespace_caps.rs"]
mod ns_caps;
