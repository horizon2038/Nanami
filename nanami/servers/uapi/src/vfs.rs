use crate::Word;
#[path = "vfs/watch.rs"]
pub mod watch;

pub const VFS_REQUEST_CONTROL: Word = 0x9101;
pub const VFS_REQUEST_OPEN: Word = 0x9102;
pub const VFS_REQUEST_READ: Word = 0x9103;
pub const VFS_REQUEST_STAT: Word = 0x9104;
pub const VFS_REQUEST_CLOSE: Word = 0x9105;
pub const VFS_REQUEST_READ_DIR: Word = 0x9106;
pub const VFS_REQUEST_FSTAT: Word = 0x9107;
pub const VFS_REQUEST_CREATE: Word = 0x9108;
pub const VFS_REQUEST_WRITE: Word = 0x9109;
pub const VFS_REQUEST_REMOVE: Word = 0x910a;
pub const VFS_RESPONSE_NOT_DIRECTORY: Word = 0x910a_0001;
pub const VFS_RESPONSE_IS_DIRECTORY: Word = 0x910a_0002;
pub const VFS_RESPONSE_NOT_EMPTY: Word = 0x910a_0003;
pub const VFS_REQUEST_MKDIR: Word = 0x910b;
pub const VFS_REQUEST_RENAME: Word = 0x910c;
pub const VFS_REQUEST_OPEN_COMPOUND: Word = 0x910d;
pub const VFS_REQUEST_READ_DELEGATED: Word = 0x910e;
pub const VFS_REQUEST_LINK: Word = 0x910f;
pub const VFS_REQUEST_WRITE_DELEGATED: Word = 0x9110;
/// Like WRITE and WRITE_DELEGATED, with arg1 reserved (zero). The
/// filesystem chooses EOF and replies with the count and new end offset.
pub const VFS_REQUEST_APPEND: Word = 0x913d;
pub const VFS_REQUEST_APPEND_DELEGATED: Word = 0x913e;
/// Ordinary read when the caller manages the shared open position. Args
/// are owned handle, explicit offset, length and READ_CURSOR destination.
/// May train read-ahead but never advances a VFS cursor. Pread uses READ.
pub const VFS_REQUEST_READ_STREAM: Word = 0x913f;
/// Lend one owned file's read cursor to a peer's own VFS window.
/// (handle, peer PID, initial offset) -> token. Reclaim (handle, token)
/// revokes that token and returns the last position to the owner.
pub const VFS_REQUEST_LEND_READ_CURSOR: Word = 0x9140;
pub const VFS_REQUEST_RECLAIM_READ_CURSOR: Word = 0x9141;
/// Owned handle, advisory lock operation, request a wake on external contention.
/// A successful reply carries 1 for acquired/unlocked or 0 for contention.
pub const VFS_REQUEST_FLOCK: Word = 0x9142;
pub const VFS_FLOCK_SHARED: Word = 1;
pub const VFS_FLOCK_EXCLUSIVE: Word = 2;
pub const VFS_FLOCK_UNLOCK: Word = 8;
pub const VFS_FLOCK_NOTIFICATION: Word = 1 << 45;
pub const VFS_REQUEST_FSYNC: Word = 0x9111;
pub const VFS_REQUEST_SYNC: Word = 0x9112;
pub const VFS_REQUEST_FTRUNCATE: Word = 0x9113;
pub const VFS_REQUEST_FREEZE: Word = 0x9114;
pub const VFS_REQUEST_THAW: Word = 0x9115;
pub const VFS_REQUEST_PATH: Word = 0x9116;
/// Owned handle and packed UID/GID. Use u32::MAX to leave a field unchanged.
pub const VFS_REQUEST_FCHOWN: Word = 0x9150;
/// Handle, VFS_PATH_CHMOD or VFS_PATH_CHOWN, new value, packed caller.
/// A separate request prevents a legacy provider from ignoring the caller.
pub const VFS_REQUEST_FSETATTR_AS: Word = 0x913c;
/// Descriptor and permission bits (0000..7777). Uses VFS path-error replies.
pub const VFS_REQUEST_FCHMOD: Word = 0x9117;
/// Read-only shared file page: arg0 owned handle, arg1 aligned file offset,
/// arg2 reserved (zero). The authenticated owner receives the page-aligned
/// alias. Remove it before UNMAP and hold the open handle until release.
/// The trusted mapper must restrict downstream aliases to read-only access.
pub const VFS_REQUEST_MAP_READ_PAGE: Word = 0x9118;
pub const VFS_REQUEST_UNMAP_READ_PAGE: Word = 0x9119;
/// Same lease and release protocol as MAP_READ_PAGE, but allows a writable
/// alias of an unlinked regular file. The provider checks the live inode.
pub const VFS_REQUEST_MAP_SCRATCH_PAGE: Word = 0x9137;
/// Writable shared page for a regular file. Supply handle, offset, zero and observed inode size.
/// The page must start below the observed size. A smaller current inode is rejected.
/// Keep the same lease and last-release protocol as MAP_READ_PAGE.
pub const VFS_REQUEST_MAP_WRITE_PAGE: Word = 0x9138;
/// arg0: owned handle. Writes FilesystemStats at offset zero of client SHM.
pub const VFS_REQUEST_FSTATFS: Word = 0x911a;
/// Read a whole regular file into an authorized delegated buffer.
/// Args: handle, expected versioned inode, expected size, packed destination.
/// Reply payload: bytes and verified identity, or zeros if the version changed.
pub const VFS_REQUEST_READ_VERSIONED: Word = 0x911b;
/// PATH OPEN_READONLY with an authorized read-buffer delegate in flags' upper
/// word. Reply detail1 packs file type in low8 bits and a read grant above it.
pub const VFS_REQUEST_OPEN_ROOTED_GRANTED: Word = 0x911c;
/// Peer-bound open-description tokens; no file-offset mutation is permitted.
pub const VFS_REQUEST_FSTAT_GRANTED: Word = 0x911d;
pub const VFS_REQUEST_READ_GRANTED: Word = 0x911e;
pub const VFS_REQUEST_READ_VERSIONED_GRANTED: Word = 0x911f;
/// Negotiated readonly open with one provider-owned cursor shared by every
/// duplicate. Only this entry may return VFS_OPEN_CURSOR_TYPE_FLAG. The old
/// OPEN_ROOTED_GRANTED entry and its tokens never acquire cursor authority.
pub const VFS_REQUEST_OPEN_ROOTED_CURSOR_GRANTED: Word = 0x9120;
/// Owned handle / peer-bound cursor token, zero, bytes, destination. Owner
/// destination uses the existing delegate/offset packing (delegate zero = own
/// control window); a peer destination is an offset in its bound read window.
/// Success advances the cursor by bytes; any error leaves it unchanged.
/// A lost/invalid success reply is uncertain and must not be replayed blindly.
pub const VFS_REQUEST_READ_CURSOR: Word = 0x9121;
pub const VFS_REQUEST_READ_CURSOR_GRANTED: Word = 0x9122;
/// Owned handle / peer-bound cursor token, signed two's-complement offset,
/// whence, zero. SET/CUR/END reject negative results and signed overflow,
/// leaving the cursor unchanged on error.
pub const VFS_REQUEST_SEEK_CURSOR: Word = 0x9123;
pub const VFS_REQUEST_SEEK_CURSOR_GRANTED: Word = 0x9124;
/// arg0: owned writable handle, arg1: offset, arg2: length, arg3: flags.
/// Reserve initialized storage, preserving existing data and the file cursor.
pub const VFS_REQUEST_FALLOCATE: Word = 0x9128;
/// Owned handle, byte offset, byte length (zero = EOF), SYNC_RANGE_* flags.
/// Data writeback only; does not promise metadata persistence or a disk barrier.
pub const VFS_REQUEST_SYNC_RANGE: Word = 0x9129;
/// Worker: controller PID, page-aligned window bytes, zero, zero.
/// Creates a private provider-owned read window; reply is channel token/bytes.
/// The worker receives no data mapping and cannot read controller grants until
/// that controller explicitly accepts this exact channel.
pub const VFS_REQUEST_READ_CHANNEL_OPEN: Word = 0x912a;
/// Controller: channel token, expected window bytes, zero, zero.
/// Binds its existing readonly grants to this worker. Reply is data view/bytes.
/// The view is shared memory, not a copied reply; consume only after completion.
pub const VFS_REQUEST_READ_CHANNEL_ACCEPT: Word = 0x912b;
/// Worker: channel token, controller-bound read grant, signed file offset,
/// packed (window output offset << 32 | byte count). Positioned reads only:
/// never changes an open-description cursor or grants write/seek authority.
/// Reply is byte count/current versioned identity. Controller pins the open
/// description until the request completes or a reset/close fence is received.
pub const VFS_REQUEST_READ_CHANNEL_READ: Word = 0x912c;
/// Controller: channel token, zero, zero, zero. Acknowledges all earlier reads
/// and invalidates queued reads with the old token. Reply is new token/same view.
/// On an uncertain reply the window must be quarantined, not reused.
pub const VFS_REQUEST_READ_CHANNEL_RESET: Word = 0x912d;
/// Controller or worker: token, zero, zero, zero. Revokes before releasing the
/// provider's window reference. Peers retire their own aliases separately;
/// native shared-memory reference counting keeps outstanding views alive.
pub const VFS_REQUEST_READ_CHANNEL_CLOSE: Word = 0x912e;

