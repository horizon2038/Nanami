use crate::Word;

pub const POSIX_REQUEST_CONTROL: Word = 0xa101;
pub const POSIX_REQUEST_GETPID: Word = 0xa102;
pub const POSIX_REQUEST_GETCWD: Word = 0xa103;
pub const POSIX_REQUEST_CHDIR: Word = 0xa104;
pub const POSIX_REQUEST_OPEN: Word = 0xa105;
pub const POSIX_REQUEST_CLOSE: Word = 0xa106;
pub const POSIX_REQUEST_READ: Word = 0xa107;
pub const POSIX_REQUEST_WRITE: Word = 0xa108;
pub const POSIX_REQUEST_STAT: Word = 0xa109;
pub const POSIX_REQUEST_MKDIR: Word = 0xa10a;
pub const POSIX_REQUEST_UNLINK: Word = 0xa10b;
pub const POSIX_REQUEST_RENAME: Word = 0xa10c;
pub const POSIX_REQUEST_FSTAT: Word = 0xa10d;
/// Returns unchanged VFS directory records, including VFS_FILE_TYPE_* values.
/// POSIX_FILE_TYPE_* applies to stat replies, not to these records.
pub const POSIX_REQUEST_READ_DIR: Word = 0xa10e;
/// arg0 FD, arg1 signed two's-complement byte offset, arg2 SET/CUR/END.
/// Negative results and signed overflow fail without changing the position.
pub const POSIX_REQUEST_SEEK: Word = 0xa10f;
pub const POSIX_REQUEST_RMDIR: Word = 0xa110;
pub const POSIX_REQUEST_GETPPID: Word = 0xa111;
pub const POSIX_REQUEST_GET_NATIVE_PID: Word = 0xa112;
pub const POSIX_REQUEST_GETUID: Word = 0xa113;
pub const POSIX_REQUEST_GETEUID: Word = 0xa114;
pub const POSIX_REQUEST_GETGID: Word = 0xa115;
pub const POSIX_REQUEST_GETEGID: Word = 0xa116;
pub const POSIX_REQUEST_GETPGID: Word = 0xa117;
pub const POSIX_REQUEST_GETSID: Word = 0xa118;
pub const POSIX_REQUEST_FORK: Word = 0xa119;
pub const POSIX_REQUEST_EXEC: Word = 0xa11a;
pub const POSIX_REQUEST_WAITPID: Word = 0xa11b;
pub const POSIX_REQUEST_KILL: Word = 0xa11c;
pub const POSIX_REQUEST_SETPGID: Word = 0xa11d;
pub const POSIX_REQUEST_SETSID: Word = 0xa11e;
pub const POSIX_REQUEST_SPAWN: Word = 0xa11f;
pub const POSIX_REQUEST_DUP: Word = 0xa120;
pub const POSIX_REQUEST_DUP2: Word = 0xa121;
pub const POSIX_REQUEST_FCNTL: Word = 0xa122;
pub const POSIX_REQUEST_GETENV: Word = 0xa123;
pub const POSIX_REQUEST_SETENV: Word = 0xa124;
pub const POSIX_REQUEST_UNSETENV: Word = 0xa125;
pub const POSIX_REQUEST_ENV_COUNT: Word = 0xa126;
pub const POSIX_REQUEST_ENV_AT: Word = 0xa127;

