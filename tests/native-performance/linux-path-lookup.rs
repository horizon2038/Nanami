//! Production rooted lookup, wire decoding and RPC counts; transport is mocked.
#![allow(dead_code)]
#[cfg(feature = "syscall-scope")]
extern crate alloc;
#[cfg(feature = "syscall-scope")]
#[path = "linux-scope-host.rs"]
mod common;
#[cfg(feature = "syscall-scope")]
use common::scope_controller;
extern crate self as nanami_client;
extern crate self as nanami_runtime;
use std::cell::RefCell;
pub use std::print;
thread_local! {
    static CWD_ALLOCATIONS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}
struct CountingAllocator;
unsafe impl std::alloc::GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let _ = CWD_ALLOCATIONS.try_with(|count| {
            if let Some(value) = count.get() { count.set(Some(value + 1)); }
        });
        unsafe { std::alloc::GlobalAlloc::alloc(&std::alloc::System, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: std::alloc::Layout, bytes: usize) -> *mut u8 {
        let _ = CWD_ALLOCATIONS.try_with(|count| {
            if let Some(value) = count.get() { count.set(Some(value + 1)); }
        });
        unsafe { std::alloc::GlobalAlloc::realloc(&std::alloc::System, pointer, layout, bytes) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::GlobalAlloc::dealloc(&std::alloc::System, pointer, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;
type Word = usize;
#[cfg(feature = "wait-shape")]
mod wait_shape {
    pub(super) fn path_step(_: &mut super::Runtime, _: usize, _: usize) {}
}
const EBADF: i32 = 9;
const ENOENT: i32 = 2;
const ESRCH: i32 = 3;
const ENOTDIR: i32 = 20;
const EISDIR: i32 = 21;
const EBUSY: i32 = 16;
const EPERM: i32 = 1;
const ENOTEMPTY: i32 = 39;
const EINVAL: i32 = 22;
const EFAULT: i32 = 14;
const EIO: i32 = 5;
const EACCES: i32 = 13;
const ELOOP: i32 = 40;
const ENAMETOOLONG: i32 = 36;
const EEXIST: i32 = 17;
const ENOSPC: i32 = 28;
const EROFS: i32 = 30;
const EOPNOTSUPP: i32 = 95;
const LINUX_O_TMPFILE_BIT: Word = 0x400000;
const EMFILE: i32 = 24;
const LINUX_O_ACCMODE: Word = 3;
const LINUX_O_RDONLY: Word = 0;
const LINUX_O_WRONLY: Word = 1;
const LINUX_O_RDWR: Word = 2;
const LINUX_O_CREAT: Word = 0o100;
const LINUX_O_EXCL: Word = 0o200;
const LINUX_O_TRUNC: Word = 0o1000;
const LINUX_O_APPEND: Word = 0o2000;
const LINUX_O_NONBLOCK: Word = 0o4000;
const LINUX_O_DSYNC: Word = 0o10000;
const LINUX_O_SYNC: Word = 0o4010000;
const LINUX_O_CLOEXEC: Word = 0o2000000;
const LINUX_O_LARGEFILE: Word = 0o100000;
const LINUX_O_DIRECTORY: Word = 0o200000;
const LINUX_O_NOFOLLOW: Word = 0o400000;
const LINUX_FD_CLOEXEC: Word = 1;
const OS_RESPONSE_INVALID_DESCRIPTOR: Word = 3;
enum RequestError { Status(Word) }
const LINUX_CWD_MAX: usize = 4096;
const LINUX_AT_FDCWD: Word = (-100i32) as Word;
mod posix {
    pub use nanami_uapi::posix::*;
    pub fn posix_vfs_provider(_: usize) -> Result<usize, super::RequestError> {
        super::PROVIDER.with(|p| {
            let mut p = p.borrow_mut();
            p.provider_queries += 1;
            if p.direct_pid == 0 { Err(super::RequestError::Status(1)) } else { Ok(p.direct_pid) }
        })
    }
    pub fn posix_stat(_: usize, _: usize, _: usize) -> Result<(usize, usize, usize, usize, usize), super::RequestError> {
        super::PROVIDER.with(|provider| {
            let mut p = provider.borrow_mut();
            p.legacy_stats += 1;
            if let Some(code) = p.stat_error {
                return Err(super::RequestError::Status(code));
            }
            Ok((0, 0, p.stat_kind, 0, 0))
        })
    }
    pub fn posix_close(_: usize, fd: usize) -> Result<(), i32> {
        super::PROVIDER.with(|provider| provider.borrow_mut().closed.push(fd));
        Ok(())
    }
    pub fn posix_open_mode(_: usize, offset: usize, bytes: usize, flags: usize, _: usize) -> Result<usize, super::RequestError> {
        super::PROVIDER.with(|provider| {
            let mut p = provider.borrow_mut();
            p.legacy_opens += 1;
            p.backend_open_flags = Some(flags);
            let path = unsafe { std::slice::from_raw_parts((p.shm + offset) as *const u8, bytes) };
            p.opened_path[..bytes].copy_from_slice(path);
            p.opened_path_len = bytes;
        });
        Ok(21)
    }
}
mod arch {
    pub const CPU_INFO: &[u8] = b"test";
    pub const PROC_VERSION: &[u8] = b"test";
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/virtual_fs.rs"]
mod virtual_fs;
use virtual_fs::VirtualNode;
mod abi { pub const SLOT_VFS_SERVICE: usize = 33; }
mod ipc { pub fn process_slot_descriptor(slot: usize) -> usize { slot } }
mod registry {
    pub const VFS_SERVICE: &str = "vfs-service";
    pub fn connect_service_with_pid(name: &str, slot: usize) -> Result<usize, super::RequestError> {
        assert_eq!((name, slot), (VFS_SERVICE, super::abi::SLOT_VFS_SERVICE));
        super::PROVIDER.with(|p| {
            let mut p = p.borrow_mut();
            p.connections += 1;
            if p.registry_pid == 0 { Err(super::RequestError::Status(1)) } else { Ok(p.registry_pid) }
        })
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/rooted_channel.rs"]
mod rooted_channel;
mod vfs {
    pub fn vfs_watch_add(_: usize, _: usize, _: usize, _: usize, _: u32) -> Result<(usize, bool), PathError> {
        Err(PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED))
    }
    use super::*;
    pub use nanami_uapi::vfs::*;
    pub enum PathError {
        Transport(i32),
        Filesystem(Word),
    }
    pub fn vfs_attach_shared_memory(port: Word, size: Word) -> Result<(Word, Word), RequestError> {
        assert_eq!((port, size), (abi::SLOT_VFS_SERVICE, 65536));
        PROVIDER.with(|p| {
            let mut p = p.borrow_mut(); p.attachments += 1;
            if p.attach_fails { Err(RequestError::Status(1)) } else { Ok((p.direct_shm, p.direct_size)) }
        })
    }
    pub fn vfs_path_request(_: Word, descriptor: Word) -> Result<(Word, Word), PathError> {
        path_request(true, descriptor)
    }
    pub fn posix_rooted_open_request(port: Word, descriptor: Word) -> Result<(Word, Word), PathError> {
        posix_path_request(port, descriptor)
    }
    pub fn posix_rooted_open_granted_request(port: Word, descriptor: Word) -> Result<(Word, Word), PathError> {
        let unsupported = PROVIDER.with(|p| { let mut p=p.borrow_mut(); p.granted_open_calls+=1; p.unsupported_grant });
        if unsupported { return Err(PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED)); }
        let (bytes, kind) = posix_rooted_open_request(port, descriptor)?;
        let grant = PROVIDER.with(|p| p.borrow().grant);
        Ok((bytes, kind | (grant << VFS_OPEN_GRANT_TYPE_BITS)))
    }
    pub fn posix_rooted_open_cursor_granted_request(port: Word, descriptor: Word) -> Result<(Word, Word), PathError> {
        let (unsupported, transport) = PROVIDER.with(|p| {
            let mut p=p.borrow_mut(); p.cursor_open_calls+=1; (p.unsupported_cursor,p.cursor_transport)
        });
        if unsupported { return Err(PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED)); }
        if transport { return Err(PathError::Transport(EIO)); }
        let (bytes, kind) = posix_rooted_open_request(port, descriptor)?;
        let grant = PROVIDER.with(|p| p.borrow().grant);
        Ok((bytes, kind | (grant << VFS_OPEN_GRANT_TYPE_BITS) | if grant != 0 { VFS_OPEN_CURSOR_TYPE_FLAG } else { 0 }))
    }
    pub fn posix_path_request(_: Word, descriptor: Word) -> Result<(Word, Word), PathError> {
        path_request(false, descriptor)
    }
    fn path_request(direct: bool, descriptor: Word) -> Result<(Word, Word), PathError> {
        PROVIDER.with(|p| {
            let mut p = p.borrow_mut();
            let base = if direct {
                p.direct_calls += 1;
                if p.direct_transport_error { return Err(PathError::Transport(EIO)); }
                p.direct_shm
            } else { p.proxy_calls += 1; p.shm };
            let request = unsafe { ((base + descriptor) as *const PathRequest).read_unaligned() };
            let root = unsafe {
                std::slice::from_raw_parts(
                    (base + request.root_offset) as *const u8,
                    request.root_bytes,
                )
            };
            assert_eq!(root, b"/test/rootfs");
            let input = unsafe {
                std::slice::from_raw_parts(
                    (base + request.path_offset) as *const u8,
                    request.path_bytes,
                )
            }
            .to_vec();
            p.inputs.push(input);
            p.requests.push(request);
            let target = unsafe { std::slice::from_raw_parts((base + request.target_offset) as *const u8, request.target_bytes) };
            p.captured_target[..target.len()].copy_from_slice(target);
            p.captured_target_len = target.len();
            if let Some(error) = p.error {
                if p.error_operation.is_none_or(|operation| operation == request.operation) {
                    return Err(PathError::Filesystem(error));
                }
            }
            if request.operation == VFS_PATH_READLINK && matches!(p.reply_type.unwrap_or(p.metadata.file_type), VFS_FILE_TYPE_REGULAR | VFS_FILE_TYPE_DIRECTORY | VFS_FILE_TYPE_SOCKET) {
                return Err(PathError::Filesystem(VFS_PATH_ERROR_INVALID));
            }
            // Like the actual proxy, mutation replies carry details but no
            // path payload. Do not let this mock fabricate a data reply.
            if request.operation == VFS_PATH_OPEN_READONLY && p.unsupported_open {
                return Err(PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED));
            }
            if direct && request.operation == VFS_PATH_STAT {
                return Ok((p.metadata.inode, p.metadata.size | (p.metadata.file_type << VFS_STAT_TYPE_SHIFT)));
            }
            if PathCreate::opens_file(request.operation) {
                assert!(!direct);
                if request.operation == VFS_PATH_CREATE_SOCKET {
                    return Ok((21, 71_234));
                }
                return Ok((21, VFS_FILE_TYPE_REGULAR));
            }
            if !matches!(request.operation, VFS_PATH_RESOLVE | VFS_PATH_READLINK | VFS_PATH_OPEN_READONLY) {
                return Ok((0, 0));
            }
            let metadata_bytes = if request.operation == VFS_PATH_OPEN_READONLY {
                std::mem::size_of::<PathOpenResult>()
            } else if request.flags & VFS_PATH_WITH_METADATA != 0 {
                std::mem::size_of::<PathStat>()
            } else {
                0
            };
            let payload = if request.operation == VFS_PATH_READLINK {
                &p.link_target[..p.link_target.len().min(request.output_bytes)]
            } else { &p.path[..] };
            unsafe {
                if request.operation == VFS_PATH_OPEN_READONLY {
                    ((base + request.output_offset) as *mut PathOpenResult)
                        .write_unaligned(PathOpenResult { descriptor: p.opened });
                } else if metadata_bytes != 0 {
                    assert_ne!(request.flags & VFS_PATH_WITH_ATTRIBUTES, 0);
                    let attributes = if p.metadata.inode == 0 { StatAttributes::default() } else {
                        StatAttributes { inode: p.metadata.inode as u32, block_size: 4096,
                            uid: 123456, gid: 654321, atime: -11, ctime: 23, mtime: 56, blocks: 8 }
                    };
                    ((base + request.output_offset) as *mut PathStat)
                        .write_unaligned(PathStat { metadata: p.metadata, attributes });
                }
                std::ptr::copy_nonoverlapping(
                    payload.as_ptr(),
                    (base + request.output_offset + metadata_bytes) as *mut u8,
                    payload.len(),
                );
            }
            Ok((
                (if direct { p.direct_reply_bytes } else { None }).or(p.reply_bytes).unwrap_or(metadata_bytes + payload.len()),
                p.reply_type.unwrap_or(p.metadata.file_type),
            ))
        })
    }
}
use vfs::*;
#[path = "linux-path-lookup/direct.rs"]
mod direct_tests;

#[test]
fn granted_rooted_open_retains_the_token_with_the_owned_linux_file() {
    let mut r=Runtime::new();r.rooted_grants=1;
    PROVIDER.with(|p|p.borrow_mut().grant=71);
    assert_eq!(opening::sys_openat(&mut r,1,LINUX_AT_FDCWD,c"value".as_ptr() as Word,LINUX_O_CLOEXEC,0),Ok(3));
    let fused = option_env!("NANAMI_ROOTED_READONLY_OPEN") != Some("0");
    assert_eq!(r.allocated[0].grant, if fused { 71 } else { 0 });
    assert_eq!(r.allocated[0].posix_fd, if fused { 7 } else { 21 });
    assert_eq!(r.allocated[0].flags,LINUX_FD_CLOEXEC);
    PROVIDER.with_borrow(|p| assert_eq!(p.granted_open_calls, usize::from(fused)));
}

#[test]
fn legacy_posix_disables_granted_entry_after_one_unsupported_probe() {
    let mut r=Runtime::new();r.rooted_grants=1;
    PROVIDER.with(|p|p.borrow_mut().unsupported_grant=true);
    for _ in 0..2 {
        let resolved=namespace::resolve_for_open(&mut r,1,LINUX_AT_FDCWD,0,true,0);
        // Empty input remains invalid before any protocol probe.
        assert!(resolved.is_err());
        let count=r.path(b"value");
        let resolved=namespace::resolve_for_open(&mut r,1,LINUX_AT_FDCWD,count,true,0).unwrap();
        assert_eq!(resolved.read_grant,0);assert_eq!(resolved.opened,Some(7));
    }
    assert_eq!(r.rooted_grants,0);
    PROVIDER.with(|p|assert_eq!(p.borrow().granted_open_calls,1));
}

#[test]
fn cursor_open_records_only_a_negotiated_regular_file_and_preserves_the_opaque_token() {
    let mut r=Runtime::new();r.rooted_grants=2;
    PROVIDER.with(|p|p.borrow_mut().grant=71);
    assert_eq!(opening::sys_openat(&mut r,1,LINUX_AT_FDCWD,c"value".as_ptr() as Word,LINUX_O_CLOEXEC,0),Ok(3));
    let fused = option_env!("NANAMI_ROOTED_READONLY_OPEN") != Some("0");
    let file = &r.allocated[0];
    assert_eq!((file.grant, file.cursor, file.flags),
        (if fused { 71 } else { 0 }, fused, LINUX_FD_CLOEXEC));
    PROVIDER.with_borrow(|p| assert_eq!((p.cursor_open_calls, p.granted_open_calls),
        (usize::from(fused), 0)));
}

#[test]
fn cursor_negotiation_remembers_old_posix_without_losing_positioned_grants() {
    for grants in [true,false] {
        let mut r=Runtime::new();r.rooted_grants=2;
        PROVIDER.with(|p| {let mut p=p.borrow_mut();p.unsupported_cursor=true;p.unsupported_grant=!grants;p.grant=if grants {71}else{0};});
        for _ in 0..2 {
            let n=r.path(b"value");let resolved=namespace::resolve_for_open(&mut r,1,LINUX_AT_FDCWD,n,true,0).unwrap();
            assert!(!resolved.read_cursor);assert_eq!(resolved.read_grant,if grants {71}else{0});
        }
        assert_eq!(r.rooted_grants,if grants {1}else{0});
        PROVIDER.with(|p| {let p=p.borrow();assert_eq!(p.cursor_open_calls,1);assert_eq!(p.granted_open_calls,if grants {2}else{1});});
    }
}

#[test]
fn cursor_open_transport_failure_is_not_a_signal_to_acquire_another_descriptor() {
    let mut r=Runtime::new();r.rooted_grants=2;
    PROVIDER.with(|p|p.borrow_mut().cursor_transport=true);
    let n=r.path(b"value");
    assert!(matches!(namespace::resolve_for_open(&mut r,1,LINUX_AT_FDCWD,n,true,0),Err(EIO)));
    assert_eq!(r.rooted_grants,2);
    PROVIDER.with(|p| {let p=p.borrow();assert_eq!((p.cursor_open_calls,p.granted_open_calls,p.proxy_calls),(1,0,0));assert!(p.closed.is_empty());});
}

#[test]
fn malformed_cursor_replies_are_closed_before_allocating_a_guest_descriptor() {
    for (grant,kind) in [(0,VFS_FILE_TYPE_REGULAR|VFS_OPEN_CURSOR_TYPE_FLAG),(71,VFS_FILE_TYPE_DIRECTORY)] {
        let mut r=Runtime::new();r.rooted_grants=2;
        PROVIDER.with(|p| {let mut p=p.borrow_mut();p.grant=grant;p.reply_type=Some(kind);});
        let result = opening::sys_openat(&mut r, 1, LINUX_AT_FDCWD, c"value".as_ptr() as Word, 0, 0);
        if option_env!("NANAMI_ROOTED_READONLY_OPEN") == Some("0") {
            // The legacy path sends no cursor request. The injected bad
            // cursor reply cannot be consumed or create a grant.
            assert_eq!(result, Ok(3));
            assert_eq!((r.allocated[0].posix_fd, r.allocated[0].grant), (21, 0));
            PROVIDER.with_borrow(|p| assert_eq!((p.cursor_open_calls, p.closed.len()), (0, 0)));
        } else {
            assert_eq!(result, Err(EIO));
            assert!(r.allocated.is_empty());
            PROVIDER.with_borrow(|p| assert_eq!(p.closed, [7]));
        }
    }
}
struct Provider {
    cursor_open_calls: usize, unsupported_cursor: bool, cursor_transport: bool,
    grant: Word, granted_open_calls: usize, unsupported_grant: bool,
    shm: Word,
    direct_shm: Word, direct_size: Word, direct_pid: Word, registry_pid: Word,
    provider_queries: usize, connections: usize, attachments: usize,
    direct_calls: usize, proxy_calls: usize, direct_transport_error: bool,
    attach_fails: bool, direct_reply_bytes: Option<Word>,
    requests: Vec<PathRequest>,
    inputs: Vec<Vec<u8>>,
    metadata: PathMetadata,
    path: Vec<u8>,
    link_target: Vec<u8>,
    error: Option<Word>,
    error_operation: Option<Word>,
    captured_target: [u8; 4096],
    captured_target_len: usize,
    reply_bytes: Option<Word>,
    reply_type: Option<Word>,
    opened: Word,
    unsupported_open: bool,
    closed: Vec<Word>,
    legacy_opens: usize,
    backend_open_flags: Option<Word>,
    legacy_stats: usize,
    stat_kind: Word,
    stat_error: Option<Word>,
    translate_host: bool,
    clobber_nofollow_stat: bool,
    nofollow_stat_calls: usize,
    opened_path: [u8; 256],
    opened_path_len: usize,
}
impl Provider {
    fn new(shm: Word) -> Self {
        Self {
            cursor_open_calls: 0, unsupported_cursor: false, cursor_transport: false,
            grant: 0, granted_open_calls: 0, unsupported_grant: false,
            shm,
            direct_shm: 0, direct_size: 65536, direct_pid: 0, registry_pid: 42,
            provider_queries: 0, connections: 0, attachments: 0,
            direct_calls: 0, proxy_calls: 0, direct_transport_error: false,
            attach_fails: false, direct_reply_bytes: None,
            requests: Vec::new(),
            inputs: Vec::new(),
            metadata: PathMetadata {
                inode: 42,
                size: 123,
                mode: 0o100640,
                file_type: VFS_FILE_TYPE_REGULAR,
                links_count: 1,
            },
            path: b"/lib/value".to_vec(),
            link_target: b"target".to_vec(),
            error: None,
            error_operation: None,
            captured_target: [0; 4096],
            captured_target_len: 0,
            reply_bytes: None,
            reply_type: None,
            opened: 7,
            unsupported_open: false,
            closed: Vec::new(),
            legacy_opens: 0,
            backend_open_flags: None,
            legacy_stats: 0,
            stat_kind: posix::POSIX_FILE_TYPE_DIRECTORY,
            stat_error: None,
            translate_host: false,
            clobber_nofollow_stat: false,
            nofollow_stat_calls: 0,
            opened_path: [0; 256],
            opened_path_len: 0,
        }
    }
}
thread_local! { static PROVIDER: RefCell<Provider> = RefCell::new(Provider::new(0)); }
#[derive(Clone, Copy, PartialEq)]
enum LinuxFileKind {
    Empty,
    Posix,
    VirtualDirectory,
}
#[derive(Clone, Copy)]
struct LinuxFile {
    grant: Word,
    cursor: bool,
    kind: LinuxFileKind,
    posix_fd: Word,
    resource: Word,
    flags: Word,
    status: Word,
}
impl LinuxFile {
    fn with_posix_read_grant(mut self, grant: Word) -> Self { self.grant=grant; self }
    fn with_posix_read_cursor(mut self, cursor: bool) -> Self { self.cursor=cursor; self }
    fn posix(fd: Word, flags: Word, status: Word) -> Self {
        Self { kind: LinuxFileKind::Posix, posix_fd: fd, resource: 0, flags, status, grant: 0, cursor: false }
    }
    fn has_posix_backend(&self) -> bool {
        self.kind == LinuxFileKind::Posix
    }
}
struct Rootfs {
    proc_root: usize,
    credentials: PathCredentials,
    readonly: bool,
}
struct Process {
    cwd: [u8; LINUX_CWD_MAX],
    cwd_len: usize,
    rootfs: Rootfs,
}
struct Runtime {
    #[cfg(feature = "syscall-scope")]
    syscall_scope: scope_controller::Controller,
    #[cfg(feature = "syscall-scope")]
    scope_tick: std::cell::Cell<u64>,
    rooted_grants: u8,
    posix_port: Word,
    rooted_channel: rooted_channel::Channel,
    posix_shm: Word,
    posix_shm_size: Word,
    process: Process,
    file: LinuxFile,
    buffer: Box<[u8; 65536]>,
    allocation_full: bool,
    allocated: Vec<LinuxFile>,
    cwd_source: Word,
    deny_cwd: bool,
}
impl Runtime {
    fn new() -> Self {
        let mut buffer = Box::new([0; 65536]);
        let shm = buffer.as_mut_ptr() as Word;
        PROVIDER.with(|p| *p.borrow_mut() = Provider::new(shm));
        let mut process = Process {
            cwd: [0; LINUX_CWD_MAX],
            cwd_len: 4,
            rootfs: Rootfs { proc_root: 0, readonly: false, credentials: PathCredentials::default() },
        };
        process.cwd[..4].copy_from_slice(b"/lib");
        Self {
            #[cfg(feature = "syscall-scope")]
            syscall_scope: scope_controller::Controller::monotonic(),
            #[cfg(feature = "syscall-scope")]
            scope_tick: std::cell::Cell::new(0),
            rooted_grants: 0,
            posix_port: 1,
            rooted_channel: rooted_channel::Channel::new(),
            posix_shm: shm,
            posix_shm_size: buffer.len(),
            process,
            file: LinuxFile {
                grant: 0,
                cursor: false,
                kind: LinuxFileKind::Posix,
                posix_fd: 9,
                resource: 0,
                flags: 0,
                status: 0,
            },
            buffer,
            allocation_full: false,
            allocated: Vec::new(),
            cwd_source: 0,
            deny_cwd: false,
        }
    }
    fn path(&mut self, path: &[u8]) -> usize {
        self.buffer[..path.len()].copy_from_slice(path);
        path.len()
    }
    fn managed_process(&self, pid: Word) -> Option<&Process> {
        (pid == 1).then_some(&self.process)
    }
    fn linux_file(&self, _: Word, fd: Word) -> Option<LinuxFile> {
        (fd == 3).then_some(self.file)
    }
    fn set_cwd(&mut self, pid: Word, path: &[u8]) -> bool {
        if self.deny_cwd || pid != 1 || path.len() >= self.process.cwd.len() {
            return false;
        }
        self.process.cwd[..path.len()].copy_from_slice(path);
        self.process.cwd_len = path.len();
        self.cwd_source = path.as_ptr() as Word;
        true
    }
    fn prepare_linux_file(&mut self, _: Word) -> Option<Word> {
        (!self.allocation_full).then_some(3)
    }
    fn allocate_linux_file(&mut self, _: Word, file: LinuxFile, _: Word) -> Option<Word> {
        if self.allocation_full { return None; }
        self.allocated.push(file);
        Some(3)
    }
}
fn map_path_request_error(_: RequestError) -> i32 { EIO }
use opening::translate_open_flags;
fn translate_guest_path_for_vfs(runtime: &mut Runtime, _: Word, bytes: Word) -> Result<Word, i32> {
    if PROVIDER.with(|provider| provider.borrow().translate_host) {
        let prefix = b"/test/rootfs";
        runtime.buffer.copy_within(..bytes, prefix.len());
        runtime.buffer[..prefix.len()].copy_from_slice(prefix);
        return Ok(prefix.len() + bytes);
    }
    Ok(bytes)
}
fn current_virtual_node(runtime: &Runtime, _: Word, bytes: Word) -> Option<VirtualNode> {
    let path = unsafe { std::slice::from_raw_parts(runtime.posix_shm as *const u8, bytes) };
    if path == b"/" { Some(VirtualNode::Root) } else { None }
}
fn open_virtual_path(runtime: &mut Runtime, _: Word, bytes: Word, _: Word) -> Result<Option<Word>, i32> {
    Ok(if current_virtual_node(runtime, 1, bytes).is_some() || is_linux_virtual_path(runtime.posix_shm, bytes) {
        Some(33)
    } else { None })
}
fn open_virtual_node(_: &mut Runtime, _: Word, _: VirtualNode, _: Word) -> Result<Word, i32> { Ok(33) }
fn stat_current_path(runtime: &mut Runtime, _: Word, _: Word) -> Result<(Word, Word, Word, Word, Word), i32> {
    PROVIDER.with(|provider| {
        let mut p = provider.borrow_mut();
        p.nofollow_stat_calls += 1;
        if p.clobber_nofollow_stat { runtime.buffer[..256].fill(0xda); }
        if p.clobber_nofollow_stat && p.stat_error.is_some() { return Err(EIO); }
        let kind = p.metadata.file_type;
        Ok((0, 0, if kind == VFS_FILE_TYPE_SYMLINK { posix::POSIX_FILE_TYPE_SYMLINK } else { posix::POSIX_FILE_TYPE_REGULAR }, 0, 0))
    })
}
fn map_request_error(error: i32) -> i32 {
    error
}
fn guest_namespace(r: &Runtime, _: Word) -> Result<(&[u8], PathCredentials), i32> {
    Ok((b"/test/rootfs", r.process.rootfs.credentials))
}
fn guest_root_for_process(_: &Runtime, _: Word) -> Result<&[u8], i32> {
    Ok(b"/test/rootfs")
}
fn is_at_fdcwd(fd: Word) -> bool {
    fd as i32 == -100
}
fn is_linux_virtual_path(base: Word, len: Word) -> bool {
    let path = unsafe { std::slice::from_raw_parts(base as *const u8, len) };
    [b"/dev".as_slice(), b"/proc", b"/sys"]
        .iter()
        .any(|prefix| {
            path == *prefix || (path.starts_with(prefix) && path.get(prefix.len()) == Some(&b'/'))
        })
}
fn resolve_lexical_shm_path(_: &Runtime, _: Word, len: Word) -> Result<Word, i32> {
    Ok(len)
}
fn reject_virtual_fs_mutation(_: &Runtime, _: Word, _: Word, _: Word) -> Result<(), i32> {
    Ok(())
}
fn read_c_string(runtime: &Runtime, _: Word, pointer: Word) -> Result<Word, i32> {
    if pointer == 0 { return Err(EFAULT); }
    for index in 0..LINUX_CWD_MAX {
        let byte = unsafe { ((pointer + index) as *const u8).read() };
        if byte == 0 { return Ok(index); }
        unsafe { ((runtime.posix_shm + index) as *mut u8).write(byte); }
    }
    Err(ENAMETOOLONG)
}
// The real virtual/proc fallback is KVM-tested. Here use the production rooted
// request transport and a backend model so tests verify the wrapper's RPC and
// error order, without fabricating the candidate's negative type decision.
mod filesystem {
    use super::*;
    pub fn readlink_from_current_path(r: &mut Runtime, pid: Word, size: Word, output: Word, bytes: Word) -> Result<Word, i32> {
        if output == 0 && bytes != 0 { return Err(EFAULT); }
        if bytes == 0 { return Err(EINVAL); }
        let count = namespace::readlink_current_path(r, pid, size, bytes.min(4096))?;
        unsafe { std::ptr::copy_nonoverlapping(r.posix_shm as *const u8, output as *mut u8, count); }
        Ok(count)
    }
    pub fn creation_mode(_: &Runtime, _: Word, mode: Word) -> Result<Word, i32> { Ok(mode) }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/readlink.rs"]
mod readlink;
mod procfs {
    use super::*;
    pub fn executable_link<'a>(_: &'a Runtime, _: Word, path: &[u8]) -> Option<(&'static [u8], &'a [u8])> {
        match path {
            b"/proc/self/exe" => Some((b"", b"/lib/value")),
            b"/proc/3/exe" => Some((b"/bin/", b"app")),
            b"/proc/5/exe" => Some((b"", b"/proc/self/exe")),
            _ => None,
        }
    }
    pub fn validate(_: &Runtime, _: Word, _: Word) -> Result<(), i32> {
        Ok(())
    }
    pub fn node(id: Word) -> Option<VirtualNode> {
        VirtualNode::from_id(id)
    }
    pub fn directory_path(_: Word, _: &mut [u8; 64]) -> Option<usize> {
        None
    }
}
mod metadata {
    use super::*;
    pub fn stat_resolved_path(
        _: &mut Runtime,
        _: Word,
        resolved: namespace::ResolvedPath,
        _: bool,
    ) -> Result<((Word, Word, Word, Word, Word), Option<StatAttributes>), i32> {
        if let Some(metadata) = resolved.metadata {
            return Ok((namespace::decode_metadata(metadata)?.ok_or(ENOENT)?, resolved.attributes));
        }
        Ok(((999, 0, posix::POSIX_FILE_TYPE_REGULAR, 0, 0), None))
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/namespace.rs"]
mod namespace;
use namespace::resolve_at;

#[test]
fn direct_reply_decode_preserves_prefix_tail_and_public_readlink_staging() {
    let mut staging = Vec::new();
    for mode in 0..4 {
        let mut r = Runtime::new();
        if mode == 3 {
            PROVIDER.with(|provider| provider.borrow_mut().reply_type = Some(VFS_FILE_TYPE_SYMLINK));
        }
        r.buffer.fill(0xa5);
        let input = r.path(b"value");
        let mut expected = r.buffer[..256].to_vec();
        let canonical = b"/lib/value";
        let mut reply = Vec::new();
        if mode == 0 {
            for word in [42usize, 123, 0o100640, VFS_FILE_TYPE_REGULAR, 1] {
                reply.extend_from_slice(&word.to_ne_bytes());
            }
            for field in [42i32, 4096, 123456, 654321, -11, 56, 23, 8] {
                reply.extend_from_slice(&field.to_ne_bytes());
            }
        } else if mode == 1 {
            reply.extend_from_slice(&7usize.to_ne_bytes());
        }
        reply.extend_from_slice(if mode == 3 { b"target" } else { canonical });
        expected[..reply.len()].copy_from_slice(&reply);
        if mode != 3 {
            expected[..canonical.len()].copy_from_slice(canonical);
            expected[canonical.len()] = 0;
        }
        namespace::take_reply_staging_bytes();
        match mode {
            0 => {
                let (stat, attributes) =
                    namespace::stat_with_attributes(&mut r, 1, LINUX_AT_FDCWD, input, true).unwrap();
                let attributes = attributes.unwrap();
                assert_eq!(stat.0 as u32, attributes.inode);
                assert_eq!((attributes.uid, attributes.gid), (123456, 654321));
                assert_eq!((attributes.atime, attributes.mtime, attributes.ctime), (-11, 56, 23));
                assert_eq!(attributes.blocks, 8);
            }
            1 => assert_eq!(namespace::resolve_for_open(&mut r, 1, LINUX_AT_FDCWD, input, true, 0).unwrap().opened, Some(7)),
            2 => assert_eq!(namespace::resolve_at(&mut r, 1, LINUX_AT_FDCWD, input, true).unwrap(), canonical.len()),
            _ => { namespace::request_path(&mut r, 1, VFS_PATH_READLINK, VFS_PATH_DIRECTORY_ROOT,
                b"/link", &[], VFS_PATH_FOLLOW_FINAL, 128).unwrap(); }
        }
        staging.push(namespace::take_reply_staging_bytes());
        assert_eq!(&r.buffer[..256], expected);
    }
    println!("ROOTED-REPLY-DIRECT staged-reply-bytes-stat/open/resolve/readlink={staging:?}");
    assert_eq!(staging, [0, 0, 0, 6]);
}

#[test]
fn direct_reply_errors_keep_old_staged_prefix_and_owned_fd_cleanup() {
    for open in [false, true] {
        for fault in 0..3 {
            let mut r = Runtime::new();
            r.buffer.fill(0xa5);
            let input = r.path(b"value");
            let mut expected = r.buffer[..256].to_vec();
            let prefix = if open { std::mem::size_of::<PathOpenResult>() } else { std::mem::size_of::<PathStat>() };
            let path = if fault == 0 { b"relative".as_slice() } else { b"/lib/value".as_slice() };
            let mut wire = Vec::new();
            if open {
                wire.extend_from_slice(&7usize.to_ne_bytes());
            } else {
                for word in [42usize, 123, 0o100640, VFS_FILE_TYPE_REGULAR, 1] {
                    wire.extend_from_slice(&word.to_ne_bytes());
                }
                for field in [42i32, 4096, 123456, 654321, -11, 56, 23, 8] {
                    wire.extend_from_slice(&field.to_ne_bytes());
                }
            }
            wire.extend_from_slice(path);
            let reported = if fault == 1 { prefix } else { wire.len() };
            PROVIDER.with(|provider| {
                let mut p = provider.borrow_mut();
                p.path = path.to_vec();
                p.reply_bytes = Some(reported);
                if fault == 2 {
                    p.reply_type = Some(if open { VFS_FILE_TYPE_SOCKET } else { VFS_FILE_TYPE_DIRECTORY });
                }
            });
            // Too-short open replies are rejected in the request layer before
            // staging. Other errors historically exposed the complete wire prefix.
            if !(open && fault == 1) {
                expected[..reported].copy_from_slice(&wire[..reported]);
            }
            if open {
                assert!(matches!(namespace::resolve_for_open(&mut r, 1, LINUX_AT_FDCWD, input, true, 0), Err(EIO)));
            } else {
                assert_eq!(namespace::stat_at(&mut r, 1, LINUX_AT_FDCWD, input, true), Err(EIO));
            }
            assert_eq!(&r.buffer[..256], expected, "open={open} fault={fault}");
            PROVIDER.with(|provider| assert_eq!(provider.borrow().closed, if open { vec![7] } else { vec![] }));
        }
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/opening.rs"]
mod opening;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/path_checks.rs"]
mod path_checks;

#[test]
fn cwd_commit_borrows_resolved_shm_and_removes_the_fchdir_vector() {
    let mut counts = Vec::new();
    let mut borrowed = Vec::new();
    for mode in 0..3 {
        let mut r = Runtime::new();
        let canonical = if mode == 2 { b"/".as_slice() } else { b"/cwd-target".as_slice() };
        PROVIDER.with(|provider| {
            let mut p = provider.borrow_mut();
            p.path = canonical.to_vec();
            p.metadata.file_type = if mode == 2 { VFS_FILE_TYPE_REGULAR } else { VFS_FILE_TYPE_DIRECTORY };
            p.requests.reserve(4);
            p.inputs.reserve(4);
        });
        let bytes = r.path(b"/some-link");
        CWD_ALLOCATIONS.with(|count| count.set(Some(0)));
        let result = if mode == 0 { namespace::fchdir(&mut r, 1, 3) } else { path_checks::chdir(&mut r, 1, bytes) };
        let allocations = CWD_ALLOCATIONS.with(|count| count.replace(None).unwrap());
        assert_eq!(result, Ok(0));
        assert_eq!(&r.process.cwd[..r.process.cwd_len], canonical);
        counts.push(allocations);
        borrowed.push(r.cwd_source == r.posix_shm);
    }
    println!("CWD-PATH-BORROW fchdir/chdir/virtual-allocations={counts:?} commit-from-shm={borrowed:?}");
    // One allocation remains in the transport mock's captured input Vec.
    assert_eq!(counts, [1, 1, 1]);
    assert_eq!(borrowed, [true, true, true]);
}

#[test]
fn legacy_chdir_stages_guest_cwd_across_translation_and_keeps_failure_state() {
    for kind in [posix::POSIX_FILE_TYPE_DIRECTORY, posix::POSIX_FILE_TYPE_REGULAR] {
        for error in [None, Some(99)] {
            let mut r = Runtime::new();
            PROVIDER.with(|provider| {
                let mut p = provider.borrow_mut();
                p.path = b"/guest-target".to_vec();
                p.metadata.file_type = VFS_FILE_TYPE_UNKNOWN;
                p.translate_host = true;
                p.stat_kind = kind;
                p.stat_error = error;
            });
            let bytes = r.path(b"/some-link");
            let result = path_checks::chdir(&mut r, 1, bytes);
            let expected = if error.is_some() { Err(EIO) } else if kind == posix::POSIX_FILE_TYPE_DIRECTORY { Ok(0) } else { Err(ENOTDIR) };
            assert_eq!(result, expected);
            assert!(r.buffer.starts_with(b"/test/rootfs/guest-target"));
            if result.is_ok() {
                assert_eq!(&r.process.cwd[..r.process.cwd_len], b"/guest-target");
                assert_ne!(r.cwd_source, r.posix_shm);
            } else {
                assert_eq!(&r.process.cwd[..r.process.cwd_len], b"/lib");
                assert_eq!(r.cwd_source, 0);
            }
        }
    }
    for fchdir in [false, true] {
        let mut r = Runtime::new();
        r.deny_cwd = true;
        PROVIDER.with(|provider| provider.borrow_mut().metadata.file_type = VFS_FILE_TYPE_DIRECTORY);
        let bytes = r.path(b"/some-link");
        let result = if fchdir { namespace::fchdir(&mut r, 1, 3) } else { path_checks::chdir(&mut r, 1, bytes) };
        assert_eq!(result, Err(if fchdir { ENAMETOOLONG } else { EINVAL }));
        assert_eq!(&r.process.cwd[..r.process.cwd_len], b"/lib");
    }
}

#[test]
fn chdir_uses_rooted_kind_and_preserves_the_canonical_cwd() {
    let mut runtime = Runtime::new();
    PROVIDER.with(|p| {
        let mut p = p.borrow_mut();
        p.path = b"/real-directory".to_vec();
        p.metadata.file_type = VFS_FILE_TYPE_DIRECTORY;
    });
    let bytes = runtime.path(b"/directory-link");
    assert_eq!(path_checks::chdir(&mut runtime, 1, bytes), Ok(0));
    assert_eq!(&runtime.process.cwd[..runtime.process.cwd_len], b"/real-directory");
    PROVIDER.with(|p| {
        let p = p.borrow();
        assert_eq!(p.requests.len(), 1);
        assert_eq!(p.legacy_stats, 0);
        assert_ne!(p.requests[0].flags & VFS_PATH_FOLLOW_FINAL, 0);
    });
}

#[test]
fn changing_directories_checks_search_on_the_final_inode_using_its_own_class() {
    for descriptor in [false, true] {
        for (uid, gid, mode, allowed) in [
            (123456, 654321, 0o611, false),
            (123456, 654321, 0o100, true),
            (70001, 654321, 0o601, false),
            (70001, 654321, 0o010, true),
            (70001, 70002, 0o770, false),
            (70001, 70002, 0o001, true),
        ] {
            let mut r = Runtime::new();
            r.process.rootfs.credentials = PathCredentials { uid, gid };
            PROVIDER.with_borrow_mut(|p| {
                p.path = b"/dest".to_vec();
                p.metadata.file_type = VFS_FILE_TYPE_DIRECTORY;
                p.metadata.mode = 0o040000 | mode;
            });
            let before = r.process.cwd;
            let bytes = r.path(b"/directory-link");
            let result = if descriptor { namespace::fchdir(&mut r, 1, 3) }
                else { path_checks::chdir(&mut r, 1, bytes) };
            if allowed {
                assert_eq!(result, Ok(0));
                assert_eq!(&r.process.cwd[..r.process.cwd_len], b"/dest");
            } else {
                assert_eq!(result, Err(EACCES));
                assert_eq!(r.process.cwd, before);
            }
            PROVIDER.with_borrow(|p| {
                assert_eq!(p.requests.len(), 1);
                assert_ne!(p.requests[0].flags & VFS_PATH_WITH_ATTRIBUTES, 0);
                assert_eq!(p.legacy_stats, 0);
            });
        }
    }
}

#[test]
fn chdir_rejects_known_non_directories_without_a_second_lookup() {
    for kind in [VFS_FILE_TYPE_REGULAR, VFS_FILE_TYPE_SOCKET, VFS_FILE_TYPE_SYMLINK] {
        let mut runtime = Runtime::new();
        PROVIDER.with(|p| p.borrow_mut().metadata.file_type = kind);
        let bytes = runtime.path(b"/not-directory");
        assert_eq!(path_checks::chdir(&mut runtime, 1, bytes), Err(ENOTDIR));
        assert_eq!(&runtime.process.cwd[..runtime.process.cwd_len], b"/lib");
        PROVIDER.with(|p| assert_eq!(p.borrow().legacy_stats, 0));
    }
}

#[test]
fn unknown_kind_keeps_the_original_stat_and_its_errors() {
    for error in [None, Some(99)] {
        let mut runtime = Runtime::new();
        PROVIDER.with(|p| {
            let mut p = p.borrow_mut();
            p.metadata.file_type = VFS_FILE_TYPE_UNKNOWN;
            p.stat_error = error;
        });
        let bytes = runtime.path(b"/legacy-directory");
        assert_eq!(path_checks::chdir(&mut runtime, 1, bytes), if error.is_none() { Ok(0) } else { Err(EIO) });
        PROVIDER.with(|p| assert_eq!(p.borrow().legacy_stats, 1));
    }
}

#[test]
fn virtual_root_takes_precedence_over_the_backing_kind() {
    let mut runtime = Runtime::new();
    PROVIDER.with(|p| { let mut p = p.borrow_mut(); p.path = b"/".to_vec(); p.metadata.file_type = VFS_FILE_TYPE_REGULAR; });
    let bytes = runtime.path(b"/root-link");
    assert_eq!(path_checks::chdir(&mut runtime, 1, bytes), Ok(0));
    assert_eq!(&runtime.process.cwd[..runtime.process.cwd_len], b"/");
    PROVIDER.with(|p| assert_eq!(p.borrow().legacy_stats, 0));
}

#[test]
fn time_check_reuses_kind_and_preserves_dirfd_and_nofollow() {
    for kind in [VFS_FILE_TYPE_REGULAR, VFS_FILE_TYPE_DIRECTORY, VFS_FILE_TYPE_SOCKET] {
        let mut runtime = Runtime::new();
        PROVIDER.with(|p| p.borrow_mut().metadata.file_type = kind);
        let bytes = runtime.path(b"relative");
        assert_eq!(path_checks::check_times(&mut runtime, 1, 3, bytes, false), Ok(0));
        PROVIDER.with(|p| {
            let p = p.borrow();
            assert_eq!(p.requests.len(), 1);
            assert_eq!(p.requests[0].directory, 9);
            assert_eq!(p.requests[0].flags & VFS_PATH_FOLLOW_FINAL, 0);
            assert_eq!(p.legacy_stats, 0);
        });
    }
}

#[test]
fn time_check_keeps_unknown_missing_and_virtual_errors() {
    let mut runtime = Runtime::new();
    PROVIDER.with(|p| { let mut p = p.borrow_mut(); p.metadata.file_type = VFS_FILE_TYPE_UNKNOWN; p.stat_error = Some(99); });
    let bytes = runtime.path(b"/missing");
    assert_eq!(path_checks::check_times(&mut runtime, 1, LINUX_AT_FDCWD, bytes, true), Err(EIO));
    PROVIDER.with(|p| assert_eq!(p.borrow().legacy_stats, 1));
    let bytes = runtime.path(b"/proc/no-such-entry");
    assert_eq!(path_checks::check_times(&mut runtime, 1, LINUX_AT_FDCWD, bytes, true), Err(ENOENT));
}

#[test]
fn nofollow_time_check_on_a_symlink_keeps_legacy_stat_semantics() {
    let mut runtime = Runtime::new();
    PROVIDER.with(|p| { let mut p = p.borrow_mut(); p.metadata.file_type = VFS_FILE_TYPE_SYMLINK; p.stat_error = Some(99); });
    let bytes = runtime.path(b"/dangling");
    assert_eq!(path_checks::check_times(&mut runtime, 1, LINUX_AT_FDCWD, bytes, false), Err(EIO));
    PROVIDER.with(|p| assert_eq!(p.borrow().legacy_stats, 1));
}

#[test]
fn production_open_uses_one_request_and_keeps_local_fd_flags() {
    let enabled = option_env!("NANAMI_ROOTED_READONLY_OPEN") != Some("0");
    let mut runtime = Runtime::new();
    let path = b"value\0";
    assert_eq!(opening::sys_openat(&mut runtime, 1, 3, path.as_ptr() as Word,
        LINUX_O_CLOEXEC | LINUX_O_LARGEFILE, 0), Ok(3));
    assert_eq!(runtime.allocated.len(), 1);
    assert_eq!(runtime.allocated[0].flags, LINUX_FD_CLOEXEC);
    assert_eq!(runtime.allocated[0].status, LINUX_O_CLOEXEC | LINUX_O_LARGEFILE);
    assert_eq!(runtime.allocated[0].posix_fd, if enabled { 7 } else { 21 });
    PROVIDER.with(|p| {
        let p = p.borrow();
        assert_eq!(p.requests.len(), 1);
        assert_eq!(p.requests[0].operation, if enabled { VFS_PATH_OPEN_READONLY } else { VFS_PATH_RESOLVE });
        assert_eq!(p.legacy_opens, usize::from(!enabled));
    });
}

#[test]
fn tmpfile_is_rejected_without_opening_its_directory_as_a_regular_file() {
    let mut runtime = Runtime::new();
    assert_eq!(opening::sys_openat(&mut runtime, 1, 3, c"value".as_ptr() as Word,
        LINUX_O_TMPFILE_BIT | LINUX_O_DIRECTORY | 2, 0o600), Err(EOPNOTSUPP));
    assert!(runtime.allocated.is_empty());
    PROVIDER.with(|p| {
        assert!(p.borrow().requests.is_empty());
        assert_eq!(p.borrow().legacy_opens, 0);
    });
}

#[test]
fn translated_away_readonly_flags_use_one_request_and_keep_linux_descriptor_state() {
    let enabled = option_env!("NANAMI_ROOTED_READONLY_OPEN") != Some("0");
    // O_NOCTTY, O_NOATIME, O_PATH, O_EXCL without O_CREAT, and an unknown bit
    // were already omitted by legacy backend translation; this changes routing.
    for ignored in [0o400, 0o1000000, 0o10000000, 0o200, 1 << 31] {
        for extra in [0, LINUX_O_CLOEXEC, LINUX_O_DIRECTORY, LINUX_O_NOFOLLOW] {
            let flags = ignored | extra;
            let mut r = Runtime::new();
            if extra == LINUX_O_DIRECTORY {
                PROVIDER.with(|p| p.borrow_mut().metadata.file_type = VFS_FILE_TYPE_DIRECTORY);
            }
            assert_eq!(opening::sys_openat(&mut r, 1, 3, c"value".as_ptr() as Word, flags, 0), Ok(3));
            assert_eq!(r.allocated[0].status, flags);
            assert_eq!(r.allocated[0].flags, if extra == LINUX_O_CLOEXEC { LINUX_FD_CLOEXEC } else { 0 });
            PROVIDER.with(|p| {
                let p = p.borrow(); assert_eq!(p.requests.len(), 1);
                assert_eq!(p.requests[0].operation, if enabled { VFS_PATH_OPEN_READONLY } else { VFS_PATH_RESOLVE });
                assert_eq!(p.legacy_opens, usize::from(!enabled));
                if enabled {
                    let options = unsafe { ((p.shm + p.requests[0].target_offset) as *const Word).read_unaligned() };
                    assert_eq!(options, if extra == LINUX_O_DIRECTORY { VFS_OPEN_DIRECTORY } else { 0 });
                }
            });
        }
    }
}

#[test]
fn readonly_status_flags_are_forwarded_to_the_descriptor_owner() {
    for (linux, backend) in [(LINUX_O_NONBLOCK, posix::POSIX_O_NONBLOCK),
        (LINUX_O_APPEND, posix::POSIX_O_APPEND), (LINUX_O_SYNC, posix::POSIX_O_SYNC),
        (LINUX_O_DSYNC, posix::POSIX_O_SYNC)] {
        let mut r = Runtime::new();
        let flags = linux | LINUX_O_CLOEXEC | 0o400;
        assert_eq!(opening::sys_open(&mut r, 1, c"value".as_ptr() as Word, flags, 0), Ok(3));
        assert_eq!(r.allocated[0].status, flags);
        PROVIDER.with(|p| {
            let p = p.borrow(); assert_eq!(p.requests.len(), 1);
            if option_env!("NANAMI_ROOTED_READONLY_OPEN") == Some("0") {
                assert_eq!(p.requests[0].operation, VFS_PATH_RESOLVE);
                assert_eq!(p.backend_open_flags, Some(backend));
            } else {
                assert_eq!(p.requests[0].operation, VFS_PATH_OPEN_READONLY);
                assert_eq!(&p.captured_target[..p.captured_target_len], &backend.to_le_bytes());
                assert_eq!(p.legacy_opens, 0);
            }
        });
    }
}

#[test]
fn a_non_root_open_cannot_retry_as_the_proxy_user() {
    for (kind, extra, error) in [
        (VFS_FILE_TYPE_REGULAR, LINUX_O_NONBLOCK, EMFILE),
        (VFS_FILE_TYPE_REGULAR, LINUX_O_DIRECTORY, ENOTDIR),
        (VFS_FILE_TYPE_UNKNOWN, 0, ENOENT),
    ] {
        let mut r = Runtime::new();
        r.process.rootfs.credentials = PathCredentials { uid: 70001, gid: 70002 };
        PROVIDER.with(|p| {
            let mut p = p.borrow_mut();
            p.opened = VFS_PATH_OPEN_NONE;
            p.metadata.file_type = kind;
        });
        assert_eq!(opening::sys_open(&mut r, 1, c"value".as_ptr() as Word, extra, 0), Err(error));
        PROVIDER.with(|p| {
            let p = p.borrow();
            assert_eq!(p.requests[0].operation, VFS_PATH_OPEN_READONLY);
            assert_ne!(p.requests[0].flags & VFS_PATH_WITH_CREDENTIALS, 0);
            assert_eq!(p.legacy_opens, 0);
        });
    }
}

#[test]
fn translated_away_flags_preserve_virtual_mount_precedence() {
    for path in [c"/dev/null", c"/proc/self"] {
        let mut r = Runtime::new();
        assert_eq!(opening::sys_open(&mut r, 1, path.as_ptr() as Word, 0o400 | 0o1000000, 0), Ok(33));
        PROVIDER.with(|p| { let p = p.borrow(); assert!(p.requests.is_empty()); assert_eq!(p.legacy_opens, 0); });
    }
}

#[test]
fn readonly_creation_and_truncation_use_the_rooted_transaction() {
    for flags in [LINUX_O_CREAT, LINUX_O_TRUNC] {
        let mut runtime = Runtime::new(); let path = b"value\0";
        assert_eq!(opening::sys_open(&mut runtime, 1, path.as_ptr() as Word, flags, 0o600), Ok(3));
        PROVIDER.with(|p| {
            let p = p.borrow();
            assert_eq!(p.requests[0].operation, VFS_PATH_RESOLVE);
            assert_eq!(p.requests[1].operation, VFS_PATH_OPEN_RDONLY);
            assert_eq!(p.requests[1].flags, if flags == LINUX_O_CREAT { VFS_PATH_ALLOW_MISSING } else { VFS_PATH_TRUNCATE });
            assert_eq!(p.legacy_opens, 0);
        });
    }
}

#[test]
fn production_open_closes_posix_fd_on_local_descriptor_exhaustion() {
    for flags in [0, LINUX_O_CREAT] {
        let mut runtime = Runtime::new(); runtime.allocation_full = true;
        let path = b"value\0";
        assert_eq!(opening::sys_open(&mut runtime, 1, path.as_ptr() as Word, flags, 0), Err(EMFILE));
        PROVIDER.with(|p| {
            if flags == LINUX_O_CREAT {
                // A mutating open preflights the descriptor before submission.
                assert_eq!(p.borrow().requests.len(), 1);
                assert!(p.borrow().closed.is_empty());
            } else {
                let fused = option_env!("NANAMI_ROOTED_READONLY_OPEN") != Some("0");
                assert_eq!(p.borrow().closed, [if fused { 7 } else { 21 }]);
            }
        });
    }
}

#[test]
fn production_open_preserves_virtual_priority_after_a_symlink_resolves_to_a_mount() {
    let mut runtime = Runtime::new();
    PROVIDER.with(|p| { let mut p = p.borrow_mut(); p.path = b"/dev".to_vec(); p.metadata.file_type = VFS_FILE_TYPE_DIRECTORY; });
    let path = b"link-to-dev\0";
    assert_eq!(opening::sys_open(&mut runtime, 1, path.as_ptr() as Word, 0, 0), Ok(33));
    assert!(runtime.allocated.is_empty());
    PROVIDER.with(|p| {
        let p = p.borrow();
        assert_eq!(p.legacy_opens, 0);
        assert_eq!(p.closed.len(), usize::from(option_env!("NANAMI_ROOTED_READONLY_OPEN") != Some("0")));
    });
}

#[test]
fn production_open_declined_nofollow_symlink_retains_loop_error() {
    let mut runtime = Runtime::new();
    PROVIDER.with(|p| { let mut p = p.borrow_mut(); p.opened = VFS_PATH_OPEN_NONE; p.metadata.file_type = VFS_FILE_TYPE_SYMLINK; });
    let path = b"link\0";
    assert_eq!(opening::sys_open(&mut runtime, 1, path.as_ptr() as Word, LINUX_O_NOFOLLOW, 0), Err(ELOOP));
    PROVIDER.with(|p| assert_eq!(p.borrow().legacy_opens, 0));
}

#[test]
fn nofollow_open_restores_path_after_stat_without_heap_snapshot() {
    let mut counts = Vec::new();
    for length in [1, 12, 127] {
        let mut r = Runtime::new();
        r.allocated.reserve(1);
        let mut path = vec![b'x'; length]; path[0] = b'/';
        PROVIDER.with(|p| {
            let mut p = p.borrow_mut();
            p.path = path.clone(); p.clobber_nofollow_stat = true;
            p.requests.reserve(2); p.inputs.reserve(2);
        });
        CWD_ALLOCATIONS.with(|count| count.set(Some(0)));
        let result = opening::sys_open(&mut r, 1, c"/raw".as_ptr() as Word, LINUX_O_WRONLY | LINUX_O_NOFOLLOW, 0);
        counts.push(CWD_ALLOCATIONS.with(|count| count.replace(None).unwrap()));
        assert_eq!(result, Ok(if length == 1 { 33 } else { 3 }));
        assert_eq!(&r.buffer[..length], path.as_slice());
        PROVIDER.with(|p| {
            let p = p.borrow();
            assert_eq!(p.nofollow_stat_calls, 1);
            assert_eq!(p.requests[0].operation, VFS_PATH_RESOLVE);
            assert_eq!(p.requests[0].flags, VFS_PATH_ALLOW_MISSING);
            assert_eq!(p.legacy_opens, 0);
            if length != 1 {
                assert_eq!(p.requests[1].operation, VFS_PATH_OPEN_WRONLY);
                assert_eq!(p.inputs[1], path);
            }
        });
    }
    println!("nofollow open allocations for canonical lengths1/12/127: {counts:?}");
    // Only the transport mock's owned request-input capture remains.
    assert_eq!(counts, [1, 2, 2]);
}

#[test]
fn nofollow_open_keeps_stat_error_and_symlink_order_after_scratch_overwrite() {
    for length in [2, 127] {
        for error in [false, true] {
            for symlink in [false, true] {
                let mut r = Runtime::new();
                let mut path = vec![b'x'; length]; path[0] = b'/';
                PROVIDER.with(|p| {
                    let mut p = p.borrow_mut(); p.path = path.clone();
                    p.clobber_nofollow_stat = true;
                    p.stat_error = error.then_some(99);
                    if symlink { p.metadata.file_type = VFS_FILE_TYPE_SYMLINK; }
                });
                let result = opening::sys_open(&mut r, 1, c"/raw".as_ptr() as Word, LINUX_O_WRONLY | LINUX_O_NOFOLLOW, 0);
                assert_eq!(result, if symlink && !error { Err(ELOOP) } else { Ok(3) });
                assert_eq!(&r.buffer[..length], path.as_slice());
                assert!(r.buffer[length..256].iter().all(|byte| *byte == 0xda));
                PROVIDER.with(|p| {
                    let p = p.borrow(); assert_eq!(p.nofollow_stat_calls, 1);
                    assert_eq!(p.legacy_opens, 0);
                    assert_eq!(p.requests.len(), if symlink && !error { 1 } else { 2 });
                    if p.requests.len() == 2 {
                        assert_eq!(p.requests[1].operation, VFS_PATH_OPEN_WRONLY);
                        assert_eq!(p.inputs[1], path);
                    }
                });
            }
        }
    }
}
#[test]
fn readonly_open_returns_an_owned_descriptor_and_path_in_one_rooted_request() {
    for (kind, options) in [(VFS_FILE_TYPE_REGULAR, 0), (VFS_FILE_TYPE_DIRECTORY, VFS_OPEN_DIRECTORY)] {
        let mut runtime = Runtime::new();
        PROVIDER.with(|p| p.borrow_mut().metadata.file_type = kind);
        let bytes = runtime.path(b"value");
        let result = namespace::resolve_for_open(&mut runtime, 1, 3, bytes, true, options).unwrap();
        assert_eq!(result.opened, Some(7));
        assert_eq!(result.file_type, kind);
        assert_eq!(&runtime.buffer[..result.bytes + 1], b"/lib/value\0");
        PROVIDER.with(|p| {
            let p = p.borrow();
            assert_eq!(p.requests.len(), 1);
            let request = p.requests[0];
            assert_eq!(request.operation, VFS_PATH_OPEN_READONLY);
            assert_eq!(request.directory, 9);
            assert_ne!(request.flags & VFS_PATH_FOLLOW_FINAL, 0);
            assert_eq!(request.flags & VFS_PATH_WITH_METADATA, 0);
            let flags = unsafe { ((p.shm + request.target_offset) as *const Word).read_unaligned() };
            assert_eq!(flags, options);
        });
    }
}

#[test]
fn readonly_open_none_result_retains_canonical_path_and_nofollow_policy() {
    for kind in [VFS_FILE_TYPE_UNKNOWN, VFS_FILE_TYPE_SYMLINK, VFS_FILE_TYPE_SOCKET] {
        let mut runtime = Runtime::new();
        PROVIDER.with(|p| {
            let mut p = p.borrow_mut();
            p.opened = VFS_PATH_OPEN_NONE;
            p.metadata.file_type = kind;
        });
        let bytes = runtime.path(b"name");
        let result = namespace::resolve_for_open(&mut runtime, 1, LINUX_AT_FDCWD, bytes, false, 0).unwrap();
        assert_eq!(result.opened, None);
        assert_eq!(result.file_type, kind);
        assert_eq!(&runtime.buffer[..result.bytes], b"/lib/value");
        PROVIDER.with(|p| assert_eq!(p.borrow().requests[0].flags & VFS_PATH_FOLLOW_FINAL, 0));
    }
}

#[test]
fn readonly_open_unsupported_service_restores_the_owned_path_only_once() {
    let mut runtime = Runtime::new();
    PROVIDER.with(|p| p.borrow_mut().unsupported_open = true);
    let bytes = runtime.path(b"requested");
    let result = namespace::resolve_for_open(&mut runtime, 1, LINUX_AT_FDCWD, bytes, true, 0).unwrap();
    assert_eq!(result.opened, None);
    PROVIDER.with(|p| {
        let p = p.borrow();
        assert_eq!(p.requests.iter().map(|request| request.operation).collect::<Vec<_>>(),
                   [VFS_PATH_OPEN_READONLY, VFS_PATH_RESOLVE]);
        assert_eq!(p.inputs, [b"/lib/requested".to_vec(), b"/lib/requested".to_vec()]);
        assert!(p.closed.is_empty());
    });
}

#[test]
fn readonly_open_does_not_retry_other_errors_or_query_virtual_mounts() {
    for error in [VFS_PATH_ERROR_IO, VFS_PATH_ERROR_MISSING, VFS_PATH_ERROR_LOOP] {
        let mut runtime = Runtime::new();
        PROVIDER.with(|p| p.borrow_mut().error = Some(error));
        let bytes = runtime.path(b"value");
        assert!(namespace::resolve_for_open(&mut runtime, 1, LINUX_AT_FDCWD, bytes, true, 0).is_err());
        PROVIDER.with(|p| assert_eq!(p.borrow().requests.len(), 1));
    }
    let mut runtime = Runtime::new();
    let bytes = runtime.path(b"/proc/self");
    assert_eq!(namespace::resolve_for_open(&mut runtime, 1, LINUX_AT_FDCWD, bytes, true, 0).unwrap().opened, None);
    PROVIDER.with(|p| assert!(p.borrow().requests.is_empty()));
}

#[test]
fn readonly_open_malformed_replies_close_the_acquired_descriptor() {
    for case in 0..5 {
        let mut runtime = Runtime::new();
        PROVIDER.with(|p| {
            let mut p = p.borrow_mut();
            match case {
                0 => p.reply_bytes = Some(0),
                1 => p.reply_bytes = Some(std::mem::size_of::<PathOpenResult>()),
                2 => p.reply_bytes = Some(core::mem::size_of::<PathOpenResult>() + LINUX_CWD_MAX),
                3 => p.path = b"relative".to_vec(),
                _ => p.reply_type = Some(VFS_FILE_TYPE_SYMLINK),
            }
        });
        let bytes = runtime.path(b"value");
        assert!(matches!(namespace::resolve_for_open(&mut runtime, 1, LINUX_AT_FDCWD, bytes, true, 0), Err(EIO)));
        PROVIDER.with(|p| assert_eq!(p.borrow().closed, [7]));
    }
}

#[test]
fn readlink_regular_directory_and_socket_use_current_type_without_a_second_query() {
    for kind in [VFS_FILE_TYPE_REGULAR, VFS_FILE_TYPE_DIRECTORY, VFS_FILE_TYPE_SOCKET] {
        let mut r = Runtime::new();
        PROVIDER.with(|p| p.borrow_mut().metadata.file_type = kind);
        let path = b"/file\0";
        let mut output = [0xa5; 16];
        assert_eq!(readlink::sys_readlink(&mut r, 1, path.as_ptr() as Word, output.as_mut_ptr() as Word, output.len()), Err(EINVAL));
        assert_eq!(output, [0xa5; 16]);
        PROVIDER.with(|p| {
            let p = p.borrow();
            let enabled = option_env!("NANAMI_READLINK_KIND_FASTPATH")
                .is_none_or(|value| value == "1");
            assert_eq!(p.requests.len(), if enabled { 1 } else { 2 });
            assert_eq!(p.requests[0].operation, VFS_PATH_RESOLVE);
            assert_eq!(p.requests[0].flags & VFS_PATH_FOLLOW_FINAL, 0);
        });
    }
}

#[test]
fn readlink_symlink_unknown_and_changed_type_keep_the_original_lookup_and_payload() {
    for kind in [VFS_FILE_TYPE_SYMLINK, VFS_FILE_TYPE_UNKNOWN, 99] {
        let mut r = Runtime::new();
        PROVIDER.with(|p| p.borrow_mut().metadata.file_type = kind);
        let path = b"alias\0";
        let mut output = [0xa5; 4];
        assert_eq!(readlink::sys_readlinkat(&mut r, 1, 3, path.as_ptr() as Word, output.as_mut_ptr() as Word, 2), Ok(2));
        assert_eq!(output, [b't', b'a', 0xa5, 0xa5]);
        PROVIDER.with(|p| { let p=p.borrow(); assert_eq!(p.requests.len(), 2); assert_eq!(p.requests[0].directory, 9); });
    }
    let mut r = Runtime::new();
    let path = b"/file\0";
    let mut output = [0; 16];
    assert_eq!(readlink::sys_readlink(&mut r, 1, path.as_ptr() as Word, output.as_mut_ptr() as Word, 16), Err(EINVAL));
    PROVIDER.with(|p| p.borrow_mut().metadata.file_type = VFS_FILE_TYPE_SYMLINK);
    assert_eq!(readlink::sys_readlink(&mut r, 1, path.as_ptr() as Word, output.as_mut_ptr() as Word, 16), Ok(6));
    assert_eq!(&output[..6], b"target");
}

#[test]
fn readlink_lookup_and_output_error_order_remains_unchanged() {
    for kind in [VFS_FILE_TYPE_REGULAR, VFS_FILE_TYPE_SYMLINK] {
        let mut r = Runtime::new();
        PROVIDER.with(|p| p.borrow_mut().metadata.file_type = kind);
        let path = b"/file\0";
        assert_eq!(readlink::sys_readlink(&mut r, 1, path.as_ptr() as Word, 0, 1), Err(EFAULT));
        assert_eq!(readlink::sys_readlink(&mut r, 1, path.as_ptr() as Word, 0, 0), Err(EINVAL));
    }
    let mut r = Runtime::new();
    let relative = b"file\0";
    assert_eq!(readlink::sys_readlinkat(&mut r, 1, 64, relative.as_ptr() as Word, 0, 1), Err(EBADF));
    PROVIDER.with(|p| { assert!(p.borrow().requests.is_empty()); p.borrow_mut().error=Some(VFS_PATH_ERROR_MISSING); });
    assert_eq!(readlink::sys_readlink(&mut r, 1, relative.as_ptr() as Word, 0, 1), Err(ENOENT));
}

#[test]
fn readlink_virtual_resolution_does_not_reject_the_fallback() {
    let mut r = Runtime::new();
    PROVIDER.with(|p| p.borrow_mut().metadata.file_type = VFS_FILE_TYPE_SYMLINK);
    let path = b"/proc/self\0";
    let mut output = [0; 16];
    assert_eq!(readlink::sys_readlink(&mut r, 1, path.as_ptr() as Word, output.as_mut_ptr() as Word, 16), Ok(6));
    PROVIDER.with(|p| { let p=p.borrow(); assert_eq!(p.requests.len(), 1); assert_eq!(p.requests[0].operation, VFS_PATH_READLINK); });
}

#[test]
fn successful_and_negative_stats_need_one_lookup_and_no_persistent_cache() {
    let mut runtime = Runtime::new();
    let bytes = runtime.path(b"value");
    let stat = namespace::stat_at(&mut runtime, 1, LINUX_AT_FDCWD, bytes, true).unwrap();
    assert_eq!(
        stat,
        (
            42 | (0o100640 << 32) | (1 << 48),
            123,
            posix::POSIX_FILE_TYPE_REGULAR,
            0,
            0
        )
    );
    PROVIDER.with(|p| {
        let mut p = p.borrow_mut();
        assert_eq!(p.requests.len(), 1);
        assert_eq!(p.inputs[0], b"/lib/value");
        assert_ne!(p.requests[0].flags & VFS_PATH_WITH_METADATA, 0);
        p.metadata = PathMetadata::default();
    });
    let bytes = runtime.path(b"value");
    assert_eq!(
        namespace::stat_at(&mut runtime, 1, LINUX_AT_FDCWD, bytes, true),
        Err(ENOENT)
    );
    PROVIDER.with(|p| assert_eq!(p.borrow().requests.len(), 2));
}
#[test]
fn legacy_resolution_retains_its_path_only_wire_format() {
    let mut runtime = Runtime::new();
    let bytes = runtime.path(b"value");
    let count = namespace::resolve_at(&mut runtime, 1, LINUX_AT_FDCWD, bytes, true).unwrap();
    assert_eq!(&runtime.buffer[..count + 1], b"/lib/value\0");
    PROVIDER.with(|p| {
        let p = p.borrow();
        assert_eq!(p.requests[0].flags & VFS_PATH_WITH_METADATA, 0);
        assert_eq!(p.requests[0].output_bytes, LINUX_CWD_MAX - 1);
    });
}
#[test]
fn dirfds_symlink_policy_and_kind_translation_are_preserved() {
    let mut runtime = Runtime::new();
    PROVIDER.with(|p| {
        p.borrow_mut().metadata = PathMetadata {
            inode: 7,
            size: 11,
            mode: 0o120777,
            file_type: VFS_FILE_TYPE_SYMLINK,
            links_count: 1,
        }
    });
    let bytes = runtime.path(b"link");
    let stat = namespace::stat_at(&mut runtime, 1, 3, bytes, false).unwrap();
    assert_eq!(stat.2, posix::POSIX_FILE_TYPE_SYMLINK);
    assert_eq!((stat.0 >> 32) & 0xffff, 0o120777);
    PROVIDER.with(|p| {
        let p = p.borrow();
        assert_eq!(p.requests[0].directory, 9);
        assert_eq!(p.requests[0].flags & VFS_PATH_FOLLOW_FINAL, 0);
        assert_eq!(p.inputs[0], b"link");
    });
    assert_eq!(
        namespace::decode_metadata(PathMetadata {
            inode: 8,
            size: 0,
            mode: 0o140777,
            file_type: VFS_FILE_TYPE_SOCKET,
            links_count: 1,
        })
        .unwrap()
        .unwrap()
        .2,
        posix::POSIX_FILE_TYPE_SOCKET
    );
}

#[test]
fn stat_metadata_keeps_every_defined_vfs_kind_and_its_linux_mode() {
    for (vfs_kind, posix_kind, mode, dtype) in [
        (VFS_FILE_TYPE_REGULAR, posix::POSIX_FILE_TYPE_REGULAR, 0o100644, 8),
        (VFS_FILE_TYPE_DIRECTORY, posix::POSIX_FILE_TYPE_DIRECTORY, 0o040755, 4),
        (VFS_FILE_TYPE_SOCKET, posix::POSIX_FILE_TYPE_SOCKET, 0o140600, 12),
        (VFS_FILE_TYPE_SYMLINK, posix::POSIX_FILE_TYPE_SYMLINK, 0o120777, 10),
    ] {
        let mut runtime = Runtime::new();
        PROVIDER.with_borrow_mut(|provider| provider.metadata = PathMetadata {
            inode: 26185, size: 9, mode, file_type: vfs_kind, links_count: 2,
        });
        let bytes = runtime.path(b"entry");
        let stat = namespace::stat_at(&mut runtime, 1, 3, bytes, false).unwrap();
        assert_eq!(stat.0 & 0xffff_ffff, 26185);
        assert_eq!(stat.2, posix_kind);
        assert_eq!((stat.0 >> 32) & 0xffff, mode);
        assert_eq!(stat.0 >> 48, 2);
        assert_eq!(((stat.0 >> 32) & 0o170000) >> 12, dtype);
    }
}
#[test]
fn read_exec_and_stat_follow_proc_exe_inside_the_root_but_mutations_do_not() {
    let mut r = Runtime::new();
    let link = c"/proc/self/exe";
    for flags in [0, LINUX_O_NONBLOCK] {
        assert!(opening::sys_open(&mut r, 1, link.as_ptr() as Word, flags, 0).is_ok());
    }
    let n = r.path(b"/proc/3/exe");
    namespace::resolve_for_read(&mut r, 1, 3, n).unwrap();
    let n = r.path(link.to_bytes());
    namespace::stat_at(&mut r, 1, 3, n, true).unwrap();
    let n = r.path(link.to_bytes());
    assert_eq!(namespace::stat_at(&mut r, 1, 3, n, false).unwrap().0, 999);
    let n = r.path(link.to_bytes());
    assert_eq!(namespace::resolve_at(&mut r, 1, 3, n, true), Ok(n));
    assert_eq!(&r.buffer[..n], link.to_bytes());
    let n = r.path(b"/proc/5/exe");
    assert_eq!(namespace::resolve_for_read(&mut r, 1, 3, n), Err(ELOOP));
    PROVIDER.with(|p| {
        let p = p.borrow();
        assert_eq!(p.inputs, [b"/lib/value".as_slice(), b"/lib/value", b"/bin/app", b"/lib/value"]);
        for request in &p.requests {
            assert_eq!(request.directory, VFS_PATH_DIRECTORY_ROOT);
            assert_ne!(request.flags & VFS_PATH_FOLLOW_FINAL, 0);
        }
    });
}

#[test]
fn virtual_mounts_never_issue_a_disk_lookup() {
    let mut runtime = Runtime::new();
    let bytes = runtime.path(b"/proc/self/status");
    assert_eq!(
        namespace::stat_at(&mut runtime, 1, LINUX_AT_FDCWD, bytes, true)
            .unwrap()
            .0,
        999
    );
    PROVIDER.with(|p| assert!(p.borrow().requests.is_empty()));
}
#[test]
fn short_oversized_and_inconsistent_metadata_fail_without_reading_stale_bytes() {
    let metadata_bytes = core::mem::size_of::<PathStat>();
    for count in [0, metadata_bytes - 1, metadata_bytes, metadata_bytes + LINUX_CWD_MAX] {
        let mut runtime = Runtime::new();
        PROVIDER.with(|p| p.borrow_mut().reply_bytes = Some(count));
        let bytes = runtime.path(b"value");
        assert_eq!(
            namespace::stat_at(&mut runtime, 1, LINUX_AT_FDCWD, bytes, true),
            Err(EIO)
        );
    }
    for value in [
        PathMetadata {
            inode: 0,
            size: 1,
            mode: 0,
            file_type: 0,
            links_count: 0,
        },
        PathMetadata {
            inode: 1,
            size: 0,
            mode: Word::MAX,
            file_type: 1,
            links_count: 1,
        },
        PathMetadata {
            inode: Word::MAX,
            size: 0,
            mode: 0,
            file_type: 1,
            links_count: 1,
        },
        PathMetadata {
            inode: 1,
            size: 0,
            mode: 0,
            file_type: 99,
            links_count: 1,
        },
    ] {
        assert!(matches!(namespace::decode_metadata(value), Err(EIO)));
    }
}

#[test]
fn stat_link_counts_are_fresh_and_zero_is_not_replaced_with_one() {
    let mut runtime = Runtime::new();
    for links_count in [1, 2, 3, 2, 1, 0, u16::MAX as Word] {
        PROVIDER.with_borrow_mut(|provider| provider.metadata.links_count = links_count);
        let bytes = runtime.path(b"value");
        let stat = namespace::stat_at(&mut runtime, 1, LINUX_AT_FDCWD, bytes, true).unwrap();
        assert_eq!(stat.0 & u32::MAX as Word, 42);
        assert_eq!((stat.0 >> 32) & u16::MAX as Word, 0o100640);
        assert_eq!(stat.0 >> 48, links_count);
    }
    PROVIDER.with_borrow_mut(|provider| provider.metadata.links_count = u16::MAX as Word + 1);
    let bytes = runtime.path(b"value");
    assert_eq!(namespace::stat_at(&mut runtime, 1, LINUX_AT_FDCWD, bytes, true), Err(EIO));
}

#[test]
fn symlink_keeps_target_across_resolution_without_path_vector() {
    let mut counts = Vec::new();
    for length in [1, 12, 127] {
        let mut r = Runtime::new();
        let mut target = vec![b't'; length]; target.push(0);
        let input = c"/new-link";
        PROVIDER.with(|p| {
            let mut p = p.borrow_mut();
            p.path = b"/canonical-link".to_vec();
            p.requests.reserve(2); p.inputs.reserve(2);
        });
        CWD_ALLOCATIONS.with(|count| count.set(Some(0)));
        let result = namespace::symlink(&mut r, 1, target.as_ptr() as Word, LINUX_AT_FDCWD, input.as_ptr() as Word);
        counts.push(CWD_ALLOCATIONS.with(|count| count.replace(None).unwrap()));
        assert_eq!(result, Ok(0));
        assert_eq!(&r.buffer[..15], b"/canonical-link");
        PROVIDER.with(|p| {
            let p = p.borrow();
            assert_eq!(p.inputs, [b"/new-link".to_vec(), b"/canonical-link".to_vec()]);
            assert_eq!(p.requests.iter().map(|r| (r.operation, r.flags, r.output_bytes)).collect::<Vec<_>>(), [(VFS_PATH_RESOLVE, VFS_PATH_ALLOW_MISSING, LINUX_CWD_MAX - 1), (VFS_PATH_SYMLINK, 0, 0)]);
            assert_eq!(&p.captured_target[..p.captured_target_len], &target[..length]);
        });
    }
    println!("symlink allocations for target lengths1/12/127: {counts:?}");
    // One target Vec and two transport mock input captures remain.
    assert_eq!(counts, [3, 3, 3]);
}

#[test]
fn symlink_keeps_validation_resolution_and_mutation_error_order() {
    for mode in 0..6 {
        let mut r = Runtime::new();
        let target = if mode == 2 { 0 } else { c"target".as_ptr() as Word };
        let path = if mode <= 3 { 0 } else { c"/new-link".as_ptr() as Word };
        if mode == 1 { r.process.rootfs.readonly = true; }
        if mode >= 4 {
            PROVIDER.with(|p| {
                let mut p = p.borrow_mut();
                p.error = Some(VFS_PATH_ERROR_MISSING);
                p.error_operation = Some(if mode == 4 { VFS_PATH_RESOLVE } else { VFS_PATH_SYMLINK });
            });
        }
        let pid = if mode == 0 { 99 } else { 1 };
        let expected = match mode { 0 => ESRCH, 1 => EROFS, 2 | 3 => EFAULT, _ => ENOENT };
        assert_eq!(namespace::symlink(&mut r, pid, target, LINUX_AT_FDCWD, path), Err(expected));
        PROVIDER.with(|p| assert_eq!(p.borrow().requests.len(), if mode < 4 { 0 } else { mode - 3 }));
    }
}

#[test]
fn current_readlink_path_allocation() {
    let mut counts = Vec::new();
    for len in [1, 12, 127] {
        let mut r = Runtime::new();
        let path = vec![b'x'; len];
        let input = r.path(&path);
        PROVIDER.with(|p| {
            let mut p = p.borrow_mut();
            p.metadata.file_type = VFS_FILE_TYPE_SYMLINK;
            p.requests.reserve(1); p.inputs.reserve(1);
        });
        CWD_ALLOCATIONS.with(|count| count.set(Some(0)));
        let result = namespace::readlink_current_path(&mut r, 1, input, 4096);
        counts.push(CWD_ALLOCATIONS.with(|count| count.replace(None).unwrap()));
        assert_eq!(result, Ok(6));
        assert_eq!(&r.buffer[..6], b"target");
        PROVIDER.with(|p| assert_eq!(p.borrow().inputs, [path]));
    }
    println!("current-readlink allocations for 1/12/127-byte paths: {counts:?}");
    // The remaining allocation captures the request input in the transport mock.
    assert_eq!(counts, [1, 1, 1]);
}

#[test]
fn current_readlink_matches_owned_request_full_buffer_on_limits_and_errors() {
    for path_len in [0, 1, 127, 128] {
        for limit in [0, 1, 4096, 4097] {
            for fault in 0..3 {
                let mut results = Vec::new();
                for owned in [true, false] {
                    let mut r = Runtime::new();
                    let path = vec![b'x'; path_len];
                    let input = r.path(&path);
                    PROVIDER.with(|p| {
                        let mut p = p.borrow_mut();
                        p.metadata.file_type = VFS_FILE_TYPE_SYMLINK;
                        p.link_target = vec![b'z'; 4096];
                        if fault == 1 { p.error = Some(VFS_PATH_ERROR_MISSING); }
                        if fault == 2 { p.reply_bytes = Some(limit + 1); }
                    });
                    let result = if owned {
                        namespace::request_path(&mut r, 1, VFS_PATH_READLINK, VFS_PATH_DIRECTORY_ROOT, &path, &[], 0, limit).map(|d| d.0)
                    } else { namespace::readlink_current_path(&mut r, 1, input, limit) };
                    let requests = PROVIDER.with(|p| { let p = p.borrow(); (p.requests.len(), p.inputs.clone()) });
                    results.push((result, r.buffer.to_vec(), requests));
                }
                assert_eq!(results[0], results[1], "path_len={path_len} limit={limit} fault={fault}");
            }
        }
    }
}

#[test]
fn readlink_output_can_fill_its_limit_and_preserves_the_following_byte() {
    let mut r = Runtime::new();
    r.buffer[4096] = 0xa5;
    PROVIDER.with(|p| { let mut p=p.borrow_mut(); p.link_target = vec![b'x'; 4096]; p.metadata.file_type = VFS_FILE_TYPE_SYMLINK; });
    assert_eq!(
        namespace::request_path(
            &mut r,
            1,
            VFS_PATH_READLINK,
            VFS_PATH_DIRECTORY_ROOT,
            b"/link",
            &[],
            0,
            4096
        )
        .unwrap()
        .0,
        4096
    );
    assert!(r.buffer[..4096].iter().all(|b| *b == b'x'));
    assert_eq!(r.buffer[4096], 0xa5);
}

#[test]
fn long_path_target_and_metadata_reply_regions_remain_disjoint() {
    let mut runtime = Runtime::new();
    let mut input = vec![b'p'; LINUX_CWD_MAX - 1];
    input[0] = b'/';
    let target = vec![b't'; 4096];
    namespace::request_path(&mut runtime, 1, VFS_PATH_SYMLINK,
        VFS_PATH_DIRECTORY_ROOT, &input, &target, 0, 0).unwrap();
    PROVIDER.with(|p| {
        let p = p.borrow();
        assert_eq!(p.inputs, [input.clone()]);
        assert_eq!(&p.captured_target[..p.captured_target_len], target);
        let request = p.requests[0];
        assert!(request.path_offset + request.path_bytes <= request.target_offset);
        assert!(request.target_offset + request.target_bytes <= request.output_offset);
    });
    let mut runtime = Runtime::new();
    PROVIDER.with_borrow_mut(|p| p.path = input.clone());
    let bytes = runtime.path(&input);
    let resolved = namespace::resolve_for_open(&mut runtime, 1, LINUX_AT_FDCWD,
        bytes, true, 0).unwrap();
    assert_eq!(resolved.opened, Some(7));
    assert_eq!(resolved.bytes, input.len());
    assert_eq!(&runtime.buffer[..resolved.bytes], input);
    PROVIDER.with(|p| {
        let p = p.borrow();
        assert_eq!(p.inputs, [input.clone()]);
        assert_eq!(&p.captured_target[..p.captured_target_len], 0usize.to_le_bytes());
    });
}

#[test]
fn request_limits_precede_writes_and_nonoutput_replies_preserve_existing_bytes() {
    for size in [
        0,
        128,
        0xc000 + std::mem::size_of::<PathRequest>(),
        0xc000 + 512 + LINUX_CWD_MAX + 4096 + 127 - 1,
    ] {
        let mut r = Runtime::new();
        r.posix_shm_size = size;
        r.buffer.fill(0xa5);
        assert_eq!(
            namespace::request_path(
                &mut r,
                1,
                VFS_PATH_RESOLVE,
                VFS_PATH_DIRECTORY_ROOT,
                b"/x",
                &[],
                0,
                127
            ),
            Err(ENAMETOOLONG)
        );
        assert!(r.buffer.iter().all(|b| *b == 0xa5));
        PROVIDER.with(|p| assert!(p.borrow().requests.is_empty()));
    }
    let mut r = Runtime::new();
    let path = [b'x'; LINUX_CWD_MAX];
    let target = [b'x'; 4097];
    for (path, target, count) in [
        (&path[..], &[][..], 127),
        (&b"/x"[..], &target[..], 127),
        (&b"/x"[..], &[][..], 4097),
    ] {
        assert_eq!(
            namespace::request_path(
                &mut r,
                1,
                VFS_PATH_RESOLVE,
                VFS_PATH_DIRECTORY_ROOT,
                path,
                target,
                0,
                count
            ),
            Err(ENAMETOOLONG)
        );
    }
    PROVIDER.with(|p| assert!(p.borrow().requests.is_empty()));
    r.buffer[..8].copy_from_slice(b"preserve");
    let mode = 0o6754usize.to_le_bytes();
    assert_eq!(
        namespace::request_path(
            &mut r,
            1,
            VFS_PATH_CHMOD,
            VFS_PATH_DIRECTORY_ROOT,
            b"/x",
            &mode,
            VFS_PATH_FOLLOW_FINAL,
            0
        ),
        Ok((0, 0))
    );
    assert_eq!(&r.buffer[..8], b"preserve");
}

#[test]
fn maximum_canonical_reply_and_mismatched_metadata_type_are_validated() {
    let mut r = Runtime::new();
    let path = format!("/{}", "x".repeat(LINUX_CWD_MAX - 2));
    let reply_bytes = std::mem::size_of::<PathStat>() + path.len();
    r.buffer[reply_bytes + 1] = 0xa5;
    PROVIDER.with(|p| p.borrow_mut().path = path.as_bytes().to_vec());
    let bytes = r.path(b"value");
    namespace::stat_at(&mut r, 1, LINUX_AT_FDCWD, bytes, true).unwrap();
    assert_eq!(&r.buffer[..path.len()], path.as_bytes());
    assert_eq!(r.buffer[path.len()], 0);
    assert_eq!(r.buffer[reply_bytes + 1], 0xa5);
    for (path, reply_type) in [
        (&b"relative"[..], None),
        (&b"/valid"[..], Some(VFS_FILE_TYPE_DIRECTORY)),
    ] {
        let mut r = Runtime::new();
        PROVIDER.with(|p| {
            let mut p = p.borrow_mut();
            p.path = path.to_vec();
            p.reply_type = reply_type;
        });
        let bytes = r.path(b"value");
        assert_eq!(
            namespace::stat_at(&mut r, 1, LINUX_AT_FDCWD, bytes, true),
            Err(EIO)
        );
    }
}

#[test]
fn only_mkdir_can_create_the_last_directory_before_trailing_slashes() {
    for name in [b"branches/".as_slice(), b"branches///", b"x/../branches/", b"x//branches"] {
        let mut runtime = Runtime::new();
        let bytes = runtime.path(name);
        namespace::resolve_for_mkdir(&mut runtime, 1, 3, bytes).unwrap();
        let bytes = runtime.path(name);
        namespace::resolve_at(&mut runtime, 1, 3, bytes, false).unwrap();
        PROVIDER.with(|p| {
            let p = p.borrow();
            let end = name.iter().rposition(|byte| *byte != b'/').unwrap() + 1;
            assert_eq!(p.inputs[0], &name[..end]);
            assert_eq!(p.inputs[1], name);
            for request in &p.requests {
                assert_eq!(request.flags & (VFS_PATH_FOLLOW_FINAL | VFS_PATH_ALLOW_MISSING),
                           VFS_PATH_ALLOW_MISSING);
                assert_eq!(request.directory, 9);
            }
        });
    }
    let mut runtime = Runtime::new();
    assert_eq!(namespace::resolve_for_mkdir(&mut runtime, 1, 3, 0), Err(ENOENT));
    let bytes = runtime.path(&vec![b'/'; LINUX_CWD_MAX]);
    assert_eq!(namespace::resolve_for_mkdir(&mut runtime, 1, 3, bytes), Err(ENAMETOOLONG));
    let bytes = runtime.path(b"dir/");
    assert_eq!(namespace::resolve_for_mkdir(&mut runtime, 1, 7, bytes), Err(EBADF));
    PROVIDER.with(|p| assert!(p.borrow().requests.is_empty()));
}

#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/fixed_abi.rs"]
mod fixed_abi;

#[test]
fn default_hosts_resolves_the_uts_name_without_replacing_localhost() {
    let name = fixed_abi::UTS[65..130].split(|b| *b == 0).next().unwrap();
    assert!(!name.is_empty());
    let node = virtual_fs::fallback_file(b"/etc/hosts").unwrap();
    let text = std::str::from_utf8(virtual_fs::static_file(node).unwrap()).unwrap();
    let records: Vec<_> = text.lines().map(|line| {
        let (address, name) = line.split_once(' ').unwrap();
        (address.parse::<std::net::Ipv4Addr>().unwrap(), name.as_bytes())
    }).collect();
    assert!(records.contains(&(std::net::Ipv4Addr::LOCALHOST, b"localhost")));
    assert!(records.iter().any(|(address, host)| address.is_loopback() && *host == name));
}

#[cfg(feature = "syscall-scope")]
#[test]
fn open_profile_counts_path_errors_without_charging_resolution_or_install() {
    use scope_controller::IoPhase;
    let mut r = Runtime::new();
    r.syscall_scope.command(1, b"nscope.time", || Some(0)).unwrap();
    assert_eq!(opening::sys_open(&mut r, 1, 0, 0, 0), Err(EFAULT));
    let phases = r.syscall_scope.io_totals().unwrap();
    assert_eq!(phases[IoPhase::OpenPath as usize].calls, 1);
    assert_eq!(phases[IoPhase::OpenResolve as usize].calls, 0);
    assert_eq!(phases[IoPhase::OpenInstall as usize].calls, 0);

    let path = c"/etc/hosts";
    PROVIDER.with_borrow_mut(|p| p.path = path.to_bytes().to_vec());
    assert_eq!(opening::sys_open(&mut r, 1, path.as_ptr() as Word, 0, 0), Ok(3));
    let phases = r.syscall_scope.io_totals().unwrap();
    assert_eq!(phases[IoPhase::OpenPath as usize].calls, 2);
    assert_eq!(phases[IoPhase::OpenResolve as usize].calls, 1);
    assert_eq!(phases[IoPhase::OpenInstall as usize].calls, 1);
}

#[test]
fn rootfs_hosts_and_resolver_configuration_take_precedence_over_defaults() {
    for path in [c"/etc/hosts", c"/etc/resolv.conf"] {
        let mut runtime = Runtime::new();
        PROVIDER.with_borrow_mut(|p| p.path = path.to_bytes().to_vec());
        assert_eq!(opening::sys_open(&mut runtime, 1, path.as_ptr() as Word, 0, 0), Ok(3));
        let fused = option_env!("NANAMI_ROOTED_READONLY_OPEN") != Some("0");
        assert_eq!(runtime.allocated[0].posix_fd, if fused { 7 } else { 21 });
    }
}

#[test]
fn socket_bind_preserves_the_guest_owner_mode_and_pinned_inode() {
    for (error, expected) in [
        (None, Ok((71_234, 21))),
        (Some(VFS_PATH_ERROR_EXISTS), Err(EEXIST)),
        (Some(VFS_PATH_ERROR_ACCESS), Err(EACCES)),
        (Some(VFS_PATH_ERROR_FD_LIMIT), Err(EMFILE)),
    ] {
        let mut r = Runtime::new();
        let ids = PathCredentials { uid: 70_001, gid: 70_002 };
        r.process.rootfs.credentials = ids;
        PROVIDER.with_borrow_mut(|p| {
            p.path = b"/tmp/socket".to_vec();
            p.error = error;
            p.error_operation = Some(VFS_PATH_CREATE_SOCKET);
        });
        let len = r.path(b"/tmp/socket");
        assert_eq!(namespace::bind_socket(&mut r, 1, len, (1 << 16) | 0o750), expected);
        PROVIDER.with_borrow(|p| {
            assert_eq!(p.requests.len(), 2);
            assert_eq!(p.requests[0].flags & VFS_PATH_FOLLOW_FINAL, 0);
            let request = p.requests[1];
            assert_eq!(request.operation, VFS_PATH_CREATE_SOCKET);
            assert_eq!(request.flags, VFS_PATH_WITH_CREDENTIALS);
            assert_eq!(p.inputs[1], b"/tmp/socket");
            assert_eq!(&p.captured_target[..p.captured_target_len], &0o750usize.to_le_bytes());
            let offset = PathCredentials::offset(0xc000, request.root_offset).unwrap();
            let supplied = unsafe { ((p.shm + offset) as *const PathCredentials).read_unaligned() };
            assert_eq!(supplied, ids);
        });
    }
}

#[test]
fn exclusive_create_never_follows_the_leaf_or_retries_a_failed_create() {
    for (error, expected) in [
        (None, Ok(3)),
        (Some(VFS_PATH_ERROR_EXISTS), Err(EEXIST)),
        (Some(VFS_PATH_ERROR_FD_LIMIT), Err(EMFILE)),
        (Some(VFS_PATH_ERROR_UNSUPPORTED), Err(EOPNOTSUPP)),
    ] {
        let mut runtime = Runtime::new();
        PROVIDER.with(|p| {
            let mut p = p.borrow_mut();
            p.error = error;
            p.error_operation = Some(VFS_PATH_CREATE_FILE);
        });
        let flags = LINUX_O_CREAT | LINUX_O_EXCL | LINUX_O_APPEND | LINUX_O_CLOEXEC | 2;
        assert_eq!(opening::sys_openat(&mut runtime, 1, 3, c"value".as_ptr() as Word,
            flags, 0o640), expected);
        assert_eq!(runtime.allocated.len(), usize::from(error.is_none()));
        if error.is_none() {
            assert_eq!(runtime.allocated[0].posix_fd, 21);
            assert_eq!(runtime.allocated[0].flags, LINUX_FD_CLOEXEC);
        }
        PROVIDER.with(|p| {
            let p = p.borrow();
            assert_eq!(p.requests.len(), 2);
            assert_eq!(p.requests[0].operation, VFS_PATH_RESOLVE);
            assert_eq!(p.requests[0].flags & VFS_PATH_FOLLOW_FINAL, 0);
            assert_eq!(p.requests[1].operation, VFS_PATH_CREATE_FILE);
            assert_eq!(p.legacy_opens, 0);
            let options = PathCreate { mode: 0o640, append: true, writable: true, ..Default::default() };
            assert_eq!(&p.captured_target[..p.captured_target_len], &options.encode().to_le_bytes());
        });
    }
}

#[test]
fn exclusive_create_preflights_the_guest_fd_before_mutation() {
    let mut runtime = Runtime::new();
    runtime.allocation_full = true;
    assert_eq!(opening::sys_openat(&mut runtime, 1, 3, c"value".as_ptr() as Word,
        LINUX_O_CREAT | LINUX_O_EXCL, 0o600), Err(EMFILE));
    PROVIDER.with(|p| assert!(p.borrow().requests.iter().all(|r| r.operation == VFS_PATH_RESOLVE)));
}

#[test]
fn writable_open_never_retries_or_requests_a_read_grant() {
    for (access, op) in [(LINUX_O_RDONLY, VFS_PATH_OPEN_RDONLY), (LINUX_O_RDWR, VFS_PATH_OPEN_RDWR), (LINUX_O_WRONLY, VFS_PATH_OPEN_WRONLY)] {
        for (error, expected) in [
            (None, Ok(3)),
            (Some(VFS_PATH_ERROR_ACCESS), Err(EACCES)),
            (Some(VFS_PATH_ERROR_IS_DIRECTORY), Err(EISDIR)),
            (Some(VFS_PATH_ERROR_UNSUPPORTED), Err(EOPNOTSUPP)),
            (Some(VFS_PATH_ERROR_IO), Err(EIO)),
        ] {
            let mut runtime = Runtime::new();
            PROVIDER.with(|p| {
                let mut p = p.borrow_mut();
                p.error = error;
                p.error_operation = Some(op);
            });
            let flags = access | LINUX_O_CREAT | LINUX_O_TRUNC | LINUX_O_CLOEXEC;
            assert_eq!(opening::sys_openat(&mut runtime, 1, 3, c"value".as_ptr() as Word,
                flags, 0o640), expected);
            assert_eq!(runtime.allocated.len(), usize::from(error.is_none()));
            PROVIDER.with(|p| {
                let p = p.borrow();
                assert_eq!(p.requests.len(), 2);
                assert_eq!(p.requests[1].operation, op);
                assert_eq!(p.requests[1].flags, VFS_PATH_ALLOW_MISSING | VFS_PATH_TRUNCATE);
                assert_eq!((p.legacy_opens, p.granted_open_calls, p.cursor_open_calls), (0, 0, 0));
            });
        }
    }
}

#[test]
fn unlink_and_rmdir_preserve_the_leaf_and_never_retry_a_failed_mutation() {
    for (directory, error, expected) in [
        (false, None, Ok(0)),
        (true, None, Ok(0)),
        (false, Some(VFS_PATH_ERROR_PERMISSION), Err(EPERM)),
        (false, Some(VFS_PATH_ERROR_IS_DIRECTORY), Err(EISDIR)),
        (true, Some(VFS_PATH_ERROR_NOT_EMPTY), Err(ENOTEMPTY)),
        (true, Some(VFS_PATH_ERROR_NOT_DIRECTORY), Err(ENOTDIR)),
        (false, Some(VFS_PATH_ERROR_IO), Err(EIO)),
        (false, Some(VFS_PATH_ERROR_MISSING), Err(ENOENT)),
        (false, Some(VFS_PATH_ERROR_UNSUPPORTED), Err(EOPNOTSUPP)),
    ] {
        let mut runtime = Runtime::new();
        let op = if directory { VFS_PATH_RMDIR } else { VFS_PATH_UNLINK };
        PROVIDER.with_borrow_mut(|p| {
            p.error = error;
            p.error_operation = Some(op);
            p.path = b"/profile/item".to_vec();
        });
        let n = runtime.path(if directory { b"item///" } else { b"item" });
        assert_eq!(namespace::remove_at(&mut runtime, 1, 3, n, directory), expected);
        PROVIDER.with_borrow(|p| {
            assert_eq!(p.requests.len(), 2);
            assert_eq!(p.requests[0].operation, VFS_PATH_RESOLVE);
            assert_eq!(p.requests[0].flags & VFS_PATH_FOLLOW_FINAL, 0);
            assert_eq!(p.inputs[0], b"item");
            assert_eq!(p.requests[1].operation, op);
            assert_eq!(p.requests[1].flags, 0);
            assert_eq!(p.requests[1].directory, VFS_PATH_DIRECTORY_ROOT);
            assert_eq!(p.inputs[1], b"/profile/item");
        });
    }
}

#[test]
fn hard_link_checks_distinguish_missing_sources_and_destination_slashes() {
    use namespace::LinkPath::{Destination, Source};
    for (path, role, kind, error) in [
        (c"value", Source { follow: false }, VFS_FILE_TYPE_UNKNOWN, Some(ENOENT)),
        (c"value", Source { follow: true }, VFS_FILE_TYPE_REGULAR, None),
        (c"value", Source { follow: false }, VFS_FILE_TYPE_SYMLINK, None),
        (c"value", Destination, VFS_FILE_TYPE_UNKNOWN, None),
        (c"value/", Destination, VFS_FILE_TYPE_UNKNOWN, Some(ENOENT)),
        (c"value/", Destination, VFS_FILE_TYPE_SYMLINK, Some(EEXIST)),
        (c"value", Destination, VFS_FILE_TYPE_REGULAR, Some(EEXIST)),
    ] {
        let mut runtime = Runtime::new();
        PROVIDER.with_borrow_mut(|p| p.reply_type = Some(kind));
        let result = namespace::link_path(&mut runtime, 1, 3, path.as_ptr() as Word, role);
        assert_eq!(result.err(), error);
        PROVIDER.with_borrow(|p| {
            assert_eq!(p.inputs[0], b"value");
            assert_eq!(p.requests[0].flags & VFS_PATH_FOLLOW_FINAL != 0,
                matches!(role, Source { follow: true }));
        });
    }
}

#[test]
fn link_and_rename_submit_both_guest_paths_and_preserve_provider_errors() {
    use namespace::PairMutation;
    for (op, flags) in [
        (VFS_PATH_RENAME, 0),
        (VFS_PATH_RENAME_NOREPLACE, 0),
        (VFS_PATH_LINK, 0),
        (VFS_PATH_LINK, VFS_PATH_FOLLOW_FINAL),
    ] {
        for (error, expected) in [
            (None, Ok(0)),
            (Some(VFS_PATH_ERROR_MISSING), Err(ENOENT)),
            (Some(VFS_PATH_ERROR_PERMISSION), Err(EPERM)),
            (Some(VFS_PATH_ERROR_EXISTS), Err(EEXIST)),
            (Some(VFS_PATH_ERROR_ACCESS), Err(EACCES)),
            (Some(VFS_PATH_ERROR_NOT_EMPTY), Err(ENOTEMPTY)),
            (Some(VFS_PATH_ERROR_IO), Err(EIO)),
        ] {
            let mut runtime = Runtime::new();
            let mutation = if op == VFS_PATH_LINK {
                PairMutation::Link { follow: flags != 0 }
            } else {
                PairMutation::Rename { no_replace: op == VFS_PATH_RENAME_NOREPLACE }
            };
            let old = b"/tmp/write";
            let new = b"/profile/preferences";
            PROVIDER.with_borrow_mut(|p| {
                p.error = error;
                p.error_operation = Some(op);
            });
            runtime.path(old);
            runtime.buffer.copy_within(..old.len(), 4096);
            runtime.path(new);
            assert_eq!(namespace::mutate_pair(&mut runtime, 1, 4096, old.len(), new.len(), mutation), expected);
            PROVIDER.with_borrow(|p| {
                assert_eq!(p.requests.len(), 1);
                assert_eq!(p.requests[0].operation, op);
                assert_eq!(p.requests[0].directory, VFS_PATH_DIRECTORY_ROOT);
                assert_eq!(p.requests[0].flags, flags);
                assert_eq!(p.inputs[0], old);
                assert_eq!(&p.captured_target[..p.captured_target_len], new);
            });
        }
    }
}

#[test]
fn terminal_dot_components_and_root_are_never_removed() {
    for (path, error) in [(b"/" as &[u8], EBUSY), (b"item/.", EINVAL), (b"item/../", ENOTEMPTY)] {
        let mut runtime = Runtime::new();
        let n = runtime.path(path);
        assert_eq!(namespace::remove_at(&mut runtime, 1, 3, n, true), Err(error));
        PROVIDER.with_borrow(|p| assert!(p.requests.iter().all(|q| q.operation == VFS_PATH_RESOLVE)));
    }
}

#[test]
fn rooted_queries_bind_the_callers_ids_and_clear_the_flag_for_the_next_process() {
    let mut r = Runtime::new();
    let mut shared = vec![0u8; 65536];
    PROVIDER.with_borrow_mut(|p| {
        p.direct_pid = 42;
        p.direct_shm = shared.as_mut_ptr() as Word;
    });
    let ids = PathCredentials { uid: 70_001, gid: 70_002 };
    for caller in [PathCredentials::default(), ids, PathCredentials::default()] {
        r.process.rootfs.credentials = caller;
        let len = r.path(b"/lib/value");
        namespace::resolve_for_check(&mut r, 1, LINUX_AT_FDCWD, len, true).unwrap();
        PROVIDER.with_borrow(|p| {
            let request = p.requests.last().unwrap();
            assert_eq!(request.flags & VFS_PATH_WITH_CREDENTIALS != 0, caller == ids);
            if caller == ids {
                let offset = PathCredentials::offset(0xc000, request.root_offset).unwrap();
                let supplied = unsafe { ((p.shm + offset) as *const PathCredentials).read_unaligned() };
                assert_eq!(supplied, ids);
            }
        });
    }
    PROVIDER.with_borrow(|p| assert_eq!((p.direct_calls, p.proxy_calls), (2, 1)));
}
