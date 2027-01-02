#![no_std]
#![no_main]

extern crate alloc;
mod block_cache;
mod file_cursor;
mod dentry_cache;
mod writeback;

mod data_io;
use data_io::*;
mod data_run;
use data_run::{get_data_block, get_data_run, get_read_data_run};
mod sector_count;
use sector_count::data_sectors;
mod inode_write;
use inode_write::{write_inode, write_inode_accounted};
mod inode_read;
use inode_read::read_inode;

mod block_io;
use block_io::*;

mod async_read;
mod block_allocation;
mod allocation_run;
mod fallocate;
use block_allocation::*;
mod bitmap_search;
use bitmap_search::alloc_block_bit;
mod block_bitmap;
use block_bitmap::{alloc_block, alloc_metadata_block, free_block};
mod bitmap_alloc;
use bitmap_alloc::alloc_bitmap_bit;

mod file_io;
use file_io::*;
mod read_grants;
mod sessions;
mod metadata_revision;
mod handle_slots;
mod flock;
mod read_channels;
mod directory;
use directory::{parse_directory_entry, read_directory};
mod directory_lookup;
mod name_compare;
use name_compare::bytes_eq;
use directory_lookup::lookup_in_directory;
mod directory_parent;
mod directory_accounting;
mod canonical_path;
mod resolved_path;
mod namespace;
mod path_input;
mod link_target;
mod readonly_open;
mod rooted_access;
mod path_walk;
mod truncate;
mod mapped_pages;
mod file_versions;
mod inode_cache;
mod watch;
mod groups;
use groups::adjust_free_count;

use alloc::vec::Vec;
use core::cmp::min;
use core::ptr;
use nanami_runtime::ipc::{ServiceEvent, ServiceRequest};
use nanami_runtime::{self, RequestError, Word};

mod block_connection;
use block_connection::connect_block_device;

const SLOT_SERVICE_PORT: Word = 20;
const SLOT_BLOCK_DEVICE: Word = 23;
const SLOT_TIMER_SERVICE: Word = 24;
// Ask the provider for its default; geometry validation and every transfer
// use the returned capacity, including negotiated SuperSpeed USB windows.
const BLOCK_SHM_BYTES: Word = 0;
const BLOCK_READ_RETRY_LIMIT: usize = 4;
const MAX_SESSIONS: usize = 16;
const MAX_DELEGATED_SESSIONS: usize = 16;
const MAX_HANDLES: usize = 131_072;
const EXT2_MAGIC: u16 = 0xef53;
const EXT2_SUPERBLOCK_OFFSET: usize = 1024;
const EXT2_ROOT_INODE: u32 = 2;
const EXT2_GOOD_OLD_FIRST_INO: usize = 11;
const EXT2_S_IFDIR: u16 = 0x4000;
const EXT2_S_IFREG: u16 = 0x8000;
const EXT2_S_IFMT: u16 = 0xf000;
const EXT2_S_IFSOCK: u16 = 0xc000;
const EXT2_S_IFLNK: u16 = 0xa000;
const EXT2_FT_SYMLINK: u8 = 7;
const EXT2_NAME_LEN_MAX: usize = 255;
const EXT2_MAX_DIRECT_BLOCKS: usize = 12;
const EXT2_SINGLE_INDIRECT_INDEX: usize = 12;
const EXT2_DOUBLE_INDIRECT_INDEX: usize = 13;
const EXT2_INODE_BLOCK_POINTERS: usize = 15;
// Larger transfers are optional. They must not raise the mandatory cache
// footprint, inode prefetch or the writeback growth increment.
const EXT2_MAX_TRANSFER_BYTES: usize = 4 * 1024 * 1024;
// Payload budget, independent of filesystem block size; allocated on the heap.
const EXT2_BLOCK_CACHE_BUDGET: usize = 1024 * 1024;
// Optional cache space shared by short reads and ordered writeback.
// Allocate once after discovering the filesystem block size.
const EXT2_SHORT_READ_BYTES: usize = 8 * 1024 * 1024;
// Optional headroom for clean blocks after writeback. Keep the original
// writeback limit and fall back to the smaller cache on allocation failure.
const EXT2_CLEAN_READ_BYTES: usize = 6 * 1024 * 1024;
// Optional, retained in 8-MiB increments only on dirty pressure. Never
// change the DMA window, periodic deadline, or explicit sync ordering.
const EXT2_WRITEBACK_RESERVE: usize = 32 * 1024 * 1024;
const EXT2_INODE_CACHE_ENTRIES: usize = 64;
// Compact names permit four times the previous short-name working set with
// less than 24KiB additional metadata. Keep block I/O/cache and heap limits.
const EXT2_DENTRY_CACHE_ENTRIES: usize = 512;
const EXT2_FT_REG_FILE: u8 = 1;
const EXT2_FT_DIR: u8 = 2;
const EXT2_FT_SOCK: u8 = 6;

#[derive(Clone, Copy)]
struct ClientSession {
    active: bool,
    pid: Word,
    shm_local: Word,
    shm_size: Word,
}

impl ClientSession {
    const EMPTY: Self = Self {
        active: false,
        pid: 0,
        shm_local: 0,
        shm_size: 0,
    };
}

#[derive(Clone, Copy)]
struct DelegatedSession {
    active: bool,
    owner_pid: Word,
    peer_pid: Word,
    shm_local: Word,
    shm_size: Word,
    peer_vaddr: Word,
}

impl DelegatedSession {
    const EMPTY: Self = Self {
        active: false,
        owner_pid: 0,
        peer_pid: 0,
        shm_local: 0,
        shm_size: 0,
        peer_vaddr: 0,
    };
}

#[derive(Clone, Copy)]
struct FileHandle {
    active: bool,
    // A frozen filesystem must not reclaim an unlinked inode on close.
    close_pending: bool,
    may_be_unlinked: bool,
    owner_pid: Word,
    open_generation: Word,
    inode: u32,
    size: u32,
    mode: u16,
    read_grant: read_grants::Grant,
    /// Present only for a negotiated cursor open; never a per-client mirror.
    cursor: Option<Word>,
    sequential_reads: u8,
    /// Prediction for explicit-offset streams. POSIX owns the actual position.
    stream_end: u32,
}

impl FileHandle {
    const EMPTY: Self = Self {
        active: false,
        close_pending: false,
        may_be_unlinked: false,
        owner_pid: 0,
        open_generation: 0,
        inode: 0,
        size: 0,
        mode: 0,
        read_grant: read_grants::Grant::EMPTY,
        cursor: None, sequential_reads: 0, stream_end: 0,
    };
}

#[derive(Clone, Copy)]
struct Ext2Superblock {
    inodes_count: u32,
    first_data_block: u32,
    blocks_per_group: u32,
    inodes_per_group: u32,
    inode_size: usize,
}

#[derive(Clone, Copy)]
struct Ext2GroupDescriptor {
    block_bitmap_block: u32,
    inode_bitmap_block: u32,
    inode_table_block: u32,
    block_count: u32,
}

#[derive(Clone, Copy)]
struct Ext2Inode {
    uid: u32,
    gid: u32,
    atime: i32,
    mtime: i32,
    ctime: i32,
    mode: u16,
    size: u32,
    links_count: u16,
    sectors: u32,
    block: [u32; EXT2_INODE_BLOCK_POINTERS],
}

impl Ext2Inode {
    fn attributes(self, inode: u32, block_size: usize) -> nanami_client::vfs::StatAttributes {
        nanami_client::vfs::StatAttributes {
            inode, block_size: block_size as u32,
            uid: self.uid, gid: self.gid,
            atime: self.atime, mtime: self.mtime, ctime: self.ctime,
            blocks: self.sectors,
        }
    }
}

#[derive(Clone, Copy)]
struct Ext2DirectoryEntry {
    inode: u32,
    record_len: usize,
    name_len: usize,
    file_type: u8,
    name_ptr: *const u8,
}

#[derive(Clone, Copy)]
struct CachedInode {
    valid: bool,
    previous_in_bucket: u8,
    next_in_bucket: u8,
    inode_no: u32,
    inode: Ext2Inode,
}

// The bucket links must use the padding already present after valid/inode_no.
const _: () = assert!(core::mem::size_of::<CachedInode>()
    == core::mem::size_of::<Ext2Inode>() + 2 * core::mem::size_of::<u32>());

impl CachedInode {
    const EMPTY: Self = Self {
        valid: false,
        previous_in_bucket: 0,
        next_in_bucket: 0,
        inode_no: 0,
        inode: Ext2Inode {
            uid: 0, gid: 0, atime: 0, mtime: 0, ctime: 0,
            mode: 0,
            size: 0,
            links_count: 0,
            sectors: 0,
            block: [0; EXT2_INODE_BLOCK_POINTERS],
        },
    };
}

struct Ext2Runtime {
    read_channels: read_channels::Channels,
    async_read: async_read::Reads,
    watches: watch::State,
    flocks: flock::Locks,
    block_port: Word,
    block_shm: Word,
    read_view: Word,
    block_shm_size: Word,
    block_size: usize,
    device_blocks_per_block: usize,
    block_count: usize,
    superblock: Ext2Superblock,
    groups: Vec<Ext2GroupDescriptor>,
    group_count: usize,
    sessions: [ClientSession; MAX_SESSIONS],
    metadata: metadata_revision::Publisher<MAX_SESSIONS>,
    delegated_sessions: [DelegatedSession; MAX_DELEGATED_SESSIONS],
    handles: alloc::vec::Vec<FileHandle>,
    handle_slots: handle_slots::Slots,
    next_read_grant: Word,
    next_open_generation: Word,
    block_cache: block_cache::BlockCache,
    writeback: writeback::Writeback,
    frozen_by: Option<Word>,
    inode_cache: inode_cache::Cache,
    dentry_cache: dentry_cache::Cache,
    directory_cursors: directory::Cursors,
    root_path: canonical_path::RootCache,
    resolved_paths: resolved_path::Cache,
    mapped_pages: mapped_pages::Pages,
    file_versions: file_versions::Versions,
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    nanami_runtime::print!("[ext2-server] panic\n");
    loop {}
}

