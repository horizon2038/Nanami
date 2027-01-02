//! Run the real ext2 completion loop with a device that can hold DMA pending.
#![allow(dead_code)]
extern crate alloc;
extern crate self as nanami_client;
extern crate self as nanami_runtime;

use std::cell::RefCell;
pub use std::println;
type Word = usize;
use nanami_uapi::ipc::ServiceRequest;
use nanami_uapi::os::{
    OS_RESPONSE_FATAL, OS_RESPONSE_ILLEGAL_OPERATION, OS_RESPONSE_INVALID_ARGUMENT,
    OS_RESPONSE_INVALID_DESCRIPTOR, OS_RESPONSE_OK, OS_RESPONSE_PERMISSION_DENIED,
};

pub const PROCESS_SLOT_NOTIFICATION: Word = 21;
const WORKER: Word = 10;
const CONTROLLER: Word = 11;
const CHANNEL: Word = 101;
const GRANT: Word = 201;
const BLOCK: usize = 4096;
const POSIX: Word = 12;
const EXT2_S_IFMT: u16 = 0xf000;
const EXT2_S_IFREG: u16 = 0x8000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestError {
    InvalidArgument,
    Protocol,
    Transport,
    Unsupported,
    Status(Word),
}

#[derive(Clone, Copy)]
struct FileHandle {
    active: bool,
    owner_pid: Word,
    mode: u16,
    open_generation: Word,
    version: Word,
}

#[derive(Clone, Copy)]
struct ClientSession {
    shm_local: Word,
    shm_size: usize,
}

struct Delegate {
    active: bool,
    owner_pid: Word,
    peer_pid: Word,
}

struct Ext2Runtime {
    delegated_sessions: [Delegate; 1],
    async_read: async_read::Reads,
    block_port: Word,
    block_shm: Word,
    block_shm_size: usize,
    block_size: usize,
    block_count: usize,
    device_blocks_per_block: usize,
    handles: [FileHandle; 1],
    block_cache: block_cache::BlockCache,
    valid_grant: bool,
    file_window: ClientSession,
    inode_bytes: usize,
}

fn find_session(_: &Ext2Runtime, pid: Word) -> Option<usize> {
    matches!(pid, POSIX | CONTROLLER).then_some(0)
}

#[path = "../../nanami/servers/core-services/ext2-server/src/async_read.rs"]
mod async_read;
#[path = "../../nanami/servers/core-services/ext2-server/src/block_cache.rs"]
mod block_cache;

pub mod vfs {
    pub use nanami_uapi::vfs::*;
}

#[derive(Default)]
struct Device {
    releases: Vec<(Word, Word)>,
    alive: Option<Result<bool, RequestError>>,
    window: Word,
    completion: Word,
    cache: Word,
    pending: Option<Word>,
    tickets: Word,
    notifications: usize,
    ready: bool,
    failed: bool,
    writeback: bool,
    read_open_error: Option<RequestError>,
    flush_opens: usize,
    write_bytes: usize,
    wrote: Vec<u8>,
    barriers: usize,
    scratch: usize,
    periodic_writes: Vec<(Word, u8)>,
    staging: Option<(Word, Word)>,
    staged: Option<(Word, Word)>,
    short_write: bool,
    fail_write: Option<Word>,
}

thread_local! {
    static DEVICE: RefCell<Device> = RefCell::new(Device::default());
}

pub mod block {
    use super::*;
    pub use nanami_uapi::block::BLOCK_DEVICE_READ_NOTIFICATION;

    pub fn block_device_open_async_flush(port: Word, slot: Word) -> Result<(), RequestError> {
        assert_eq!((port, slot), (3, PROCESS_SLOT_NOTIFICATION));
        DEVICE.with_borrow_mut(|device| {
            device.flush_opens += 1;
            if device.writeback { Ok(()) } else { Err(RequestError::Unsupported) }
        })
    }

    pub fn block_device_open_periodic_writes(port: Word) -> Result<(Word, Word), RequestError> {
        assert_eq!(port, 3);
        DEVICE.with_borrow(|device| device.staging.ok_or(RequestError::Unsupported))
    }

    pub fn block_device_open_async_read(
        _: Word,
        bytes: Word,
        _: Word,
    ) -> Result<(Word, Word), RequestError> {
        DEVICE.with_borrow(|device| match device.read_open_error {
            Some(error) => Err(error),
            None => Ok((device.window, bytes)),
        })
    }

    pub fn block_device_submit_read(
        _: Word,
        block: Word,
        count: Word,
        offset: Word,
    ) -> Result<(Word, bool), RequestError> {
        assert_eq!((block, count, offset), (40, 1, 0));
        DEVICE.with_borrow_mut(|device| {
            assert!(device.pending.is_none());
            device.tickets += 1;
            device.pending = Some(device.tickets);
            Ok((device.tickets, false))
        })
    }

    pub fn block_device_collect_read(_: Word, ticket: Word) -> Result<Option<Word>, RequestError> {
        DEVICE.with_borrow_mut(|device| {
            assert_eq!(device.pending, Some(ticket));
            if device.failed {
                return Err(RequestError::Transport);
            }
            if !device.ready {
                return Ok(None);
            }
            device.pending = None;
            unsafe { std::ptr::write_bytes(device.window as *mut u8, 0x5a, BLOCK) };
            Ok(Some(BLOCK))
        })
    }

    pub fn block_device_flush(_: Word) -> Result<(), RequestError> {
        panic!("read completion must not flush")
    }

    pub fn block_device_write(_: Word, start: Word, count: Word, offset: Word) -> Result<Word, RequestError> {
        DEVICE.with_borrow_mut(|device| {
            assert!(device.writeback && device.pending.is_none());
            assert_eq!((count, offset), (1, 0));
            if device.fail_write == Some(start) {
                return Err(RequestError::Transport);
            }
            let bytes = unsafe { std::slice::from_raw_parts(device.scratch as *const u8, BLOCK) };
            assert!(bytes.iter().all(|&byte| byte == bytes[0]));
            device.periodic_writes.push((start, bytes[0]));
            Ok(BLOCK)
        })
    }

    pub fn block_device_async_writeback_supported(_: Word) -> Result<bool, RequestError> {
        DEVICE.with_borrow(|device| Ok(device.writeback))
    }

    pub fn block_device_submit_write(_: Word, block: Word, count: Word) -> Result<(Word, bool), RequestError> {
        assert_eq!((block, count), (30, 1));
        DEVICE.with_borrow_mut(|device| {
            assert!(device.pending.is_none());
            device.tickets += 1;
            device.pending = Some(device.tickets);
            device.write_bytes = count * BLOCK;
            Ok((device.tickets, false))
        })
    }

    pub fn block_device_submit_write_at(
        port: Word, first: Word, count: Word, offset: Word,
    ) -> Result<(Word, bool), RequestError> {
        DEVICE.with_borrow_mut(|d| {
            assert_eq!(port, 3);
            assert!(d.pending.is_none() && d.staged.is_none());
            assert!(offset + count * BLOCK <= d.staging.unwrap().1);
            if d.fail_write == Some(first) {
                return Err(RequestError::Transport);
            }
            d.staged = Some((first, offset));
            d.tickets += 1;
            d.pending = Some(d.tickets);
            d.write_bytes = count * BLOCK;
            Ok((d.tickets, false))
        })
    }

    pub fn block_device_submit_flush(_: Word) -> Result<(Word, bool), RequestError> {
        DEVICE.with_borrow_mut(|device| {
            assert!(device.pending.is_none());
            device.tickets += 1;
            device.pending = Some(device.tickets);
            device.write_bytes = 0;
            Ok((device.tickets, false))
        })
    }

    pub fn block_device_collect_writeback(_: Word, ticket: Word, wait: bool) -> Result<Option<Word>, RequestError> {
        DEVICE.with_borrow_mut(|device| {
            assert_eq!(device.pending, Some(ticket));
            if device.failed {
                return Err(RequestError::Transport);
            }
            if !(device.ready || wait) {
                return Ok(None);
            }
            device.pending = None;
            device.ready = false;
            let count = device.write_bytes;
            if count == 0 {
                device.barriers += 1;
            } else if let Some((first, offset)) = device.staged.take() {
                let address = device.staging.unwrap().0 + offset;
                let snapshot = unsafe { std::slice::from_raw_parts(address as *const u8, count) };
                for (i, bytes) in snapshot.chunks_exact(BLOCK).enumerate() {
                    assert!(bytes.iter().all(|&b| b == bytes[0]));
                    device.periodic_writes.push((first + i, bytes[0]));
                }
                if device.short_write {
                    return Ok(Some(count - 1));
                }
            } else {
                let snapshot = unsafe { std::slice::from_raw_parts(device.window as *const u8, count) };
                device.wrote.extend_from_slice(snapshot);
            }
            Ok(Some(count))
        })
    }
}

pub mod ipc {
    use super::*;

    pub fn process_slot_descriptor(slot: Word) -> Word {
        slot
    }

    pub fn notification_notify(_: Word) -> Result<(), RequestError> {
        DEVICE.with_borrow_mut(|device| device.notifications += 1);
        Ok(())
    }

    pub fn preserve_interrupted_notification(_: Word) {}
}

mod read_grants {
    use super::*;

    pub fn resolve(runtime: &Ext2Runtime, controller: Word, grant: Word) -> Option<(usize, ())> {
        (controller == CONTROLLER && grant == GRANT && runtime.valid_grant).then_some((0, ()))
    }
}

mod file_io {
    use super::*;

    pub fn versioned_file_identity(_: &mut Ext2Runtime, handle: FileHandle) -> Word {
        handle.version << 32 | 7
    }

    pub fn delegated_buffer(
        request: ServiceRequest,
        runtime: &Ext2Runtime,
    ) -> Option<(ClientSession, usize)> {
        (request.identifier == POSIX && request.arg3 >> vfs::VFS_DELEGATE_ID_SHIFT == 1).then_some(
            (
                runtime.file_window,
                request.arg3 & vfs::VFS_DELEGATE_VALUE_MASK,
            ),
        )
    }
}

#[derive(Clone, Copy)]
struct Inode {
    size: usize,
}

mod inode_read {
    use super::*;

    pub fn read_inode_cached(
        runtime: &mut Ext2Runtime,
        inode: u32,
    ) -> Result<Result<Inode, usize>, RequestError> {
        assert_eq!(inode, 7);
        Ok(Ok(Inode {
            size: runtime.inode_bytes,
        }))
    }
}

mod data_run {
    use super::*;

    pub fn plan_read_data_run(
        _: &mut Ext2Runtime,
        inode: &Inode,
        logical: usize,
        count: usize,
    ) -> Result<Result<(u32, usize), usize>, RequestError> {
        assert!(logical < inode.size.div_ceil(BLOCK) && count > 0);
        let first = if inode.size > BLOCK { 39 } else { 40 };
        Ok(Ok((first + logical as u32, 1)))
    }
}

fn map_request_error_to_status(error: RequestError) -> Word {
    match error {
        RequestError::Status(status) => status,
        _ => OS_RESPONSE_FATAL,
    }
}

fn request_notification_port_copy(_: Word, _: Word, _: Word, _: Word) -> Result<(), RequestError> {
    Ok(())
}

fn request_shared_memory(pid: Word, bytes: Word) -> Result<(Word, Word), RequestError> {
    if bytes == 8192 {
        assert_eq!(pid, CONTROLLER);
        return DEVICE.with_borrow(|device| Ok((device.cache, device.cache)));
    }
    assert!(matches!(pid, POSIX | CONTROLLER));
    assert_eq!(bytes, vfs::VFS_FILE_READ_COMPLETION_BYTES);
    DEVICE.with_borrow(|device| Ok((device.completion, device.completion)))
}

