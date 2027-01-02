use super::constants::*;
use nanami_runtime::Word;

pub(crate) const VFS_SHM_BYTES: Word = 0x10000;
// A personality server multiplexes many guest processes over one session.
// These are per-runtime backing resources, not a guest's RLIMIT_NOFILE.
pub(crate) const MAX_FDS: usize = 131_072;
pub(crate) const MAX_OPEN_FILES: usize = 131_072;
pub(crate) const MAX_ENV_VARS: usize = 16;
pub(crate) const PATH_MAX: usize = POSIX_PATH_MAX;
pub(crate) const ENV_NAME_MAX: usize = POSIX_ENV_NAME_MAX;
pub(crate) const ENV_VALUE_MAX: usize = POSIX_ENV_VALUE_MAX;
pub(crate) const VFS_PATH_OFFSET: usize = 0;
pub(crate) const VFS_PATH2_OFFSET: usize = VFS_PATH_OFFSET + PATH_MAX;
pub(crate) const VFS_IO_OFFSET: usize = VFS_PATH2_OFFSET + PATH_MAX;

#[derive(Clone)]
pub(crate) struct Session {
    pub(crate) owner_pid: Word,
    pub(crate) shm_local: Word,
    pub(crate) shm_size: Word,
    pub(crate) direct_vfs_delegate: Word,
    pub(crate) direct_io_size: Word,
    pub(crate) posix_pid: Word,
    pub(crate) posix_ppid: Word,
    pub(crate) posix_pgid: Word,
    pub(crate) posix_sid: Word,
    pub(crate) uid: Word,
    pub(crate) euid: Word,
    pub(crate) gid: Word,
    pub(crate) egid: Word,
    pub(crate) cwd: [u8; PATH_MAX],
    pub(crate) cwd_len: usize,
    pub(crate) env: [EnvironmentVariable; MAX_ENV_VARS],
    pub(crate) fds: alloc::vec::Vec<FileDescriptor>,
    /// Slots in 3..first_free are occupied. Dup also checks 0..3.
    pub(crate) first_free: usize,
}

impl Session {
    // Descriptor numbers and open-file references are indices. Reserving
    // before the VFS request keeps allocation failures ahead of side effects.
    pub(crate) fn ensure_fds(&mut self, len: usize) -> bool {
        if len > MAX_FDS {
            return false;
        }
        if len <= self.fds.len() {
            return true;
        }
        if self.fds.try_reserve(len - self.fds.len()).is_err() {
            return false;
        }
        self.fds.resize(len, FileDescriptor::EMPTY);
        true
    }

    pub(crate) const EMPTY: Self = Self {
        owner_pid: 0,
        shm_local: 0,
        shm_size: 0,
        direct_vfs_delegate: 0,
        direct_io_size: 0,
        posix_pid: 0,
        posix_ppid: 0,
        posix_pgid: 0,
        posix_sid: 0,
        uid: POSIX_ROOT_UID,
        euid: POSIX_ROOT_UID,
        gid: POSIX_ROOT_GID,
        egid: POSIX_ROOT_GID,
        cwd: [0; PATH_MAX],
        cwd_len: 0,
        env: [EnvironmentVariable::EMPTY; MAX_ENV_VARS],
        fds: alloc::vec::Vec::new(),
        first_free: 3,
    };
}

#[derive(Clone, Copy)]
pub(crate) struct EnvironmentVariable {
    pub(crate) active: bool,
    pub(crate) name: [u8; ENV_NAME_MAX],
    pub(crate) name_len: usize,
    pub(crate) value: [u8; ENV_VALUE_MAX],
    pub(crate) value_len: usize,
}

impl EnvironmentVariable {
    pub(crate) const EMPTY: Self = Self {
        active: false,
        name: [0; ENV_NAME_MAX],
        name_len: 0,
        value: [0; ENV_VALUE_MAX],
        value_len: 0,
    };
}

#[derive(Clone, Copy)]
pub(crate) struct FileDescriptor {
    pub(crate) active: bool,
    pub(crate) open_file: usize,
    pub(crate) flags: u8,
}

impl FileDescriptor {
    pub(crate) const EMPTY: Self = Self {
        active: false,
        open_file: 0,
        flags: 0,
    };
}

#[derive(Clone, Copy)]
pub(crate) struct OpenFile {
    pub(crate) active: bool,
    /// Negotiated readonly description: VFS owns its sole shared position.
    pub(crate) vfs_cursor: bool,
    pub(crate) kind: FdKind,
    pub(crate) offset: Word,
    pub(crate) status_flags: Word,
    pub(crate) vfs_handle: Word,
    // At most MAX_FDS descriptor references plus the bounded I/O and
    // inheritance pins. Pins keep storage live after the last descriptor.
    pub(crate) ref_count: u32,
    pub(crate) pins: u32,
    pub(crate) lock: u8,
    pub(crate) cursor_busy: bool,
}

impl OpenFile {
    pub(crate) const EMPTY: Self = Self {
        active: false,
        vfs_cursor: false,
        kind: FdKind::Empty,
        offset: 0,
        status_flags: 0,
        vfs_handle: 0,
        ref_count: 0,
        pins: 0,
        lock: 0,
        cursor_busy: false,
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FdKind {
    Empty,
    Regular,
    /// A peer-owned VFS cursor. The handle field holds a read grant.
    Inherited,
    Directory,
    DevNull,
    DevZero,
}

/// Inode, size, type and device numbers. Keep all fields at their native width.
pub(crate) type Stat = (Word, Word, Word, Word, Word);

pub(crate) struct Runtime {
    pub(crate) vfs_port: Word,
    pub(crate) vfs_provider_pid: Word,
    pub(crate) vfs_features: Word,
    pub(crate) vfs_shm: Word,
    pub(crate) vfs_shm_size: Word,
    pub(crate) session: alloc::boxed::Box<Session>,
    pub(crate) open_files: alloc::vec::Vec<OpenFile>,
    pub(crate) first_open: usize,
    pub(crate) locks_changed: bool,
    pub(super) metadata: super::metadata::Metadata,
    pub(super) read_window: super::read_window::ReadWindow,
}
