//! Production ext2 transfer/cache loops; block IPC and inode mapping are mocked.
#![allow(dead_code)]
extern crate alloc;
extern crate self as nanami_runtime;
extern crate self as nanami_client;
use std::{cell::RefCell, cmp::min, ptr};
pub use std::{print, println};
#[path = "../../../nanami/servers/libs/nanami-runtime/src/diagnostics.rs"]
pub mod diagnostics;
pub type Word = usize;
pub const OS_RESPONSE_OK: Word = 0;
pub const OS_RESPONSE_INVALID_ARGUMENT: Word = 1;
pub const OS_RESPONSE_PERMISSION_DENIED: Word = 2;
pub const OS_RESPONSE_INVALID_DESCRIPTOR: Word = 3;
pub const OS_RESPONSE_ILLEGAL_OPERATION: Word = 4;
pub const OS_RESPONSE_FATAL: Word = 5;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestError {
    InvalidArgument,
    Protocol,
    Transport,
    Unsupported,
    Status(Word),
}

const EXT2_S_IFMT: u16 = 0xf000;
const EXT2_S_IFREG: u16 = 0x8000;
const BLOCK_READ_RETRY_LIMIT: usize = 4;
const EXT2_MAX_DIRECT_BLOCKS: usize = 12;
const BLOCK_SIZE: usize = 1024;
const BUFFER_SIZE: usize = 16 * BLOCK_SIZE;
const SLOT_TIMER_SERVICE: Word = 24;
pub const PROCESS_SLOT_NOTIFICATION: Word = 18;

#[derive(Clone, Copy)]
struct Ext2Inode {
    size: u32,
}
#[derive(Clone, Copy)]
struct ClientSession {
    shm_local: Word,
    shm_size: Word,
}
#[path = "../../../nanami/servers/core-services/ext2-server/src/file_versions.rs"]
mod file_versions;
#[derive(Default)]
struct Ext2Superblock {
    first_data_block: u32,
    blocks_per_group: u32,
}
struct Ext2GroupDescriptor {
    block_count: u32,
    block_bitmap_block: u32,
    inode_bitmap_block: u32,
    inode_table_block: u32,
}
struct Ext2Runtime {
    metadata: metadata_revision::Publisher<2>,
    superblock: Ext2Superblock,
    groups: Vec<Ext2GroupDescriptor>,
    group_count: usize,
    file_versions: file_versions::Versions,
    mapped_pages: MappedPages,
    block_port: Word,
    block_shm: Word,
    read_view: Word,
    block_shm_size: Word,
    block_size: usize,
    device_blocks_per_block: usize,
    block_count: usize,
    block_cache: block_cache::BlockCache,
    writeback: writeback::Writeback,
    frozen_by: Option<Word>,
    handles: [FileHandle; 2],
    mapping: Vec<u32>,
    scratch: Box<[u8]>,
    directory_invalidations: usize,
}
#[derive(Default)]
struct MappedPages {
    pinned: bool,
    updates: RefCell<Vec<(u32, usize, Vec<u8>)>>,
}
mod mapped_pages {
    use super::*;
    pub(super) fn submit(_: &mut Ext2Runtime, _: Option<u32>, _: usize, _: usize) -> Result<(), RequestError> {
        Ok(())
    }
}
impl MappedPages {
    fn has_writers(&self) -> bool { self.pinned }
    fn pins_tail(&self, _: u32, size: usize) -> bool { self.pinned && size % 4096 != 0 }
    unsafe fn update(&self, inode: u32, offset: usize, source: Word, bytes: usize) {
        self.updates.borrow_mut().push((inode, offset,
            std::slice::from_raw_parts(source as *const u8, bytes).to_vec()));
    }
}

mod directory {
    pub(super) fn invalidate(runtime: &mut super::Ext2Runtime) {
        runtime.directory_invalidations += 1;
    }
}

mod file_io {
    pub(super) fn reclaim_closed_inodes(runtime: &mut super::Ext2Runtime) -> Result<(), super::RequestError> {
        assert!(runtime.frozen_by.is_none());
        Ok(())
    }
}