/// Enable asynchronous reads on a ready channel. Only its worker may supply
/// a completion notification slot.
pub const VFS_REQUEST_READ_CHANNEL_ATTACH_NOTIFY: Word = 0x912f;
/// Same input as READ. Return a ticket and a ready flag.
pub const VFS_REQUEST_READ_CHANNEL_SUBMIT: Word = 0x9130;
/// Channel token and ticket. A pending reply does not consume the request.
pub const VFS_REQUEST_READ_CHANNEL_COLLECT: Word = 0x9131;
/// A file owner supplies its bound notification slot. The reply grants a
/// shared completion page at the returned address.
pub const VFS_REQUEST_FILE_READ_NOTIFY: Word = 0x9132;
/// Same request as READ_DELEGATED. The result is a ticket and a ready flag.
pub const VFS_REQUEST_FILE_READ_SUBMIT: Word = 0x9133;
/// Consume a completed positioned read. Only the submitting owner may collect.
pub const VFS_REQUEST_FILE_READ_COLLECT: Word = 0x9134;
/// Optional single-outstanding fsync. NOTIFY registers a completion port.
/// SUBMIT takes a handle and returns zero for a synchronous completion or
/// a nonzero ticket. Only COLLECT determines the final result of a ticket.
pub const VFS_REQUEST_FILE_SYNC_NOTIFY: Word = 0x9139;
pub const VFS_REQUEST_FILE_SYNC_SUBMIT: Word = 0x913a;
pub const VFS_REQUEST_FILE_SYNC_COLLECT: Word = 0x913b;
pub const VFS_RESPONSE_FILE_SYNC_PENDING: Word = 0x913b_0001;
pub const VFS_FILE_SYNC_NOTIFICATION: Word = 1 << 22;
/// A single positioned read from the resident cache. Only an attached
/// delegate can supply a live readonly grant. The second page holds data.
pub const VFS_REQUEST_ATTACH_CACHED_READ: Word = 0x9136;
pub const VFS_CACHED_READ_WORK: Word = 1 << 21;
pub const VFS_CACHED_READ_COMPLETE: Word = 1 << 18;
pub const VFS_CACHED_READ_PAGE: Word = 4096;

