//! Production POSIX namespace and descriptor allocator with the VFS peer mocked.
#![allow(dead_code)]
extern crate alloc;
extern crate self as nanami_client;
extern crate self as nanami_runtime;
type Word = usize;
const OS_RESPONSE_INVALID_ARGUMENT: Word = 1;
const OS_RESPONSE_INVALID_DESCRIPTOR: Word = 3;
const OS_RESPONSE_FATAL: Word = 5;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestError { Status(Word) }
#[path = "../../nanami/servers/libs/nanami-posix/src/constants.rs"]
mod constants;
use constants::*;
mod vfs {
    pub use nanami_uapi::vfs::*;
    use super::*;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PathError { Filesystem(Word), Transport(RequestError) }
    pub fn vfs_path_request(_: Word, offset: Word) -> Result<(Word, Word), PathError> {
        BACKEND.with(|state| {
            let mut state = state.borrow_mut();
            let request = unsafe { ((state.shm + offset) as *const PathRequest).read_unaligned() };
            state.requests.push(request);
            let descriptor = state.descriptor;
            if PathCreate::opens_file(request.operation) {
                if PathImageStat::requested(&request) {
                    let out = (state.shm + request.output_offset) as *mut PathImageStat;
                    assert_eq!(unsafe { out.read_unaligned() }, PathImageStat::default());
                    if let Some(info) = state.image_stat { unsafe { out.write_unaligned(info); } }
                }
                return Ok((descriptor, state.kind));
            }
            let mut base = state.shm + request.output_offset;
            let stat = request.operation == VFS_PATH_OPEN_READONLY
                && request.flags & VFS_PATH_WITH_ATTRIBUTES != 0;
            let stat_bytes = if stat { std::mem::size_of::<PathStat>() } else { 0 };
            if stat {
                assert_ne!(request.flags & VFS_PATH_WITH_METADATA, 0);
                let value = PathStat {
                    metadata: PathMetadata {
                        inode: 31, size: 513, mode: 0o100640, file_type: state.kind, links_count: 4,
                    },
                    attributes: StatAttributes {
                        inode: 31, uid: 70001, block_size: 4096, ..Default::default()
                    },
                };
                unsafe { (base as *mut PathStat).write_unaligned(value); }
                base += stat_bytes;
            }
            let prefix = if request.operation == VFS_PATH_OPEN_READONLY { std::mem::size_of::<PathOpenResult>() } else { 0 };
            unsafe {
                if prefix != 0 {
                    (base as *mut PathOpenResult).write_unaligned(PathOpenResult { descriptor });
                }
                std::ptr::copy_nonoverlapping(state.path.as_ptr(),
                    (base + prefix) as *mut u8, state.path.len());
            }
            Ok((state.reply_bytes.unwrap_or(stat_bytes + prefix + state.path.len()),
                state.kind))
        })
    }
    pub fn vfs_close(_: Word, fd: Word) -> Result<(), RequestError> {
        BACKEND.with(|state| state.borrow_mut().closed.push(fd));
        Ok(())
    }
    pub fn vfs_rooted_open_granted_request(port: Word, offset: Word) -> Result<(Word, Word), PathError> {
        let legacy = BACKEND.with(|s| { let mut s=s.borrow_mut(); s.granted_calls+=1; s.legacy_only });
        if legacy { return Err(PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED)); }
        let (bytes, kind) = vfs_path_request(port, offset)?;
        let grant = BACKEND.with(|s| s.borrow().grant);
        Ok((bytes, kind | (grant << VFS_OPEN_GRANT_TYPE_BITS)))
    }
    pub fn vfs_rooted_open_cursor_granted_request(port: Word, offset: Word) -> Result<(Word, Word), PathError> {
        let (legacy,error) = BACKEND.with(|b| {
            let mut b=b.borrow_mut(); b.cursor_calls+=1; (b.legacy_cursor,b.cursor_error)
        });
        if legacy { return Err(PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED)); }
        if let Some(error)=error { return Err(PathError::Transport(RequestError::Status(error))); }
        let (bytes, kind) = vfs_path_request(port, offset)?;
        let (grant,flag) = BACKEND.with(|b| { let b=b.borrow(); (b.grant,b.cursor_flag.unwrap_or(b.grant!=0)) });
        Ok((bytes, kind | (grant << VFS_OPEN_GRANT_TYPE_BITS) | if flag { VFS_OPEN_CURSOR_TYPE_FLAG } else { 0 }))
    }
    pub fn vfs_fsetattr_as(_: Word, handle: Word, op: Word, value: Word, caller: PathCredentials)
        -> Result<(), PathError> {
        ATTR.with(|a| a.set(Some((handle, op, value, caller))));
        Err(PathError::Filesystem(VFS_PATH_ERROR_PERMISSION))
    }
    pub fn vfs_fchmod(_: Word, _: Word, _: Word) -> Result<(), PathError> { Ok(()) }
    pub fn vfs_fchown(_: Word, _: Word, _: Word) -> Result<(), PathError> { unreachable!() }
}
use vfs::*;
struct Backend {
    image_stat: Option<PathImageStat>,
    cursor_calls: usize, legacy_cursor: bool, cursor_flag: Option<bool>, cursor_error: Option<Word>,
    grant: Word, granted_calls: usize, legacy_only: bool,
    shm: Word, requests: Vec<PathRequest>, closed: Vec<Word>,
    descriptor: Word, kind: Word, path: Vec<u8>, reply_bytes: Option<Word>,
}
thread_local! {
    static BACKEND: std::cell::RefCell<Backend> = std::cell::RefCell::new(Backend {
        image_stat: None,
        cursor_calls: 0, legacy_cursor: false, cursor_flag: None, cursor_error: None,
        grant: 0, granted_calls: 0, legacy_only: false,
        shm: 0, requests: Vec::new(), closed: Vec::new(), descriptor: 7,
        kind: VFS_FILE_TYPE_REGULAR, path: b"/lib/file".to_vec(), reply_bytes: None,
    });
}
#[path = "../../nanami/servers/libs/nanami-posix/src/state.rs"]
mod state;
#[path = "../../nanami/servers/libs/nanami-posix/src/metadata.rs"]
mod metadata;
#[path = "../../nanami/servers/libs/nanami-posix/src/read_window.rs"]
mod read_window;
#[path = "../../nanami/servers/libs/nanami-posix/src/path.rs"]
mod path;
use state::*;
mod flock { pub fn notify(_: &super::Runtime) {} }
#[path = "../../nanami/servers/libs/nanami-posix/src/fd.rs"]
mod fd;
use fd::*;
#[path = "../../nanami/servers/libs/nanami-posix/src/namespace.rs"]
mod namespace;