fn request_process_alive(_: Word) -> Result<bool, RequestError> {
    DEVICE.with_borrow(|device| device.alive.unwrap_or(Ok(true)))
}

fn request_mapping_release(local: Word, bytes: Word) -> Result<(), RequestError> {
    DEVICE.with_borrow_mut(|device| device.releases.push((local, bytes)));
    Ok(())
}

fn log_request_error(_: &str, _: RequestError) {}

mod writeback {
    use super::*;

    pub(super) fn file_sync_enabled() -> bool { true }
    pub(super) fn prepare_sync(rt: &mut Ext2Runtime, owner: Word, fd: Option<Word>) -> Result<bool, Word> {
        let file = rt.handles.get(fd.unwrap()).ok_or(OS_RESPONSE_INVALID_DESCRIPTOR)?;
        if !file.active || file.owner_pid != owner { return Err(OS_RESPONSE_INVALID_DESCRIPTOR); }
        Ok(rt.block_cache.is_dirty())
    }
    pub(super) fn after_request(_: &mut Ext2Runtime) -> Result<(), RequestError> { Ok(()) }
}

fn flush_blocks(_: &mut Ext2Runtime) -> Result<(), RequestError> {
    panic!("background test must not fall back to synchronous writeback")
}

fn validate_run_in_window(
    runtime: &Ext2Runtime,
    block: usize,
    count: usize,
    capacity: usize,
) -> Result<(), RequestError> {
    assert!(count > 0 && block + count <= runtime.block_count);
    assert!(count * runtime.block_size <= capacity);
    Ok(())
}

struct Fixture {
    runtime: Ext2Runtime,
    _dma: Box<[u8]>,
    scratch: Box<[u8]>,
    output: Box<[u8]>,
    file_output: Box<[u8]>,
    completion: Box<CompletionPage>,
}

#[repr(align(4096))]
struct CompletionPage(vfs::FileReadCompletion);

impl Fixture {
    fn new() -> Self {
        let mut dma = vec![0; BLOCK].into_boxed_slice();
        let mut scratch = vec![0xb5; BLOCK].into_boxed_slice();
        let address = scratch.as_mut_ptr() as Word;
        let mut file_output = vec![0xa5; 2 * BLOCK].into_boxed_slice();
        let completion = Box::new(CompletionPage(vfs::FileReadCompletion {
            ticket: 0.into(),
            status: 0.into(),
            bytes: 0.into(),
        }));
        DEVICE.with_borrow_mut(|device| {
            *device = Device {
                window: dma.as_mut_ptr() as Word,
                scratch: address,
                completion: (&completion.0 as *const vfs::FileReadCompletion) as Word,
                ..Device::default()
            };
        });
        let mut runtime = Ext2Runtime {
            delegated_sessions: [Delegate { active: true, owner_pid: POSIX, peer_pid: CONTROLLER }],
            async_read: async_read::Reads::new(),
            block_port: 3,
            block_shm: address,
            block_shm_size: BLOCK,
            block_size: BLOCK,
            block_count: 256,
            device_blocks_per_block: 1,
            handles: [FileHandle {
                active: true,
                owner_pid: POSIX,
                mode: EXT2_S_IFREG,
                open_generation: 1,
                version: 1,
            }],
            block_cache: block_cache::BlockCache::new(BLOCK, BLOCK * 4, BLOCK),
            valid_grant: true,
            file_window: ClientSession {
                shm_local: file_output.as_mut_ptr() as Word,
                shm_size: file_output.len(),
            },
            inode_bytes: BLOCK,
        };
        async_read::configure(&mut runtime);
        assert_eq!(
            async_read::attach(&mut runtime, WORKER, 25).0,
            OS_RESPONSE_OK
        );
        let mut fixture = Self {
            runtime,
            _dma: dma,
            scratch,
            output: vec![0xa5; BLOCK].into_boxed_slice(),
            file_output,
            completion,
        };
        assert_eq!(
            fixture.file(vfs::VFS_REQUEST_FILE_READ_NOTIFY, 26, 0, 0).0,
            OS_RESPONSE_OK
        );
        fixture
    }

    fn submit(&mut self, channel: Word) -> (Word, Word, Word) {
        let input = async_read::Input {
            channel,
            controller: CONTROLLER,
            grant: GRANT,
            output: self.output.as_mut_ptr() as Word,
            offset: 0,
            bytes: self.output.len(),
        };
        let file = self.runtime.handles[0];
        async_read::submit(&mut self.runtime, WORKER, input, file)
    }

    fn file(&mut self, code: Word, first: Word, offset: Word, bytes: Word) -> (Word, Word, Word) {
        self.file_as(POSIX, code, first, offset, bytes)
    }

    fn file_as(&mut self, identifier: Word, code: Word, first: Word, offset: Word, bytes: Word) -> (Word, Word, Word) {
        async_read::file_request(
            &mut self.runtime,
            ServiceRequest {
                identifier,
                code,
                arg0: first,
                arg1: offset,
                arg2: bytes,
                arg3: if code == vfs::VFS_REQUEST_FILE_READ_SUBMIT {
                    1 << vfs::VFS_DELEGATE_ID_SHIFT
                } else {
                    0
                },
            },
        )
        .unwrap()
    }
}

#[test]
fn streaming_source_uses_cached_bytes_without_admitting_large_read_misses() {
    let mut fixture = Fixture::new();
    fixture.runtime.inode_bytes = 2 * BLOCK;
    fixture.runtime.block_cache = block_cache::BlockCache::new(BLOCK, BLOCK, BLOCK);
    fixture.runtime.block_cache.store_read_misses(39, &[0x27; BLOCK]);
    fixture.output = vec![0xa5; 2 * BLOCK].into_boxed_slice();

    assert_eq!(fixture.submit(CHANNEL), (OS_RESPONSE_OK, 1, 0));
    DEVICE.with_borrow_mut(|device| device.ready = true);
    async_read::completed(&mut fixture.runtime);
    assert_eq!(
        async_read::collect(&mut fixture.runtime, WORKER, CHANNEL, 1),
        (OS_RESPONSE_OK, 2 * BLOCK, 1 << 32 | 7)
    );
    assert!(fixture.output[..BLOCK].iter().all(|&byte| byte == 0x27));
    assert!(fixture.output[BLOCK..].iter().all(|&byte| byte == 0x5a));

    let stream = option_env!("NANAMI_EXT2_STREAM_SOURCE_READ") == Some("1");
    let mut byte = [0];
    assert_eq!(fixture.runtime.block_cache.load_range(39, 0, &mut byte), stream);
    assert_eq!(fixture.runtime.block_cache.load_range(40, 0, &mut byte), !stream);
}

#[test]
fn retirement_waits_for_a_fenced_completion_and_rejects_old_tokens() {
    let mut fixture = Fixture::new();
    assert_eq!(fixture.submit(CHANNEL), (OS_RESPONSE_OK, 1, 0));
    assert!(!fixture.runtime.async_read.release_channel(CHANNEL));
    async_read::completed(&mut fixture.runtime);
    assert!(fixture.output.iter().all(|&byte| byte == 0xa5));

    DEVICE.with_borrow_mut(|device| device.ready = true);
    async_read::completed(&mut fixture.runtime);
    assert!(fixture.output.iter().all(|&byte| byte == 0x5a));
    DEVICE.with_borrow(|device| assert_eq!(device.notifications, 1));
    assert!(fixture.runtime.async_read.release_channel(CHANNEL));
    assert_eq!(
        async_read::collect(&mut fixture.runtime, WORKER, CHANNEL, 1).0,
        OS_RESPONSE_INVALID_DESCRIPTOR,
    );
    assert_eq!(fixture.submit(CHANNEL + 1), (OS_RESPONSE_OK, 2, 1));
    assert_eq!(
        async_read::collect(&mut fixture.runtime, WORKER, CHANNEL + 1, 1).0,
        OS_RESPONSE_INVALID_DESCRIPTOR,
    );
    assert_eq!(
        async_read::collect(&mut fixture.runtime, WORKER, CHANNEL + 1, 2).1,
        BLOCK
    );
}

#[test]
fn mutation_during_dma_cannot_publish_the_old_file_bytes() {
    let mut fixture = Fixture::new();
    assert_eq!(fixture.submit(CHANNEL), (OS_RESPONSE_OK, 1, 0));
    fixture.runtime.handles[0].version += 1;
    DEVICE.with_borrow_mut(|device| device.ready = true);
    async_read::completed(&mut fixture.runtime);
    assert!(fixture.output.iter().all(|&byte| byte == 0xa5));
    assert_eq!(
        async_read::collect(&mut fixture.runtime, WORKER, CHANNEL, 1).0,
        OS_RESPONSE_INVALID_DESCRIPTOR,
    );
}

#[test]
fn ambiguous_driver_failure_keeps_the_dma_window_out_of_further_submissions() {
    let mut fixture = Fixture::new();
    assert_eq!(fixture.submit(CHANNEL), (OS_RESPONSE_OK, 1, 0));
    DEVICE.with_borrow_mut(|device| device.failed = true);
    async_read::completed(&mut fixture.runtime);
    assert_eq!(
        async_read::collect(&mut fixture.runtime, WORKER, CHANNEL, 1).0,
        OS_RESPONSE_FATAL
    );
    assert!(fixture.output.iter().all(|&byte| byte == 0xa5));
    assert_eq!(fixture.submit(CHANNEL + 1).0, OS_RESPONSE_FATAL);
    DEVICE.with_borrow(|device| assert_eq!(device.tickets, 1));
}

fn stage_overwrite(fixture: &mut Fixture, value: u8) {
    fixture.runtime.block_cache.store_tagged(
        30, &vec![value; BLOCK], Some(block_cache::BlockKind::Data),
        core::num::NonZeroU32::new(7),
    );
}

#[test]
fn a_read_waits_for_background_dma_without_publishing_a_stale_writeback_generation() {
    let mut fixture = Fixture::new();
    DEVICE.with_borrow_mut(|device| device.writeback = true);
    async_read::configure(&mut fixture.runtime);
    stage_overwrite(&mut fixture, 0x49);
    async_read::periodic_writeback(&mut fixture.runtime).unwrap();
    assert_eq!(fixture.submit(CHANNEL), (OS_RESPONSE_OK, 1, 0));
    stage_overwrite(&mut fixture, 0x99);

    async_read::completed(&mut fixture.runtime);
    DEVICE.with_borrow_mut(|device| {
        assert_eq!(device.tickets, 1);
        device.ready = true;
    });
    async_read::completed(&mut fixture.runtime);
    DEVICE.with_borrow_mut(|device| {
        assert_eq!(device.tickets, 2);
        assert!(device.wrote.iter().all(|&byte| byte == 0x49));
        assert_eq!(device.wrote.len(), BLOCK);
        assert_eq!(device.barriers, 0);
        device.ready = true;
    });
    async_read::completed(&mut fixture.runtime);
    assert_eq!(fixture.runtime.block_cache.dirty_blocks(), 1);
    assert!(fixture.output.iter().all(|&byte| byte == 0xa5));
    DEVICE.with_borrow_mut(|device| {
        assert_eq!(device.tickets, 3);
        assert_eq!(device.barriers, 1);
        device.ready = true;
    });
    async_read::completed(&mut fixture.runtime);
    assert!(fixture.output.iter().all(|&byte| byte == 0x5a));
    assert_eq!(async_read::collect(&mut fixture.runtime, WORKER, CHANNEL, 1).1, BLOCK);
}