#[repr(C)]
pub struct CachedRead {
    pub grant: core::sync::atomic::AtomicUsize,
    pub offset: core::sync::atomic::AtomicUsize,
    pub length: core::sync::atomic::AtomicUsize,
    pub submitted: core::sync::atomic::AtomicUsize,
    pub result: FileReadCompletion,
}
/// The request has committed no read or cursor update. The caller can use READ.
pub const VFS_RESPONSE_FILE_READ_DECLINED: Word = 0x9133_0001;
pub const VFS_FILE_READ_NOTIFICATION: Word = 1 << 19;
pub const VFS_FILE_READ_COMPLETION_BYTES: Word = 4096;

/// The provider stores result words before releasing the matching ticket.
/// The owner may reuse its output window only after acquiring that ticket.
#[repr(C)]
pub struct FileReadCompletion {
    pub status: core::sync::atomic::AtomicUsize,
    pub bytes: core::sync::atomic::AtomicUsize,
    pub ticket: core::sync::atomic::AtomicUsize,
}

pub const VFS_RESPONSE_READ_CHANNEL_PENDING: Word = 0x9130_0001;
pub const VFS_READ_CHANNEL_NOTIFICATION: Word = 1 << 16;
/// Transport window bounds, not a guest file-size or memory-allocation limit.
pub const VFS_READ_CHANNEL_MIN_BYTES: Word = 4096;
pub const VFS_READ_CHANNEL_MAX_BYTES: Word = 4 * 1024 * 1024;
pub const SYNC_RANGE_WAIT_BEFORE: Word = 1;
pub const SYNC_RANGE_WRITE: Word = 2;
pub const SYNC_RANGE_WAIT_AFTER: Word = 4;
pub const SYNC_RANGE_FLAGS: Word = SYNC_RANGE_WAIT_BEFORE | SYNC_RANGE_WRITE | SYNC_RANGE_WAIT_AFTER;
pub const VFS_ALLOCATE_KEEP_SIZE: Word = 1;
pub const VFS_RESPONSE_NO_SPACE: Word = 0x9128_0001;
pub const VFS_RESPONSE_FILE_TOO_LARGE: Word = 0x9128_0002;
pub const VFS_CURSOR_SEEK_SET: Word = 0;
pub const VFS_CURSOR_SEEK_CUR: Word = 1;
pub const VFS_CURSOR_SEEK_END: Word = 2;
pub const VFS_OPEN_GRANT_TYPE_BITS: u32 = 8;
pub const VFS_OPEN_GRANT_TYPE_MASK: Word = 0xff;
pub const VFS_OPEN_CURSOR_TYPE_FLAG: Word = 0x80;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FilesystemStats {
    pub kind: u64,
    pub block_size: u64,
    pub blocks: u64,
    pub free_blocks: u64,
    pub available_blocks: u64,
    pub files: u64,
    pub free_files: u64,
    pub fsid: u64,
    pub name_max: u64,
    pub flags: u64,
}
/// The operation conflicts with a live page lease, e.g. shrinking the file
/// or growing into a mapped EOF page. Callers may unmap and retry.
pub const VFS_RESPONSE_MAPPING_BUSY: Word = 0x9118_0001;
/// File page or lease metadata could not be reserved.
pub const VFS_RESPONSE_NO_MEMORY: Word = 0x9118_0002;
pub const VFS_PATH_RESPONSE_ERROR: Word = 0x9116_0001;
pub const VFS_PATH_RESOLVE: Word = 1;
pub const VFS_PATH_SYMLINK: Word = 2;
pub const VFS_PATH_READLINK: Word = 3;
pub const VFS_PATH_STAT: Word = 4;
/// target contains one little-endian Word of permission/special mode bits.
/// FOLLOW_FINAL selects whether the final symlink is dereferenced.
/// For both owner operations the low 32 bits contain uid and the high
/// 32 bits contain gid. Each all-ones field preserves the existing ID.
pub const VFS_PATH_CHOWN: Word = 8;
pub const VFS_PATH_CHMOD: Word = 5;
/// Best-effort read-only open during rooted resolution. target is one Word of
/// VFS_OPEN_DIRECTORY (or zero); other open flags are not accepted. Output is
/// PathOpenResult followed by the canonical path. A NONE descriptor means no
/// handle was acquired and the caller may use its original open path instead.
/// VFS returns an owned handle; POSIX translates it to an owned directory/file FD.
pub const VFS_PATH_OPEN_READONLY: Word = 6;
/// Resolve the caller-owned handle in directory, confined to the supplied
/// root. Input path must be ".". Output is a path, never a handle or grant.
pub const VFS_PATH_HANDLE_NAME: Word = 7;
/// Exclusive creation never follows an existing final link. The target is
/// one little-endian word (mode and open status). A successful file request
/// returns the newly owned handle and its type directly in the reply.
pub const VFS_PATH_CREATE_FILE: Word = 9;
pub const VFS_PATH_MKDIR: Word = 10;
/// Open a canonical regular file for both reading and writing. The target
/// carries PathCreate status and mode. ALLOW_MISSING permits creation.
/// A final symlink is rejected, including after a concurrent rename.
pub const VFS_PATH_OPEN_RDWR: Word = 11;
/// Remove exactly the final entry under the given root. Never follow a
/// terminal link or accept a dot component as the name to remove.
pub const VFS_PATH_UNLINK: Word = 12;
pub const VFS_PATH_RMDIR: Word = 13;
/// Both names are absolute within the same root. The target field holds the
/// new name. Neither final component is followed.
pub const VFS_PATH_RENAME: Word = 14;
/// As above, but the destination must be absent in the mutation dispatch.
pub const VFS_PATH_RENAME_NOREPLACE: Word = 15;
/// Create a hard link at an absent target under the same root. FOLLOW_FINAL
/// applies only to the source. The destination is never followed.
pub const VFS_PATH_LINK: Word = 16;
/// The same atomic open/create/truncate transaction as OPEN_RDWR, with
/// write permission on the leaf. No read grant may accompany the reply.
pub const VFS_PATH_OPEN_WRONLY: Word = 17;
/// A read-only description with create or truncate side effects. Existing
/// files require read access, plus write access for truncation only.
pub const VFS_PATH_OPEN_RDONLY: Word = 18;
/// A supervisor loads an image for the supplied filesystem IDs. Check
/// execute permission on the inode that supplies the bytes. The resulting
/// read-only description is private to the loader, never a guest read fd.
pub const VFS_PATH_OPEN_EXECUTABLE: Word = 19;
/// Exclusively create a UNIX socket node under the caller's root and pin
/// its identity until close. The reply words are the pin handle and the
/// new inode number. Only the nine permission bits are accepted.
pub const VFS_PATH_CREATE_SOCKET: Word = 20;
pub const VFS_PATH_TRUNCATE: Word = 32;
pub const VFS_PATH_OPEN_NONE: Word = Word::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PathCreate {
    pub mode: u16,
    pub writable: bool,
    pub append: bool,
    pub nonblocking: bool,
    pub sync: bool,
}

