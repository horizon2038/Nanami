//! Run the Linux map policy with controller-owned tasks and a modeled copyin.
#![allow(dead_code)]
type Word = usize;
mod state { pub const LINUX_FD_MAX: usize = 1024; }
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/constants.rs"]
mod constants;
use constants::*;
#[path = "../../nanami/servers/apps/alter/shared/src/common/user_ids.rs"]
mod user_ids;
mod common { pub mod context { pub use crate::{user_ids::UserIds, ns_caps::NamespaceCaps}; } }
use user_ids::UserIds;
use nanami_uapi::vfs::PathCredentials;
#[derive(Clone, Copy, PartialEq, Eq)]
enum VirtualNode { ProcUidMap, ProcGidMap, ProcSetgroups, Other }
enum LinuxFileKind { VirtualFile }
#[derive(Clone, Copy)]
struct LinuxFile { resource: Word, posix_fd: Word, offset: Word }
impl LinuxFile {
    fn virtual_node(_: LinuxFileKind, resource: Word, _: Word) -> Self {
        Self { resource, posix_fd: 0, offset: 0 }
    }
}
#[derive(Clone, Copy)]
struct Root {
    ns_caps: ns_caps::NamespaceCaps,
    proc_root: usize,
    credentials: PathCredentials,
    user_ids: UserIds,
    root_len: usize,
    leader: usize,
}
#[derive(Clone, Copy)]
struct Process { pid: Word, rootfs: Root }
struct Runtime { managed: Vec<Process>, data: Vec<u8>, threaded: bool, fd_ok: bool }
impl Runtime {
    fn new() -> Self {
        let rootfs = Root { credentials: PathCredentials { uid: 70001, gid: 70002 },
            user_ids: UserIds::INITIAL, root_len: 12, leader: 1, proc_root: 0, ns_caps: Default::default() };
        Self { managed: (1..=4).map(|pid| Process { pid, rootfs }).collect(),
            data: vec![], threaded: false, fd_ok: true }
    }
    fn managed_process(&self, pid: Word) -> Option<&Process> {
        self.managed.iter().find(|p| p.pid == pid)
    }
    fn managed_process_mut(&mut self, pid: Word) -> Option<&mut Process> {
        self.managed.iter_mut().find(|p| p.pid == pid)
    }
    fn has_live_threads(&self, _: Word) -> bool { self.threaded }
    fn set_linux_file(&mut self, _: Word, _: Word, _: LinuxFile) -> bool { self.fd_ok }
    fn put(&mut self, pid: Word, node: VirtualNode, data: &str) -> Result<Word, i32> {
        let file = user_namespace::open(self, pid, 2 << 32, LINUX_O_WRONLY, 0)?;
        self.data = data.as_bytes().to_vec();
        user_namespace::write(self, pid, 5, file, node, 1, data.len())
    }
}
mod fd_range {
    use super::*;
    pub(super) fn unshare(_: &mut Runtime, _: Word, flags: Word) -> Result<Word, i32> {
        if flags == LINUX_CLONE_FS { Ok(0) } else { Err(EINVAL) }
    }
}
mod guest_memory {
    use super::*;
    pub(super) fn copyin_bytes(rt: &Runtime, _: Word, _: Word, out: &mut [u8]) -> Result<(), i32> {
        out.copy_from_slice(&rt.data);
        Ok(())
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/user_namespace.rs"]
mod user_namespace;
use user_namespace::{unshare, CLONE_NEWUSER};
use VirtualNode::*;

#[test]
fn namespace_members_observe_each_single_assignment_and_siblings_do_not() {
    let mut rt = Runtime::new();
    unshare(&mut rt, 2, CLONE_NEWUSER).unwrap();
    rt.managed[2].rootfs = rt.managed[1].rootfs;
    unshare(&mut rt, 4, CLONE_NEWUSER).unwrap();
    assert_eq!(rt.put(4, ProcUidMap, "0 70001 1"), Err(EPERM));
    assert_eq!(rt.put(2, ProcGidMap, "9 70002 1"), Err(EPERM));
    assert_eq!(rt.put(1, ProcSetgroups, "deny\n"), Ok(5));
    assert_eq!(rt.put(2, ProcSetgroups, "allow"), Err(EPERM));
    assert_eq!(rt.put(3, ProcGidMap, "9 70002 1"), Ok(9));
    assert_eq!(rt.put(2, ProcUidMap, "0 70001 1\n"), Ok(10));
    assert_eq!(rt.put(1, ProcUidMap, "3 70001 1"), Err(EPERM));
    for task in &rt.managed {
        let ids = task.rootfs.user_ids;
        assert_eq!(task.rootfs.credentials.uid, 70001);
        let expected = match task.pid { 1 => (70001, 70002), 4 => (65534, 65534), _ => (0, 9) };
        assert_eq!((ids.user(70001, 70001), ids.group(70002, 70002)), expected);
    }
}

#[test]
fn failed_requests_do_not_publish_maps_or_detach_identity() {
    let mut rt = Runtime::new();
    rt.threaded = true;
    assert_eq!(unshare(&mut rt, 2, CLONE_NEWUSER), Err(EINVAL));
    rt.threaded = false;
    assert_eq!(unshare(&mut rt, 2, CLONE_NEWUSER | (1 << 50)), Err(EINVAL));
    assert_eq!(rt.managed[1].rootfs.user_ids, UserIds::INITIAL);
    unshare(&mut rt, 2, CLONE_NEWUSER).unwrap();
    let empty = rt.managed[1].rootfs.user_ids;
    for bytes in ["0 70001", "0 70001 0", "0 70001 1 x", "0 70001 1\n1 70002 1",
                  "4294967295 70001 1", "-1 70001 1", "9 4294967297 1"] {
        assert_eq!(rt.put(2, ProcUidMap, bytes), Err(EINVAL), "{bytes}");
    }
    for bytes in ["0 0 1", "0 70000 1", "0 70001 2"] {
        assert_eq!(rt.put(2, ProcUidMap, bytes), Err(EPERM));
    }
    rt.fd_ok = false;
    assert_eq!(rt.put(2, ProcUidMap, "0 70001 1"), Err(EBADF));
    assert_eq!(rt.managed[1].rootfs.user_ids, empty);
}

#[test]
fn opened_authority_is_checked_again_at_write_and_never_retargets() {
    let mut rt = Runtime::new();
    unshare(&mut rt, 2, CLONE_NEWUSER).unwrap();
    let write = user_namespace::open(&rt, 1, 2 << 32, LINUX_O_WRONLY, 0).unwrap();
    let read = user_namespace::open(&rt, 1, 2 << 32, LINUX_O_RDONLY, 0).unwrap();
    assert_eq!(user_namespace::check_file(&rt, write, false), Err(EBADF));
    assert_eq!(user_namespace::check_file(&rt, read, true), Err(EBADF));
    rt.managed[0].rootfs.leader = 3;
    assert_eq!(user_namespace::write(&mut rt, 1, 5, write, ProcUidMap, 1, 9), Err(EPERM));
    rt.managed[1].rootfs.user_ids = UserIds::INITIAL;
    unshare(&mut rt, 2, CLONE_NEWUSER).unwrap();
    assert_eq!(user_namespace::check_file(&rt, write, true), Err(ENOENT));
}

#[test]
fn id_changes_require_a_mapping_even_for_an_overflow_id_or_inside_zero() {
    use user_namespace::validate_ids;
    let mut rt = Runtime::new();
    unshare(&mut rt, 2, CLONE_NEWUSER).unwrap();
    assert_eq!(validate_ids(&rt, 2, true, &[65534]), Err(EINVAL));
    assert_eq!(validate_ids(&rt, 2, true, &[Word::MAX]), Err(EINVAL));
    assert_eq!(validate_ids(&rt, 2, true, &[Word::MAX; 3]), Ok(()));
    rt.managed[1].rootfs.user_ids.uid = 0;
    rt.managed[1].rootfs.user_ids.gid = 42;
    assert_eq!(validate_ids(&rt, 2, true, &[0]), Ok(()));
    assert_eq!(validate_ids(&rt, 2, false, &[42]), Ok(()));
    assert_eq!(validate_ids(&rt, 2, false, &[0]), Err(EINVAL));
    assert_eq!(validate_ids(&rt, 2, true, &[0, Word::MAX, 70001]), Err(EINVAL));
}

#[test]
fn nested_maps_use_immediate_parent_and_preserve_the_setgroups_denial() {
    let mut rt = Runtime::new();
    unshare(&mut rt, 2, CLONE_NEWUSER).unwrap();
    assert_eq!(unshare(&mut rt, 2, CLONE_NEWUSER), Err(EPERM));
    rt.put(2, ProcUidMap, "123 70001 1").unwrap();
    rt.put(2, ProcSetgroups, "deny").unwrap();
    rt.put(2, ProcGidMap, "456 70002 1").unwrap();
    rt.managed[2].rootfs = rt.managed[1].rootfs;
    unshare(&mut rt, 2, CLONE_NEWUSER).unwrap();
    assert_eq!(rt.put(1, ProcUidMap, "99 123 1"), Err(EPERM));
    assert_eq!(rt.put(2, ProcUidMap, "99 70001 1"), Err(EPERM));
    assert_eq!(rt.put(2, ProcSetgroups, "allow"), Err(EPERM));
    rt.put(3, ProcUidMap, "99 123 1").unwrap();
    rt.put(2, ProcGidMap, "77 456 1").unwrap();
    rt.managed[2].pid = 0;
    let ns = rt.managed[1].rootfs.user_ids;
    assert_eq!((ns.parent_uid, ns.parent_gid), (123, 456));
    assert_eq!(ns.user(70001, 70001), 99);
    assert_eq!(ns.group(70002, 70002), 77);
    for depth in 3..=32 {
        unshare(&mut rt, 2, CLONE_NEWUSER).unwrap();
        rt.put(2, ProcUidMap, "99 99 1").unwrap();
        rt.put(2, ProcGidMap, "77 77 1").unwrap();
        assert_eq!(rt.managed[1].rootfs.user_ids.depth, depth);
    }
    let before = rt.managed[1].rootfs;
    assert_eq!(unshare(&mut rt, 2, CLONE_NEWUSER), Err(ENOSPC));
    assert_eq!(rt.managed[1].rootfs.user_ids, before.user_ids);
}

#[allow(dead_code)]
#[path = "../../nanami/servers/apps/alter/shared/src/common/namespace_caps.rs"]
mod ns_caps;