// socket requests
// TODO: implement socket requests
pub const POSIX_REQUEST_SOCKET: Word = 0xa128;
pub const POSIX_REQUEST_BIND: Word = 0xa129;
pub const POSIX_REQUEST_LISTEN: Word = 0xa12a;
pub const POSIX_REQUEST_ACCEPT: Word = 0xa12b;
pub const POSIX_REQUEST_CONNECT: Word = 0xa12c;
pub const POSIX_REQUEST_SEND: Word = 0xa12d;
pub const POSIX_REQUEST_RECV: Word = 0xa12e;
pub const POSIX_REQUEST_SENDTO: Word = 0xa12f;
pub const POSIX_REQUEST_RECVFROM: Word = 0xa130;
pub const POSIX_REQUEST_READ_DIRECT: Word = 0xa131;
pub const POSIX_REQUEST_LINK: Word = 0xa132;
pub const POSIX_REQUEST_PREAD: Word = 0xa133;
pub const POSIX_REQUEST_PWRITE: Word = 0xa134;
pub const POSIX_REQUEST_PREAD_DIRECT: Word = 0xa135;
pub const POSIX_REQUEST_WRITE_DIRECT: Word = 0xa136;
pub const POSIX_REQUEST_PWRITE_DIRECT: Word = 0xa137;
pub const POSIX_REQUEST_FSYNC: Word = 0xa138;
pub const POSIX_REQUEST_SYNC: Word = 0xa139;
pub const POSIX_REQUEST_FTRUNCATE: Word = 0xa13a;
pub const POSIX_REQUEST_CREATE_SOCKET_NODE: Word = 0xa13b;
pub const POSIX_REQUEST_PATH: Word = 0xa13c;
pub const POSIX_REQUEST_FLOCK: Word = 0xa13d;
/// FD and packed UID/GID. Use u32::MAX to leave a field unchanged.
pub const POSIX_REQUEST_FCHOWN: Word = 0xa150;
/// Translate an owned FD and forward VFS_REQUEST_FSETATTR_AS. Only a
/// privileged supervisor can supply another identity for an operation.
pub const POSIX_REQUEST_FSETATTR_AS: Word = 0xa14c;
/// Descriptor and permission bits (0000..7777). Uses VFS path-error replies.
pub const POSIX_REQUEST_FCHMOD: Word = 0xa13e;
/// arg0 FD, arg1 aligned file offset. MAP returns a backing-page alias in the
/// authenticated mapper, which must expose only read-only application aliases.
/// UNMAP releases the corresponding lease after those aliases are removed.
pub const POSIX_REQUEST_MAP_READ_PAGE: Word = 0xa13f;
pub const POSIX_REQUEST_UNMAP_READ_PAGE: Word = 0xa140;
/// Like MAP_READ_PAGE for an unlinked writable file. Release with
/// UNMAP_READ_PAGE after all application aliases have gone away.
pub const POSIX_REQUEST_MAP_SCRATCH_PAGE: Word = 0xa14a;
/// Writable shared page for a regular file. Supply FD, offset and expected file size.
/// Keep the same lease and last-release protocol as MAP_READ_PAGE.
pub const POSIX_REQUEST_MAP_WRITE_PAGE: Word = 0xa14b;
/// arg0: FD. Writes vfs::FilesystemStats at offset zero of client SHM.
pub const POSIX_REQUEST_FSTATFS: Word = 0xa141;
/// READ_DIR with arg3 subtracted from the shared open-file cursor for VFS I/O.
/// Reply detail1 is the raw VFS cursor; the stored cursor includes arg3 again.
pub const POSIX_REQUEST_READ_DIR_BIASED: Word = 0xa143;
/// Read a whole regular file into the direct window at offset zero.
/// Args: fd, zero, expected size, expected versioned inode.
/// Reply payload: bytes and verified identity, or zeros if the version changed.
pub const POSIX_REQUEST_PREAD_VERSIONED: Word = 0xa144;
/// detail0 carries the ordinary status. Distinguishes real errors from an old
/// service rejecting the new request with OS_RESPONSE_INVALID_ARGUMENT.
pub const POSIX_READ_DIR_BIASED_ERROR: Word = 0xa143_0001;
/// Rooted open or create. POSIX owns the returned VFS handle and gives the
/// caller a descriptor. CREATE_SOCKET returns the pin FD and inode number.
/// The separate request prevents older proxies from forwarding unknown opens.
/// The target word of VFS_PATH_OPEN_READONLY may carry POSIX_O_DIRECTORY
/// and these status flags. Only the directory requirement reaches VFS.
pub const POSIX_REQUEST_OPEN_ROOTED: Word = 0xa142;
pub const POSIX_ROOTED_READ_STATUS: Word = POSIX_O_APPEND | POSIX_O_NONBLOCK | POSIX_O_SYNC;
/// Same path/FD payload as OPEN_ROOTED; detail1 also carries a VFS read grant.
pub const POSIX_REQUEST_OPEN_ROOTED_GRANTED: Word = 0xa145;
/// Negotiated readonly FD whose shared offset is owned by VFS. A cursor flag
/// in the low type byte identifies success; old services may reject this entry
/// before opening anything. Content writes/truncation through this FD fail.
pub const POSIX_REQUEST_OPEN_ROOTED_CURSOR_GRANTED: Word = 0xa146;
/// arg0: FD, arg1: offset, arg2: length, arg3: VFS_ALLOCATE_* flags.
pub const POSIX_REQUEST_FALLOCATE: Word = 0xa147;
pub const POSIX_REQUEST_SYNC_RANGE: Word = 0xa148;
pub const POSIX_FLOCK_SHARED: Word = 1;
pub const POSIX_FLOCK_EXCLUSIVE: Word = 2;
pub const POSIX_FLOCK_UNLOCK: Word = 8;
pub const POSIX_FLOCK_WOULD_BLOCK: Word = 0xa13d_0001;
pub const POSIX_NOTIFICATION_LOCK_CHANGE: Word = 1 << 21;
pub const POSIX_MODE_PRESENT: Word = 1 << 16;
/// STAT arg2 / FSTAT arg1: detail0 contains (mode << 32) | inode.
pub const POSIX_STAT_INCLUDE_MODE: Word = 1;
/// FSTAT only; forwards VFS content identity. Exclusive with MODE and LINKS.
pub const POSIX_STAT_INCLUDE_VERSION: Word = 2;
/// With INCLUDE_VERSION, check that the same open inode is a regular file
/// with an execute bit before returning its cache identity to the loader.
pub const POSIX_STAT_REQUIRE_EXECUTABLE: Word = crate::vfs::VFS_STAT_REQUIRE_EXECUTABLE;
/// STAT/FSTAT: forwards VFS hard-link counts in detail0 bits 48..64.
pub const POSIX_STAT_INCLUDE_LINKS: Word = 4;
/// FSTAT on a regular file or directory writes vfs::StatAttributes at offset zero.
pub const POSIX_STAT_INCLUDE_ATTRIBUTES: Word = crate::vfs::VFS_STAT_INCLUDE_ATTRIBUTES;