impl PathCreate {
    /// Access required on an existing regular file, independent of the
    /// permissions of the resulting description. Exclusive creates have
    /// no existing leaf and use the parent directory's permissions.
    pub fn existing_access(operation: Word, flags: Word) -> Option<u16> {
        match operation {
            VFS_PATH_OPEN_EXECUTABLE => Some(1),
            VFS_PATH_OPEN_RDWR => Some(6),
            VFS_PATH_OPEN_WRONLY => Some(2),
            VFS_PATH_OPEN_RDONLY => Some(if flags & VFS_PATH_TRUNCATE != 0 { 6 } else { 4 }),
            _ => None,
        }
    }

    pub fn opens_file(operation: Word) -> bool {
        matches!(operation, VFS_PATH_CREATE_FILE | VFS_PATH_CREATE_SOCKET)
            || Self::existing_access(operation, 0).is_some()
    }

    /// Validate before forwarding and again at the filesystem. A malformed
    /// request must never turn an exclusive create into a truncating open.
    pub fn from_request(operation: Word, flags: Word, bits: Word) -> Option<Self> {
        let flags = flags & !VFS_PATH_WITH_CREDENTIALS;
        let options = Self::decode(bits, operation == VFS_PATH_MKDIR)?;
        match operation {
            VFS_PATH_OPEN_EXECUTABLE if flags == VFS_PATH_FOLLOW_FINAL && bits == 0 => Some(options),
            VFS_PATH_MKDIR | VFS_PATH_CREATE_FILE if flags == 0 => Some(options),
            VFS_PATH_CREATE_SOCKET if flags == 0 && bits <= 0o777 => Some(options),
            VFS_PATH_OPEN_RDONLY if !options.writable && flags != 0
                && flags & !(VFS_PATH_ALLOW_MISSING | VFS_PATH_TRUNCATE) == 0 => Some(options),
            VFS_PATH_OPEN_RDWR | VFS_PATH_OPEN_WRONLY if options.writable
                && flags & !(VFS_PATH_ALLOW_MISSING | VFS_PATH_TRUNCATE) == 0 => Some(options),
            _ => None,
        }
    }