#[test]
fn synchronous_fences_keep_unpersisted_background_bytes_and_propagate_failure() {
    let mut fixture = Fixture::new();
    DEVICE.with_borrow_mut(|device| device.writeback = true);
    async_read::configure(&mut fixture.runtime);
    stage_overwrite(&mut fixture, 0x66);
    async_read::periodic_writeback(&mut fixture.runtime).unwrap();
    async_read::settle_background(&mut fixture.runtime).unwrap();
    assert_eq!(fixture.runtime.block_cache.dirty_blocks(), 1);
    DEVICE.with_borrow(|device| assert_eq!((device.tickets, device.barriers), (1, 0)));

    async_read::periodic_writeback(&mut fixture.runtime).unwrap();
    DEVICE.with_borrow_mut(|device| device.failed = true);
    assert_eq!(async_read::settle_background(&mut fixture.runtime), Err(RequestError::Transport));
    assert_eq!(fixture.runtime.block_cache.dirty_blocks(), 1);
    assert_eq!(fixture.submit(CHANNEL).0, OS_RESPONSE_FATAL);
    DEVICE.with_borrow(|device| assert_eq!((device.tickets, device.barriers), (2, 0)));
}

#[test]
fn a_queued_file_read_resumes_after_a_synchronous_background_fence() {
    let mut fixture = Fixture::new();
    DEVICE.with_borrow_mut(|device| device.writeback = true);
    async_read::configure(&mut fixture.runtime);
    stage_overwrite(&mut fixture, 0x66);
    async_read::periodic_writeback(&mut fixture.runtime).unwrap();
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, 0, BLOCK),
        (OS_RESPONSE_OK, 1, 0)
    );
    DEVICE.with_borrow(|device| assert_eq!(device.tickets, 1));
    assert!(fixture.file_output.iter().all(|&byte| byte == 0xa5));

    async_read::settle_background(&mut fixture.runtime).unwrap();
    assert_eq!(fixture.runtime.block_cache.dirty_blocks(), 1);
    DEVICE.with_borrow(|device| assert_eq!((device.tickets, device.pending), (1, None)));
    async_read::completed(&mut fixture.runtime);
    DEVICE.with_borrow_mut(|device| {
        assert_eq!((device.tickets, device.pending), (2, Some(2)));
        device.ready = true;
    });
    async_read::completed(&mut fixture.runtime);
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 1, 0, 0),
        (OS_RESPONSE_OK, BLOCK, 0)
    );
    assert_eq!(&fixture.file_output[..BLOCK], &[0x5a; BLOCK]);
}

#[test]
fn ordinary_read_shares_device_with_source_and_returns_short_eof() {
    let mut fixture = Fixture::new();
    assert_eq!(fixture.submit(CHANNEL), (OS_RESPONSE_OK, 1, 0));
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, BLOCK - 17, 32),
        (OS_RESPONSE_OK, 2, 0)
    );
    DEVICE.with_borrow_mut(|device| device.ready = true);
    async_read::completed(&mut fixture.runtime);
    use std::sync::atomic::Ordering::{Acquire, Relaxed};
    let completion = &fixture.completion.0;
    assert_eq!(completion.ticket.load(Acquire), 2);
    assert_eq!(completion.status.load(Relaxed), OS_RESPONSE_OK);
    assert_eq!(completion.bytes.load(Relaxed), 17);
    assert_eq!(&fixture.file_output[..17], &[0x5a; 17]);
    assert_eq!(fixture.file_output[17], 0xa5);
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, BLOCK, 32),
        (OS_RESPONSE_OK, 3, 1)
    );
    assert_eq!(fixture.completion.0.ticket.load(Acquire), 3);
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 3, 0, 0),
        (OS_RESPONSE_OK, 0, 0)
    );
    DEVICE.with_borrow(|device| assert_eq!((device.tickets, device.notifications), (1, 2)));
}

#[test]
fn ordinary_read_does_not_write_after_handle_reuse() {
    let mut fixture = Fixture::new();
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, 0, BLOCK),
        (OS_RESPONSE_OK, 1, 0)
    );
    fixture.runtime.handles[0].open_generation += 1;
    DEVICE.with_borrow_mut(|device| device.ready = true);
    async_read::completed(&mut fixture.runtime);
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 1, 0, 0).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    assert!(fixture.file_output.iter().all(|&byte| byte == 0xa5));
}

#[test]
fn a_concurrent_cache_write_invalidates_an_older_dma_snapshot() {
    let mut fixture = Fixture::new();
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, 0, BLOCK),
        (OS_RESPONSE_OK, 1, 0)
    );
    // This write dirties an unrelated cache block while the device is reading.
    // Revalidate the snapshot before allowing its bytes back into the cache.
    fixture
        .runtime
        .block_cache
        .store(29, &[0x33; BLOCK], Some(block_cache::BlockKind::Metadata));
    DEVICE.with_borrow_mut(|device| device.ready = true);
    async_read::completed(&mut fixture.runtime);
    DEVICE.with_borrow_mut(|device| device.ready = false);
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 1, 0, 0).0,
        vfs::VFS_RESPONSE_READ_CHANNEL_PENDING
    );
    assert!(fixture.file_output.iter().all(|&byte| byte == 0xa5));
    DEVICE.with_borrow(|device| assert_eq!(device.tickets, 2));
    // The device finished the retry but its doorbell was lost. A watchdog
    // query can still consume the matching completion without resubmitting.
    DEVICE.with_borrow_mut(|device| device.ready = true);
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 1, 0, 0),
        (OS_RESPONSE_OK, BLOCK, 0)
    );
    DEVICE.with_borrow(|device| assert_eq!(device.tickets, 2));
    assert_eq!(&fixture.file_output[..BLOCK], &[0x5a; BLOCK]);
}

#[test]
fn ordinary_read_keeps_copied_prefix_after_device_error() {
    let mut fixture = Fixture::new();
    fixture.runtime.inode_bytes = 2 * BLOCK;
    fixture
        .runtime
        .block_cache
        .store_read_misses(39, &[0x37; BLOCK]);
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, 0, 2 * BLOCK),
        (OS_RESPONSE_OK, 1, 0)
    );
    DEVICE.with_borrow_mut(|device| device.failed = true);
    async_read::completed(&mut fixture.runtime);
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 1, 0, 0),
        (OS_RESPONSE_OK, BLOCK, 0)
    );
    assert!(fixture.file_output[..BLOCK]
        .iter()
        .all(|&byte| byte == 0x37));
    assert!(fixture.file_output[BLOCK..]
        .iter()
        .all(|&byte| byte == 0xa5));
}

#[test]
fn a_file_version_change_during_dma_only_returns_the_already_copied_prefix() {
    for prefix in [0, BLOCK] {
        let mut fixture = Fixture::new();
        fixture.runtime.inode_bytes = prefix + BLOCK;
        if prefix != 0 {
            fixture
                .runtime
                .block_cache
                .store_read_misses(39, &[0x37; BLOCK]);
        }
        assert_eq!(
            fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, 0, prefix + BLOCK),
            (OS_RESPONSE_OK, 1, 0)
        );
        fixture.runtime.handles[0].version += 1;
        DEVICE.with_borrow_mut(|device| device.ready = true);
        async_read::completed(&mut fixture.runtime);
        let result = fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 1, 0, 0);
        if prefix == 0 {
            assert_eq!(result.0, vfs::VFS_RESPONSE_FILE_READ_DECLINED);
        } else {
            assert_eq!(result, (OS_RESPONSE_OK, prefix, 0));
            assert_eq!(&fixture.file_output[..prefix], &[0x37; BLOCK]);
        }
        assert_eq!(&fixture.file_output[prefix..prefix + BLOCK], &[0xa5; BLOCK]);
        assert!(!fixture.runtime.block_cache.contains(40));
        DEVICE.with_borrow(|device| assert_eq!((device.tickets, device.pending), (1, None)));
    }
}

#[test]
fn duplicate_submits_and_stale_collects_do_not_consume_another_file_ticket() {
    use std::sync::atomic::Ordering::Acquire;
    let mut fixture = Fixture::new();
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, 0, BLOCK),
        (OS_RESPONSE_OK, 1, 0)
    );
    assert_eq!(
        fixture
            .file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, BLOCK, BLOCK)
            .0,
        vfs::VFS_RESPONSE_READ_CHANNEL_PENDING
    );
    DEVICE.with_borrow_mut(|device| device.ready = true);
    // Even a ready device must not make the wrong ticket eligible for collection.
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 2, 0, 0).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    assert_eq!(fixture.completion.0.ticket.load(Acquire), 0);
    assert_eq!(&fixture.file_output[..BLOCK], &[0xa5; BLOCK]);
    DEVICE.with_borrow(|device| assert_eq!((device.tickets, device.pending), (1, Some(1))));
    async_read::completed(&mut fixture.runtime);
    assert_eq!(fixture.completion.0.ticket.load(Acquire), 1);
    assert_eq!(&fixture.file_output[..BLOCK], &[0x5a; BLOCK]);
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, BLOCK, BLOCK),
        (OS_RESPONSE_OK, 2, 1)
    );
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 1, 0, 0).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    assert_eq!(fixture.completion.0.ticket.load(Acquire), 2);
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 2, 0, 0),
        (OS_RESPONSE_OK, 0, 0)
    );
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 2, 0, 0).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    DEVICE.with_borrow(|device| assert_eq!((device.tickets, device.notifications), (1, 1)));
}

#[test]
fn failed_background_dma_rejects_a_queued_read_without_reusing_the_device_window() {
    let mut fixture = Fixture::new();
    DEVICE.with_borrow_mut(|device| device.writeback = true);
    async_read::configure(&mut fixture.runtime);
    stage_overwrite(&mut fixture, 0x66);
    async_read::periodic_writeback(&mut fixture.runtime).unwrap();
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, 0, BLOCK),
        (OS_RESPONSE_OK, 1, 0)
    );
    DEVICE.with_borrow_mut(|device| device.failed = true);
    async_read::completed(&mut fixture.runtime);
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 1, 0, 0).0,
        OS_RESPONSE_FATAL
    );
    // A late doorbell is not a fence for the poisoned device session.
    DEVICE.with_borrow_mut(|device| {
        device.failed = false;
        device.ready = true;
    });
    async_read::completed(&mut fixture.runtime);
    assert_eq!(
        fixture
            .file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, 0, BLOCK)
            .0,
        OS_RESPONSE_FATAL
    );
    assert_eq!(fixture.runtime.block_cache.dirty_blocks(), 1);
    assert_eq!(&fixture.file_output[..BLOCK], &[0xa5; BLOCK]);
    DEVICE.with_borrow(|device| assert_eq!((device.tickets, device.pending), (1, Some(1))));
}