pub const POSIX_CONTROL_ATTACH_SHARED_MEMORY: Word = 1;
pub const POSIX_CONTROL_ATTACH_DIRECT_IO: Word = 2;
/// Native VFS provider backing this POSIX connection; no metadata is cached.
pub const POSIX_CONTROL_VFS_PROVIDER: Word = 3;
pub const POSIX_WAIT_NOHANG: Word = 1;

pub const POSIX_DEFAULT_SHM_BYTES: Word = 0x10000;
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

/// Attach one mailbox to an existing POSIX session. arg0 is the caller's
/// completion notification slot. arg1 starts a reserved suffix of the
/// delegated VFS window. Success returns the control page and its I/O capacity.
pub const POSIX_REQUEST_ATTACH_FILE_IO: Word = 0xa149;
pub const POSIX_NOTIFICATION_FILE_WORK: Word = 1 << 17;
pub const POSIX_NOTIFICATION_FILE_COMPLETE: Word = 1 << 18;
/// The provider may still own this delegated window. Do not publish another job.
pub const POSIX_RESPONSE_FILE_IO_UNFENCED: Word = 0xa149_0001;
pub const POSIX_FILE_IO_CONTROL_BYTES: Word = 4096;
// Keep one cursor reservation while ext2 advances through two bounded, 4 MiB
// DMA extents. The device window and the controller-owned window are separate.
pub const POSIX_FILE_IO_CAPACITY: Word = 8 * 1024 * 1024;
/// The reserved queue can run asynchronous sequential reads on POSIX cursors.
pub const POSIX_FILE_IO_HAS_ASYNC_CURSOR: Word = 1 << (Word::BITS - 1);
/// Sequential reads may require the controller's consumed-byte acknowledgement.
pub const POSIX_FILE_IO_CONSUMPTION_PROTOCOL: Word = 2;
/// Control page only. arg1, returned capacity and cursor flags are zero.
/// A request may only synchronize an existing descriptor, never transfer data.
pub const POSIX_FILE_SYNC_PROTOCOL: Word = 3;
/// The provider may sleep in a legacy cursor request while waiting for an acknowledgement.
pub const POSIX_FILE_IO_CONSUMPTION_WAIT: Word = 1 << (Word::BITS - 1);
/// Mailbox operation for a vectored read backed by a cursor reservation.
pub const POSIX_FILE_IO_BATCH_READ: Word = 0xa149_0002;
/// The provider did not perform I/O and cannot reserve the cursor for this batch.
pub const POSIX_RESPONSE_FILE_IO_BATCH_DECLINED: Word = 0xa149_0003;

/// One producer owns the descriptor and input window until the service
/// publishes completion for the same ticket. Notifications are doorbells.
#[repr(C)]
pub struct FileIoMailbox {
    pub ticket: core::sync::atomic::AtomicUsize,
    pub operation: core::sync::atomic::AtomicUsize,
    pub fd: core::sync::atomic::AtomicUsize,
    pub offset: core::sync::atomic::AtomicUsize,
    pub length: core::sync::atomic::AtomicUsize,
    pub status: core::sync::atomic::AtomicUsize,
    pub bytes: core::sync::atomic::AtomicUsize,
    pub completed: core::sync::atomic::AtomicUsize,
    pub consumed_bytes: core::sync::atomic::AtomicUsize,
    /// Low bits contain the acknowledged ticket. The high bit is an armed
    /// waiter. Atomic updates make publication and waiter registration exclusive.
    pub consumed: core::sync::atomic::AtomicUsize,
}
