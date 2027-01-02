//! Library constants. Only VFS file operations have a wire protocol.
use nanami_uapi::Word;

pub const POSIX_FILE_IO_CAPACITY: Word = 8 * 1024 * 1024;
pub const POSIX_ROOTED_READ_STATUS: Word = POSIX_O_APPEND | POSIX_O_NONBLOCK | POSIX_O_SYNC;
pub const POSIX_FLOCK_NOTIFICATION: Word = nanami_uapi::vfs::VFS_FLOCK_NOTIFICATION;
pub const POSIX_FLOCK_SHARED: Word = nanami_uapi::vfs::VFS_FLOCK_SHARED;
pub const POSIX_FLOCK_EXCLUSIVE: Word = nanami_uapi::vfs::VFS_FLOCK_EXCLUSIVE;
pub const POSIX_FLOCK_UNLOCK: Word = nanami_uapi::vfs::VFS_FLOCK_UNLOCK;
pub const POSIX_MODE_PRESENT: Word = 1 << 16;
/// STAT arg2 / FSTAT arg1: detail0 contains (mode << 32) | inode.
pub const POSIX_STAT_INCLUDE_MODE: Word = 1;
/// FSTAT only; forwards VFS content identity. Exclusive with MODE and LINKS.
pub const POSIX_STAT_INCLUDE_VERSION: Word = 2;
/// With INCLUDE_VERSION, check that the same open inode is a regular file
/// with an execute bit before returning its cache identity to the loader.
pub const POSIX_STAT_REQUIRE_EXECUTABLE: Word = nanami_uapi::vfs::VFS_STAT_REQUIRE_EXECUTABLE;
/// STAT/FSTAT: forwards VFS hard-link counts in detail0 bits 48..64.
pub const POSIX_STAT_INCLUDE_LINKS: Word = 4;
/// FSTAT on a regular file or directory writes vfs::StatAttributes at offset zero.
pub const POSIX_STAT_INCLUDE_ATTRIBUTES: Word = nanami_uapi::vfs::VFS_STAT_INCLUDE_ATTRIBUTES;

pub const POSIX_PATH_MAX: usize = 4096;
pub const POSIX_ENV_NAME_MAX: usize = 32;
pub const POSIX_ENV_VALUE_MAX: usize = 128;

pub const POSIX_O_CREAT: Word = 1 << 0;
pub const POSIX_O_TRUNC: Word = 1 << 1;
pub const POSIX_O_DIRECTORY: Word = 1 << 2;
pub const POSIX_O_APPEND: Word = 1 << 3;
pub const POSIX_O_NONBLOCK: Word = 1 << 4;
pub const POSIX_O_SYNC: Word = 1 << 5;
/// Access intent for VFS close notifications; existing access checks are unchanged.
pub const POSIX_O_WRITABLE: Word = 1 << 6;

pub const POSIX_SEEK_SET: Word = 0;
pub const POSIX_SEEK_CUR: Word = 1;
pub const POSIX_SEEK_END: Word = 2;

pub const POSIX_F_GETFD: Word = 1;
pub const POSIX_F_SETFD: Word = 2;
pub const POSIX_F_GETFL: Word = 3;
pub const POSIX_F_SETFL: Word = 4;
pub const POSIX_FD_CLOEXEC: Word = 1 << 0;

pub const POSIX_PROCESS_ROOT_PID: Word = 1;
pub const POSIX_ROOT_UID: Word = 0;
pub const POSIX_ROOT_GID: Word = 0;
pub const POSIX_PAGE_SIZE: Word = 4096;

pub const POSIX_PROT_NONE: Word = 0;
pub const POSIX_PROT_READ: Word = 1 << 0;
pub const POSIX_PROT_WRITE: Word = 1 << 1;
pub const POSIX_PROT_EXEC: Word = 1 << 2;

pub const POSIX_MAP_PRIVATE: Word = 1 << 0;
pub const POSIX_MAP_SHARED: Word = 1 << 1;
pub const POSIX_MAP_ANONYMOUS: Word = 1 << 2;

pub const POSIX_FILE_TYPE_UNKNOWN: Word = 0;
pub const POSIX_FILE_TYPE_REGULAR: Word = 1;
pub const POSIX_FILE_TYPE_DIRECTORY: Word = 2;
pub const POSIX_FILE_TYPE_CHAR_DEVICE: Word = 3;
pub const POSIX_FILE_TYPE_BLOCK_DEVICE: Word = 4;
pub const POSIX_FILE_TYPE_SOCKET: Word = 5;
pub const POSIX_FILE_TYPE_SYMLINK: Word = 6;

pub const POSIX_DEV_NULL_MAJOR: Word = 1;
pub const POSIX_DEV_NULL_MINOR: Word = 3;
pub const POSIX_DEV_ZERO_MAJOR: Word = 1;
pub const POSIX_DEV_ZERO_MINOR: Word = 5;

pub const POSIX_STAT_SIZE_MASK: Word = 0x0000_0000_ffff_ffff;
pub const POSIX_STAT_MINOR_SHIFT: Word = 32;
pub const POSIX_STAT_TYPE_SHIFT: Word = 48;
pub const POSIX_STAT_MAJOR_SHIFT: Word = 56;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileIoQueue {
    Disabled,
    Sync,
    Transfers,
}

impl FileIoQueue {
    /// Enable transfer staging only when explicitly requested. Sync-only
    /// mode needs neither a delegated suffix nor ownership of a file cursor.
    pub fn from_setting(setting: Option<&str>) -> Self {
        match setting {
            Some("1") => Self::Transfers,
            Some("sync") => Self::Sync,
            None if cfg!(target_arch = "x86_64") => Self::Sync,
            _ => Self::Disabled,
        }
    }

    pub fn configured() -> Self {
        Self::from_setting(option_env!("NANAMI_POSIX_QUEUED_IO"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileOp {
    Read,
    ReadBatch,
    Pread,
    Write,
    Pwrite,
    Seek,
    Sync,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileResult {
    Complete(usize),
    Error(usize),
    BatchDeclined,
    /// The provider may still be accessing the window. Retain its pin.
    Unfenced,
}