struct Fixture { runtime: Box<Runtime>, client: Vec<u8>, backend: Vec<u8> }

fn cursor_open(f: &mut Fixture) -> Result<(Word, Word), PathError> {
    f.runtime.session.direct_vfs_delegate = 5;
    namespace::rooted(&mut f.runtime, 0, namespace::Open::Cursor)
}
fn output_fd(f: &Fixture) -> Word {
    unsafe { ((f.client.as_ptr() as Word + f.request().output_offset) as *const PathOpenResult).read_unaligned().descriptor }
}
impl Fixture {
    fn new() -> Self {
        let mut client = vec![0; 32768];
        let mut backend = vec![0; 32768];
        BACKEND.with(|state| *state.borrow_mut() = Backend {
            image_stat: None,
            cursor_calls: 0, legacy_cursor: false, cursor_flag: None, cursor_error: None,
            grant: 0, granted_calls: 0, legacy_only: false,
            shm: backend.as_mut_ptr() as Word, requests: Vec::new(), closed: Vec::new(),
            descriptor: 7, kind: VFS_FILE_TYPE_REGULAR, path: b"/lib/file".to_vec(), reply_bytes: None,
        });
        let mut runtime = Box::new(Runtime {
            vfs_features: 0,
            metadata: Default::default(),
            read_window: Default::default(),
            vfs_port: 1, vfs_provider_pid: 42, vfs_shm: backend.as_mut_ptr() as Word, vfs_shm_size: backend.len(),
            session: Box::new(Session::EMPTY), open_files: vec![OpenFile::EMPTY; 4],
            first_open: 0,
            locks_changed: false,
        });
        assert!(runtime.session.ensure_fds(4));
        runtime.session.owner_pid = 16;
        runtime.session.shm_local = client.as_mut_ptr() as Word;
        runtime.session.shm_size = client.len();
        let request = PathRequest {
            operation: VFS_PATH_OPEN_READONLY, directory: VFS_PATH_DIRECTORY_ROOT,
            root_offset: 128, root_bytes: 5, path_offset: 256, path_bytes: 4,
            target_offset: 512, target_bytes: std::mem::size_of::<Word>(),
            output_offset: 1024, output_bytes: 4096,
            flags: VFS_PATH_FOLLOW_FINAL | VFS_PATH_ALLOW_MISSING,
        };
        client[128..133].copy_from_slice(b"/root");
        client[256..260].copy_from_slice(b"file");
        unsafe { (client.as_mut_ptr() as *mut PathRequest).write_unaligned(request); }
        Self { runtime, client, backend }
    }
    fn request(&self) -> PathRequest { unsafe { (self.client.as_ptr() as *const PathRequest).read_unaligned() } }
    fn set_request(&mut self, request: PathRequest) {
        unsafe { (self.client.as_mut_ptr() as *mut PathRequest).write_unaligned(request); }
    }
    fn handle(&mut self) -> Result<(Word, Word), PathError> {
        namespace::rooted(&mut self.runtime, 0, namespace::Open::File)
    }
    fn descriptor(&self) -> Word {
        unsafe { (self.client.as_ptr().add(1024) as *const PathOpenResult).read_unaligned().descriptor }
    }
}

#[test]
fn only_tracked_opens_seed_fstat_without_changing_the_guest_reply_or_cursor() {
    use core::sync::atomic::{AtomicUsize, Ordering};
    for (feature, revision) in [(false, 9), (true, 0), (true, 9)] {
        let mut f = Fixture::new();
        let stamp = AtomicUsize::new(revision);
        unsafe { f.runtime.metadata.track(stamp.as_ptr() as Word); }
        if feature { f.runtime.vfs_features |= VFS_FEATURE_OPEN_STAT; }
        BACKEND.with(|b| b.borrow_mut().grant = 17);
        let (bytes, _) = cursor_open(&mut f).unwrap();
        assert_eq!(bytes, 8 + b"/lib/file".len());
        let fd = output_fd(&f);
        let index = f.runtime.session.fds[fd].open_file;
        assert!(f.runtime.open_files[index].vfs_cursor);
        assert_eq!(&f.client[1032..1024+bytes], b"/lib/file");
        let tracked = feature && revision != 0;
        BACKEND.with(|b| {
            let b = b.borrow();
            assert_eq!(b.requests.len(), 1);
            assert_eq!(b.requests[0].flags & VFS_PATH_WITH_ATTRIBUTES != 0, tracked);
            assert_eq!(b.requests[0].output_bytes,
                4096 + if tracked { std::mem::size_of::<PathStat>() } else { 0 });
        });
        let cached = |flags| f.runtime.metadata.get(f.runtime.metadata.revision(), index, flags);
        assert_eq!(cached(STAT_ATTRIBUTES).is_some(), tracked);
        if tracked {
            let (stat, attr) = cached(STAT_ATTRIBUTES).unwrap();
            assert_eq!(stat, (31 | (0o100640 << 32) | (4 << 48), 513, POSIX_FILE_TYPE_REGULAR, 0, 0));
            assert_eq!(attr.uid, 70001);
            assert!(cached(POSIX_STAT_INCLUDE_VERSION).is_none());
            stamp.store(10, Ordering::Release);
            assert!(cached(STAT_ATTRIBUTES).is_none());
        }
    }
}