    pub fn encode(self) -> Word {
        (self.mode & 0o7777) as Word
            | ((self.writable as Word) << 12)
            | ((self.append as Word) << 13)
            | ((self.nonblocking as Word) << 14)
            | ((self.sync as Word) << 15)
    }

    pub fn decode(bits: Word, directory: bool) -> Option<Self> {
        let maximum = if directory { 0o7777 } else { u16::MAX as Word };
        (bits <= maximum).then_some(Self {
            mode: (bits & 0o7777) as u16,
            writable: bits & (1 << 12) != 0,
            append: bits & (1 << 13) != 0,
            nonblocking: bits & (1 << 14) != 0,
            sync: bits & (1 << 15) != 0,
        })
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PathOpenResult {
    pub descriptor: Word,
}

/// Optional output of OPEN_EXECUTABLE. The handle and file kind still
/// travel in the reply words. With zero output bytes no stat is requested.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PathImageStat {
    /// The low 32 bits hold the inode. A zero version disables immutable reuse.
    pub identity: Word,
    pub size: Word,
    /// Mode and ownership from the same open as the versioned image.
    pub mode: Word,
    pub owner: PathCredentials,
}

impl PathImageStat {
    pub fn requested(request: &PathRequest) -> bool {
        request.operation == VFS_PATH_OPEN_EXECUTABLE
            && request.output_bytes == core::mem::size_of::<Self>()
    }