struct FileHandle {
    active: bool,
    owner_pid: Word,
    inode: u32,
    mode: u16,
}
fn find_session(runtime: &Ext2Runtime, pid: Word) -> Option<ClientSession> {
    if pid == 16 {
        Some(ClientSession {
            shm_local: runtime.scratch.as_ptr() as Word,
            shm_size: runtime.scratch.len(),
        })
    } else {
        None
    }
}
fn log_request_error(_message: &str, _error: RequestError) {}
pub mod ipc {
    use super::*;
    #[derive(Clone, Copy)]
    pub struct ServiceRequest {
        pub identifier: Word,
        pub code: Word,
        pub arg0: Word,
        pub arg2: Word,
    }
    pub fn process_slot_descriptor(slot: Word) -> Word {
        slot
    }
    pub fn bind_current_thread_notification(_slot: Word) -> Result<(), RequestError> {
        Ok(())
    }
}
use ipc::ServiceRequest;
pub mod vfs {
    pub use nanami_uapi::vfs::*;
}
pub mod power {
    pub const ACPI_SERVICE: &str = "acpi-service";
}
pub fn connect_service_by_name_with_pid(name: &str, slot: Word) -> Result<Word, RequestError> {
    assert_eq!((name, slot), (power::ACPI_SERVICE, 25));
    FAKE.with(|fake| {
        let mut fake = fake.borrow_mut();
        if fake.power_connected {
            return Err(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION));
        }
        fake.power_connected = true;
        Ok(8)
    })
}
pub mod registry {
    use super::*;
    pub fn connect_timer_service(_slot: Word) -> Result<(), RequestError> {
        Ok(())
    }
}
pub mod timer {
    use super::*;
    pub fn timer_service_sleep_async_on_notification_milliseconds(
        port: Word,
        ms: Word,
        slot: Word,
    ) -> Result<(), RequestError> {
        assert_eq!((port, ms, slot), (24, 1000, 18));
        FAKE.with(|fake| {
            let mut fake = fake.borrow_mut();
            fake.alarms += 1;
            fake.timer_error.map_or(Ok(()), Err)
        })
    }
}

#[derive(Default)]
struct Fake {
    power_connected: bool,
    disk: Vec<u8>,
    durable: Vec<u8>,
    shm: usize,
    shm_bytes: usize,
    view: usize,
    view_reads: usize,
    view_offset: usize,
    hints: Vec<(Word, Word)>,
    reads: Vec<(usize, usize)>,
    read_error: Option<usize>,
    unreadable: Option<usize>,
    writes: Vec<(usize, usize)>,
    inode_writes: usize,
    inode_recounts: usize,
    write_result: Option<Result<usize, RequestError>>,
    flush_error: Option<RequestError>,
    events: Vec<(char, usize, usize)>,
    alarms: usize,
    timer_error: Option<RequestError>,
    next_block: usize,
}
thread_local! { static FAKE: RefCell<Fake> = RefCell::new(Fake::default()); }
pub fn yield_now() {}
pub mod block {
    use super::*;
    pub fn block_device_open_read_view(_: Word, bytes: Word) -> Result<(Word, Word), RequestError> {
        FAKE.with_borrow(|f| Ok((f.view, bytes)))
    }
    pub fn block_device_prefetch_view(_: Word, first: Word, count: Word) -> Result<(), RequestError> {
        FAKE.with_borrow_mut(|f| f.hints.push((first, count)));
        // A refused hint cannot affect the demand's result.
        Err(RequestError::Unsupported)
    }
    pub fn block_device_read_view(
        port: Word, first: Word, count: Word,
    ) -> Result<(Word, Word), RequestError> {
        let (scratch, offset) = FAKE.with_borrow_mut(|f| {
            assert_ne!(f.view, 0);
            f.view_reads += 1;
            (std::mem::replace(&mut f.shm, f.view), f.view_offset)
        });
        let result = if offset.checked_add(count * BLOCK_SIZE)
            .is_some_and(|end| end <= FAKE.with_borrow(|f| f.shm_bytes))
        {
            block_device_read(port, first, count, offset)
        } else { Ok(count * BLOCK_SIZE) };
        FAKE.with_borrow_mut(|f| f.shm = scratch);
        result.map(|n| (n, offset))
    }
    pub fn block_device_read(
        _port: Word,
        first: Word,
        count: Word,
        offset: Word,
    ) -> Result<Word, RequestError> {
        FAKE.with(|fake| {
            let mut fake = fake.borrow_mut();
            assert!(offset + count * BLOCK_SIZE <= fake.shm_bytes);
            fake.reads.push((first, count));
            let bytes = count * BLOCK_SIZE;
            if fake.read_error == Some(first) || fake.unreadable.is_some_and(|b| (first..first + count).contains(&b)) {
                unsafe { ptr::write_bytes((fake.shm + offset) as *mut u8, 0xee, bytes.min(3)); }
                return Err(RequestError::Transport);
            }
            unsafe {
                ptr::copy_nonoverlapping(
                    fake.disk.as_ptr().add(first * BLOCK_SIZE),
                    (fake.shm + offset) as *mut u8,
                    bytes,
                );
            }
            Ok(bytes)
        })
    }
    pub fn block_device_write(
        _port: Word,
        first: Word,
        count: Word,
        offset: Word,
    ) -> Result<Word, RequestError> {
        assert_eq!(offset, 0);
        FAKE.with(|fake| {
            let mut fake = fake.borrow_mut();
            fake.writes.push((first, count));
            fake.events.push(('W', first, count));
            let bytes = count * BLOCK_SIZE;
            let result = fake.write_result.unwrap_or(Ok(bytes));
            // A transport failure may also have committed a prefix.
            let committed = result.unwrap_or(BLOCK_SIZE).min(bytes);
            unsafe {
                ptr::copy_nonoverlapping(
                    fake.shm as *const u8,
                    fake.disk.as_mut_ptr().add(first * BLOCK_SIZE),
                    committed,
                );
            }
            result
        })
    }
    pub fn block_device_flush(_port: Word) -> Result<(), RequestError> {
        FAKE.with(|fake| {
            let mut fake = fake.borrow_mut();
            fake.events.push(('F', 0, 0));
            if let Some(error) = fake.flush_error {
                return Err(error);
            }
            fake.durable = fake.disk.clone();
            Ok(())
        })
    }
}
#[path = "../../../nanami/servers/core-services/ext2-server/src/block_cache.rs"]
mod block_cache;
#[path = "../../../nanami/servers/core-services/ext2-server/src/metadata_revision.rs"]
mod metadata_revision;
#[path = "../../../nanami/servers/core-services/ext2-server/src/block_io.rs"]
mod block_io;
#[path = "../../../nanami/servers/core-services/ext2-server/src/bitmap_alloc.rs"]
mod bitmap_alloc;
#[path = "../../../nanami/servers/core-services/ext2-server/src/bitmap_search.rs"]
mod bitmap_search;
#[path = "../../../nanami/servers/core-services/ext2-server/src/writeback.rs"]
mod writeback;
use block_io::*;
#[path = "../../../nanami/servers/core-services/ext2-server/src/data_io.rs"]
mod data_io;
use data_io::*;