fn nanami_main() -> nanami_runtime::NanamiResult {
    nanami_runtime::print!("[ext2-server] bootstrap\n");
    let (block_port, timer_port) = connect_block_device()
        .map_err(|e| log_error("[ext2-server] block-device unavailable: ", e))?;
    let (block_shm, block_shm_size) =
        nanami_client::block::block_device_attach_dma_read_memory(block_port, BLOCK_SHM_BYTES)
            .map_err(|e| log_error("[ext2-server] block shm attach failed: ", e))?;
    let (block_size, block_count) = nanami_client::block::block_device_info(block_port)
        .map_err(|e| log_error("[ext2-server] block info failed: ", e))?;
    if block_size < 512 || !block_size.is_power_of_two()
        || block_size > block_shm_size.min(EXT2_BLOCK_CACHE_BUDGET)
        || block_shm_size > EXT2_MAX_TRANSFER_BYTES
    {
        return Err(log_error(
            "[ext2-server] invalid block geometry: ",
            RequestError::Protocol,
        ));
    }

    // Mount using the baseline scratch budget. Grow the backup only once
    // the filesystem block size and the remaining heap are known.
    let offered = block_shm_size;
    let block_shm_size = offered.min(EXT2_BLOCK_CACHE_BUDGET);
    let mut runtime = Ext2Runtime {
        read_channels: read_channels::Channels::new(),
        async_read: async_read::Reads::new(),
        block_port,
        block_shm,
        read_view: 0,
        block_shm_size,
        block_size: block_size as usize,
        device_blocks_per_block: 1,
        block_count: block_count as usize,
        superblock: Ext2Superblock {
            inodes_count: 0,
            first_data_block: 0,
            blocks_per_group: 0,
            inodes_per_group: 0,
            inode_size: 0,
        },
        groups: Vec::new(),
        group_count: 0,
        sessions: [ClientSession::EMPTY; MAX_SESSIONS],
        metadata: metadata_revision::Publisher::new(),
        delegated_sessions: [DelegatedSession::EMPTY; MAX_DELEGATED_SESSIONS],
        handles: alloc::vec![FileHandle::EMPTY],
        handle_slots: handle_slots::Slots::new(),
        next_read_grant: 1,
        next_open_generation: 1,
        block_cache: block_cache::BlockCache::new(
            block_size,
            EXT2_BLOCK_CACHE_BUDGET,
            block_shm_size,
        ),
        writeback: writeback::Writeback::new(timer_port),
        frozen_by: None,
        inode_cache: inode_cache::Cache::new(),
        dentry_cache: dentry_cache::Cache::new(),
        directory_cursors: directory::Cursors::new(),
        root_path: canonical_path::RootCache::new(),
        resolved_paths: resolved_path::Cache::new(),
        mapped_pages: mapped_pages::Pages::new(),
        file_versions: file_versions::Versions::new(),
        watches: watch::State::new(),
        flocks: flock::Locks::new(),
    };
    mount_ext2(&mut runtime).map_err(|e| log_error("[ext2-server] mount failed: ", e))?;
    runtime.block_shm_size = runtime.block_cache.reserve_transfer(offered);
    runtime.read_view = block_io::open_read_view(block_port, block_shm, runtime.block_shm_size);
    writeback::initialize(&mut runtime)
        .map_err(|e| log_error("[ext2-server] writeback init failed: ", e))?;

    async_read::configure(&mut runtime);
    nanami_client::registry::register_vfs_service()
        .map_err(|e| log_error("[ext2-server] register failed: ", e))?;
    nanami_runtime::print!("[ext2-server] service registered: vfs-service\n");

    let service_port = nanami_runtime::ipc::process_slot_descriptor(SLOT_SERVICE_PORT);
    let mut pending = (nanami_runtime::OS_RESPONSE_OK, 0, 0);
    let mut has_reply = false;
    let mut request_sequence = 0usize;
    let mut trace_reply = None;
    nanami_runtime::diagnostics::clock_info("vfs");
    loop {
        let event = if has_reply {
            has_reply = false;
            if option_env!("NANAMI_BOOT_IO_TRACE") == Some("1") {
                nanami_runtime::println!(
                    "[vfs.trace] reply-receive seq={} status={:#x}",
                    request_sequence,
                    pending.0
                );
            }
            match nanami_runtime::ipc::service_reply_receive_event(
                service_port,
                pending.0,
                pending.1,
                pending.2,
            ) {
                Ok(event) => event,
                Err(e) => {
                    log_request_error("[ext2-server] reply_receive failed: ", e);
                    continue;
                }
            }
        } else {
            match nanami_runtime::ipc::service_receive_event(service_port) {
                Ok(event) => event,
                Err(e) => return Err(log_error("[ext2-server] receive failed: ", e)),
            }
        };

        // Report a captured handler span only after sending its reply. Combined
        // Reply-Receive duration includes idle time and must NOT be called IPC latency.
        if let Some((before, after, bytes, error)) = trace_reply.take() {
            nanami_runtime::diagnostics::rpc(
                nanami_runtime::diagnostics::RpcStage::VfsServe,
                before,
                after,
                bytes,
                error,
            );
        }
        runtime.metadata.begin_event();
        match event {
            ServiceEvent::Request(request) => {
                let trace_before = nanami_runtime::diagnostics::stamp();
                if option_env!("NANAMI_BOOT_IO_TRACE") == Some("1") {
                    request_sequence = request_sequence.wrapping_add(1);
                    nanami_runtime::println!(
                        "[vfs.trace] request seq={} pid={} code={:#x} arg0={:#x} arg1={:#x}",
                        request_sequence,
                        request.identifier,
                        request.code,
                        request.arg0,
                        request.arg1
                    );
                }
                pending = handle_request(request, &mut runtime);
                if option_env!("NANAMI_BOOT_IO_TRACE") == Some("1") {
                    nanami_runtime::println!(
                        "[vfs.trace] handled seq={} status={:#x}",
                        request_sequence,
                        pending.0
                    );
                }
                if let Err(error) = writeback::after_request(&mut runtime) {
                    // The read protocol reply establishes window ownership.
                    // A separate writeback failure must preserve that reply.
                    if read_channels::handles(request.code) || async_read::handles(request.code) {
                        log_request_error("[ext2-server] writeback after read request: ", error);
                    } else {
                        pending = (map_request_error_to_status(error), 0, 0);
                    }
                }
                if nanami_runtime::diagnostics::ENABLED {
                    trace_reply = Some((
                        trace_before,
                        nanami_runtime::diagnostics::stamp(),
                        if matches!(
                            request.code,
                            nanami_client::vfs::VFS_REQUEST_READ
                                | nanami_client::vfs::VFS_REQUEST_READ_DELEGATED
                                | nanami_client::vfs::VFS_REQUEST_READ_STREAM
                                | nanami_client::vfs::VFS_REQUEST_READ_VERSIONED
                        ) {
                            pending.1
                        } else {
                            0
                        },
                        pending.0 != nanami_runtime::OS_RESPONSE_OK,
                    ));
                }
                has_reply = true;
            }
            ServiceEvent::Notification { identifier, .. } => {
                if identifier & nanami_client::vfs::VFS_CACHED_READ_WORK != 0 {
                    async_read::cached::process(&mut runtime);
                }
                if identifier & nanami_client::block::BLOCK_DEVICE_READ_NOTIFICATION != 0 {
                    async_read::completed(&mut runtime);
                }
                if identifier & nanami_client::timer::TIMER_NOTIFICATION_IDENTIFIER_BIT != 0 {
                    runtime.writeback.armed = false;
                    let result = if async_read::async_writeback() {
                        async_read::periodic_writeback(&mut runtime)
                    } else {
                        flush_blocks(&mut runtime)
                    };
                    if let Err(error) = result {
                        log_request_error("[ext2-server] writeback failed (writes disabled): ", error);
                    }
                }
            }
            ServiceEvent::Fault {
                identifier, reason, ..
            } => {
                nanami_runtime::print!("[ext2-server] fault id={}", identifier);
                nanami_runtime::print!(" reason={:#x}\n", reason);
            }
        }
    }
}