#[test]
fn short_tracked_open_cleans_up_the_acquired_handle_without_retrying() {
    let mut f = Fixture::new();
    let stamp = core::sync::atomic::AtomicUsize::new(3);
    unsafe { f.runtime.metadata.track(stamp.as_ptr() as Word); }
    f.runtime.vfs_features |= VFS_FEATURE_OPEN_STAT;
    BACKEND.with(|b| b.borrow_mut().reply_bytes = Some(17));
    assert!(f.handle().is_err());
    BACKEND.with(|b| {
        assert_eq!(b.borrow().closed, vec![7]);
        assert_eq!(b.borrow().requests.len(), 1);
    });
}

#[test]
fn negotiated_cursor_fds_keep_one_open_description_across_dup_and_close() {
    let mut f = Fixture::new();
    BACKEND.with(|b| b.borrow_mut().grant = 71);
    let result = cursor_open(&mut f).unwrap();
    assert_eq!(result.1 & VFS_OPEN_GRANT_TYPE_MASK, VFS_FILE_TYPE_REGULAR | VFS_OPEN_CURSOR_TYPE_FLAG);
    let original = output_fd(&f); let open = f.runtime.session.fds[original].open_file;
    assert!(f.runtime.open_files[open].vfs_cursor);
    let duplicate = fd::duplicate(&mut f.runtime, original, None).unwrap();
    assert_eq!(f.runtime.session.fds[duplicate].open_file, open);
    assert_eq!(f.runtime.open_files[open].ref_count, 2);
    assert!(fd::close(&mut f.runtime, original).is_ok());
    assert!(f.runtime.open_files[open].vfs_cursor);
    BACKEND.with(|b| assert!(b.borrow().closed.is_empty()));
    assert!(fd::close(&mut f.runtime, duplicate).is_ok());
    BACKEND.with(|b| assert_eq!(b.borrow().closed, [7]));
    // A later legacy allocation in the same slot must not inherit the flag.
    f.handle().unwrap();
    let reopened = output_fd(&f); let open = f.runtime.session.fds[reopened].open_file;
    assert!(!f.runtime.open_files[open].vfs_cursor);
}

#[test]
fn old_vfs_fallbacks_never_publish_cursor_authority_or_acquire_a_second_handle() {
    for grants in [true, false] {
        let mut f = Fixture::new();
        BACKEND.with(|b| { let mut b = b.borrow_mut(); b.grant = if grants {71} else {0}; b.legacy_cursor = true; b.legacy_only = !grants; });
        let result = cursor_open(&mut f).unwrap();
        assert_eq!(result.1 & VFS_OPEN_CURSOR_TYPE_FLAG, 0);
        assert_eq!(result.1 >> VFS_OPEN_GRANT_TYPE_BITS, if grants {71} else {0});
        let fd = output_fd(&f); let open = f.runtime.session.fds[fd].open_file;
        assert!(!f.runtime.open_files[open].vfs_cursor);
        assert_eq!(f.runtime.open_files.iter().filter(|entry| entry.active).count(), 1);
        BACKEND.with(|b| { let b = b.borrow(); assert_eq!((b.cursor_calls, b.granted_calls, b.requests.len()), (1, 1, 1)); assert!(b.closed.is_empty()); });
    }
}

#[test]
fn malformed_cursor_capabilities_are_closed_before_posix_can_install_them() {
    for (grant, kind, descriptor) in [(0,VFS_FILE_TYPE_REGULAR,7), (71,VFS_FILE_TYPE_DIRECTORY,7), (71,VFS_FILE_TYPE_REGULAR,VFS_PATH_OPEN_NONE)] {
        let mut f = Fixture::new();
        BACKEND.with(|b| { let mut b = b.borrow_mut(); b.grant = grant; b.kind = kind; b.descriptor = descriptor; b.cursor_flag = Some(true); });
        assert!(matches!(cursor_open(&mut f), Err(PathError::Filesystem(_))));
        assert_eq!(f.runtime.open_files.iter().filter(|entry| entry.active).count(), 0);
        BACKEND.with(|b| assert_eq!(b.borrow().closed, if descriptor == VFS_PATH_OPEN_NONE { vec![] } else { vec![descriptor] }));
    }
}

#[test]
fn uncertain_cursor_open_is_not_retried_through_an_older_entry() {
    let mut f = Fixture::new();
    BACKEND.with(|b| b.borrow_mut().cursor_error = Some(OS_RESPONSE_FATAL));
    assert_eq!(cursor_open(&mut f), Err(PathError::Transport(RequestError::Status(OS_RESPONSE_FATAL))));
    assert_eq!(f.runtime.open_files.iter().filter(|entry| entry.active).count(), 0);
    BACKEND.with(|b| { let b = b.borrow(); assert_eq!((b.cursor_calls,b.granted_calls,b.requests.len()),(1,0,0)); assert!(b.closed.is_empty()); });
}