    pub fn valid(self) -> bool {
        self.identity as u32 != 0 && self.size <= u32::MAX as Word
    }
}

pub const VFS_PATH_FOLLOW_FINAL: Word = 1;
pub const VFS_PATH_ALLOW_MISSING: Word = 2;
/// RESOLVE output starts with PathMetadata, followed by the canonical path.
/// detail0 counts the entire output, detail1 retains the resolved file type.
/// An allowed missing final component has zeroed metadata (inode == 0).
/// Without this flag RESOLVE retains its original path-only reply format.
pub const VFS_PATH_WITH_METADATA: Word = 4;
/// With WITH_METADATA, return PathStat instead of the legacy PathMetadata.
pub const VFS_PATH_WITH_ATTRIBUTES: Word = 8;
pub const VFS_PATH_DIRECTORY_ROOT: Word = Word::MAX;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PathMetadata {
    pub inode: Word,
    pub size: Word,
    pub mode: Word,
    pub file_type: Word,
    pub links_count: Word,
}

/// Extra inode fields, in the same snapshot as the packed stat reply.
/// Times are signed seconds since the Unix epoch. Blocks count 512-byte
/// sectors, including allocation metadata, independently of the logical size.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatAttributes {
    pub inode: u32,
    pub block_size: u32,
    pub uid: u32,
    pub gid: u32,
    pub atime: i32,
    pub mtime: i32,
    pub ctime: i32,
    pub blocks: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PathStat {
    pub metadata: PathMetadata,
    pub attributes: StatAttributes,
}

const _: () = assert!(core::mem::size_of::<PathStat>() == 5 * core::mem::size_of::<Word>() + 32);

/// Word-aligned shared-buffer descriptor for namespace-rooted path operations.
/// POSIX uses a directory FD; VFS uses an owned directory handle in the same field.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PathRequest {
    pub operation: Word,
    pub directory: Word,
    pub root_offset: Word,
    pub root_bytes: Word,
    pub path_offset: Word,
    pub path_bytes: Word,
    pub target_offset: Word,
    pub target_bytes: Word,
    pub output_offset: Word,
    pub output_bytes: Word,
    pub flags: Word,
}

/// The caller can restrict a rooted request to these filesystem IDs.
/// The extension immediately follows PathRequest in the same input window.
/// Legacy requests retain the original size and their existing authority.
pub const VFS_PATH_WITH_CREDENTIALS: Word = 16;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PathCredentials {
    pub uid: u32,
    pub gid: u32,
}

impl PathCredentials {
    pub const fn pack(self) -> Word {
        self.uid as Word | ((self.gid as Word) << 32)
    }

