//! Real file tables and close_range; native dup/close effects are counted.
#![allow(dead_code)]
extern crate alloc;
type Word = usize;
const LINUX_FD_MAX: usize = 8;
const LINUX_FD_CLOEXEC: usize = 1;
const LINUX_CLONE_FS: usize = 0x200;
const LINUX_CLONE_FILES: usize = 0x400;
const EINVAL: i32 = 22;
const ESRCH: i32 = 3;
const EMFILE: i32 = 24;
#[derive(Clone, Copy, PartialEq, Eq)]
enum LinuxFileKind {
    Empty,
    Posix,
}
#[derive(Clone, Copy)]
pub struct LinuxFile {
    kind: LinuxFileKind,
    flags: usize,
}
impl LinuxFile {
    fn is_open(self) -> bool { self.kind != LinuxFileKind::Empty }
    const EMPTY: Self = Self {
        kind: LinuxFileKind::Empty,
        flags: 0,
    };
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/file_table.rs"]
mod file_table;
mod state {
    pub use super::file_table::FileTable;
}
struct Process {
    pid: usize,
    files: state::FileTable,
}
struct Runtime {
    managed: Vec<Process>,
    duplicates: usize,
    fail_at: usize,
    releases: usize,
    fs_detached: Option<Word>,
}
impl Runtime {
    fn new() -> Self {
        let mut files = [LinuxFile::EMPTY; LINUX_FD_MAX];
        for file in &mut files[2..6] {
            *file = LinuxFile {
                kind: LinuxFileKind::Posix,
                flags: 0,
            };
        }
        let files = state::FileTable::new(files);
        Self {
            managed: vec![Process { pid: 1, files }, Process { pid: 2, files }],
            duplicates: 0,
            fail_at: usize::MAX,
            releases: 0,
            fs_detached: None,
        }
    }
    fn managed_process(&self, pid: Word) -> Option<&Process> {
        self.managed.iter().find(|process| process.pid == pid)
    }
    fn managed_process_mut(&mut self, pid: Word) -> Option<&mut Process> {
        self.managed.iter_mut().find(|process| process.pid == pid)
    }
    fn unshare_fs(&mut self, pid: Word) { self.fs_detached = Some(pid); }
    fn files_shared_with_live_task(&self, _: Word) -> bool {
        self.managed[0].files.same_storage(self.managed[1].files)
    }
    fn linux_file(&self, pid: Word, fd: Word) -> Option<LinuxFile> {
        self.managed_process(pid)?
            .files
            .get(fd)
            .copied()
            .filter(|file| file.kind != LinuxFileKind::Empty)
    }
    fn set_linux_file(&mut self, pid: Word, fd: Word, file: LinuxFile) -> bool {
        let Some(slot) = self
            .managed_process_mut(pid)
            .and_then(|process| process.files.get_mut(fd))
        else {
            return false;
        };
        *slot = file;
        true
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        if !self.managed[0].files.same_storage(self.managed[1].files) {
            self.managed[0].files.release();
        }
        self.managed[1].files.release();
    }
}
mod descriptors {
    use super::*;
    pub(super) fn duplicate_linux_file(
        runtime: &mut Runtime,
        file: LinuxFile,
    ) -> Result<LinuxFile, i32> {
        if runtime.duplicates == runtime.fail_at {
            return Err(EMFILE);
        }
        runtime.duplicates += 1;
        Ok(file)
    }
    pub(super) fn release_file_description(runtime: &mut Runtime, file: LinuxFile) {
        if file.kind != LinuxFileKind::Empty {
            runtime.releases += 1;
        }
    }
    pub(super) fn close_linux_fd(runtime: &mut Runtime, pid: Word, fd: Word) -> Result<(), i32> {
        if let Some(file) = runtime.linux_file(pid, fd) {
            runtime.set_linux_file(pid, fd, LinuxFile::EMPTY);
            release_file_description(runtime, file);
        }
        Ok(())
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/fd_range.rs"]
mod fd_range;

#[test]
fn inclusive_range_and_uint_max_close_all_remaining_slots_in_one_call() {
    let mut runtime = Runtime::new();
    assert_eq!(fd_range::close(&mut runtime, 1, 3, Word::MAX, 0), Ok(0));
    assert!(runtime.linux_file(1, 2).is_some());
    assert!(runtime.linux_file(1, 3).is_none());
    assert!(runtime.linux_file(2, 5).is_none());
    assert_eq!(runtime.releases, 3);
}
#[test]
fn cloexec_unsharing_changes_only_the_calling_threads_table() {
    let mut runtime = Runtime::new();
    assert_eq!(fd_range::close(&mut runtime, 1, 3, Word::MAX, 2 | 4), Ok(0));
    assert!(!runtime.managed[0]
        .files
        .same_storage(runtime.managed[1].files));
    assert_eq!(runtime.linux_file(1, 2).unwrap().flags, 0);
    assert_eq!(runtime.linux_file(1, 3).unwrap().flags, LINUX_FD_CLOEXEC);
    assert_eq!(runtime.linux_file(2, 3).unwrap().flags, 0);
    assert_eq!(runtime.duplicates, 4);
    assert_eq!(runtime.releases, 0);
}
#[test]
fn unshare_failure_releases_only_new_references_and_keeps_both_tables() {
    let mut runtime = Runtime::new();
    runtime.fail_at = 2;
    assert_eq!(fd_range::close(&mut runtime, 1, 2, 5, 2), Err(EMFILE));
    assert!(runtime.managed[0]
        .files
        .same_storage(runtime.managed[1].files));
    assert!(runtime.linux_file(1, 5).is_some());
    assert_eq!((runtime.duplicates, runtime.releases), (2, 2));
}
#[test]
fn invalid_flags_and_ranges_do_not_touch_the_tables() {
    let mut runtime = Runtime::new();
    assert_eq!(fd_range::close(&mut runtime, 1, 5, 2, 2), Err(EINVAL));
    assert_eq!(fd_range::close(&mut runtime, 1, 0, 5, 1), Err(EINVAL));
    assert_eq!(runtime.duplicates + runtime.releases, 0);
}

#[test]
fn unshare_detaches_only_requested_resources_and_never_closes_any_files() {
    for flags in [0, LINUX_CLONE_FS, LINUX_CLONE_FILES, LINUX_CLONE_FS | LINUX_CLONE_FILES] {
        let mut runtime = Runtime::new();
        for _ in 0..2 {
            assert_eq!(fd_range::unshare(&mut runtime, 2, flags), Ok(0));
            let files = flags & LINUX_CLONE_FILES != 0;
            assert_eq!(runtime.files_shared_with_live_task(2), !files);
            assert_eq!(runtime.fs_detached, (flags & LINUX_CLONE_FS != 0).then_some(2));
            assert_eq!(runtime.duplicates, if files { 4 } else { 0 });
            assert_eq!(runtime.releases, 0);
            for fd in 2..6 {
                assert!(runtime.linux_file(2, fd).is_some());
                assert_eq!(runtime.linux_file(1, fd).unwrap().flags, 0);
            }
        }
    }
}

#[test]
fn combined_unshare_validates_every_flag_and_rolls_back_failure_before_fs_detach() {
    let mut runtime = Runtime::new();
    let flags = LINUX_CLONE_FS | LINUX_CLONE_FILES;
    assert_eq!(fd_range::unshare(&mut runtime, 3, flags), Err(ESRCH));
    assert_eq!(fd_range::unshare(&mut runtime, 2, flags | 0x1000_0000), Err(EINVAL));
    assert_eq!(runtime.duplicates, 0);
    runtime.fail_at = 2;
    assert_eq!(fd_range::unshare(&mut runtime, 2, flags), Err(EMFILE));
    assert!(runtime.files_shared_with_live_task(2));
    assert_eq!(runtime.fs_detached, None);
    assert_eq!((runtime.duplicates, runtime.releases), (2, 2));
}