#[test]
fn writeback_failure_preserves_resident_bytes_without_reopening_the_dma_window() {
    use std::sync::atomic::Ordering::{Acquire, Relaxed};
    for barrier in [false, true] {
        let mut fixture = Fixture::new();
        fixture.runtime.inode_bytes = 2 * BLOCK;
        fixture.runtime.block_cache.store_read_misses(39, &[0x37; BLOCK]);
        DEVICE.with_borrow_mut(|device| device.writeback = true);
        async_read::configure(&mut fixture.runtime);
        stage_overwrite(&mut fixture, 0x66);
        async_read::periodic_writeback(&mut fixture.runtime).unwrap();
        if barrier {
            DEVICE.with_borrow_mut(|device| device.ready = true);
            async_read::completed(&mut fixture.runtime);
        }
        DEVICE.with_borrow_mut(|device| device.failed = true);
        async_read::completed(&mut fixture.runtime);
        let failure = fixture.runtime.block_cache.failure().unwrap();
        assert_eq!(failure.flush, barrier);
        let snapshot = fixture._dma.to_vec();
        DEVICE.with_borrow_mut(|device| {
            device.failed = false;
            device.ready = true;
        });
        async_read::completed(&mut fixture.runtime);
        assert_eq!(fixture.submit(CHANNEL).0, OS_RESPONSE_FATAL);

        // A full hit, a cached prefix before a miss, then EOF.
        for (ticket, offset, bytes) in [(1, 0, 32), (2, BLOCK - 13, 13), (3, 2 * BLOCK, 0)] {
            fixture.file_output.fill(0xa5);
            assert_eq!(
                fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, offset, 32),
                (OS_RESPONSE_OK, ticket, 1)
            );
            let page = &fixture.completion.0;
            assert_eq!(page.ticket.load(Acquire), ticket);
            assert_eq!(page.status.load(Relaxed), OS_RESPONSE_OK);
            assert_eq!(page.bytes.load(Relaxed), bytes);
            assert_eq!(
                fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, ticket, 0, 0),
                (OS_RESPONSE_OK, bytes, 0)
            );
            assert!(fixture.file_output[..bytes].iter().all(|&b| b == 0x37));
            assert!(fixture.file_output[bytes..].iter().all(|&b| b == 0xa5));
        }
        assert_eq!(
            fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, BLOCK, 32).0,
            OS_RESPONSE_FATAL
        );
        assert_eq!(fixture.runtime.block_cache.check_writable(), Err(RequestError::Transport));
        assert_eq!(fixture.runtime.block_cache.dirty_blocks(), 1);
        assert_eq!(&*fixture._dma, snapshot.as_slice());
        DEVICE.with_borrow(|device| {
            let last = 1 + usize::from(barrier);
            assert_eq!((device.tickets, device.pending), (last, Some(last)));
            assert_eq!(device.notifications, 0);
        });
    }
}

#[test]
fn an_eof_read_after_a_synchronous_fence_also_drives_the_waiting_source() {
    let mut fixture = Fixture::new();
    DEVICE.with_borrow_mut(|device| device.writeback = true);
    async_read::configure(&mut fixture.runtime);
    stage_overwrite(&mut fixture, 0x66);
    async_read::periodic_writeback(&mut fixture.runtime).unwrap();
    assert_eq!(fixture.submit(CHANNEL), (OS_RESPONSE_OK, 1, 0));
    async_read::settle_background(&mut fixture.runtime).unwrap();
    // EOF completes locally while the source still needs the device.
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, BLOCK, 1),
        (OS_RESPONSE_OK, 2, 1)
    );
    DEVICE.with_borrow_mut(|device| {
        assert_eq!((device.tickets, device.pending), (2, Some(2)));
        device.ready = true;
    });
    async_read::completed(&mut fixture.runtime);
    assert_eq!(
        async_read::collect(&mut fixture.runtime, WORKER, CHANNEL, 1).1,
        BLOCK
    );
    assert_eq!(&fixture.output[..], &[0x5a; BLOCK]);
}

#[test]
fn cached_read_finishes_during_both_writeback_and_its_barrier() {
    use std::sync::atomic::Ordering::{Acquire, Relaxed};
    let mut fixture = Fixture::new();
    DEVICE.with_borrow_mut(|device| device.writeback = true);
    async_read::configure(&mut fixture.runtime);
    fixture
        .runtime
        .block_cache
        .store_read_misses(40, &[0x37; BLOCK]);
    stage_overwrite(&mut fixture, 0x66);
    async_read::periodic_writeback(&mut fixture.runtime).unwrap();
    for ticket in 1..=2 {
        fixture.file_output.fill(0xa5);
        assert_eq!(
            fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, BLOCK - 11, 32),
            (OS_RESPONSE_OK, ticket, 1)
        );
        let page = &fixture.completion.0;
        assert_eq!(page.ticket.load(Acquire), ticket);
        assert_eq!(page.status.load(Relaxed), OS_RESPONSE_OK);
        assert_eq!(page.bytes.load(Relaxed), 11);
        assert_eq!(&fixture.file_output[..11], &[0x37; 11]);
        assert_eq!(fixture.file_output[11], 0xa5);
        DEVICE.with_borrow_mut(|device| {
            assert_eq!((device.tickets, device.pending), (ticket, Some(ticket)));
            assert_eq!(device.notifications, 0);
            device.ready = true;
        });
        async_read::completed(&mut fixture.runtime);
    }
    DEVICE.with_borrow(|device| {
        assert_eq!(device.wrote, vec![0x66; BLOCK]);
        assert_eq!((device.pending, device.barriers), (None, 1));
    });
    assert_eq!(fixture.runtime.block_cache.dirty_blocks(), 0);
}

#[test]
fn cached_read_can_finish_before_source_dma_without_consuming_its_ticket() {
    let mut fixture = Fixture::new();
    assert_eq!(fixture.submit(CHANNEL), (OS_RESPONSE_OK, 1, 0));
    // A synchronous lookup has populated the same block while DMA is pending.
    fixture
        .runtime
        .block_cache
        .store_read_misses(40, &[0x5a; BLOCK]);
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, 0, BLOCK),
        (OS_RESPONSE_OK, 2, 1)
    );
    assert_eq!(
        fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 2, 0, 0),
        (OS_RESPONSE_OK, BLOCK, 0)
    );
    assert_eq!(&fixture.file_output[..BLOCK], &[0x5a; BLOCK]);
    assert_eq!(&fixture.output[..], &[0xa5; BLOCK]);
    DEVICE.with_borrow_mut(|device| {
        assert_eq!((device.tickets, device.pending), (1, Some(1)));
        device.ready = true;
    });
    async_read::completed(&mut fixture.runtime);
    assert_eq!(
        async_read::collect(&mut fixture.runtime, WORKER, CHANNEL, 1).1,
        BLOCK
    );
    assert_eq!(&fixture.output[..], &[0x5a; BLOCK]);
}

#[test]
fn cached_prefix_waits_for_the_device_and_rechecks_file_identity_before_resuming() {
    for reuse in [false, true] {
        let mut fixture = Fixture::new();
        DEVICE.with_borrow_mut(|device| device.writeback = true);
        async_read::configure(&mut fixture.runtime);
        fixture.runtime.inode_bytes = 2 * BLOCK;
        fixture
            .runtime
            .block_cache
            .store_read_misses(39, &[0x37; BLOCK]);
        stage_overwrite(&mut fixture, 0x66);
        async_read::periodic_writeback(&mut fixture.runtime).unwrap();
        assert_eq!(
            fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, 0, 2 * BLOCK),
            (OS_RESPONSE_OK, 1, 0)
        );
        assert_eq!(&fixture.file_output[..BLOCK], &[0x37; BLOCK]);
        assert_eq!(
            fixture
                .completion
                .0
                .ticket
                .load(std::sync::atomic::Ordering::Acquire),
            0
        );
        if reuse {
            fixture.runtime.handles[0].open_generation += 1;
        } else {
            fixture.runtime.handles[0].version += 1;
        }
        async_read::settle_background(&mut fixture.runtime).unwrap();
        async_read::completed(&mut fixture.runtime);
        let result = fixture.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 1, 0, 0);
        if reuse {
            assert_eq!(result.0, OS_RESPONSE_INVALID_DESCRIPTOR);
        } else {
            assert_eq!(result, (OS_RESPONSE_OK, BLOCK, 0));
        }
        assert_eq!(&fixture.file_output[BLOCK..], &[0xa5; BLOCK]);
        DEVICE.with_borrow(|device| assert_eq!((device.tickets, device.pending), (1, None)));
    }
}

#[test]
fn cache_grant_is_checked_on_each_ticket_without_disturbing_background_dma() {
    use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
    #[repr(C, align(4096))]
    struct Pages {
        header: vfs::CachedRead,
        padding: [u8; 4096 - std::mem::size_of::<vfs::CachedRead>()],
        data: [u8; 4096],
    }
    let mut pages = Box::new(Pages {
        header: vfs::CachedRead {
            submitted: 0.into(),
            grant: GRANT.into(),
            length: 32.into(),
            offset: 0.into(),
            result: vfs::FileReadCompletion { ticket: 0.into(), status: 0.into(), bytes: 0.into() },
        },
        padding: [0; 4096 - std::mem::size_of::<vfs::CachedRead>()],
        data: [0xa5; 4096],
    });
    let mut fixture = Fixture::new();
    let address = pages.as_mut() as *mut Pages as Word;
    DEVICE.with_borrow_mut(|d| {
        d.cache = address;
        d.writeback = true;
    });
    let runtime = &mut fixture.runtime;
    async_read::configure(runtime);
    let request = |identifier| ServiceRequest {
        code: vfs::VFS_REQUEST_ATTACH_CACHED_READ, identifier,
        arg0: 9, arg1: 0, arg2: 0, arg3: 0,
    };
    assert_eq!(async_read::file_request(runtime, request(POSIX)).unwrap().0,
        OS_RESPONSE_PERMISSION_DENIED);
    assert_eq!(async_read::file_request(runtime, request(CONTROLLER)),
        Some((OS_RESPONSE_OK, address, 8192)));
    assert_eq!(async_read::file_request(runtime, request(CONTROLLER)).unwrap().0,
        OS_RESPONSE_ILLEGAL_OPERATION);
    runtime.inode_bytes = 2 * BLOCK;
    runtime.block_cache.store_read_misses(39, &[0x57; BLOCK]);
    stage_overwrite(&mut fixture, 0x18);
    let runtime = &mut fixture.runtime;
    async_read::periodic_writeback(runtime).unwrap();
    for (ticket, valid, offset, length, status, bytes) in [
        (1, true, 0, 32, OS_RESPONSE_OK, 32),
        (2, false, 0, 32, vfs::VFS_RESPONSE_FILE_READ_DECLINED, 0),
        (3, true, BLOCK - 8, 32, vfs::VFS_RESPONSE_FILE_READ_DECLINED, 0),
        (4, true, 2 * BLOCK, 32, OS_RESPONSE_OK, 0),
        (5, true, 0, 4097, OS_RESPONSE_INVALID_ARGUMENT, 0),
        (6, true, Word::MAX, 1, OS_RESPONSE_INVALID_ARGUMENT, 0),
    ] {
        runtime.valid_grant = valid;
        pages.data.fill(0xa5);
        pages.header.offset.store(offset, Relaxed);
        pages.header.length.store(length, Relaxed);
        pages.header.submitted.store(ticket, Release);
        async_read::cached::process(runtime);
        assert_eq!(pages.header.result.ticket.load(Acquire), ticket);
        assert_eq!(pages.header.result.status.load(Relaxed), status);
        assert_eq!(pages.header.result.bytes.load(Relaxed), bytes);
        if bytes > 0 {
            assert_eq!(&pages.data[..bytes], &[0x57; 32]);
        } else if ticket != 3 {
            assert!(pages.data.iter().all(|&b| b == 0xa5));
        }
        pages.data.fill(0x44);
        async_read::cached::process(runtime);
        assert!(pages.data.iter().all(|&b| b == 0x44));
        DEVICE.with_borrow(|device| {
            assert_eq!((device.tickets, device.pending), (1, Some(1)));
            assert_eq!(device.notifications, ticket);
        });
    }
    // Cached access has a distinct peer. Never process the old header
    // after its owner is gone, even if a notification was already queued.
    assert!(runtime.async_read.retire_file(CONTROLLER));
    assert!(runtime.async_read.retire_file(CONTROLLER));
    pages.header.submitted.store(7, Release);
    async_read::cached::process(runtime);
    assert_eq!(pages.header.result.ticket.load(Acquire), 6);
    DEVICE.with_borrow(|d| assert_eq!(d.releases, [(address, 8192)]));
}