#[test]
fn open_translates_backend_handle_into_the_callers_owned_fd_once() {
    for kind in [VFS_FILE_TYPE_REGULAR, VFS_FILE_TYPE_DIRECTORY] {
        let mut fixture = Fixture::new();
        BACKEND.with(|state| state.borrow_mut().kind = kind);
        let result = fixture.handle().unwrap();
        assert_eq!(result.1, kind);
        assert_eq!(fixture.descriptor(), 3); // The real allocator reserves stdio.
        let file = fixture.runtime.open_files[fixture.runtime.session.fds[3].open_file];
        assert!(file.active);
        assert_eq!(file.vfs_handle, 7);
        assert_eq!(&fixture.client[1032..1041], b"/lib/file");
        BACKEND.with(|state| {
            assert_eq!(state.borrow().requests.len(), 1);
            assert!(state.borrow().closed.is_empty());
        });
    }
}

#[test]
fn granted_open_preserves_fd_translation_and_binds_the_callers_own_delegate() {
    let mut f = Fixture::new(); f.runtime.session.direct_vfs_delegate = 3;
    BACKEND.with(|s| s.borrow_mut().grant=71);
    let reply = namespace::rooted(&mut f.runtime, 0, namespace::Open::Grant).unwrap();
    assert_eq!(reply.1, VFS_FILE_TYPE_REGULAR | (71 << VFS_OPEN_GRANT_TYPE_BITS));
    assert_eq!(f.descriptor(), 3);
    BACKEND.with(|s| { let s=s.borrow(); assert_eq!(s.granted_calls,1);
        assert_eq!(s.requests[0].flags >> VFS_DELEGATE_ID_SHIFT,3); });
}

#[test]
fn old_vfs_granted_open_rejection_falls_back_without_acquiring_twice() {
    let mut f = Fixture::new(); f.runtime.session.direct_vfs_delegate=3;
    BACKEND.with(|s| s.borrow_mut().legacy_only=true);
    let reply = namespace::rooted(&mut f.runtime, 0, namespace::Open::Grant).unwrap(); assert_eq!(reply.1,VFS_FILE_TYPE_REGULAR);
    BACKEND.with(|s| {let s=s.borrow();assert_eq!(s.granted_calls,1);assert_eq!(s.requests.len(),1);
        assert_eq!(s.requests[0].flags >> VFS_DELEGATE_ID_SHIFT,0);assert!(s.closed.is_empty());});
}

#[test]
fn declined_open_preserves_path_without_allocating_or_closing() {
    let mut fixture = Fixture::new();
    BACKEND.with(|state| state.borrow_mut().descriptor = VFS_PATH_OPEN_NONE);
    fixture.handle().unwrap();
    assert_eq!(fixture.descriptor(), VFS_PATH_OPEN_NONE);
    assert!(!fixture.runtime.open_files.iter().any(|file| file.active));
    BACKEND.with(|state| assert!(state.borrow().closed.is_empty()));
}

#[test]
fn descriptor_exhaustion_resolves_without_acquiring_so_virtual_fallback_remains_possible() {
    for full_open_files in [false, true] {
        let mut fixture = Fixture::new();
        if full_open_files {
            fixture.runtime.open_files.resize(MAX_OPEN_FILES, OpenFile::EMPTY);
            for file in &mut fixture.runtime.open_files { file.active = true; }
        } else {
            assert!(fixture.runtime.session.ensure_fds(MAX_FDS));
            // Ordinary opens reserve0..2 even when those slots are inactive.
            for descriptor in fixture.runtime.session.fds.iter_mut().skip(3) { descriptor.active = true; }
        }
        fixture.handle().unwrap();
        assert_eq!(fixture.descriptor(), VFS_PATH_OPEN_NONE);
        assert_eq!(&fixture.client[1032..1041], b"/lib/file");
        BACKEND.with(|state| {
            let state = state.borrow();
            assert!(state.closed.is_empty());
            assert_eq!(state.requests[0].operation, VFS_PATH_RESOLVE);
        });
    }
}

#[test]
fn malformed_backend_replies_close_the_handle_before_returning_an_error() {
    for case in 0..4 {
        let mut fixture = Fixture::new();
        BACKEND.with(|state| {
            let mut state = state.borrow_mut();
            match case {
                0 => state.reply_bytes = Some(8),
                1 => state.reply_bytes = Some(4097),
                2 => state.path = b"relative".to_vec(),
                _ => state.kind = VFS_FILE_TYPE_SYMLINK,
            }
        });
        assert!(matches!(fixture.handle(), Err(PathError::Filesystem(_))));
        BACKEND.with(|state| assert_eq!(state.borrow().closed, [7]));
    }
}

#[test]
fn offset_and_relative_directory_validation_precede_backend_access() {
    let mut fixture = Fixture::new();
    assert!(matches!(namespace::rooted(&mut fixture.runtime, Word::MAX, namespace::Open::File), Err(PathError::Filesystem(_))));
    let mut request = fixture.request(); request.directory = 3; fixture.set_request(request);
    assert!(matches!(fixture.handle(), Err(PathError::Filesystem(_))));
    BACKEND.with(|state| assert!(state.borrow().requests.is_empty()));
    fixture.runtime.session.fds[3] = FileDescriptor { active: true, open_file: 0, flags: 0 };
    fixture.runtime.open_files[0] = OpenFile { active: true, kind: FdKind::Directory, vfs_handle: 19, ..OpenFile::EMPTY };
    fixture.handle().unwrap();
    BACKEND.with(|state| assert_eq!(state.borrow().requests[0].directory, 19));
}