    pub const fn unpack(ids: Word) -> Self {
        Self { uid: ids as u32, gid: (ids >> 32) as u32 }
    }

    pub fn offset(descriptor: Word, bytes: Word) -> Option<Word> {
        let offset = descriptor.checked_add(core::mem::size_of::<PathRequest>())?;
        (offset.checked_add(core::mem::size_of::<Self>())? <= bytes).then_some(offset)
    }

    pub fn allows(self, mode: u16, owner: u32, group: u32, requested: u16) -> bool {
        allows_access(mode.into(), requested.into(), self.uid as Word, owner as Word, self.gid == group)
    }
}

/// A query is not an open grant. The owner class takes precedence over
/// group and other bits, even when the latter would permit the operation.
pub fn allows_access(
    bits: Word, requested: Word, uid: Word, owner: Word, in_group: bool,
) -> bool {
    if uid == 0 {
        // A regular file still needs at least one execute bit.
        return requested & 1 == 0 || bits & 0o170000 != 0o100000 || bits & 0o111 != 0;
    }
    let shift = if uid == owner { 6 } else if in_group { 3 } else { 0 };
    ((bits >> shift) & requested) == requested
}

pub const VFS_PATH_ERROR_INVALID: Word = 1;
pub const VFS_PATH_ERROR_MISSING: Word = 2;
pub const VFS_PATH_ERROR_NOT_DIRECTORY: Word = 3;
pub const VFS_PATH_ERROR_LOOP: Word = 4;
pub const VFS_PATH_ERROR_TOO_LONG: Word = 5;
pub const VFS_PATH_ERROR_EXISTS: Word = 6;
pub const VFS_PATH_ERROR_IO: Word = 7;
pub const VFS_PATH_ERROR_NO_SPACE: Word = 8;
pub const VFS_PATH_ERROR_READ_ONLY: Word = 9;
pub const VFS_PATH_ERROR_UNSUPPORTED: Word = 10;
pub const VFS_PATH_ERROR_ACCESS: Word = 11;
pub const VFS_PATH_ERROR_FD_LIMIT: Word = 12;
pub const VFS_PATH_ERROR_IS_DIRECTORY: Word = 13;
pub const VFS_PATH_ERROR_NOT_EMPTY: Word = 14;
pub const VFS_PATH_ERROR_PERMISSION: Word = 15;

pub const VFS_CONTROL_ATTACH_SHARED_MEMORY: Word = 1;
pub const VFS_CONTROL_ATTACH_DELEGATED_SHARED_MEMORY: Word = 2;
/// Read-only snapshot in the caller's attached shared memory, at offset zero.
/// Reply detail0 is the StorageStatus size. Does not retry failed writes.
pub const VFS_CONTROL_STORAGE_STATUS: Word = 3;
/// Read-only query. The first reply word after status contains optional operations.
pub const VFS_CONTROL_FEATURES: Word = 4;
pub const VFS_FEATURE_APPEND: Word = 1;
pub const VFS_FEATURE_READ_STREAM: Word = 1 << 1;
/// The client can request an extra page following the primary window.
/// Its first aligned word is a VFS-published metadata revision. Zero
/// disables reuse. Both the request and reply size exclude the page.
pub const VFS_FEATURE_METADATA_REVISION: Word = 1 << 2;
/// OPEN_READONLY accepts WITH_METADATA | WITH_ATTRIBUTES. Its output then
/// starts with a PathStat before the usual PathOpenResult and canonical
/// path. The byte count includes the prefix. Only an acquired descriptor
/// has valid attributes. Existing clients receive the original layout.
pub const VFS_FEATURE_OPEN_STAT: Word = 1 << 3;
/// The second aligned word of the tracked trailer is a per-client read
/// revision. A nonzero second result of READ, READ_DELEGATED or READ_STREAM
/// permits reuse of the returned bytes while this word still matches.
/// Zero always declines. The word is separate from the metadata revision.
pub const VFS_FEATURE_READ_REVISION: Word = 1 << 4;
/// Limit speculative reads to a small part of the ordinary control buffer.
pub const VFS_READ_AHEAD_BYTES: Word = 16 * 1024;
pub const VFS_CONTROL_ATTACH_TRACKED_MEMORY: Word = 5;
pub const VFS_METADATA_PAGE: Word = 4096;