fn mixed_periodic_fixture() -> Fixture {
    use block_cache::BlockKind::{Data, Metadata};
    let mut fixture = Fixture::new();
    DEVICE.with_borrow_mut(|device| device.writeback = true);
    async_read::configure(&mut fixture.runtime);
    let cache = &mut fixture.runtime.block_cache;
    cache.store(30, &[0x31; BLOCK], Some(Data));
    cache.store(31, &[0x32; BLOCK], Some(Data));
    cache.store(15, &[0x16; BLOCK], Some(Metadata));
    cache.store_read_misses(40, &[0x37; BLOCK]);
    fixture
}

#[test]
fn periodic_flush_without_a_transfer_window_fences_both_phases() {
    use block_cache::BlockKind::{Data, Metadata};
    let mut fixture = Fixture::new();
    let rt = &mut fixture.runtime;
    rt.async_read = async_read::Reads::new();
    DEVICE.with_borrow_mut(|device| device.writeback = true);
    async_read::configure_device(rt, false);
    assert_eq!(async_read::attach(rt, WORKER, 25).0, OS_RESPONSE_ILLEGAL_OPERATION);
    rt.block_cache.store(30, &[0x62; BLOCK], Some(Data));
    rt.block_cache.store(15, &[0x63; BLOCK], Some(Metadata));
    async_read::periodic_writeback(rt).unwrap();
    DEVICE.with_borrow(|d| {
        assert_eq!(d.pending, Some(1));
        assert_eq!(d.periodic_writes, [(30, 0x62)]);
    });
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 0);
    DEVICE.with_borrow(|d| {
        assert_eq!(d.barriers, 2);
        assert_eq!(d.periodic_writes, [(30, 0x62), (15, 0x63)]);
    });
}

#[test]
fn periodic_barriers_keep_cache_hits_live_and_order_data_before_metadata() {
    let mut fixture = mixed_periodic_fixture();
    async_read::periodic_writeback(&mut fixture.runtime).unwrap();
    for ticket in 1..=2 {
        // An early notification is not a fence.
        async_read::completed(&mut fixture.runtime);
        assert_eq!(fixture.runtime.block_cache.dirty_blocks(), if ticket == 1 { 3 } else { 1 });
        assert_eq!(
            fixture.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, BLOCK - 11, 32),
            (OS_RESPONSE_OK, ticket, 1)
        );
        assert_eq!(&fixture.file_output[..11], &[0x37; 11]);
        DEVICE.with_borrow_mut(|device| {
            assert_eq!(device.pending, Some(ticket));
            assert_eq!(device.barriers, ticket - 1);
            let writes = [(30, 0x31), (31, 0x32), (15, 0x16)];
            assert_eq!(device.periodic_writes, &writes[..ticket + 1]);
            device.ready = true;
        });
        async_read::completed(&mut fixture.runtime);
    }
    assert!(!fixture.runtime.async_read.has_background_write());
    assert_eq!(fixture.runtime.block_cache.dirty_blocks(), 0);
    assert!(fixture.scratch.iter().all(|&b| b == 0xb5));
}

#[test]
fn replacing_metadata_after_submission_survives_the_previous_fence() {
    let mut fixture = mixed_periodic_fixture();
    let rt = &mut fixture.runtime;
    async_read::periodic_writeback(rt).unwrap();
    fixture.scratch.fill(0xce);
    async_read::before_store(rt, 14, 2).unwrap();
    assert!(rt.async_read.has_background_write());
    // The overlap at the very end of the run saves the old bytes.
    DEVICE.with_borrow_mut(|d| {
        assert_eq!((d.barriers, d.pending), (0, Some(1)));
        d.ready = true;
    });
    async_read::completed(rt);
    DEVICE.with_borrow(|d| assert_eq!((d.barriers, d.pending), (1, Some(2))));
    async_read::before_store(rt, 15, 1).unwrap();
    assert!(fixture.scratch.iter().all(|&b| b == 0xce));
    rt.block_cache.store(15, &fixture.scratch, Some(block_cache::BlockKind::Metadata));
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 1);
    async_read::periodic_writeback(rt).unwrap();
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 0);
    DEVICE.with_borrow(|device| {
        assert_eq!(device.periodic_writes, [(30, 0x31), (31, 0x32), (15, 0x16), (15, 0xce)]);
        assert_eq!(device.barriers, 3);
    });
}

#[test]
fn periodic_conflict_preserves_the_first_version_and_keeps_reads_live() {
    use block_cache::BlockKind::Metadata;
    let mut f = mixed_periodic_fixture();
    async_read::periodic_writeback(&mut f.runtime).unwrap();
    for value in [0x75, 0x76, 0x77] {
        async_read::before_store(&mut f.runtime, 15, 1).unwrap();
        f.runtime.block_cache.store(15, &[value; BLOCK], Some(Metadata));
        let mut data = [0; BLOCK];
        assert!(f.runtime.block_cache.load_range(15, 0, &mut data));
        assert_eq!(data, [value; BLOCK]);
        DEVICE.with_borrow(|d| {
            assert_eq!((d.barriers, d.pending), (0, Some(1)));
            assert_eq!(d.periodic_writes.len(), 2);
        });
    }
    async_read::settle_background(&mut f.runtime).unwrap();
    assert_eq!(f.runtime.block_cache.dirty_blocks(), 1);
    async_read::periodic_writeback(&mut f.runtime).unwrap();
    async_read::settle_background(&mut f.runtime).unwrap();
    DEVICE.with_borrow(|d| {
        assert_eq!(d.periodic_writes[2..], [(15, 0x16), (15, 0x77)]);
        assert_eq!(d.barriers, 3);
    });
}

#[test]
fn full_metadata_snapshot_drains_before_the_next_overwrite_and_preserves_scratch() {
    use block_cache::BlockKind::Metadata;
    let mut f = mixed_periodic_fixture();
    let rt = &mut f.runtime;
    rt.block_cache.store(14, &[0x14; BLOCK], Some(Metadata));
    async_read::periodic_writeback(rt).unwrap();
    async_read::before_store(rt, 15, 1).unwrap();
    rt.block_cache.store(15, &[0xaa; BLOCK], Some(Metadata));
    DEVICE.with_borrow(|d| assert_eq!(d.pending, Some(1)));
    f.scratch.fill(0xbb);
    // One block of snapshot space. Draining must combine the still-pinned
    // first block with the saved second block in physical order.
    async_read::before_store(rt, 14, 1).unwrap();
    assert!(f.scratch.iter().all(|&b| b == 0xbb));
    DEVICE.with_borrow(|d| {
        assert_eq!((d.barriers, d.pending), (1, Some(2)));
        assert_eq!(d.periodic_writes[2..], [(14, 0x14), (15, 0x16)]);
    });
    rt.block_cache.store(14, &f.scratch, Some(Metadata));
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 2);
    async_read::periodic_writeback(rt).unwrap();
    async_read::settle_background(rt).unwrap();
    DEVICE.with_borrow(|d| assert_eq!(d.periodic_writes[4..], [(14, 0xbb), (15, 0xaa)]));
}

#[test]
fn saved_metadata_write_failure_retains_newer_bytes_and_blocks_replay() {
    let mut f = mixed_periodic_fixture();
    let rt = &mut f.runtime;
    async_read::periodic_writeback(rt).unwrap();
    async_read::before_store(rt, 15, 1).unwrap();
    rt.block_cache.store(15, &[0x88; BLOCK], Some(block_cache::BlockKind::Metadata));
    DEVICE.with_borrow_mut(|d| d.fail_write = Some(15));
    assert_eq!(async_read::settle_background(rt), Err(RequestError::Transport));
    let failure = rt.block_cache.failure().unwrap();
    assert_eq!((failure.kind, failure.block), (block_cache::BlockKind::Metadata, 15));
    assert_eq!(rt.block_cache.dirty_blocks(), 1);
    let mut data = [0; BLOCK];
    assert!(rt.block_cache.load_range(15, 0, &mut data));
    assert_eq!(data, [0x88; BLOCK]);
    assert_eq!(async_read::periodic_writeback(rt), Err(RequestError::Transport));
    DEVICE.with_borrow(|d| assert_eq!((d.barriers, d.periodic_writes.len()), (1, 2)));
}

#[test]
fn later_allocations_and_rewrites_stay_out_of_the_pending_metadata_pass() {
    use block_cache::BlockKind::{Data, Metadata};
    let mut fixture = mixed_periodic_fixture();
    let rt = &mut fixture.runtime;
    async_read::periodic_writeback(rt).unwrap();
    // Data already submitted, unrelated allocation metadata, and a range
    // ending exactly at the pinned row must all leave the first FLUSH pending.
    async_read::before_store(rt, 30, 1).unwrap();
    rt.block_cache.store(30, &[0x53; BLOCK], Some(Data));
    async_read::before_store(rt, 16, 1).unwrap();
    rt.block_cache.store(16, &[0x54; BLOCK], Some(Metadata));
    async_read::before_store(rt, 14, 1).unwrap();
    DEVICE.with_borrow_mut(|d| {
        assert_eq!((d.barriers, d.pending), (0, Some(1)));
        d.ready = true;
    });
    async_read::completed(rt);
    DEVICE.with_borrow(|d| {
        assert_eq!(d.periodic_writes, [(30, 0x31), (31, 0x32), (15, 0x16)]);
        assert_eq!((d.barriers, d.pending), (1, Some(2)));
    });
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 2);
    async_read::periodic_writeback(rt).unwrap();
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 0);
    DEVICE.with_borrow(|d| {
        assert_eq!(d.periodic_writes[3..], [(30, 0x53), (16, 0x54)]);
        assert_eq!(d.barriers, 4);
    });
}

#[test]
fn reusing_a_metadata_block_for_data_preserves_the_earlier_metadata_image() {
    use block_cache::BlockKind::Data;
    let mut fixture = mixed_periodic_fixture();
    let rt = &mut fixture.runtime;
    async_read::periodic_writeback(rt).unwrap();
    async_read::before_store(rt, 15, 1).unwrap();
    rt.block_cache.store(15, &[0x55; BLOCK], Some(Data));
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 1);
    async_read::periodic_writeback(rt).unwrap();
    async_read::settle_background(rt).unwrap();
    DEVICE.with_borrow(|d| {
        assert_eq!(d.periodic_writes[2..], [(15, 0x16), (15, 0x55)]);
        assert_eq!(d.barriers, 3);
    });
}

#[test]
fn explicit_sync_drains_both_periodic_fences_without_reissuing_writes() {
    let mut fixture = mixed_periodic_fixture();
    let rt = &mut fixture.runtime;
    async_read::periodic_writeback(rt).unwrap();
    async_read::settle_background(rt).unwrap();
    assert!(!rt.async_read.has_background_write());
    assert_eq!(rt.block_cache.dirty_blocks(), 0);
    DEVICE.with_borrow(|device| {
        assert_eq!(device.barriers, 2);
        assert_eq!(device.periodic_writes.len(), 3);
    });
}