#[test]
fn query_rejects_open_before_acquiring_a_backend_handle() {
    let mut fixture = Fixture::new();
    let reply = namespace::rooted(&mut fixture.runtime, 0, namespace::Open::Query);
    assert_eq!(reply, Err(PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED)));
    BACKEND.with(|state| assert!(state.borrow().requests.is_empty()));
}

#[test]
fn invalid_open_options_are_rejected_even_when_only_resolution_would_be_possible() {
    for full in [false, true] {
        for case in 0..3 {
            let mut fixture = Fixture::new();
            if full { assert!(fixture.runtime.session.ensure_fds(MAX_FDS)); for fd in &mut fixture.runtime.session.fds { fd.active = true; } }
            let mut request = fixture.request();
            match case {
                0 => request.target_bytes = 0,
                1 => request.flags |= VFS_PATH_WITH_METADATA,
                _ => fixture.client[512..520].copy_from_slice(&VFS_OPEN_CREATE.to_le_bytes()),
            }
            fixture.set_request(request);
            assert!(matches!(fixture.handle(), Err(PathError::Filesystem(_))));
            BACKEND.with(|state| assert!(state.borrow().requests.is_empty()));
        }
    }
}

#[test]
fn handle_name_only_translates_an_owned_fd_and_copies_a_bounded_path() {
    let mut f = Fixture::new();
    let mut req = f.request();
    req.operation = VFS_PATH_HANDLE_NAME;
    req.directory = 3;
    req.path_bytes = 1;
    req.target_bytes = 0;
    req.flags = 0;
    f.client[req.path_offset] = b'.';
    f.set_request(req);
    let call = |f: &mut Fixture| namespace::rooted(&mut f.runtime, 0, namespace::Open::Query);
    assert!(matches!(call(&mut f), Err(PathError::Filesystem(_))));
    f.runtime.session.fds[3] = FileDescriptor { active: true, open_file: 0, flags: 0 };
    f.runtime.open_files[0] = OpenFile { active: true, kind: FdKind::Regular, vfs_handle: 23, ..OpenFile::EMPTY };
    f.client[req.path_offset] = b'/';
    assert!(matches!(call(&mut f), Err(PathError::Filesystem(_))));
    f.client[req.path_offset] = b'.';
    call(&mut f).unwrap();
    assert_eq!(&f.client[req.output_offset..req.output_offset+9], b"/lib/file");
    BACKEND.with_borrow_mut(|b| {
        assert_eq!(b.requests.len(), 1);
        assert_eq!(b.requests[0].directory, 23);
        assert_eq!(b.requests[0].operation, VFS_PATH_HANDLE_NAME);
        b.reply_bytes = Some(req.output_bytes + 1);
    });
    assert!(matches!(call(&mut f), Err(PathError::Filesystem(_))));
}