fn max_file_blocks(_runtime: &Ext2Runtime) -> usize {
    512
}
// Storage transfer tests model the logical mapping; production direct/indirect
// table scanning is exercised separately by ext2-data-run.rs.
std::thread_local! {
    static RUN_CALLS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

fn get_data_run(
    runtime: &mut Ext2Runtime,
    inode: &Ext2Inode,
    logical: usize,
    maximum: usize,
) -> Result<(u32, usize), RequestError> {
    modeled_run(runtime, inode, logical, maximum, false)
}

fn get_read_data_run(
    runtime: &mut Ext2Runtime, inode: &Ext2Inode, logical: usize, maximum: usize,
) -> Result<(u32, usize), RequestError> {
    modeled_run(runtime, inode, logical, maximum, true)
}

// The flat storage fixture has no real indirect tables. Actual parent
// residency, EOF and leaf batching are exercised by ext2-data-run.
mod data_run {
    use super::*;

    pub(super) fn plan_leaf_batch(
        _: &mut Ext2Runtime, _: &Ext2Inode, _: usize, _: usize,
    ) -> Option<(usize, usize)> { None }

    pub(super) fn plan_read_data_run(
        runtime: &mut Ext2Runtime, inode: &Ext2Inode, logical: usize, maximum: usize,
    ) -> Result<Result<(u32, usize), usize>, RequestError> {
        get_read_data_run(runtime, inode, logical, maximum).map(Ok)
    }
}

fn modeled_run(
    runtime: &mut Ext2Runtime, inode: &Ext2Inode, logical: usize, maximum: usize, holes: bool,
) -> Result<(u32, usize), RequestError> {
    RUN_CALLS.with(|calls| calls.set(calls.get() + 1));
    let first = get_data_block(runtime, inode, logical)?;
    let mut count = 1;
    if holes && first == 0 {
        while count < maximum && runtime.mapping.get(logical + count) == Some(&0) {
            count += 1;
        }
    }
    if first != 0 {
        while count < maximum {
            match get_data_block(runtime, inode, logical + count) {
                Ok(next) if next != 0 && next as usize == first as usize + count => {
                    count += 1;
                }
                _ => break,
            }
        }
    }
    Ok((first, count))
}

fn get_data_block(
    runtime: &mut Ext2Runtime,
    _inode: &Ext2Inode,
    logical: usize,
) -> Result<u32, RequestError> {
    // Simulate indirect-block traversal clobbering the shared scratch buffer.
    runtime.scratch.fill(0xbb);
    runtime
        .mapping
        .get(logical)
        .copied()
        .ok_or(RequestError::InvalidArgument)
}
// Flat mapping tests have no allocation bitmap. allocation-run.rs drives
// the real indirect allocator with the production block cache and counters.
mod allocation_run {
    use super::*;
    pub(super) fn extend(
        _: &mut Ext2Runtime, _: &mut Ext2Inode, _: usize, _: usize, _: usize,
        _: impl FnOnce(&mut Ext2Runtime, usize, usize) -> Result<(), RequestError>,
    ) -> Result<usize, RequestError> { Ok(0) }
}

fn ensure_data_block_with(
    runtime: &mut Ext2Runtime,
    _inode: &mut Ext2Inode,
    logical: usize,
    initialize: impl FnOnce(&mut Ext2Runtime, usize) -> Result<(), RequestError>,
) -> Result<u32, RequestError> {
    if runtime.mapping[logical] == 0 {
        let block = FAKE.with(|fake| {
            let mut fake = fake.borrow_mut();
            let block = fake.next_block;
            fake.next_block += 1;
            block as u32
        });
        initialize(runtime, block as usize)?;
        runtime.mapping[logical] = block;
    }
    Ok(runtime.mapping[logical])
}
fn write_inode(
    _runtime: &mut Ext2Runtime,
    _inode_no: u32,
    _inode: Ext2Inode,
) -> Result<(), RequestError> {
    FAKE.with(|fake| {
        let mut fake = fake.borrow_mut();
        fake.inode_writes += 1;
        fake.inode_recounts += 1;
    });
    Ok(())
}
fn write_inode_accounted(
    _runtime: &mut Ext2Runtime,
    _inode_no: u32,
    _inode: Ext2Inode,
) -> Result<(), RequestError> {
    FAKE.with(|fake| fake.borrow_mut().inode_writes += 1);
    Ok(())
}
fn map_request_error_to_status(_error: RequestError) -> Word {
    OS_RESPONSE_FATAL
}

fn runtime(mapping: Vec<u32>) -> Ext2Runtime {
    runtime_with_window(mapping, BUFFER_SIZE, 128 * BLOCK_SIZE)
}

fn runtime_with_window(mapping: Vec<u32>, window: usize, cache_budget: usize) -> Ext2Runtime {
    let mut scratch = vec![0xcc; window].into_boxed_slice();
    FAKE.with(|fake| {
        *fake.borrow_mut() = Fake {
            disk: vec![0x77; 1024 * BLOCK_SIZE],
            durable: vec![0x77; 1024 * BLOCK_SIZE],
            shm: scratch.as_mut_ptr() as usize,
            shm_bytes: window,
            next_block: 512,
            ..Fake::default()
        }
    });
    Ext2Runtime {
        metadata: metadata_revision::Publisher::new(),
        superblock: Ext2Superblock::default(),
        groups: Vec::new(),
        group_count: 0,
        file_versions: file_versions::Versions::new(),
        mapped_pages: MappedPages::default(),
        block_port: 1,
        block_shm: scratch.as_mut_ptr() as usize,
        read_view: 0,
        block_shm_size: window,
        block_size: BLOCK_SIZE,
        device_blocks_per_block: 1,
        block_count: 1024,
        block_cache: {
            let mut cache = block_cache::BlockCache::new(BLOCK_SIZE, cache_budget, window.min(cache_budget));
            assert_eq!(cache.reserve_transfer(window), window);
            cache
        },
        writeback: writeback::Writeback::new(Some(SLOT_TIMER_SERVICE)),
        frozen_by: None,
        handles: [
            FileHandle {
                active: true,
                owner_pid: 16,
                inode: 42,
                mode: EXT2_S_IFREG,
            },
            FileHandle {
                active: false,
                owner_pid: 16,
                inode: 43,
                mode: EXT2_S_IFREG,
            },
        ],
        mapping,
        scratch,
        directory_invalidations: 0,
    }
}
fn write(
    runtime: &mut Ext2Runtime,
    inode: &mut Ext2Inode,
    offset: usize,
    input: &[u8],
) -> Result<usize, Word> {
    write_file(
        runtime,
        ClientSession {
            shm_local: input.as_ptr() as Word,
            shm_size: input.len(),
        },
        inode,
        7,
        offset,
        input.len(),
        0,
    )
}

#[path = "block-allocation.rs"]
mod block_allocation_tests;
mod cache;
mod shutdown;
mod transfers;
#[path = "writeback-tests.rs"]
mod writeback_tests;