#[test]
fn periodic_write_and_fence_errors_retain_unconfirmed_rows_and_scratch() {
    use block_cache::BlockKind::{Data, Metadata};
    for (kind, flush, left) in [(Data, false, 3), (Data, true, 3), (Metadata, false, 1), (Metadata, true, 1)] {
        let mut fixture = mixed_periodic_fixture();
        let rt = &mut fixture.runtime;
        if !flush {
            DEVICE.with_borrow_mut(|d| d.fail_write = Some(if kind == Data { 31 } else { 15 }));
        }
        let first = async_read::periodic_writeback(rt);
        if !flush && kind == Data {
            assert_eq!(first, Err(RequestError::Transport));
        } else {
            first.unwrap();
            if kind == Metadata && flush {
                DEVICE.with_borrow_mut(|d| d.ready = true);
                async_read::completed(rt);
            }
            if flush {
                DEVICE.with_borrow_mut(|d| d.failed = true);
            }
        }
        assert_eq!(async_read::settle_background(rt), Err(RequestError::Transport));
        let failure = rt.block_cache.failure().unwrap();
        assert_eq!((failure.kind, failure.flush), (kind, flush));
        assert_eq!(rt.block_cache.dirty_blocks(), left);
        assert!(fixture.scratch.iter().all(|&b| b == 0xb5));
    }
}

#[test]
fn data_only_barrier_cannot_retire_later_data_or_pull_in_new_metadata() {
    use block_cache::BlockKind::{Data, Metadata};
    let mut fixture = Fixture::new();
    let rt = &mut fixture.runtime;
    DEVICE.with_borrow_mut(|device| device.writeback = true);
    async_read::configure(rt);
    rt.block_cache.store(30, &[0x51; BLOCK], Some(Data));
    async_read::periodic_writeback(rt).unwrap();
    async_read::before_store(rt, 30, 1).unwrap();
    rt.block_cache.store(30, &[0x52; BLOCK], Some(Data));
    rt.block_cache.store(18, &[0x53; BLOCK], Some(Metadata));
    DEVICE.with_borrow_mut(|d| {
        assert_eq!(d.pending, Some(1));
        d.ready = true;
    });
    async_read::completed(rt);
    assert!(!rt.async_read.has_background_write());
    assert_eq!(rt.block_cache.dirty_blocks(), 2);
    async_read::periodic_writeback(rt).unwrap();
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 0);
    DEVICE.with_borrow(|d| {
        assert_eq!(d.periodic_writes, [(30, 0x51), (30, 0x52), (18, 0x53)]);
        assert_eq!(d.barriers, 3);
    });
}

#[test]
fn explicit_sync_acknowledges_only_after_both_fences_and_keeps_new_writes_dirty() {
    use vfs::*;
    let mut f = mixed_periodic_fixture();
    assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_NOTIFY, 21, 0, 0).0, OS_RESPONSE_OK);
    assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_SUBMIT, 1, 0, 0).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    let (status, ticket, _) = f.file(VFS_REQUEST_FILE_SYNC_SUBMIT, 0, 0, 0);
    assert_eq!(status, OS_RESPONSE_OK);
    assert_ne!(ticket, 0);
    assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_SUBMIT, 0, 0, 0).0, OS_RESPONSE_ILLEGAL_OPERATION);
    assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_COLLECT, ticket+1, 0, 0).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_COLLECT, ticket, 0, 0),
        (VFS_RESPONSE_FILE_SYNC_PENDING, ticket, 0));
    async_read::before_store(&mut f.runtime, 15, 1).unwrap();
    f.runtime.block_cache.store(15, &[0x97; BLOCK], Some(block_cache::BlockKind::Metadata));
    DEVICE.with_borrow_mut(|d| d.ready = true);
    async_read::completed(&mut f.runtime);
    DEVICE.with_borrow(|d| {
        assert_eq!(d.barriers, 1);
        assert_eq!(d.periodic_writes, [(30, 0x31), (31, 0x32), (15, 0x16)]);
    });
    assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_COLLECT, ticket, 0, 0).0, VFS_RESPONSE_FILE_SYNC_PENDING);
    // The cached read must make progress even with the final fence outstanding.
    assert_eq!(f.file(VFS_REQUEST_FILE_READ_SUBMIT, 0, BLOCK-11, 32).0, OS_RESPONSE_OK);
    assert_eq!(&f.file_output[..11], &[0x37; 11]);
    DEVICE.with_borrow_mut(|d| d.ready = true);
    // Lost wakeup. The collector can drive a completed device ticket itself.
    assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_COLLECT, ticket, 0, 0), (OS_RESPONSE_OK, ticket, 0));
    assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_COLLECT, ticket, 0, 0).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(f.runtime.block_cache.dirty_blocks(), 1);
    DEVICE.with_borrow(|d| assert_eq!(d.barriers, 2));
}

#[test]
fn explicit_sync_drain_and_failure_publish_a_terminal_status_once() {
    use vfs::*;
    for fail_at in [0, 1, 2] {
        let mut f = mixed_periodic_fixture();
        assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_SUBMIT, 0, 0, 0).0, OS_RESPONSE_PERMISSION_DENIED);
        assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_NOTIFY, 21, 0, 0).0, OS_RESPONSE_OK);
        let ticket = f.file(VFS_REQUEST_FILE_SYNC_SUBMIT, 0, 0, 0).1;
        if fail_at == 2 {
            DEVICE.with_borrow_mut(|d| d.ready = true);
            async_read::completed(&mut f.runtime);
        }
        DEVICE.with_borrow_mut(|d| d.failed = fail_at != 0);
        assert_eq!(async_read::settle_background(&mut f.runtime).is_ok(), fail_at == 0);
        let status = if fail_at == 0 { OS_RESPONSE_OK } else { OS_RESPONSE_FATAL };
        assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_COLLECT, ticket, 0, 0), (status, ticket, 0));
        assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_COLLECT, ticket, 0, 0).0, OS_RESPONSE_INVALID_ARGUMENT);
        assert_eq!(f.runtime.block_cache.is_dirty(), fail_at != 0);
        if fail_at == 0 {
            assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_SUBMIT, 0, 0, 0), (OS_RESPONSE_OK, 0, 0));
        }
        DEVICE.with_borrow(|d| assert_eq!(d.notifications, 1));
    }
}

fn staged_fixture(blocks: usize) -> (Fixture, Box<[u8]>) {
    let mut fixture = mixed_periodic_fixture();
    let mut window = vec![0xc3; blocks * BLOCK].into_boxed_slice();
    let address = window.as_mut_ptr() as Word;
    DEVICE.with_borrow_mut(|d| d.staging = Some((address, blocks * BLOCK)));
    fixture.runtime.async_read = async_read::Reads::new();
    async_read::configure_device(&mut fixture.runtime, false);
    (fixture, window)
}

#[test]
fn a_refused_async_read_channel_can_still_stage_periodic_usb_writes() {
    for error in [
        RequestError::Unsupported,
        RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT),
        RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION),
        RequestError::Transport,
        RequestError::Protocol,
    ] {
        let mut f = mixed_periodic_fixture();
        let mut window = vec![0u8; 3 * BLOCK];
        DEVICE.with_borrow_mut(|d| {
            d.staging = Some((window.as_mut_ptr() as Word, window.len()));
            d.read_open_error = Some(error);
        });
        let rt = &mut f.runtime;
        rt.async_read = async_read::Reads::new();
        async_read::configure_device(rt, true);
        if matches!(error, RequestError::Transport | RequestError::Protocol) {
            DEVICE.with_borrow(|d| assert_eq!(d.flush_opens, 0));
            continue;
        }
        assert_eq!(async_read::attach(rt, WORKER, 25).0, OS_RESPONSE_ILLEGAL_OPERATION);
        async_read::periodic_writeback(rt).unwrap();
        DEVICE.with_borrow(|d| {
            assert_eq!(d.flush_opens, 1);
            assert_eq!(d.staged, Some((30, 0)));
        });
        async_read::settle_background(rt).unwrap();
        assert_eq!(rt.block_cache.dirty_blocks(), 0);
    }
}

#[test]
fn staged_commands_hold_the_snapshot_and_fence_before_metadata() {
    use block_cache::BlockKind::{Data, Metadata};
    let (mut fixture, _window) = staged_fixture(3);
    let rt = &mut fixture.runtime;
    async_read::periodic_writeback(rt).unwrap();
    assert!(fixture.scratch.iter().all(|&b| b == 0xb5));
    fixture.scratch.fill(0x58);
    // Replace both the active and the unsent run, plus metadata while
    // the original data is waiting to reach the device.
    for (block, kind) in [(30, Data), (31, Data), (15, Metadata)] {
        async_read::before_store(rt, block, 1).unwrap();
        rt.block_cache.store(block, &fixture.scratch, Some(kind));
    }
    let writes = [(30, 0x31), (31, 0x32), (15, 0x16)];
    for (i, (command, written, barriers)) in [
        (Some((30, 0)), 0, 0), (Some((31, BLOCK)), 1, 0), (None, 2, 0),
        (Some((15, 0)), 2, 1), (None, 3, 1),
    ].into_iter().enumerate() {
        async_read::completed(rt); // A spurious wake cannot release the window.
        assert_eq!(rt.block_cache.dirty_blocks(), 3);
        let mut data = [0; BLOCK];
        assert!(rt.block_cache.load_range(31, 0, &mut data));
        assert_eq!(data, [0x58; BLOCK]);
        DEVICE.with_borrow_mut(|d| {
            assert_eq!((d.pending, d.staged), (Some(i + 1), command));
            assert_eq!(d.periodic_writes, &writes[..written]);
            assert_eq!(d.barriers, barriers);
            d.ready = true;
        });
        async_read::completed(rt);
    }
    assert!(!rt.async_read.has_background_write());
    assert_eq!(rt.block_cache.dirty_blocks(), 3);
    async_read::periodic_writeback(rt).unwrap();
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 0);
    assert!(fixture.scratch.iter().all(|&b| b == 0x58));
    DEVICE.with_borrow(|d| {
        assert_eq!(d.barriers, 4);
        assert_eq!(d.periodic_writes[3..], [(30, 0x58), (31, 0x58), (15, 0x58)]);
    });
}

#[test]
fn oversized_pass_reuses_the_window_only_after_each_fence() {
    let (mut f, _window) = staged_fixture(1);
    let rt = &mut f.runtime;
    async_read::periodic_writeback(rt).unwrap();
    for (i, (command, written, barriers)) in [
        (Some((30, 0)), 0, 0), (Some((31, 0)), 1, 0), (None, 2, 0),
        (Some((15, 0)), 2, 1), (None, 3, 1),
    ].into_iter().enumerate() {
        DEVICE.with_borrow_mut(|d| {
            assert_eq!((d.pending, d.staged), (Some(i + 1), command));
            assert_eq!(d.periodic_writes.len(), written);
            assert_eq!(d.barriers, barriers);
            d.ready = true;
        });
        async_read::completed(rt);
    }
    assert_eq!(rt.block_cache.dirty_blocks(), 0);
    DEVICE.with_borrow(|d| {
        assert_eq!(d.periodic_writes, [(30, 0x31), (31, 0x32), (15, 0x16)]);
        assert_eq!(d.barriers, 2);
    });
}