#[test]
fn descriptor_and_open_file_growth_preserves_aliases_and_reuses_freed_slots() {
    let mut f = Fixture::new();
    let runtime = &mut f.runtime;
    for i in 0..1100 {
        assert_eq!(
            fd::alloc_open_file_and_fd(runtime, FdKind::DevNull, 0, 0),
            Ok(i + 3)
        );
    }
    let original = runtime.session.fds[1102].open_file;
    assert_eq!(fd::duplicate(runtime, 1102, Some(65535)), Ok(65535));
    assert_eq!(runtime.session.fds[65535].open_file, original);
    assert_eq!(runtime.open_files[original].ref_count, 2);
    assert_eq!(fd::duplicate(runtime, 1102, Some(MAX_FDS)), Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    assert!(fd::close(runtime, 17).is_ok());
    assert_eq!(fd::alloc_open_file_and_fd(runtime, FdKind::DevNull, 0, 0).unwrap(), 17);
    fd::release_session_fds(runtime);
    assert!(runtime.open_files.iter().all(|file| !file.active));
}

#[test]
fn rooted_open_never_delegates_more_than_the_session_can_use() {
    for uid in [0, 70_004] {
        let mut f = Fixture::new();
        f.runtime.session.euid = uid;
        f.runtime.session.egid = 70_005;
        let mut req = f.request();
        req.flags |= VFS_PATH_WITH_CREDENTIALS;
        f.set_request(req);
        let requested = PathCredentials { uid: 70_002, gid: 70_003 };
        let offset = PathCredentials::offset(0, f.client.len()).unwrap();
        unsafe { (f.client.as_mut_ptr().add(offset) as *mut PathCredentials).write_unaligned(requested); }
        f.handle().unwrap();
        BACKEND.with(|b| {
            let state = b.borrow();
            assert_ne!(state.requests[0].flags & VFS_PATH_WITH_CREDENTIALS, 0);
            let ids = unsafe { ((state.shm + offset) as *const PathCredentials).read_unaligned() };
            let expected = if uid == 0 { requested } else { PathCredentials { uid: 70_004, gid: 70_005 } };
            assert_eq!(ids, expected);
        });
    }
}

#[test]
fn loader_descriptors_are_only_returned_to_a_supervisor_with_explicit_ids() {
    for (uid, supplied, allowed) in [(0, true, true), (0, false, false), (70_003, true, false)] {
        let mut f = Fixture::new();
        f.runtime.session.euid = uid;
        let req = PathRequest {
            operation: VFS_PATH_OPEN_EXECUTABLE,
            flags: VFS_PATH_FOLLOW_FINAL | if supplied { VFS_PATH_WITH_CREDENTIALS } else { 0 },
            output_bytes: 0,
            ..f.request()
        };
        f.set_request(req);
        f.client[req.target_offset..req.target_offset + req.target_bytes].fill(0);
        let ids = PathCredentials { uid: 70_001, gid: 70_002 };
        let offset = PathCredentials::offset(0, f.client.len()).unwrap();
        unsafe { (f.client.as_mut_ptr().add(offset) as *mut PathCredentials).write_unaligned(ids); }
        if !allowed {
            assert_eq!(f.handle(), Err(PathError::Filesystem(VFS_PATH_ERROR_ACCESS)));
            BACKEND.with(|b| assert!(b.borrow().requests.is_empty()));
            continue;
        }
        assert_eq!(f.handle(), Ok((3, VFS_FILE_TYPE_REGULAR)));
        assert_eq!(f.runtime.open_files[f.runtime.session.fds[3].open_file].status_flags, 0);
        BACKEND.with(|b| {
            let state = b.borrow();
            assert_eq!(state.requests[0].operation, VFS_PATH_OPEN_EXECUTABLE);
            assert_eq!(state.requests[0].flags, req.flags);
            assert_eq!(unsafe { ((state.shm + offset) as *const PathCredentials).read_unaligned() }, ids);
        });
    }
}

#[test]
fn loader_receives_the_version_and_size_from_the_open_and_closes_invalid_results() {
    for (info, valid) in [
        (Some(PathImageStat { identity: 0x1_0000_005f, size: 0xf000_0031,
            mode: 0o104755, owner: PathCredentials { uid: 0, gid: 42 } }), true),
        (Some(PathImageStat { identity: 0x5f, size: 0, ..Default::default() }), true),
        (Some(PathImageStat { identity: 1 << 32, size: 42, ..Default::default() }), false),
        (Some(PathImageStat { identity: 3, size: 1 << 32, ..Default::default() }), false),
        (None, false),
    ] {
        let mut f = Fixture::new();
        f.backend.fill(0xaa);
        BACKEND.with_borrow_mut(|b| b.image_stat = info);
        let req = PathRequest {
            operation: VFS_PATH_OPEN_EXECUTABLE,
            flags: VFS_PATH_FOLLOW_FINAL | VFS_PATH_WITH_CREDENTIALS,
            output_offset: 1025, output_bytes: size_of::<PathImageStat>(),
            ..f.request()
        };
        f.set_request(req);
        let offset = PathCredentials::offset(0, f.client.len()).unwrap();
        f.client[offset..offset + size_of::<PathCredentials>()].fill(0);
        f.client[req.target_offset..req.target_offset + req.target_bytes].fill(0);
        let end = req.output_offset + req.output_bytes;
        f.client[1024..=end].fill(0xcd);
        let response = f.handle();
        if valid {
            let stat = info.unwrap();
            assert_eq!(response, Ok((3, VFS_FILE_TYPE_REGULAR)));
            let output = unsafe { f.client.as_ptr().add(req.output_offset).cast::<PathImageStat>().read_unaligned() };
            assert_eq!(output, stat);
            assert_eq!((f.client[1024], f.client[end]), (0xcd, 0xcd));
        } else {
            assert_eq!(response, Err(PathError::Filesystem(VFS_PATH_ERROR_IO)));
            assert_eq!(&f.client[1024..=end], &[0xcd; 2 + size_of::<PathImageStat>()]);
            assert!(!f.runtime.session.fds[3].active);
            BACKEND.with_borrow(|b| assert_eq!(b.closed, [7]));
        }
        BACKEND.with_borrow(|b| assert_eq!(b.requests.len(), 1));
    }
}

#[test]
fn malformed_stat_output_is_rejected_before_any_file_is_opened() {
    for (operation, bytes) in [
        (VFS_PATH_CREATE_FILE, 16), (VFS_PATH_OPEN_WRONLY, 16),
        (VFS_PATH_OPEN_EXECUTABLE, 8), (VFS_PATH_OPEN_EXECUTABLE, 17),
    ] {
        let mut f = Fixture::new();
        let flags = if operation == VFS_PATH_OPEN_EXECUTABLE { VFS_PATH_FOLLOW_FINAL } else { 0 };
        let req = PathRequest {
            operation, flags: flags | VFS_PATH_WITH_CREDENTIALS, output_bytes: bytes, ..f.request()
        };
        f.set_request(req);
        let bits = PathCreate { writable: operation == VFS_PATH_OPEN_WRONLY, ..Default::default() }.encode();
        f.client[req.target_offset..req.target_offset + req.target_bytes].copy_from_slice(&bits.to_le_bytes());
        assert_eq!(f.handle(), Err(PathError::Filesystem(VFS_PATH_ERROR_INVALID)));
        BACKEND.with_borrow(|b| assert!(b.requests.is_empty()));
    }
}

#[test]
fn readonly_status_stays_with_the_posix_description() {
    for dir in [0, POSIX_O_DIRECTORY] {
        let mut f = Fixture::new();
        let req = f.request();
        if dir != 0 { BACKEND.with(|s| s.borrow_mut().kind = VFS_FILE_TYPE_DIRECTORY); }
        let status = POSIX_O_APPEND | POSIX_O_SYNC | POSIX_O_NONBLOCK;
        f.client[req.target_offset..req.target_offset + req.target_bytes]
            .copy_from_slice(&(status | dir).to_le_bytes());
        f.handle().unwrap();
        let fd = output_fd(&f);
        let open = f.runtime.session.fds[fd].open_file;
        assert_eq!(f.runtime.open_files[open].status_flags, status);
        BACKEND.with(|s| {
            let s = s.borrow();
            let target = s.requests[0].target_offset;
            let options = unsafe { ((s.shm + target) as *const Word).read_unaligned() };
            assert_eq!(Word::from_le(options), if dir == 0 { 0 } else { VFS_OPEN_DIRECTORY });
        });
    }
}

#[test]
fn socket_creation_preflights_pin_capacity_and_returns_the_inode() {
    for (mode, full) in [(0o750usize, false), (0o750, true), (0o1750, false), (1 << 12, false)] {
        let mut f = Fixture::new();
        f.runtime.session.euid = 70_001;
        f.runtime.session.egid = 70_002;
        if full {
            f.runtime.open_files.resize(MAX_OPEN_FILES, OpenFile::EMPTY);
            for file in &mut f.runtime.open_files { file.active = true; }
        }
        let req = PathRequest { operation: VFS_PATH_CREATE_SOCKET, flags: 0, output_bytes: 0, ..f.request() };
        f.set_request(req);
        f.client[req.target_offset..req.target_offset + req.target_bytes].copy_from_slice(&mode.to_le_bytes());
        BACKEND.with_borrow_mut(|b| b.kind = 71_234);
        let result = f.handle();
        if full || mode > 0o777 {
            assert_eq!(result, Err(PathError::Filesystem(if full { VFS_PATH_ERROR_FD_LIMIT } else { VFS_PATH_ERROR_INVALID })));
            BACKEND.with_borrow(|b| assert!(b.requests.is_empty()));
            continue;
        }
        assert_eq!(result, Ok((3, 71_234)));
        let file = f.runtime.open_files[f.runtime.session.fds[3].open_file];
        assert_eq!(file.vfs_handle, 7);
        assert_eq!(file.status_flags, 0);
        BACKEND.with_borrow(|b| {
            assert_eq!(b.requests.len(), 1);
            assert_eq!(b.requests[0].flags, VFS_PATH_WITH_CREDENTIALS);
            let offset = PathCredentials::offset(0, f.backend.len()).unwrap();
            let ids = unsafe { ((b.shm + offset) as *const PathCredentials).read_unaligned() };
            assert_eq!(ids, PathCredentials { uid: 70_001, gid: 70_002 });
        });
    }
}

#[test]
fn mutable_open_preflights_the_table_and_owns_the_new_description() {
    for (operation, flags) in [(VFS_PATH_CREATE_FILE, 0),
        (VFS_PATH_OPEN_RDWR, VFS_PATH_ALLOW_MISSING | VFS_PATH_TRUNCATE),
        (VFS_PATH_OPEN_RDONLY, VFS_PATH_ALLOW_MISSING | VFS_PATH_TRUNCATE),
        (VFS_PATH_OPEN_WRONLY, VFS_PATH_ALLOW_MISSING | VFS_PATH_TRUNCATE)] {
        verify_mutable_open(operation, flags);
    }
}

fn verify_mutable_open(operation: Word, flags: Word) {
    let options = PathCreate { mode: 0o600, append: true, writable: operation != VFS_PATH_OPEN_RDONLY, nonblocking: true, sync: true };
    for (bits, full) in [(options.encode(), false), (options.encode(), true), (1 << 16, false)] {
        let mut f = Fixture::new();
        f.runtime.session.euid = 70_001;
        f.runtime.session.egid = 70_002;
        if full {
            f.runtime.open_files.resize(MAX_OPEN_FILES, OpenFile::EMPTY);
            for file in &mut f.runtime.open_files { file.active = true; }
        }
        let req = PathRequest { operation, flags, output_bytes: 0, ..f.request() };
        f.set_request(req);
        f.client[req.target_offset..req.target_offset + req.target_bytes].copy_from_slice(&bits.to_le_bytes());
        let result = f.handle();
        if full || bits != options.encode() {
            assert_eq!(result, Err(PathError::Filesystem(if full { VFS_PATH_ERROR_FD_LIMIT } else { VFS_PATH_ERROR_INVALID })));
            BACKEND.with(|b| assert!(b.borrow().requests.is_empty()));
            continue;
        }
        assert_eq!(result, Ok((3, VFS_FILE_TYPE_REGULAR)));
        let file = f.runtime.open_files[f.runtime.session.fds[3].open_file];
        assert_eq!(file.vfs_handle, 7);
        let status = POSIX_O_APPEND | POSIX_O_NONBLOCK | POSIX_O_SYNC;
        assert_eq!(file.status_flags, if options.writable { status | POSIX_O_WRITABLE } else { status });
        BACKEND.with(|b| {
            let state = b.borrow();
            assert_eq!(state.requests.len(), 1);
            assert_eq!(state.requests[0].flags, flags | VFS_PATH_WITH_CREDENTIALS);
            let offset = PathCredentials::offset(0, f.backend.len()).unwrap();
            let ids = unsafe { ((state.shm + offset) as *const PathCredentials).read_unaligned() };
            assert_eq!(ids, PathCredentials { uid: 70_001, gid: 70_002 });
        });
    }
}

thread_local! {
    static ATTR: std::cell::Cell<Option<(Word,Word,Word,PathCredentials)>> = const { std::cell::Cell::new(None) };
}

#[test]
fn descriptor_attributes_use_owned_handle_and_effective_session_ids() {
    let mut f = Fixture::new();
    cursor_open(&mut f).unwrap();
    let fd = output_fd(&f);
    let delegated = PathCredentials { uid: 70001, gid: 70002 };
    let session = PathCredentials { uid: 70003, gid: 70004 };
    for (uid, gid, expected) in [(0, 0, delegated), (session.uid, session.gid, session)] {
        f.runtime.session.euid = uid as Word;
        f.runtime.session.egid = gid as Word;
        assert_eq!(namespace::setattr(&mut f.runtime, fd, VFS_PATH_CHMOD, 0o777, Some(delegated)),
            Err(PathError::Filesystem(VFS_PATH_ERROR_PERMISSION)));
        assert_eq!(ATTR.with(|a| a.take()), Some((7,VFS_PATH_CHMOD,0o777,expected)));
    }
    assert_eq!(namespace::setattr(&mut f.runtime, fd, VFS_PATH_CHOWN, 0, None), Err(PathError::Filesystem(VFS_PATH_ERROR_PERMISSION)));
    assert_eq!(ATTR.with(|a| a.take()), Some((7,VFS_PATH_CHOWN,0,session)));
    assert_eq!(namespace::setattr(&mut f.runtime, Word::MAX, VFS_PATH_CHOWN, 0, None), Err(PathError::Transport(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR))));
    assert!(ATTR.with(|a| a.take()).is_none());
}