pub const VFS_STORAGE_FROZEN: Word = 1 << 0;
pub const VFS_STORAGE_WRITEBACK_FAILED: Word = 1 << 1;
pub const VFS_STORAGE_WRITE_DATA: Word = 1;
pub const VFS_STORAGE_FLUSH_DATA: Word = 2;
pub const VFS_STORAGE_WRITE_METADATA: Word = 3;
pub const VFS_STORAGE_FLUSH_METADATA: Word = 4;

/// First failed writeback operation, retained until remount. Status uses
/// OS_RESPONSE values; block/count are filesystem blocks and zero for FLUSH.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageStatus {
    pub flags: Word,
    pub operation: Word,
    pub block: Word,
    pub blocks: Word,
    pub status: Word,
    pub dirty_blocks: Word,
}

pub const VFS_DEFAULT_SHM_BYTES: Word = 0x4000;
pub const VFS_DELEGATE_ID_SHIFT: Word = 32;
pub const VFS_DELEGATE_VALUE_MASK: Word = 0xffff_ffff;
pub const VFS_OPEN_CREATE: Word = 1 << 0;
pub const VFS_OPEN_WRITABLE: Word = 1 << 3;
pub const VFS_OPEN_TRUNCATE: Word = 1 << 1;
pub const VFS_OPEN_DIRECTORY: Word = 1 << 2;
/// Creation-mode argument: zero preserves the native client's default mode.
pub const VFS_MODE_PRESENT: Word = 1 << 16;
pub const VFS_OPEN_HANDLE_MASK: Word = 0xffff_ffff;
pub const VFS_OPEN_INODE_SHIFT: Word = 32;
pub const VFS_FILE_TYPE_UNKNOWN: Word = 0;
pub const VFS_FILE_TYPE_REGULAR: Word = 1;
pub const VFS_FILE_TYPE_DIRECTORY: Word = 2;
pub const VFS_FILE_TYPE_SOCKET: Word = 3;
pub const VFS_FILE_TYPE_SYMLINK: Word = 4;

pub const VFS_DIRECTORY_ENTRY_NAME_BYTES: usize = 256;
pub const VFS_DIRECTORY_ENTRY_RECORD_BYTES: usize = 32 + VFS_DIRECTORY_ENTRY_NAME_BYTES;
pub const VFS_DIRECTORY_ENTRY_INODE_OFFSET: usize = 0;
pub const VFS_DIRECTORY_ENTRY_TYPE_OFFSET: usize = 8;
pub const VFS_DIRECTORY_ENTRY_NAME_LEN_OFFSET: usize = 16;
pub const VFS_DIRECTORY_ENTRY_RECORD_LEN_OFFSET: usize = 24;
pub const VFS_DIRECTORY_ENTRY_NAME_OFFSET: usize = 32;

pub const VFS_STAT_TYPE_SHIFT: Word = 56;
/// STAT arg2 / FSTAT arg1: detail0 contains (mode << 32) | inode.
pub const VFS_STAT_INCLUDE_MODE: Word = 1;
/// FSTAT only: high 32 inode bits contain a non-repeating content token instead
/// of mode/link count. Exclusive with MODE and LINKS; zero means uncacheable.
/// Tokens are scoped to this VFS instance.
pub const VFS_STAT_INCLUDE_VERSION: Word = 2;
/// With INCLUDE_VERSION, check that the same open inode is a regular file
/// with an execute bit before returning its cache identity to the loader.
pub const VFS_STAT_REQUIRE_EXECUTABLE: Word = 16;
/// STAT/FSTAT: detail0 bits 48..64 contain the persisted hard-link count.
/// May be combined with INCLUDE_MODE (mode remains in bits 32..48).
pub const VFS_STAT_INCLUDE_LINKS: Word = 4;
/// FSTAT also writes StatAttributes at offset zero of the caller's session
/// (FSTAT_GRANTED uses its delegated window). Other requests keep their layout.
pub const VFS_STAT_INCLUDE_ATTRIBUTES: Word = 8;
pub const VFS_STAT_SIZE_MASK: Word = 0x00ff_ffff_ffff_ffff;