#[test]
fn periodic_watchdog_only_polls_a_silent_queue() {
    let (mut f, _window) = staged_fixture(1);
    let rt = &mut f.runtime;
    async_read::periodic_writeback(rt).unwrap();
    DEVICE.with_borrow_mut(|d| d.ready = true);
    async_read::completed(rt);
    // The timer can fire together with a completion. Even if the next
    // command is ready it should not be collected by the same wakeup.
    DEVICE.with_borrow_mut(|d| d.ready = true);
    async_read::periodic_writeback(rt).unwrap();
    DEVICE.with_borrow(|d| assert_eq!(d.pending, Some(2)));
    // No device notification arrived during the following interval.
    async_read::periodic_writeback(rt).unwrap();
    DEVICE.with_borrow(|d| assert_eq!(d.pending, Some(3)));
    // Recover the next missed notification as well.
    DEVICE.with_borrow_mut(|d| d.ready = true);
    async_read::periodic_writeback(rt).unwrap();
    DEVICE.with_borrow(|d| assert_eq!(d.pending, Some(4)));
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 0);
}

#[test]
fn the_first_version_of_a_deferred_row_survives_repeated_store_conflicts() {
    use block_cache::BlockKind::Data;
    let (mut f, _window) = staged_fixture(1);
    let rt = &mut f.runtime;
    async_read::periodic_writeback(rt).unwrap();
    // The active extent is already safe in the separate window.
    async_read::before_store(rt, 30, 1).unwrap();
    rt.block_cache.store(30, &[0xab; BLOCK], Some(Data));
    async_read::before_store(rt, 32, 1).unwrap();
    assert!(rt.async_read.has_background_write());
    // A run straddling the first deferred block saves just its pinned row.
    for value in [0xbc, 0xcd] {
        async_read::before_store(rt, 30, 2).unwrap();
        assert!(rt.async_read.has_background_write());
        rt.block_cache.store(31, &[value; BLOCK], Some(Data));
    }
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 2);
    async_read::periodic_writeback(rt).unwrap();
    async_read::settle_background(rt).unwrap();
    DEVICE.with_borrow(|d| {
        assert_eq!(d.periodic_writes, [(30, 0x31), (31, 0x32), (15, 0x16), (30, 0xab), (31, 0xcd)]);
        assert_eq!(d.barriers, 3);
    });
}

#[test]
fn deferred_metadata_uses_the_saved_version_even_after_reallocation_as_data() {
    use block_cache::BlockKind::{Data, Metadata};
    let (mut f, _window) = staged_fixture(1);
    let rt = &mut f.runtime;
    rt.block_cache.store(16, &[0x36; BLOCK], Some(Metadata));
    async_read::periodic_writeback(rt).unwrap();
    async_read::before_store(rt, 16, 1).unwrap();
    rt.block_cache.store(16, &[0xca; BLOCK], Some(Data));
    assert!(rt.async_read.has_background_write());
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 1);
    DEVICE.with_borrow(|d| {
        assert_eq!(d.periodic_writes, [(30, 0x31), (31, 0x32), (15, 0x16), (16, 0x36)]);
        assert_eq!(d.barriers, 2);
    });
    async_read::periodic_writeback(rt).unwrap();
    async_read::settle_background(rt).unwrap();
    DEVICE.with_borrow(|d| assert_eq!(d.periodic_writes.last(), Some(&(16, 0xca))));
}

#[test]
fn growing_the_reserve_during_a_write_keeps_the_pinned_suffix_and_later_stores() {
    use block_cache::BlockKind::{Data, Metadata};
    let (mut f, _window) = staged_fixture(1);
    let rt = &mut f.runtime;
    rt.block_cache = block_cache::BlockCache::new(BLOCK, BLOCK, BLOCK);
    let cache = &mut rt.block_cache;
    cache.reserve_short_reads(8 * BLOCK, 6 * BLOCK);
    cache.enable_writeback_reserve(16 * BLOCK);
    cache.store(15, &[0x16; BLOCK], Some(Metadata));
    for n in 30..35 {
        cache.store(n, &[n as u8; BLOCK], Some(Data));
    }
    assert!(!cache.has_room_for(35, 1));
    async_read::periodic_writeback(rt).unwrap();
    for n in 35..45 {
        async_read::before_store(rt, n, 1).unwrap();
        let cache = &mut rt.block_cache;
        if !cache.has_room_for(n, 1) {
            assert!(cache.grow_writeback());
        }
        assert!(cache.has_room_for(n, 1));
        cache.store(n, &[n as u8; BLOCK], Some(Data));
    }
    assert!(!rt.block_cache.has_room_for(45, 1));
    DEVICE.with_borrow(|d| assert_eq!(d.pending, Some(1)));
    async_read::settle_background(rt).unwrap();
    assert!(rt.block_cache.has_room_for(45, 1));
    assert_eq!(rt.block_cache.dirty_blocks(), 10);
    DEVICE.with_borrow(|d| {
        assert_eq!(d.periodic_writes, [(30, 30), (31, 31), (32, 32), (33, 33), (34, 34), (15, 0x16)]);
        assert_eq!(d.barriers, 2);
    });
    async_read::periodic_writeback(rt).unwrap();
    async_read::settle_background(rt).unwrap();
    DEVICE.with_borrow(|d| {
        for n in 35..45 {
            assert_eq!(d.periodic_writes[n - 35 + 6], (n, n as u8));
        }
    });
}

#[test]
fn deferred_conflicts_drain_before_exceeding_the_copy_limit() {
    use block_cache::BlockKind::Data;
    let (mut f, _window) = staged_fixture(1);
    let rt = &mut f.runtime;
    rt.block_cache.store(32, &[0x33; BLOCK], Some(Data));
    async_read::periodic_writeback(rt).unwrap();
    async_read::before_store(rt, 31, 1).unwrap();
    rt.block_cache.store(31, &[0xff; BLOCK], Some(Data));
    assert!(rt.async_read.has_background_write());
    async_read::before_store(rt, 32, 1).unwrap();
    assert!(!rt.async_read.has_background_write());
    rt.block_cache.store(32, &[0xcc; BLOCK], Some(Data));
    DEVICE.with_borrow(|d| {
        assert_eq!(d.periodic_writes, [(30, 0x31), (31, 0x32), (32, 0x33), (15, 0x16)]);
        assert_eq!(d.barriers, 2);
    });
    async_read::periodic_writeback(rt).unwrap();
    async_read::settle_background(rt).unwrap();
    DEVICE.with_borrow(|d| assert_eq!(d.periodic_writes[4..], [(31, 0xff), (32, 0xcc)]));
}

#[test]
fn deferred_metadata_replaced_during_its_own_pass_uses_the_original_bytes() {
    use block_cache::BlockKind::{Data, Metadata};
    let (mut f, _window) = staged_fixture(1);
    let rt = &mut f.runtime;
    rt.block_cache.store(16, &[0x36; BLOCK], Some(Metadata));
    async_read::periodic_writeback(rt).unwrap();
    for _ in 0..3 {
        DEVICE.with_borrow_mut(|d| d.ready = true);
        async_read::completed(rt);
    }
    DEVICE.with_borrow(|d| assert_eq!(d.staged, Some((15, 0))));
    async_read::before_store(rt, 16, 1).unwrap();
    rt.block_cache.store(16, &[0xaa; BLOCK], Some(Data));
    assert!(rt.async_read.has_background_write());
    async_read::settle_background(rt).unwrap();
    DEVICE.with_borrow(|d| assert_eq!(d.periodic_writes.last(), Some(&(16, 0x36))));
    assert_eq!(rt.block_cache.dirty_blocks(), 1);
    async_read::periodic_writeback(rt).unwrap();
    async_read::settle_background(rt).unwrap();
    DEVICE.with_borrow(|d| assert_eq!(d.periodic_writes.last(), Some(&(16, 0xaa))));
}

#[test]
fn deferred_write_failure_keeps_the_full_data_generation_dirty() {
    use block_cache::BlockKind::Data;
    let (mut f, _window) = staged_fixture(1);
    let rt = &mut f.runtime;
    DEVICE.with_borrow_mut(|d| d.fail_write = Some(31));
    async_read::periodic_writeback(rt).unwrap();
    async_read::before_store(rt, 31, 1).unwrap();
    rt.block_cache.store(31, &[0xcd; BLOCK], Some(Data));
    assert_eq!(async_read::settle_background(rt), Err(RequestError::Transport));
    let mut latest = [0; BLOCK];
    assert!(rt.block_cache.load_range(31, 0, &mut latest));
    assert_eq!(latest, [0xcd; BLOCK]);
    assert_eq!(rt.block_cache.dirty_blocks(), 3);
    let failed = rt.block_cache.failure().unwrap();
    assert_eq!((failed.kind, failed.block, failed.blocks, failed.flush), (Data, 31, 1, false));
    DEVICE.with_borrow(|d| {
        assert_eq!(d.periodic_writes, [(30, 0x31)]);
        assert_eq!(d.barriers, 0);
    });
}

#[test]
fn failed_staged_extent_is_not_replayed_or_mistaken_for_a_barrier() {
    use block_cache::BlockKind::{Data, Metadata};
    for (block, kind, short, remaining) in [(30, Data, true, 3), (31, Data, false, 3), (15, Metadata, false, 1)] {
        let (mut f, _window) = staged_fixture(4);
        let rt = &mut f.runtime;
        DEVICE.with_borrow_mut(|d| {
            d.short_write = short;
            d.fail_write = (!short).then_some(block);
        });
        async_read::periodic_writeback(rt).unwrap();
        let error = if short { RequestError::Protocol } else { RequestError::Transport };
        assert_eq!(async_read::settle_background(rt), Err(error));
        let failed = rt.block_cache.failure().unwrap();
        assert_eq!((failed.kind, failed.block, failed.blocks, failed.flush), (kind, block, 1, false));
        assert_eq!(rt.block_cache.dirty_blocks(), remaining);
        let sent = DEVICE.with_borrow(|d| d.tickets);
        assert_eq!(async_read::settle_background(rt), Err(error));
        DEVICE.with_borrow(|d| assert_eq!(d.tickets, sent));
    }
}

#[test]
fn staging_rejects_an_overlapping_or_wrapped_mapping() {
    use block_cache::StagedWrites;
    for (base, bytes) in [(0, BLOCK), (4096, 0), (usize::MAX - 2048, BLOCK), (4097, BLOCK), (12287, BLOCK)] {
        assert!(StagedWrites::new(base, bytes, 8192, BLOCK).is_none());
    }
    assert!(StagedWrites::new(4096, BLOCK, 8192, BLOCK).is_some());
}

#[test]
fn staged_writes_coalesce_only_contiguous_blocks_up_to_the_transfer_limit() {
    use block_cache::BlockKind::Data;
    let (mut f, _window) = staged_fixture(4);
    let rt = &mut f.runtime;
    f.scratch = vec![0xb5; 2 * BLOCK].into_boxed_slice();
    rt.block_shm = f.scratch.as_mut_ptr() as Word;
    rt.block_shm_size = f.scratch.len();
    rt.block_cache = block_cache::BlockCache::new(BLOCK, BLOCK * 6, rt.block_shm_size);
    for n in [12, 13, 14, 22] {
        rt.block_cache.store(n, &[n as u8; BLOCK], Some(Data));
    }
    async_read::periodic_writeback(rt).unwrap();
    for (block, offset, bytes) in [(12, 0, 2 * BLOCK), (14, 2 * BLOCK, BLOCK), (22, 3 * BLOCK, BLOCK)] {
        DEVICE.with_borrow_mut(|d| {
            assert_eq!((d.staged, d.write_bytes), (Some((block, offset)), bytes));
            d.ready = true;
        });
        async_read::completed(rt);
    }
    assert_eq!(rt.block_cache.dirty_blocks(), 4);
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 0);
    DEVICE.with_borrow(|d| {
        assert_eq!(d.periodic_writes, [(12, 12), (13, 13), (14, 14), (22, 22)]);
        assert_eq!(d.barriers, 1);
    });
}