#[test]
fn metadata_resolves_require_exact_root_identity_flags_name_and_revision() {
    use std::sync::atomic::{AtomicUsize, Ordering::Release};
    let revision = AtomicUsize::new(11);
    let mut f = Fixture::new();
    unsafe { f.runtime.metadata.track(revision.as_ptr() as Word); }
    let mut request = f.request();
    request.operation = VFS_PATH_RESOLVE;
    request.target_bytes = 0;
    request.flags = VFS_PATH_WITH_METADATA | VFS_PATH_WITH_ATTRIBUTES | VFS_PATH_FOLLOW_FINAL;
    f.set_request(request);
    let prefix = std::mem::size_of::<PathStat>();
    let mut reply = vec![0u8; prefix];
    reply[0] = 9;
    reply.extend_from_slice(b"/lib/file");
    BACKEND.with_borrow_mut(|b| b.path = reply.clone());
    let call = |f: &mut Fixture| namespace::rooted(&mut f.runtime, 0, namespace::Open::Query);
    let count = || BACKEND.with_borrow(|b| b.requests.len());
    let expected = Ok((reply.len(), VFS_FILE_TYPE_REGULAR));
    assert_eq!(call(&mut f), expected);
    f.client[1024..1024 + reply.len()].fill(0xa5);
    assert_eq!(call(&mut f), expected);
    assert_eq!(&f.client[1024..1024 + reply.len()], &reply);
    assert_eq!(count(), 1);
    f.client[128..133].copy_from_slice(b"/home");
    assert_eq!(call(&mut f), expected);
    f.runtime.session.euid = 1000;
    assert_eq!(call(&mut f), expected);
    f.runtime.session.egid = 1010;
    assert_eq!(call(&mut f), expected);
    assert_eq!(call(&mut f), expected);
    assert_eq!(count(), 4);
    request.flags &= !VFS_PATH_FOLLOW_FINAL;
    f.set_request(request);
    assert_eq!(call(&mut f), expected);
    // Change a byte by 8 so the placement hint stays the same.
    f.client[256] += 8;
    assert_eq!(call(&mut f), expected);
    assert_eq!(count(), 6);
    revision.store(12, Release);
    BACKEND.with_borrow_mut(|b| b.path[0] = 10);
    assert_eq!(call(&mut f), expected);
    assert_eq!(f.client[1024], 10);
    assert_eq!(count(), 7);
    request.output_bytes = reply.len() - 1;
    f.set_request(request);
    assert_eq!(call(&mut f), Err(PathError::Filesystem(VFS_PATH_ERROR_INVALID)));
    assert_eq!(count(), 8);
    // A cached reply cannot bypass input bounds or a smaller private window.
    request.path_bytes = 4097;
    f.set_request(request);
    assert_eq!(call(&mut f), Err(PathError::Filesystem(VFS_PATH_ERROR_INVALID)));
    assert_eq!(count(), 8);
}