fn handle_sync_range(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    if find_session(runtime, request.identifier).is_none() {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    let Some(handle) = runtime.handles.get(request.arg0)
        .filter(|handle| handle.active && handle.owner_pid == request.identifier)
    else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    let inode_no = handle.inode;
    let result = read_inode(runtime, inode_no).and_then(|inode| {
        if inode.mode & EXT2_S_IFMT != EXT2_S_IFREG {
            return Err(RequestError::InvalidArgument);
        }
        use nanami_client::vfs::{SYNC_RANGE_FLAGS, SYNC_RANGE_WRITE};
        if request.arg3 & !SYNC_RANGE_FLAGS != 0 { return Err(RequestError::InvalidArgument); }
        if request.arg3 & SYNC_RANGE_WRITE != 0 && request.arg1 < inode.size as Word {
            let end = if request.arg2 == 0 { inode.size as Word } else {
                request.arg1.checked_add(request.arg2).ok_or(RequestError::InvalidArgument)?
            };
            mapped_pages::submit(runtime, Some(inode_no), request.arg1, end)?;
        }
        data_io::sync_range(runtime, &inode, request.arg1, request.arg2, request.arg3)
    });
    match result {
        Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(error) => (map_request_error_to_status(error), 0, 0),
    }
}

fn handle_request(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    if let Some(reply) = async_read::file_request(runtime, request) {
        return reply;
    }
    if read_channels::handles(request.code) {
        return read_channels::handle(request, runtime);
    }
    if matches!(request.code, nanami_client::vfs::watch::ATTACH
        | nanami_client::vfs::watch::ADD | nanami_client::vfs::watch::REMOVE)
    {
        return watch::handle(runtime, request);
    }
    if matches!(request.code, nanami_client::vfs::VFS_REQUEST_FCHMOD
        | nanami_client::vfs::VFS_REQUEST_FCHOWN | nanami_client::vfs::VFS_REQUEST_FSETATTR_AS) {
        return namespace::handle_setattr(request, runtime);
    }
    if let Err(error) = writeback::check_request(runtime, request) {
        return (map_request_error_to_status(error), 0, 0);
    }
    match request.code {
        nanami_client::vfs::VFS_REQUEST_PATH | nanami_client::vfs::VFS_REQUEST_OPEN_ROOTED_GRANTED
            | nanami_client::vfs::VFS_REQUEST_OPEN_ROOTED_CURSOR_GRANTED => namespace::handle(request, runtime),
        nanami_client::vfs::VFS_REQUEST_READ_CURSOR
        | nanami_client::vfs::VFS_REQUEST_READ_STREAM => file_cursor::read_owned(request, runtime),
        nanami_client::vfs::VFS_REQUEST_READ_CURSOR_GRANTED => file_cursor::read_granted(request, runtime),
        nanami_client::vfs::VFS_REQUEST_LEND_READ_CURSOR => read_grants::lend(request, runtime),
        nanami_client::vfs::VFS_REQUEST_RECLAIM_READ_CURSOR => read_grants::reclaim(request, runtime),
        nanami_client::vfs::VFS_REQUEST_SEEK_CURSOR => file_cursor::seek_owned(request, runtime),
        nanami_client::vfs::VFS_REQUEST_SEEK_CURSOR_GRANTED => file_cursor::seek_granted(request, runtime),
        nanami_client::vfs::VFS_REQUEST_FSTAT_GRANTED => handle_fstat_granted(request, runtime),
        nanami_client::vfs::VFS_REQUEST_READ_GRANTED => handle_read_granted(request, runtime),
        nanami_client::vfs::VFS_REQUEST_READ_VERSIONED_GRANTED => handle_read_versioned_granted(request, runtime),
        nanami_client::vfs::VFS_REQUEST_MAP_READ_PAGE
        | nanami_client::vfs::VFS_REQUEST_UNMAP_READ_PAGE
        | nanami_client::vfs::VFS_REQUEST_MAP_SCRATCH_PAGE
        | nanami_client::vfs::VFS_REQUEST_MAP_WRITE_PAGE => mapped_pages::handle(request, runtime),
        nanami_client::vfs::VFS_REQUEST_FREEZE | nanami_client::vfs::VFS_REQUEST_THAW => {
            writeback::handle_freeze(request, runtime)
        }
        nanami_client::vfs::VFS_REQUEST_FSYNC | nanami_client::vfs::VFS_REQUEST_SYNC => {
            writeback::handle_sync(request, runtime)
        }
        nanami_client::vfs::VFS_REQUEST_SYNC_RANGE => handle_sync_range(request, runtime),
        nanami_client::vfs::VFS_REQUEST_CONTROL => handle_control(request, runtime),
        nanami_client::vfs::VFS_REQUEST_OPEN => handle_open(request, runtime),
        nanami_client::vfs::VFS_REQUEST_OPEN_COMPOUND => handle_open_compound(request, runtime),
        nanami_client::vfs::VFS_REQUEST_READ => handle_read(request, runtime),
        nanami_client::vfs::VFS_REQUEST_READ_DELEGATED => handle_read_delegated(request, runtime),
        nanami_client::vfs::VFS_REQUEST_READ_VERSIONED => handle_read_versioned(request, runtime),
        nanami_client::vfs::VFS_REQUEST_STAT => handle_stat(request, runtime),
        nanami_client::vfs::VFS_REQUEST_CLOSE => handle_close(request, runtime),
        nanami_client::vfs::VFS_REQUEST_READ_DIR => handle_read_dir(request, runtime),
        nanami_client::vfs::VFS_REQUEST_FLOCK => flock::handle(request, runtime),
        nanami_client::vfs::VFS_REQUEST_FSTAT => handle_fstat(request, runtime),
        nanami_client::vfs::VFS_REQUEST_FSTATFS => handle_fstatfs(request, runtime),
        nanami_client::vfs::VFS_REQUEST_CREATE => handle_create(request, runtime, false),
        nanami_client::vfs::VFS_REQUEST_MKDIR => handle_create(request, runtime, true),
        nanami_client::vfs::VFS_REQUEST_WRITE | nanami_client::vfs::VFS_REQUEST_APPEND =>
            handle_write_file(request, runtime),
        nanami_client::vfs::VFS_REQUEST_WRITE_DELEGATED | nanami_client::vfs::VFS_REQUEST_APPEND_DELEGATED =>
            handle_write_delegated(request, runtime),
        nanami_client::vfs::VFS_REQUEST_REMOVE => handle_remove(request, runtime),
        nanami_client::vfs::VFS_REQUEST_LINK => handle_link(request, runtime),
        nanami_client::vfs::VFS_REQUEST_RENAME => handle_rename(request, runtime),
        nanami_client::vfs::VFS_REQUEST_FTRUNCATE => handle_ftruncate(request, runtime),
        nanami_client::vfs::VFS_REQUEST_FALLOCATE => fallocate::handle(request, runtime),
        _ => (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
    }
}

/// The client is known to have exited. Keep its session until all
/// operations that may fail and need its identity have succeeded.
fn retire_session(runtime: &mut Ext2Runtime, index: usize) -> Result<(), Word> {
    let owner = runtime.sessions[index].pid;
    // Dirty leases may need the final open inode to write back.
    mapped_pages::release_owner(runtime, owner).map_err(map_request_error_to_status)?;
    if !runtime.async_read.retire_file(owner) {
        return Err(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION);
    }
    runtime.flocks.detach(index);
    for handle in 0..runtime.handles.len() {
        if runtime.handles[handle].active && runtime.handles[handle].owner_pid == owner {
            let (status, _, _) = file_io::close(runtime, owner, handle);
            if status != nanami_runtime::OS_RESPONSE_OK { return Err(status); }
        }
    }
    // A local POSIX context owns both ends of this data window. A
    // delegation to another live PID has a separate lifetime.
    if let Some(slot) = find_delegated_session(runtime, owner, owner) {
        let data = core::mem::replace(
            &mut runtime.delegated_sessions[slot], DelegatedSession::EMPTY,
        );
        if let Err(error) = nanami_runtime::request_mapping_release(data.shm_local, data.shm_size) {
            log_request_error("[ext2-server] release direct data window: ", error);
        }
    }
    Ok(())
}

fn handle_control(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    match request.arg0 {
        nanami_client::vfs::VFS_CONTROL_FEATURES =>
            (nanami_runtime::OS_RESPONSE_OK, nanami_client::vfs::VFS_FEATURE_APPEND
                | nanami_client::vfs::VFS_FEATURE_READ_STREAM
                | nanami_client::vfs::VFS_FEATURE_METADATA_REVISION
                | nanami_client::vfs::VFS_FEATURE_OPEN_STAT
                | nanami_client::vfs::VFS_FEATURE_READ_REVISION, 0),
        nanami_client::vfs::VFS_CONTROL_STORAGE_STATUS => writeback::handle_status(request, runtime),
        nanami_client::vfs::VFS_CONTROL_ATTACH_SHARED_MEMORY
        | nanami_client::vfs::VFS_CONTROL_ATTACH_TRACKED_MEMORY => {
            use nanami_client::vfs::{VFS_CONTROL_ATTACH_TRACKED_MEMORY, VFS_METADATA_PAGE};
            let tracked = request.arg0 == VFS_CONTROL_ATTACH_TRACKED_MEMORY;
            let size = if request.arg1 == 0 {
                nanami_client::vfs::VFS_DEFAULT_SHM_BYTES
            } else {
                request.arg1
            };
            let total = if tracked {
                let Some(bytes) = size.checked_add(VFS_METADATA_PAGE)
                    .filter(|_| size % VFS_METADATA_PAGE == 0)
                else { return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0); };
                bytes
            } else { size };
            let Some(index) = sessions::select(
                &runtime.sessions, request.identifier, |owner| {
                    // A pending transfer holds the direct window even if the
                    // client has exited. Try another slot until completion.
                    if !runtime.async_read.file_idle(owner) { return Ok(true); }
                    nanami_runtime::request_process_alive(owner)
                },
            ) else {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            };
            let previous = runtime.sessions[index];
            if previous.active && previous.pid != request.identifier {
                if let Err(status) = retire_session(runtime, index) {
                    return (status, 0, 0);
                }
            }
            let (local, peer) = match nanami_runtime::request_shared_memory(request.identifier, total) {
                Ok(mapping) => mapping,
                Err(e) => return (map_request_error_to_status(e), 0, 0),
            };
            if tracked && (local == 0 || local % VFS_METADATA_PAGE != 0
                || local.checked_add(total).is_none() || peer == 0 || peer % VFS_METADATA_PAGE != 0
                || peer.checked_add(total).is_none())
            {
                return (nanami_runtime::OS_RESPONSE_FATAL, 0, 0);
            }
            // The primary prefix alone is addressable by VFS operations.
            // SAFETY: Alpha returned a page-aligned mapping of total bytes.
            let old_tracked = unsafe {
                let trailer = if tracked { local + size } else { 0 };
                runtime.file_versions.replace_reader(index, request.identifier,
                    if tracked { trailer + core::mem::size_of::<Word>() } else { 0 });
                runtime.metadata.replace(index, trailer)
            };
            if previous.active {
                let bytes = previous.shm_size + if old_tracked { VFS_METADATA_PAGE } else { 0 };
                let _ = nanami_runtime::request_mapping_release(previous.shm_local, bytes);
            }
            runtime.sessions[index] = ClientSession {
                active: true, pid: request.identifier, shm_local: local, shm_size: size,
            };
            (nanami_runtime::OS_RESPONSE_OK, peer, size)
        }
        nanami_client::vfs::VFS_CONTROL_ATTACH_DELEGATED_SHARED_MEMORY => {
            if request.arg1 == 0 || find_session(runtime, request.identifier).is_none() {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            }
            let size = if request.arg2 == 0 {
                nanami_client::vfs::VFS_DEFAULT_SHM_BYTES
            } else {
                request.arg2
            };
            if size > nanami_client::vfs::VFS_DELEGATE_VALUE_MASK {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            }
            if let Some(index) = find_delegated_session(runtime, request.identifier, request.arg1) {
                let session = runtime.delegated_sessions[index];
                return delegated_attach_response(index, session.peer_vaddr, session.shm_size);
            }
            let Some(index) = free_delegated_session(runtime) else {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            };
            match nanami_runtime::request_shared_memory(request.arg1, size) {
                Ok((local, peer)) => {
                    runtime.delegated_sessions[index] = DelegatedSession {
                        active: true,
                        owner_pid: request.identifier,
                        peer_pid: request.arg1,
                        shm_local: local,
                        shm_size: size,
                        peer_vaddr: peer,
                    };
                    delegated_attach_response(index, peer, size)
                }
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        _ => (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
    }
}

fn delegated_attach_response(index: usize, peer_vaddr: Word, size: Word) -> (Word, Word, Word) {
    let delegate_id = index as Word + 1;
    let packed = (delegate_id << nanami_client::vfs::VFS_DELEGATE_ID_SHIFT)
        | (size & nanami_client::vfs::VFS_DELEGATE_VALUE_MASK);
    (nanami_runtime::OS_RESPONSE_OK, peer_vaddr, packed)
}

fn handle_open(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    let Some(session) = find_session(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let Some(inode_no) = lookup_path(
        runtime,
        session,
        request.arg0 as usize,
        request.arg1 as usize,
    ) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    let Ok(inode) = read_inode(runtime, inode_no) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    if inode.mode & EXT2_S_IFMT == EXT2_S_IFLNK {
        return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    }
    match alloc_handle(runtime, request.identifier, inode_no, inode) {
        Some(handle) => {
            watch::opened_path(runtime, handle, session, request.arg0, request.arg1, false);
            (nanami_runtime::OS_RESPONSE_OK, handle as Word, 0)
        }
        None => (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
    }
}

fn handle_open_compound(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    let flags = request.arg2;
    let supported_flags = nanami_client::vfs::VFS_OPEN_CREATE
        | nanami_client::vfs::VFS_OPEN_WRITABLE
        | nanami_client::vfs::VFS_OPEN_TRUNCATE
        | nanami_client::vfs::VFS_OPEN_DIRECTORY;
    if (flags & !supported_flags) != 0 || vacant_handle(runtime).is_none() {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    let Some(session) = find_session(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let path_offset = request.arg0 as usize;
    let path_len = request.arg1 as usize;
    let inode_no = match lookup_path(runtime, session, path_offset, path_len) {
        Some(inode_no) => inode_no,
        None if (flags & nanami_client::vfs::VFS_OPEN_CREATE) != 0 => {
            if (flags & nanami_client::vfs::VFS_OPEN_DIRECTORY) != 0 {
                return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
            }
            let Some((parent_inode, name_ptr, name_len)) =
                lookup_parent_path(runtime, session, path_offset, path_len)
            else {
                return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
            };
            match create_node(
                runtime,
                parent_inode,
                name_ptr,
                name_len,
                EXT2_S_IFREG,
                request.arg3,
            ) {
                Ok(inode_no) => inode_no,
                Err(status) => return (status, 0, 0),
            }
        }
        None => return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0),
    };
    let Ok(mut inode) = read_inode(runtime, inode_no) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    let kind = file_kind(inode.mode);
    if kind == nanami_client::vfs::VFS_FILE_TYPE_SYMLINK {
        return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    }
    if (flags & nanami_client::vfs::VFS_OPEN_DIRECTORY) != 0
        && kind != nanami_client::vfs::VFS_FILE_TYPE_DIRECTORY
    {
        return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    }
    if (flags & nanami_client::vfs::VFS_OPEN_TRUNCATE) != 0 {
        if kind == nanami_client::vfs::VFS_FILE_TYPE_DIRECTORY {
            return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
        }
        if let Err(error) = truncate::resize_inode(runtime, inode_no, &mut inode, 0) {
            return (map_request_error_to_status(error), 0, 0);
        }
    }
    match alloc_handle(runtime, request.identifier, inode_no, inode) {
        Some(handle) => {
            watch::opened_path(runtime, handle, session, path_offset, path_len,
                flags & nanami_client::vfs::VFS_OPEN_WRITABLE != 0);
            if flags & nanami_client::vfs::VFS_OPEN_TRUNCATE != 0 {
                watch::file_event(runtime, handle, nanami_client::vfs::watch::MODIFY);
            }
            let opened = ((inode_no as Word) << nanami_client::vfs::VFS_OPEN_INODE_SHIFT)
                | (handle as Word & nanami_client::vfs::VFS_OPEN_HANDLE_MASK);
            (
                nanami_runtime::OS_RESPONSE_OK,
                opened,
                pack_stat(inode.size as Word, kind),
            )
        }
        None => (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
    }
}

fn handle_stat(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    let Some(session) = find_session(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    if option_env!("NANAMI_BOOT_IO_TRACE") == Some("1") {
        nanami_runtime::println!("[vfs.trace] stat lookup begin");
    }
    let Some(inode_no) = lookup_path(
        runtime,
        session,
        request.arg0 as usize,
        request.arg1 as usize,
    ) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    if option_env!("NANAMI_BOOT_IO_TRACE") == Some("1") {
        nanami_runtime::println!("[vfs.trace] stat inode begin inode={}", inode_no);
    }
    let Ok(inode) = read_inode(runtime, inode_no) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    (
        nanami_runtime::OS_RESPONSE_OK,
        stat_inode(inode_no, inode.mode, inode.links_count, request.arg2),
        pack_stat(inode.size as Word, file_kind(inode.mode)),
    )
}

fn handle_fstat(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    let handle = request.arg0 as usize;
    if handle >= runtime.handles.len()
        || !runtime.handles[handle].active
        || runtime.handles[handle].owner_pid != request.identifier
    {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }
    let file = runtime.handles[handle];
    let session = if request.arg1 & nanami_client::vfs::VFS_STAT_INCLUDE_ATTRIBUTES != 0 {
        find_session(runtime, request.identifier)
    } else {
        None
    };
    file_stat(runtime, file, request.arg1, session)
}

fn file_stat(
    runtime: &mut Ext2Runtime, file: FileHandle, flags: Word, session: Option<ClientSession>,
) -> (Word, Word, Word) {
    use nanami_client::vfs::{StatAttributes, VFS_STAT_INCLUDE_ATTRIBUTES, VFS_STAT_INCLUDE_LINKS};

    if flags & nanami_client::vfs::VFS_STAT_INCLUDE_VERSION != 0 {
        use nanami_client::vfs::{VFS_STAT_INCLUDE_VERSION, VFS_STAT_REQUIRE_EXECUTABLE};
        if flags & !VFS_STAT_REQUIRE_EXECUTABLE != VFS_STAT_INCLUDE_VERSION {
            return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
        }
        // Inode updates refresh every live handle, including chmod through
        // another name. Check on every exec, even for cached image bytes.
        if flags & VFS_STAT_REQUIRE_EXECUTABLE != 0
            && (file.mode & EXT2_S_IFMT != EXT2_S_IFREG || file.mode & 0o111 == 0)
        {
            return (nanami_runtime::OS_RESPONSE_PERMISSION_DENIED, 0, 0);
        }
        return (
            nanami_runtime::OS_RESPONSE_OK,
            versioned_file_identity(runtime, file),
            pack_stat(file.size as Word, file_kind(file.mode)),
        );
    }
    let links_count = if flags & (VFS_STAT_INCLUDE_LINKS | VFS_STAT_INCLUDE_ATTRIBUTES) != 0 {
        let inode = match read_inode(runtime, file.inode) {
            Ok(inode) => inode,
            Err(error) => return (map_request_error_to_status(error), 0, 0),
        };
        if flags & VFS_STAT_INCLUDE_ATTRIBUTES != 0 {
            let Some(session) = session.filter(|s| s.shm_size >= core::mem::size_of::<StatAttributes>()) else {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            };
            unsafe {
                ptr::write_unaligned(session.shm_local as *mut StatAttributes,
                    inode.attributes(file.inode, runtime.block_size));
            }
        }
        inode.links_count
    } else {
        0
    };
    (
        nanami_runtime::OS_RESPONSE_OK,
        stat_inode(file.inode, file.mode, links_count, flags),
        pack_stat(file.size as Word, file_kind(file.mode)),
    )
}

fn handle_fstatfs(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    use nanami_client::vfs::FilesystemStats;
    let Some(session) = find_session(runtime, request.identifier)
        .filter(|session| session.shm_size >= core::mem::size_of::<FilesystemStats>())
    else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    if runtime.handles.get(request.arg0).is_none_or(|handle| !handle.active || handle.owner_pid != request.identifier) {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }
    let superblock = match read_superblock(runtime) {
        Ok(address) => address,
        Err(error) => return (map_request_error_to_status(error), 0, 0),
    };
    // read_block consults the writeback cache: include unflushed allocations,
    // rather than returning stale counters from the mount-time superblock.
    let stats = FilesystemStats {
        kind: 0xef53,
        block_size: runtime.block_size as u64,
        blocks: r32(superblock + 4) as u64,
        free_blocks: r32(superblock + 12) as u64,
        available_blocks: r32(superblock + 12).saturating_sub(r32(superblock + 8)) as u64,
        files: r32(superblock) as u64,
        free_files: r32(superblock + 16) as u64,
        fsid: unsafe { core::ptr::read_unaligned((superblock + 104) as *const u64) }
            ^ unsafe { core::ptr::read_unaligned((superblock + 112) as *const u64) },
        name_max: EXT2_NAME_LEN_MAX as u64,
        flags: 0,
    };
    unsafe { core::ptr::write_unaligned(session.shm_local as *mut FilesystemStats, stats); }
    (nanami_runtime::OS_RESPONSE_OK, 0, 0)
}

fn stat_inode(inode: u32, mode: u16, links_count: u16, flags: Word) -> Word {
    let mut value = inode as Word;
    if flags & nanami_client::vfs::VFS_STAT_INCLUDE_MODE != 0 {
        value |= (mode as Word) << 32;
    }
    if flags & nanami_client::vfs::VFS_STAT_INCLUDE_LINKS != 0 {
        value |= (links_count as Word) << 48;
    }
    value
}

fn handle_create(
    request: ServiceRequest,
    runtime: &mut Ext2Runtime,
    is_directory: bool,
) -> (Word, Word, Word) {
    let Some(session) = find_session(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let Some((parent_inode, name_ptr, name_len)) = lookup_parent_path(
        runtime,
        session,
        request.arg0 as usize,
        request.arg1 as usize,
    ) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    if unsafe { lookup_in_directory(runtime, parent_inode, name_ptr, name_len).is_some() } {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    let mode = if is_directory {
        EXT2_S_IFDIR
    } else if request.arg2 == nanami_client::vfs::VFS_FILE_TYPE_SOCKET {
        EXT2_S_IFSOCK
    } else if request.arg2 == 0 {
        EXT2_S_IFREG
    } else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    match create_node(
        runtime,
        parent_inode,
        name_ptr,
        name_len,
        mode,
        request.arg3,
    ) {
        Ok(inode) => (nanami_runtime::OS_RESPONSE_OK, inode as Word, 0),
        Err(status) => (status, 0, 0),
    }
}

fn handle_remove(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    let Some(session) = find_session(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let Some((parent_inode, name_ptr, name_len)) = lookup_parent_path(
        runtime,
        session,
        request.arg0 as usize,
        request.arg1 as usize,
    ) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    match remove_node(runtime, parent_inode, name_ptr, name_len, None) {
        Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(status) => (status, 0, 0),
    }
}

fn handle_link(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    let Some(session) = find_session(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let Some((old_parent, old_name, old_name_len)) = lookup_parent_path(
        runtime,
        session,
        request.arg0 as usize,
        request.arg1 as usize,
    ) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    let Some((new_parent, new_name, new_name_len)) = lookup_parent_path(
        runtime,
        session,
        request.arg2 as usize,
        request.arg3 as usize,
    ) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    if unsafe { lookup_in_directory(runtime, new_parent, new_name, new_name_len).is_some() } {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    match link_node(
        runtime,
        old_parent,
        old_name,
        old_name_len,
        new_parent,
        new_name,
        new_name_len,
    ) {
        Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(status) => (status, 0, 0),
    }
}

fn handle_rename(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    let Some(session) = find_session(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let Some((old_parent, old_name, old_name_len)) = lookup_parent_path(
        runtime,
        session,
        request.arg0 as usize,
        request.arg1 as usize,
    ) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    let Some((new_parent, new_name, new_name_len)) = lookup_parent_path(
        runtime,
        session,
        request.arg2 as usize,
        request.arg3 as usize,
    ) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    if old_parent == new_parent
        && old_name_len == new_name_len
        && unsafe { bytes_eq(old_name, new_name, old_name_len) }
    {
        return (nanami_runtime::OS_RESPONSE_OK, 0, 0);
    }
    match rename_node(
        runtime,
        old_parent,
        old_name,
        old_name_len,
        new_parent,
        new_name,
        new_name_len,
        None,
    ) {
        Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(status) => (status, 0, 0),
    }
}

fn read_superblock(runtime: &mut Ext2Runtime) -> Result<usize, RequestError> {
    read_block(runtime, EXT2_SUPERBLOCK_OFFSET / runtime.block_size)?;
    Ok(runtime.block_shm + EXT2_SUPERBLOCK_OFFSET % runtime.block_size)
}

fn mount_ext2(runtime: &mut Ext2Runtime) -> Result<(), RequestError> {
    let p = read_superblock(runtime)?;
    let magic = r16(p + 56);
    if magic != EXT2_MAGIC {
        return Err(RequestError::Protocol);
    }
    let log_block_size = r32(p + 24) as usize;
    if log_block_size > 2 {
        return Err(RequestError::Unsupported);
    }
    let block_size = 1024usize << log_block_size;
    if block_size < runtime.block_size
        || block_size % runtime.block_size != 0
        || block_size > runtime.block_shm_size
    {
        return Err(RequestError::Unsupported);
    }
    let device_blocks_per_block = block_size / runtime.block_size;
    let inodes_count = r32(p + 0);
    let blocks_count = r32(p + 4);
    let first_data_block = r32(p + 20);
    let blocks_per_group = r32(p + 32);
    let inodes_per_group = r32(p + 40);
    if blocks_per_group == 0
        || inodes_per_group == 0
        || blocks_per_group as usize > block_size * 8
        || inodes_per_group as usize > block_size * 8
        || first_data_block >= blocks_count
        || blocks_count as usize > runtime.block_count / device_blocks_per_block
        || first_data_block != u32::from(block_size == 1024)
    {
        return Err(RequestError::Protocol);
    }
    let group_count =
        ((blocks_count - first_data_block) as usize).div_ceil(blocks_per_group as usize);
    if inodes_count == 0 || inodes_count as usize > group_count * inodes_per_group as usize {
        return Err(RequestError::Protocol);
    }
    runtime.superblock = Ext2Superblock {
        inodes_count,
        first_data_block,
        blocks_per_group,
        inodes_per_group,
        inode_size: r16(p + 88) as usize,
    };
    if runtime.superblock.inode_size == 0 {
        runtime.superblock.inode_size = 128;
    }
    if runtime.block_size != block_size {
        runtime.block_cache = block_cache::BlockCache::new(
            block_size, EXT2_BLOCK_CACHE_BUDGET, runtime.block_shm_size,
        );
    }
    runtime.block_size = block_size;
    runtime.device_blocks_per_block = device_blocks_per_block;
    runtime.block_count = blocks_count as usize;
    runtime.groups = groups::read_groups(runtime, group_count)?;
    runtime.block_cache.reserve_short_reads(EXT2_SHORT_READ_BYTES, EXT2_CLEAN_READ_BYTES);
    runtime.block_cache.enable_writeback_reserve(EXT2_WRITEBACK_RESERVE);
    // Optional 544 KiB on 64-bit targets, including the physical block tags.
    let compact_bytes = runtime.block_cache.reserve_compact_blocks(4096);
    runtime.group_count = group_count;
    nanami_runtime::print!("[ext2-server] mounted ext2 block-size={}", block_size);
    nanami_runtime::print!(
        " groups={} inode-table={} cache-bytes={} compact-bytes={}\n",
        runtime.group_count,
        runtime.groups[0].inode_table_block as usize,
        runtime.block_cache.payload_bytes(),
        compact_bytes
    );
    Ok(())
}

fn load_cached_inode(runtime: &mut Ext2Runtime, inode_no: u32) -> Option<Ext2Inode> {
    runtime.inode_cache.load(inode_no)
}

fn store_cached_inode(runtime: &mut Ext2Runtime, inode_no: u32, inode: Ext2Inode) {
    runtime.inode_cache.store(inode_no, inode);
}

fn invalidate_cached_inode(runtime: &mut Ext2Runtime, inode_no: u32) {
    runtime.inode_cache.invalidate(inode_no);
}

fn store_cached_dentry_query(runtime: &mut Ext2Runtime, query: Option<&dentry_cache::Query<'_>>, inode: Option<u32>) {
    if let Some(query) = query { runtime.dentry_cache.store_query(query, inode); }
}

unsafe fn store_cached_dentry(
    runtime: &mut Ext2Runtime,
    parent_inode: u32,
    name: *const u8,
    name_len: usize,
    inode: Option<u32>,
) {
    if name_len == 0 || name_len > EXT2_NAME_LEN_MAX { return; }
    runtime.dentry_cache.store(parent_inode, core::slice::from_raw_parts(name, name_len), inode);
}

unsafe fn invalidate_cached_dentry(
    runtime: &mut Ext2Runtime,
    parent_inode: u32,
    name: *const u8,
    name_len: usize,
) {
    if name_len == 0 || name_len > EXT2_NAME_LEN_MAX { return; }
    runtime.dentry_cache.invalidate(parent_inode, core::slice::from_raw_parts(name, name_len));
}

fn invalidate_cached_dentries_for_inode(runtime: &mut Ext2Runtime, inode_no: u32) {
    runtime.dentry_cache.invalidate_inode(inode_no);
}

fn update_cached_handle_metadata(runtime: &mut Ext2Runtime, inode_no: u32, inode: Ext2Inode) {
    for handle in runtime.handles.iter_mut() {
        if handle.active && handle.inode == inode_no {
            handle.size = inode.size;
            handle.mode = inode.mode;
        }
    }
}

fn indirect_entries_per_block(runtime: &Ext2Runtime) -> usize {
    runtime.block_size / 4
}

fn max_file_blocks(runtime: &Ext2Runtime) -> usize {
    let entries = indirect_entries_per_block(runtime);
    EXT2_MAX_DIRECT_BLOCKS + entries + entries * entries
}

fn lookup_path(
    runtime: &mut Ext2Runtime,
    session: ClientSession,
    path_offset: usize,
    path_len: usize,
) -> Option<u32> {
    if path_offset.checked_add(path_len).is_none_or(|end| end > session.shm_size) {
        return None;
    }
    let path = (session.shm_local as usize + path_offset) as *const u8;
    unsafe { canonical_path::lookup(runtime, path, path_len) }
}

fn lookup_parent_path(
    runtime: &mut Ext2Runtime,
    session: ClientSession,
    path_offset: usize,
    path_len: usize,
) -> Option<(u32, *const u8, usize)> {
    if path_len <= 1 || path_offset + path_len > session.shm_size as usize {
        return None;
    }
    let path = (session.shm_local as usize + path_offset) as *const u8;
    unsafe {
        if *path != b'/' {
            return None;
        }
        let mut end = path_len;
        while end > 1 && *path.add(end - 1) == b'/' {
            end -= 1;
        }
        let mut last_slash = end - 1;
        while last_slash > 0 && *path.add(last_slash) != b'/' {
            last_slash -= 1;
        }
        let name_start = last_slash + 1;
        let name_len = end - name_start;
        if name_len == 0 || name_len > EXT2_NAME_LEN_MAX {
            return None;
        }
        let parent_inode = if last_slash == 0 {
            EXT2_ROOT_INODE
        } else {
            lookup_path(runtime, session, path_offset, last_slash)?
        };
        Some((parent_inode, path.add(name_start), name_len))
    }
}

fn create_node(
    runtime: &mut Ext2Runtime,
    parent_inode: u32,
    name: *const u8,
    name_len: usize,
    file_type: u16,
    requested_mode: Word,
) -> Result<u32, Word> {
    let is_directory = file_type == EXT2_S_IFDIR;
    let permissions = if requested_mode & nanami_client::vfs::VFS_MODE_PRESENT != 0 {
        (requested_mode & 0o7777) as u16
    } else if is_directory {
        0o755
    } else {
        0o644
    };
    create_node_as(runtime, parent_inode, name, name_len, file_type, permissions,
        nanami_client::vfs::PathCredentials::default()).map(|(number, _)| number)
}

fn create_node_as(
    runtime: &mut Ext2Runtime,
    parent_inode: u32,
    name: *const u8,
    name_len: usize,
    file_type: u16,
    permissions: u16,
    owner: nanami_client::vfs::PathCredentials,
) -> Result<(u32, Ext2Inode), Word> {
    let is_directory = file_type == EXT2_S_IFDIR;
    let inode_no = alloc_inode(runtime).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)? as u32;
    let mut inode = Ext2Inode {
        uid: owner.uid, gid: owner.gid, atime: 0, mtime: 0, ctime: 0,
        mode: file_type | permissions,
        size: if is_directory {
            runtime.block_size as u32
        } else {
            0
        },
        links_count: if is_directory { 2 } else { 1 },
        sectors: 0,
        block: [0; EXT2_INODE_BLOCK_POINTERS],
    };
    if is_directory {
        let block = alloc_metadata_block(runtime).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        inode.block[0] = block as u32;
        // Both dot records and all slack are initialized below. Validate the
        // transfer window without bringing the old allocation into the cache.
        block_io::validate_run(runtime, block, 1).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        unsafe {
            ptr::write_bytes(runtime.block_shm as *mut u8, 0, runtime.block_size);
        }
        write_ext2_directory_entry(
            runtime.block_shm as usize,
            inode_no,
            12,
            1,
            EXT2_FT_DIR,
            b".",
        );
        write_ext2_directory_entry(
            runtime.block_shm as usize + 12,
            parent_inode,
            (runtime.block_size - 12) as u16,
            2,
            EXT2_FT_DIR,
            b"..",
        );
        write_block(runtime, block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    }
    write_inode(runtime, inode_no, inode).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    insert_directory_entry(
        runtime,
        parent_inode,
        inode_no,
        name,
        name_len,
        ext2_file_type(inode.mode),
    )?;
    if is_directory {
        directory_accounting::adjust_parent_links(runtime, parent_inode, 1)
            .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        directory_accounting::adjust_used_directories(runtime, inode_no, 1)
            .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    }
    runtime.watches.emit(parent_inode,
        nanami_client::vfs::watch::CREATE | if is_directory { nanami_client::vfs::watch::ISDIR } else { 0 },
        0, unsafe { core::slice::from_raw_parts(name, name_len) });
    Ok((inode_no, inode))
}

fn remove_node(
    runtime: &mut Ext2Runtime,
    parent_inode: u32,
    name: *const u8,
    name_len: usize,
    expected: Option<u32>,
) -> Result<(), Word> {
    let (inode_no, block, offset) = find_directory_entry(runtime, parent_inode, name, name_len)
        .filter(|&(number, _, _)| expected.is_none_or(|checked| checked == number))
        .ok_or(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
    let inode = read_inode(runtime, inode_no)
        .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    if (inode.mode & EXT2_S_IFMT) == EXT2_S_IFDIR && !is_directory_empty(runtime, inode)? {
        return Err(nanami_client::vfs::VFS_RESPONSE_NOT_EMPTY);
    }
    read_block(runtime, block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    w32_mem(runtime.block_shm as usize + offset, 0);
    write_block(runtime, block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    unsafe {
        invalidate_cached_dentry(runtime, parent_inode, name, name_len);
        store_cached_dentry(runtime, parent_inode, name, name_len, None);
    }
    runtime.watches.emit(parent_inode,
        nanami_client::vfs::watch::DELETE | if inode.mode & EXT2_S_IFMT == EXT2_S_IFDIR { nanami_client::vfs::watch::ISDIR } else { 0 },
        0, unsafe { core::slice::from_raw_parts(name, name_len) });
    runtime.watches.unlink(parent_inode, unsafe { core::slice::from_raw_parts(name, name_len) });
    release_directory_link(runtime, parent_inode, inode_no, inode)
}

fn release_directory_link(
    runtime: &mut Ext2Runtime,
    parent_inode: u32,
    inode_no: u32,
    mut inode: Ext2Inode,
) -> Result<(), Word> {
    let pinned = runtime.mapped_pages.pins(inode_no) || runtime
        .handles
        .iter()
        .any(|handle| (handle.active || handle.close_pending) && handle.inode == inode_no);
    let directory = (inode.mode & EXT2_S_IFMT) == EXT2_S_IFDIR;
    let removed = directory || inode.links_count <= 1;
    if directory {
        directory_accounting::adjust_parent_links(runtime, parent_inode, -1)
            .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    }
    if (!directory && inode.links_count > 1) || pinned {
        if directory {
            inode.links_count = 0;
        } else {
            inode.links_count -= 1;
        }
        if inode.links_count == 0 {
            handle_slots::removing_last_link(&mut runtime.handles, inode_no);
        }
        write_inode(runtime, inode_no, inode).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    } else {
        free_inode_blocks(runtime, inode).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        free_inode(runtime, inode_no as usize).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        invalidate_cached_inode(runtime, inode_no);
        invalidate_cached_dentries_for_inode(runtime, inode_no);
    }
    runtime.watches.emit(inode_no,
        if removed && !pinned { nanami_client::vfs::watch::DELETE_SELF } else { nanami_client::vfs::watch::ATTRIB },
        0, &[]);
    Ok(())
}

fn release_unlinked_inode(runtime: &mut Ext2Runtime, inode_no: u32) -> Result<(), RequestError> {
    if runtime.mapped_pages.pins(inode_no) {
        return Ok(());
    }
    if runtime
        .handles
        .iter()
        .any(|handle| (handle.active || handle.close_pending) && handle.inode == inode_no)
    {
        return Ok(());
    }
    let inode = read_inode(runtime, inode_no)?;
    if inode.links_count == 0 {
        writeback::check_writable(runtime)?;
        free_inode_blocks(runtime, inode)?;
        free_inode(runtime, inode_no as usize)?;
        invalidate_cached_inode(runtime, inode_no);
        invalidate_cached_dentries_for_inode(runtime, inode_no);
        runtime.watches.emit(inode_no, nanami_client::vfs::watch::DELETE_SELF, 0, &[]);
    }
    Ok(())
}

fn link_node(
    runtime: &mut Ext2Runtime,
    old_parent: u32,
    old_name: *const u8,
    old_name_len: usize,
    new_parent: u32,
    new_name: *const u8,
    new_name_len: usize,
) -> Result<(), Word> {
    let (inode_no, _, _) = find_directory_entry(runtime, old_parent, old_name, old_name_len)
        .ok_or(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
    link_inode(runtime, inode_no, new_parent, new_name, new_name_len)
}

fn link_inode(
    runtime: &mut Ext2Runtime,
    inode_no: u32,
    new_parent: u32,
    new_name: *const u8,
    new_name_len: usize,
) -> Result<(), Word> {
    let mut inode = read_inode(runtime, inode_no)
        .map_err(|_| nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
    if (inode.mode & EXT2_S_IFMT) == EXT2_S_IFDIR {
        return Err(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION);
    }
    inode.links_count = inode
        .links_count
        .checked_add(1)
        .ok_or(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION)?;
    write_inode(runtime, inode_no, inode).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    if let Err(status) = insert_directory_entry(
        runtime,
        new_parent,
        inode_no,
        new_name,
        new_name_len,
        ext2_file_type(inode.mode),
    ) {
        inode.links_count -= 1;
        let _ = write_inode(runtime, inode_no, inode);
        return Err(status);
    }
    runtime.watches.emit(inode_no, nanami_client::vfs::watch::ATTRIB, 0, &[]);
    runtime.watches.emit(new_parent, nanami_client::vfs::watch::CREATE, 0,
        unsafe { core::slice::from_raw_parts(new_name, new_name_len) });
    Ok(())
}

fn rename_node(
    runtime: &mut Ext2Runtime,
    old_parent: u32,
    old_name: *const u8,
    old_name_len: usize,
    new_parent: u32,
    new_name: *const u8,
    new_name_len: usize,
    expected: Option<(u32, Option<u32>)>,
) -> Result<(), Word> {
    let (inode_no, old_block, old_offset) =
        find_directory_entry(runtime, old_parent, old_name, old_name_len)
            .ok_or(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
    let inode = read_inode(runtime, inode_no)
        .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    let file_type = ext2_file_type(inode.mode);
    if file_type == EXT2_FT_DIR && is_directory_ancestor(runtime, inode_no, new_parent)? {
        return Err(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION);
    }
    let destination = find_directory_entry(runtime, new_parent, new_name, new_name_len);
    // The rooted path checked permissions on these exact inodes. A failed
    // second lookup must not turn a replacement into a fresh insertion.
    if expected.is_some_and(|pair| pair != (inode_no, destination.map(|entry| entry.0))) {
        return Err(nanami_runtime::OS_RESPONSE_FATAL);
    }
    let replaced = if let Some((target, block, offset)) = destination {
        if target == inode_no {
            return Ok(()); // Two hard links to the same inode: no change.
        }
        let target_inode = read_inode(runtime, target)
            .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        let target_is_directory = target_inode.mode & EXT2_S_IFMT == EXT2_S_IFDIR;
        if target_is_directory && file_type != EXT2_FT_DIR {
            return Err(nanami_client::vfs::VFS_RESPONSE_IS_DIRECTORY);
        }
        if !target_is_directory && file_type == EXT2_FT_DIR {
            return Err(nanami_client::vfs::VFS_RESPONSE_NOT_DIRECTORY);
        }
        if target_is_directory && !is_directory_empty(runtime, target_inode)? {
            return Err(nanami_client::vfs::VFS_RESPONSE_NOT_EMPTY);
        }
        // Replace the existing name in place; never unlink it first and then
        // risk losing it because allocating a new directory entry failed.
        read_block(runtime, block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        w32_mem(runtime.block_shm + offset, inode_no);
        unsafe { *((runtime.block_shm + offset + 7) as *mut u8) = file_type; }
        write_block(runtime, block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        unsafe {
            invalidate_cached_dentry(runtime, new_parent, new_name, new_name_len);
            store_cached_dentry(runtime, new_parent, new_name, new_name_len, Some(inode_no));
        }
        Some((target, target_inode))
    } else {
        insert_directory_entry(runtime, new_parent, inode_no, new_name, new_name_len, file_type)?;
        None
    };
    read_block(runtime, old_block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    w32_mem(runtime.block_shm as usize + old_offset, 0);
    write_block(runtime, old_block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    unsafe {
        invalidate_cached_dentry(runtime, old_parent, old_name, old_name_len);
        store_cached_dentry(runtime, old_parent, old_name, old_name_len, None);
    }
    if file_type == EXT2_FT_DIR && old_parent != new_parent {
        update_parent_directory_entry(runtime, inode_no, new_parent)?;
        directory_accounting::move_parent(runtime, old_parent, new_parent)
            .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
    }
    if let Some((target, target_inode)) = replaced {
        release_directory_link(runtime, new_parent, target, target_inode)?;
    }
    let cookie = runtime.watches.next_move();
    runtime.watches.moved(old_parent, unsafe { core::slice::from_raw_parts(old_name, old_name_len) },
        new_parent, unsafe { core::slice::from_raw_parts(new_name, new_name_len) });
    let is_dir = if file_type == EXT2_FT_DIR { nanami_client::vfs::watch::ISDIR } else { 0 };
    runtime.watches.emit(old_parent, nanami_client::vfs::watch::MOVED_FROM | is_dir, cookie,
        unsafe { core::slice::from_raw_parts(old_name, old_name_len) });
    runtime.watches.emit(new_parent, nanami_client::vfs::watch::MOVED_TO | is_dir, cookie,
        unsafe { core::slice::from_raw_parts(new_name, new_name_len) });
    runtime.watches.emit(inode_no, nanami_client::vfs::watch::MOVE_SELF | is_dir, 0, &[]);
    Ok(())
}

fn find_delegated_session(runtime: &Ext2Runtime, owner_pid: Word, peer_pid: Word) -> Option<usize> {
    runtime.delegated_sessions.iter().position(|session| {
        session.active && session.owner_pid == owner_pid && session.peer_pid == peer_pid
    })
}

fn free_delegated_session(runtime: &Ext2Runtime) -> Option<usize> {
    runtime
        .delegated_sessions
        .iter()
        .position(|session| !session.active)
}

fn insert_directory_entry(
    runtime: &mut Ext2Runtime,
    dir_inode_no: u32,
    child_inode: u32,
    name: *const u8,
    name_len: usize,
    file_type: u8,
) -> Result<(), Word> {
    let mut dir_inode = read_inode(runtime, dir_inode_no)
        .map_err(|_| nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
    if (dir_inode.mode & EXT2_S_IFMT) != EXT2_S_IFDIR || dir_inode.block[0] == 0 {
        return Err(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR);
    }
    let needed = align4(8 + name_len);
    let mut logical_block = 0usize;
    while logical_block < max_file_blocks(runtime) {
        let mut block = get_data_block(runtime, &dir_inode, logical_block)
            .map_err(|_| nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?
            as usize;
        if block == 0 {
            block = ensure_directory_block(runtime, &mut dir_inode, logical_block)
                .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)? as usize;
            dir_inode.size = ((logical_block + 1) * runtime.block_size) as u32;
            write_inode(runtime, dir_inode_no, dir_inode)
                .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
            read_block(runtime, block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
            unsafe {
                write_ext2_directory_entry_from_ptr(
                    runtime.block_shm as usize,
                    child_inode,
                    runtime.block_size as u16,
                    name_len as u8,
                    file_type,
                    name,
                );
            }
            write_block(runtime, block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
            unsafe {
                invalidate_cached_dentry(runtime, dir_inode_no, name, name_len);
                store_cached_dentry(runtime, dir_inode_no, name, name_len, Some(child_inode));
            }
            return Ok(());
        }
        read_block(runtime, block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        let mut offset = 0usize;
        while offset < runtime.block_size {
            let Some(entry) = parse_directory_entry(
                runtime.block_shm as usize + offset,
                runtime.block_size - offset,
            ) else {
                return Err(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR);
            };
            let actual = if entry.inode == 0 {
                8
            } else {
                align4(8 + entry.name_len)
            };
            if entry.record_len >= actual + needed {
                let new_offset = if entry.inode == 0 {
                    offset
                } else {
                    offset + actual
                };
                let new_len = if entry.inode == 0 {
                    entry.record_len
                } else {
                    entry.record_len - actual
                };
                if entry.inode != 0 {
                    w16_mem(runtime.block_shm as usize + offset + 4, actual as u16);
                }
                unsafe {
                    write_ext2_directory_entry_from_ptr(
                        runtime.block_shm as usize + new_offset,
                        child_inode,
                        new_len as u16,
                        name_len as u8,
                        file_type,
                        name,
                    );
                }
                write_block(runtime, block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
                unsafe {
                    invalidate_cached_dentry(runtime, dir_inode_no, name, name_len);
                    store_cached_dentry(runtime, dir_inode_no, name, name_len, Some(child_inode));
                }
                return Ok(());
            }
            offset += entry.record_len;
        }
        logical_block += 1;
    }
    Err(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION)
}

fn find_directory_entry(
    runtime: &mut Ext2Runtime,
    dir_inode_no: u32,
    name: *const u8,
    name_len: usize,
) -> Option<(u32, usize, usize)> {
    let inode = read_inode(runtime, dir_inode_no).ok()?;
    if (inode.mode & EXT2_S_IFMT) != EXT2_S_IFDIR {
        return None;
    }
    let mut logical_block = 0usize;
    while logical_block < max_file_blocks(runtime) {
        let block = get_data_block(runtime, &inode, logical_block).ok()? as usize;
        if block == 0 {
            break;
        }
        read_block(runtime, block).ok()?;
        let mut offset = 0usize;
        while offset < runtime.block_size {
            let entry = parse_directory_entry(
                runtime.block_shm as usize + offset,
                runtime.block_size - offset,
            )?;
            if entry.inode != 0
                && entry.name_len == name_len
                && unsafe { bytes_eq(entry.name_ptr, name, name_len) }
            {
                return Some((entry.inode, block, offset));
            }
            offset += entry.record_len;
        }
        logical_block += 1;
    }
    None
}

fn is_directory_empty(runtime: &mut Ext2Runtime, inode: Ext2Inode) -> Result<bool, Word> {
    let mut logical_block = 0usize;
    while logical_block < max_file_blocks(runtime) {
        let block = get_data_block(runtime, &inode, logical_block)
            .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)? as usize;
        if block == 0 {
            break;
        }
        read_block(runtime, block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        let mut offset = 0usize;
        while offset < runtime.block_size {
            let Some(entry) = parse_directory_entry(
                runtime.block_shm as usize + offset,
                runtime.block_size - offset,
            ) else {
                return Err(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR);
            };
            if entry.inode != 0
                && !(entry.name_len == 1 && unsafe { *entry.name_ptr == b'.' })
                && !(entry.name_len == 2
                    && unsafe { *entry.name_ptr == b'.' && *entry.name_ptr.add(1) == b'.' })
            {
                return Ok(false);
            }
            offset += entry.record_len;
        }
        logical_block += 1;
    }
    Ok(true)
}

fn update_parent_directory_entry(
    runtime: &mut Ext2Runtime,
    directory_inode_no: u32,
    new_parent_inode_no: u32,
) -> Result<(), Word> {
    let inode = read_inode(runtime, directory_inode_no)
        .map_err(|_| nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
    if (inode.mode & EXT2_S_IFMT) != EXT2_S_IFDIR {
        return Err(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR);
    }
    let name = b"..";
    let mut logical_block = 0usize;
    while logical_block < max_file_blocks(runtime) {
        let block = get_data_block(runtime, &inode, logical_block)
            .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)? as usize;
        if block == 0 {
            break;
        }
        read_block(runtime, block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        let mut offset = 0usize;
        while offset < runtime.block_size {
            let Some(entry) = parse_directory_entry(
                runtime.block_shm as usize + offset,
                runtime.block_size - offset,
            ) else {
                return Err(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR);
            };
            if entry.inode != 0
                && entry.name_len == name.len()
                && unsafe { bytes_eq(entry.name_ptr, name.as_ptr(), name.len()) }
            {
                w32_mem(runtime.block_shm as usize + offset, new_parent_inode_no);
                write_block(runtime, block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
                unsafe {
                    invalidate_cached_dentry(
                        runtime,
                        directory_inode_no,
                        name.as_ptr(),
                        name.len(),
                    );
                    store_cached_dentry(
                        runtime,
                        directory_inode_no,
                        name.as_ptr(),
                        name.len(),
                        Some(new_parent_inode_no),
                    );
                }
                return Ok(());
            }
            offset += entry.record_len;
        }
        logical_block += 1;
    }
    Err(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)
}

fn is_directory_ancestor(
    runtime: &mut Ext2Runtime,
    ancestor_inode_no: u32,
    mut inode_no: u32,
) -> Result<bool, Word> {
    let mut depth = 0usize;
    while depth < runtime.superblock.inodes_per_group as usize {
        if inode_no == ancestor_inode_no {
            return Ok(true);
        }
        if inode_no == EXT2_ROOT_INODE {
            return Ok(false);
        }
        inode_no = parent_directory_inode(runtime, inode_no)?;
        depth += 1;
    }
    Err(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)
}

fn parent_directory_inode(runtime: &mut Ext2Runtime, inode_no: u32) -> Result<u32, Word> {
    let inode = read_inode(runtime, inode_no)
        .map_err(|_| nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
    if (inode.mode & EXT2_S_IFMT) != EXT2_S_IFDIR {
        return Err(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR);
    }
    let name = b"..";
    let mut logical_block = 0usize;
    while logical_block < max_file_blocks(runtime) {
        let block = get_data_block(runtime, &inode, logical_block)
            .map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)? as usize;
        if block == 0 {
            break;
        }
        read_block(runtime, block).map_err(|_| nanami_runtime::OS_RESPONSE_FATAL)?;
        let mut offset = 0usize;
        while offset < runtime.block_size {
            let Some(entry) = parse_directory_entry(
                runtime.block_shm as usize + offset,
                runtime.block_size - offset,
            ) else {
                return Err(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR);
            };
            if entry.inode != 0
                && entry.name_len == name.len()
                && unsafe { bytes_eq(entry.name_ptr, name.as_ptr(), name.len()) }
            {
                return Ok(entry.inode);
            }
            offset += entry.record_len;
        }
        logical_block += 1;
    }
    Err(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)
}

fn alloc_inode(runtime: &mut Ext2Runtime) -> Result<usize, RequestError> {
    let inodes_per_group = runtime.superblock.inodes_per_group as usize;
    let mut group = 0usize;
    while group < runtime.group_count {
        let start_bit = if group == 0 {
            EXT2_GOOD_OLD_FIRST_INO
        } else {
            0
        };
        let remaining =
            (runtime.superblock.inodes_count as usize).saturating_sub(group * inodes_per_group);
        let limit = min(inodes_per_group, remaining);
        if let Some(bit) = alloc_bitmap_bit(
            runtime,
            runtime.groups[group].inode_bitmap_block as usize,
            start_bit,
            limit,
        )? {
            adjust_free_count(runtime, group, true, -1)?;
            return Ok(group * inodes_per_group + bit + 1);
        }
        group += 1;
    }
    Err(RequestError::Unsupported)
}

fn free_inode(runtime: &mut Ext2Runtime, inode: usize) -> Result<(), RequestError> {
    if inode == 0 || inode > runtime.superblock.inodes_count as usize {
        return Err(RequestError::InvalidArgument);
    }
    let directory = read_inode(runtime, inode as u32)?.mode & EXT2_S_IFMT == EXT2_S_IFDIR;
    // Forget data identities before any failure can leave the number reusable.
    runtime.block_cache.retire_inode(inode as u32);
    // Retire the on-disk inode before releasing its allocation bit. Leaving a
    // live mode/link count here makes fsck resurrect an already freed inode.
    write_inode(runtime, inode as u32, Ext2Inode {
        uid: 0, gid: 0, atime: 0, mtime: 0, ctime: 0,
        mode: 0,
        size: 0,
        links_count: 0,
        sectors: 0,
        block: [0; EXT2_INODE_BLOCK_POINTERS],
    })?;
    let group = (inode - 1) / runtime.superblock.inodes_per_group as usize;
    let bit = (inode - 1) % runtime.superblock.inodes_per_group as usize;
    clear_bitmap_bit(
        runtime,
        runtime.groups[group].inode_bitmap_block as usize,
        bit,
    )?;
    invalidate_cached_inode(runtime, inode as u32);
    invalidate_cached_dentries_for_inode(runtime, inode as u32);
    adjust_free_count(runtime, group, true, 1)?;
    if directory {
        directory_accounting::adjust_used_directories(runtime, inode as u32, -1)?;
    }
    Ok(())
}

fn free_inode_blocks(runtime: &mut Ext2Runtime, inode: Ext2Inode) -> Result<(), RequestError> {
    if inode.mode & EXT2_S_IFMT == EXT2_S_IFLNK && inode.sectors == 0 {
        return Ok(());
    }
    let mut i = 0usize;
    while i < EXT2_MAX_DIRECT_BLOCKS {
        if inode.block[i] != 0 {
            free_block(runtime, inode.block[i] as usize)?;
        }
        i += 1;
    }
    if inode.block[EXT2_SINGLE_INDIRECT_INDEX] != 0 {
        let indirect_block = inode.block[EXT2_SINGLE_INDIRECT_INDEX] as usize;
        let mut entry = 0usize;
        while entry < indirect_entries_per_block(runtime) {
            read_block(runtime, indirect_block)?;
            let block = r32(runtime.block_shm as usize + entry * 4);
            if block != 0 {
                free_block(runtime, block as usize)?;
            }
            entry += 1;
        }
        free_block(runtime, indirect_block)?;
    }
    if inode.block[EXT2_DOUBLE_INDIRECT_INDEX] != 0 {
        let double_block = inode.block[EXT2_DOUBLE_INDIRECT_INDEX] as usize;
        let entries = indirect_entries_per_block(runtime);
        let mut first = 0usize;
        while first < entries {
            read_block(runtime, double_block)?;
            let indirect_block = r32(runtime.block_shm as usize + first * 4);
            if indirect_block != 0 {
                let indirect_block = indirect_block as usize;
                let mut second = 0usize;
                while second < entries {
                    read_block(runtime, indirect_block)?;
                    let block = r32(runtime.block_shm as usize + second * 4);
                    if block != 0 {
                        free_block(runtime, block as usize)?;
                    }
                    second += 1;
                }
                free_block(runtime, indirect_block)?;
            }
            first += 1;
        }
        free_block(runtime, double_block)?;
    }
    Ok(())
}

fn clear_bitmap_bit(
    runtime: &mut Ext2Runtime,
    bitmap_block: usize,
    bit: usize,
) -> Result<(), RequestError> {
    read_block(runtime, bitmap_block)?;
    let addr = runtime.block_shm as usize + bit / 8;
    let byte = unsafe { *(addr as *const u8) };
    unsafe {
        *(addr as *mut u8) = byte & !(1u8 << (bit % 8));
    }
    write_block(runtime, bitmap_block)
}

fn find_session(runtime: &Ext2Runtime, pid: Word) -> Option<ClientSession> {
    let mut i = 0usize;
    while i < runtime.sessions.len() {
        let s = runtime.sessions[i];
        if s.active && s.pid == pid {
            return Some(s);
        }
        i += 1;
    }
    None
}

fn alloc_handle(
    runtime: &mut Ext2Runtime,
    owner_pid: Word,
    inode_no: u32,
    inode: Ext2Inode,
) -> Option<usize> {
    let i = vacant_handle(runtime)?;
    let open_generation = runtime.next_open_generation;
    // Exhausted generations disable the optional owned async reads.
    runtime.next_open_generation = open_generation.checked_add(1).filter(|_| open_generation != 0).unwrap_or(0);
    runtime.handles[i] = FileHandle {
        active: true,
        close_pending: false,
        may_be_unlinked: inode.links_count == 0,
        owner_pid,
        open_generation,
        inode: inode_no,
        size: inode.size,
        mode: inode.mode,
        read_grant: read_grants::Grant::EMPTY,
        cursor: None, sequential_reads: 0, stream_end: 0,
    };
    Some(i)
}

// Handles, cursor cache entries and read grants all use stable slot numbers.
// Reserve both vectors before a create/truncate operation can take effect.
fn vacant_handle(runtime: &mut Ext2Runtime) -> Option<usize> {
    let index = runtime.handle_slots.candidate(&runtime.handles);
    if index < runtime.handles.len() { return Some(index); }
    if index == MAX_HANDLES { return None; }
    runtime.handles.try_reserve(1).ok()?;
    runtime.directory_cursors.ensure_slot(index)?;
    runtime.watches.reserve_handle(index)?;
    runtime.handles.push(FileHandle::EMPTY);
    Some(index)
}

fn file_kind(mode: u16) -> Word {
    match mode & EXT2_S_IFMT {
        EXT2_S_IFDIR => nanami_client::vfs::VFS_FILE_TYPE_DIRECTORY,
        EXT2_S_IFREG => nanami_client::vfs::VFS_FILE_TYPE_REGULAR,
        EXT2_S_IFSOCK => nanami_client::vfs::VFS_FILE_TYPE_SOCKET,
        EXT2_S_IFLNK => nanami_client::vfs::VFS_FILE_TYPE_SYMLINK,
        _ => nanami_client::vfs::VFS_FILE_TYPE_UNKNOWN,
    }
}

fn ext2_file_type(mode: u16) -> u8 {
    match mode & EXT2_S_IFMT {
        EXT2_S_IFDIR => EXT2_FT_DIR,
        EXT2_S_IFREG => EXT2_FT_REG_FILE,
        EXT2_S_IFSOCK => EXT2_FT_SOCK,
        EXT2_S_IFLNK => EXT2_FT_SYMLINK,
        _ => 0,
    }
}

fn ext2_dirent_file_type_to_vfs(file_type: u8) -> Word {
    match file_type {
        1 => nanami_client::vfs::VFS_FILE_TYPE_REGULAR,
        2 => nanami_client::vfs::VFS_FILE_TYPE_DIRECTORY,
        EXT2_FT_SOCK => nanami_client::vfs::VFS_FILE_TYPE_SOCKET,
        EXT2_FT_SYMLINK => nanami_client::vfs::VFS_FILE_TYPE_SYMLINK,
        _ => nanami_client::vfs::VFS_FILE_TYPE_UNKNOWN,
    }
}

fn pack_stat(size: Word, kind: Word) -> Word {
    (size & nanami_client::vfs::VFS_STAT_SIZE_MASK)
        | (kind << nanami_client::vfs::VFS_STAT_TYPE_SHIFT)
}

fn align4(value: usize) -> usize {
    (value + 3) & !3
}

fn add_signed_u32(value: u32, delta: i32) -> u32 {
    if delta >= 0 {
        value.saturating_add(delta as u32)
    } else {
        value.saturating_sub((-delta) as u32)
    }
}

fn add_signed_u16(value: u16, delta: i32) -> u16 {
    if delta >= 0 {
        value.saturating_add(delta as u16)
    } else {
        value.saturating_sub((-delta) as u16)
    }
}

unsafe fn write_word(dst: *mut u8, value: Word) {
    let mut i = 0usize;
    while i < core::mem::size_of::<Word>() {
        *dst.add(i) = (value >> (i * 8)) as u8;
        i += 1;
    }
}

fn write_ext2_directory_entry(
    offset: usize,
    inode: u32,
    record_len: u16,
    name_len: u8,
    file_type: u8,
    name: &[u8],
) {
    w32_mem(offset + 0, inode);
    w16_mem(offset + 4, record_len);
    unsafe {
        *((offset + 6) as *mut u8) = name_len;
        *((offset + 7) as *mut u8) = file_type;
        ptr::copy_nonoverlapping(name.as_ptr(), (offset + 8) as *mut u8, name_len as usize);
    }
}

unsafe fn write_ext2_directory_entry_from_ptr(
    offset: usize,
    inode: u32,
    record_len: u16,
    name_len: u8,
    file_type: u8,
    name: *const u8,
) {
    w32_mem(offset + 0, inode);
    w16_mem(offset + 4, record_len);
    *((offset + 6) as *mut u8) = name_len;
    *((offset + 7) as *mut u8) = file_type;
    ptr::copy_nonoverlapping(name, (offset + 8) as *mut u8, name_len as usize);
}

fn r16(addr: usize) -> u16 {
    unsafe { (*(addr as *const u8) as u16) | ((*(addr as *const u8).add(1) as u16) << 8) }
}

fn r32(addr: usize) -> u32 {
    unsafe {
        (*(addr as *const u8) as u32)
            | ((*(addr as *const u8).add(1) as u32) << 8)
            | ((*(addr as *const u8).add(2) as u32) << 16)
            | ((*(addr as *const u8).add(3) as u32) << 24)
    }
}

fn w16_mem(addr: usize, value: u16) {
    unsafe {
        *(addr as *mut u8) = value as u8;
        *((addr + 1) as *mut u8) = (value >> 8) as u8;
    }
}

fn w32_mem(addr: usize, value: u32) {
    unsafe {
        *(addr as *mut u8) = value as u8;
        *((addr + 1) as *mut u8) = (value >> 8) as u8;
        *((addr + 2) as *mut u8) = (value >> 16) as u8;
        *((addr + 3) as *mut u8) = (value >> 24) as u8;
    }
}

fn log_error(prefix: &str, e: RequestError) -> nanami_runtime::NanamiError {
    log_request_error(prefix, e);
    e.into()
}

fn log_request_error(prefix: &str, e: RequestError) {
    nanami_runtime::print!("{}{}\n", prefix, e);
}

fn map_request_error_to_status(e: RequestError) -> Word {
    match e {
        RequestError::InvalidArgument => nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        RequestError::Unsupported => nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
        RequestError::Transport | RequestError::Protocol => nanami_runtime::OS_RESPONSE_FATAL,
        RequestError::Status(status) => status,
    }
}

nanami_runtime::nanami_entry!(nanami_main);