fn stream_fixture() -> (Fixture, Box<[u8]>) {
    let (mut f, window) = staged_fixture(2);
    f.scratch = vec![0xb5; 2 * BLOCK].into_boxed_slice();
    let rt = &mut f.runtime;
    rt.block_shm = f.scratch.as_mut_ptr() as Word;
    rt.block_shm_size = f.scratch.len();
    rt.block_cache = block_cache::BlockCache::new(BLOCK, BLOCK * 16, rt.block_shm_size);
    (f, window)
}

#[test]
fn early_data_keeps_the_full_fence_and_redirty_does_not_reuse_the_old_version() {
    use block_cache::BlockKind::{Data, Metadata};
    for redirty in [false, true] {
        let (mut f, window) = stream_fixture();
        let rt = &mut f.runtime;
        rt.block_cache.store(6, &[6; BLOCK], Some(Metadata));
        for block in 12..16 {
            rt.block_cache.store(block, &[block as u8; BLOCK], Some(Data));
            async_read::stream_writeback(rt).unwrap();
            assert_eq!(rt.async_read.has_background_write(), block == 15);
        }
        assert!(!rt.async_read.metadata_busy());
        assert!(window[..BLOCK].iter().all(|&b| b == 12));
        assert!(window[BLOCK..].iter().all(|&b| b == 13));
        if redirty {
            async_read::before_store(rt, 13, 1).unwrap();
            rt.block_cache.store(13, &[0x73; BLOCK], Some(Data));
        }
        // Spurious completion and another foreground request cannot take
        // ownership of the outstanding command's staging window.
        async_read::completed(rt);
        async_read::stream_writeback(rt).unwrap();
        assert!(rt.async_read.has_background_write());
        async_read::settle_background(rt).unwrap();
        DEVICE.with_borrow(|d| {
            assert_eq!(d.periodic_writes, [(12, 12), (13, 13)]);
            assert_eq!((d.tickets, d.barriers), (1, 0));
        });
        assert_eq!(rt.block_cache.dirty_blocks(), 5);
        async_read::periodic_writeback(rt).unwrap();
        assert!(rt.async_read.metadata_busy());
        async_read::settle_background(rt).unwrap();
        assert_eq!(rt.block_cache.dirty_blocks(), 0);
        assert!(f.scratch.iter().all(|&b| b == 0xb5));
        DEVICE.with_borrow(|d| {
            assert_eq!(d.barriers, 2);
            let mut expected = vec![(12, 12), (13, 13)];
            if redirty { expected.push((13, 0x73)); }
            expected.extend([(14, 14), (15, 15), (6, 6)]);
            assert_eq!(d.periodic_writes, expected);
        });
    }
}

#[test]
fn failed_or_short_early_writes_latch_once_and_retain_the_dirty_rows() {
    for fault in ["submit", "collect", "short"] {
        let (mut f, _window) = stream_fixture();
        let rt = &mut f.runtime;
        for b in 12..16 {
            rt.block_cache.store(b, &[b as u8; BLOCK], Some(block_cache::BlockKind::Data));
        }
        DEVICE.with_borrow_mut(|d| match fault {
            "submit" => d.fail_write = Some(12),
            "collect" => d.failed = true,
            _ => d.short_write = true,
        });
        assert_eq!(async_read::stream_writeback(rt).is_err(), fault == "submit");
        assert!(async_read::settle_background(rt).is_err());
        assert!(rt.block_cache.check_writable().is_err());
        assert_eq!(rt.block_cache.dirty_blocks(), 4);
        let _ = async_read::stream_writeback(rt);
        DEVICE.with_borrow(|d| {
            assert_eq!(d.tickets, usize::from(fault != "submit"));
            assert_eq!(d.barriers, 0);
        });
    }
}

#[test]
fn avoid_early_submission_of_short_fragmented_or_repurposed_data() {
    use block_cache::BlockKind::{Data, Metadata};
    for blocks in [[11, 12, 24, 25], [11, 12, 13, 14]] {
        let (mut f, _window) = stream_fixture();
        let rt = &mut f.runtime;
        for b in blocks {
            rt.block_cache.store(b, &[b as u8; BLOCK], Some(Data));
        }
        rt.block_cache.store(12, &[99; BLOCK], Some(Metadata));
        async_read::stream_writeback(rt).unwrap();
        assert!(!rt.async_read.has_background_write());
        async_read::periodic_writeback(rt).unwrap();
        async_read::settle_background(rt).unwrap();
        DEVICE.with_borrow(|d| {
            assert_eq!(d.periodic_writes.len(), 4);
            assert_eq!(d.periodic_writes.last(), Some(&(12, 99)));
            assert_eq!(d.barriers, 2);
        });
    }
}

#[test]
fn a_periodic_tick_during_an_early_transfer_still_fences_data_then_metadata() {
    use block_cache::BlockKind::{Data, Metadata};
    let (mut f, _window) = stream_fixture();
    let rt = &mut f.runtime;
    rt.block_cache.store(7, &[7; BLOCK], Some(Metadata));
    for block in 12..16 {
        rt.block_cache.store(block, &[block as u8; BLOCK], Some(Data));
    }
    async_read::stream_writeback(rt).unwrap();
    async_read::periodic_writeback(rt).unwrap();
    DEVICE.with_borrow_mut(|d| {
        assert_eq!(d.staged, Some((12, 0)));
        d.ready = true;
    });
    async_read::completed(rt);
    assert!(rt.async_read.metadata_busy());
    async_read::settle_background(rt).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 0);
    DEVICE.with_borrow(|d| {
        assert_eq!(d.periodic_writes, [(12, 12), (13, 13), (14, 14), (15, 15), (7, 7)]);
        assert_eq!(d.barriers, 2);
    });
}

#[test]
fn file_window_reclamation_waits_for_the_last_store_and_discards_the_old_completion() {
    let mut f = Fixture::new();
    assert_eq!(f.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, 0, BLOCK), (OS_RESPONSE_OK, 1, 0));
    assert!(f.runtime.async_read.file_idle(CONTROLLER));
    assert!(!f.runtime.async_read.file_idle(POSIX));
    assert!(!f.runtime.async_read.retire_file(POSIX));
    DEVICE.with_borrow_mut(|device| {
        assert!(device.releases.is_empty());
        device.ready = true;
    });
    async_read::completed(&mut f.runtime);
    assert_eq!(&f.file_output[..BLOCK], &[0x5a; BLOCK]);
    assert!(f.runtime.async_read.file_idle(POSIX));
    assert!(f.runtime.async_read.retire_file(POSIX));
    assert!(f.runtime.async_read.retire_file(POSIX));
    DEVICE.with_borrow(|device| assert_eq!(device.releases,
        [(device.completion, vfs::VFS_FILE_READ_COMPLETION_BYTES)]));
    assert_ne!(f.file(vfs::VFS_REQUEST_FILE_READ_COLLECT, 1, 0, 0).0, OS_RESPONSE_OK);
    assert_eq!(f.file(vfs::VFS_REQUEST_FILE_READ_NOTIFY, 26, 0, 0).0, OS_RESPONSE_OK);
    assert_eq!(f.file(vfs::VFS_REQUEST_FILE_READ_SUBMIT, 0, BLOCK, BLOCK).0, OS_RESPONSE_OK);
}

#[test]
fn replacing_a_read_peer_requires_confirmed_exit_and_a_finished_dma() {
    use vfs::*;
    let mut f = Fixture::new();
    let attach = |f: &mut Fixture| f.file_as(CONTROLLER, VFS_REQUEST_FILE_READ_NOTIFY, 29, 0, 0);
    for probe in [Ok(true), Err(RequestError::Protocol)] {
        DEVICE.with_borrow_mut(|d| d.alive = Some(probe));
        assert_eq!(attach(&mut f).0, OS_RESPONSE_ILLEGAL_OPERATION);
    }
    let old = &f.completion.0 as *const FileReadCompletion as Word;
    let next = Box::new(CompletionPage(FileReadCompletion {
        ticket: 0.into(), status: 0.into(), bytes: 0.into(),
    }));
    let address = &next.0 as *const FileReadCompletion as Word;
    assert_eq!(f.file(VFS_REQUEST_FILE_READ_SUBMIT, 0, 0, BLOCK), (OS_RESPONSE_OK, 1, 0));
    DEVICE.with_borrow_mut(|d| {
        d.alive = Some(Ok(false));
        d.completion = address;
    });
    assert_eq!(attach(&mut f).0, OS_RESPONSE_ILLEGAL_OPERATION);
    DEVICE.with_borrow_mut(|d| {
        assert!(d.releases.is_empty());
        d.ready = true;
    });
    async_read::completed(&mut f.runtime);
    assert_eq!(attach(&mut f), (OS_RESPONSE_OK, address, VFS_FILE_READ_COMPLETION_BYTES));
    assert_eq!(attach(&mut f), (OS_RESPONSE_OK, address, VFS_FILE_READ_COMPLETION_BYTES));
    assert_ne!(f.file_as(CONTROLLER, VFS_REQUEST_FILE_READ_COLLECT, 1, 0, 0).0, OS_RESPONSE_OK);
    assert_eq!(next.0.ticket.load(std::sync::atomic::Ordering::Acquire), 0);
    DEVICE.with_borrow(|d| assert_eq!(d.releases, [(old, VFS_FILE_READ_COMPLETION_BYTES)]));
}

#[test]
fn replacing_a_sync_peer_discards_its_ticket_but_completes_both_fences() {
    use vfs::*;
    let mut f = mixed_periodic_fixture();
    assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_NOTIFY, 21, 0, 0).0, OS_RESPONSE_OK);
    let ticket = f.file(VFS_REQUEST_FILE_SYNC_SUBMIT, 0, 0, 0).1;
    assert_ne!(ticket, 0);
    for probe in [Ok(true), Err(RequestError::Protocol)] {
        DEVICE.with_borrow_mut(|d| d.alive = Some(probe));
        assert_eq!(f.file_as(CONTROLLER, VFS_REQUEST_FILE_SYNC_NOTIFY, 22, 0, 0).0,
            OS_RESPONSE_ILLEGAL_OPERATION);
    }
    DEVICE.with_borrow_mut(|d| d.alive = Some(Ok(false)));
    assert_eq!(f.file_as(CONTROLLER, VFS_REQUEST_FILE_SYNC_NOTIFY, 22, 0, 0).0, OS_RESPONSE_OK);
    async_read::settle_background(&mut f.runtime).unwrap();
    assert_eq!(f.file(VFS_REQUEST_FILE_SYNC_COLLECT, ticket, 0, 0).0, OS_RESPONSE_PERMISSION_DENIED);
    assert_eq!(f.file_as(CONTROLLER, VFS_REQUEST_FILE_SYNC_COLLECT, ticket, 0, 0).0,
        OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(f.runtime.block_cache.dirty_blocks(), 0);
    DEVICE.with_borrow(|d| assert_eq!((d.barriers, d.notifications), (2, 0)));
}