#[test]
fn directory_descriptors_missing_files_and_offline_tracking_always_revalidate() {
    use std::sync::atomic::{AtomicUsize, Ordering::Release};
    let revision = AtomicUsize::new(0);
    let mut f = Fixture::new();
    unsafe { f.runtime.metadata.track(revision.as_ptr() as Word); }
    let dir = fd::alloc_open_file_and_fd(&mut f.runtime, FdKind::Directory, 7, 0).unwrap();
    let mut request = f.request();
    request.operation = VFS_PATH_RESOLVE;
    request.target_bytes = 0;
    request.flags = VFS_PATH_WITH_METADATA | VFS_PATH_ALLOW_MISSING;
    f.set_request(request);
    BACKEND.with_borrow_mut(|b| {
        b.path = vec![0; std::mem::size_of::<PathMetadata>()];
        b.path.extend_from_slice(b"/file");
    });
    let twice = |f: &mut Fixture| {
        for _ in 0..2 {
            namespace::rooted(&mut f.runtime, 0, namespace::Open::Query).unwrap();
        }
    };
    twice(&mut f);
    revision.store(3, Release);
    request.directory = dir;
    f.set_request(request);
    twice(&mut f);
    request.directory = VFS_PATH_DIRECTORY_ROOT;
    f.set_request(request);
    BACKEND.with_borrow_mut(|b| b.kind = 0);
    twice(&mut f);
    BACKEND.with_borrow(|b| assert_eq!(b.requests.len(), 6));
}
