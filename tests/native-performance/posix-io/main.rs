//! Run the production POSIX, VFS and Alter modules with boundary test doubles.
#![allow(dead_code)]
extern crate alloc;
extern crate self as a9n_abi;
extern crate self as nanami_client;
extern crate self as nanami_runtime;

use std::cell::RefCell;
pub use std::{print, println};
pub type Word = usize;
pub type CapabilityDescriptor = Word;
mod state { pub const LINUX_FD_MAX: usize = 64; }
pub const OS_RESPONSE_OK: Word = 0;
pub const OS_RESPONSE_INVALID_ARGUMENT: Word = 1;
pub const OS_RESPONSE_INVALID_DESCRIPTOR: Word = 3;
pub const OS_RESPONSE_ILLEGAL_OPERATION: Word = 4;
pub const OS_RESPONSE_FATAL: Word = 5;
pub const OS_RESPONSE_PERMISSION_DENIED: Word = nanami_uapi::os::OS_RESPONSE_PERMISSION_DENIED;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestError {
    InvalidArgument,
    Status(Word),
    Unsupported,
    Transport,
    Protocol,
}

pub const PROCESS_SLOT_NOTIFICATION: Word = 3;

pub mod ipc {
    use super::Word;
    pub fn process_slot_descriptor(slot: Word) -> Word {
        slot
    }
    pub fn notification_notify(slot: Word) -> Result<(), super::RequestError> {
        NOTIFIED.with(|values| values.borrow_mut().push(slot));
        Ok(())
    }
    thread_local! { pub static NOTIFIED: std::cell::RefCell<Vec<Word>> = const { std::cell::RefCell::new(Vec::new()) }; }
    #[derive(Clone, Copy, Default)]
    pub struct ServiceRequest {
        pub identifier: Word,
        pub code: Word,
        pub arg0: Word,
        pub arg1: Word,
        pub arg2: Word,
        pub arg3: Word,
    }
}
mod channel_effects;
pub use channel_effects::{request_memory_create, request_mapping_share, request_mapping_release, request_process_alive};
pub fn request_notification_port_copy(
    _: Word,
    _: Word,
    _: Word,
    _: Word,
) -> Result<(), RequestError> {
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct Call {
    code: Word,
    handle: Word,
    offset: Word,
    len: Word,
    delegate: Word,
    buffer: Word,
}

#[derive(Default)]
struct Backend {
    cursor_position: Word,
    cursor_committed_error: Option<RequestError>,
    vfs_control_target: Word,
    read_payload: Option<ReadPayload>,
    read_revision: Word,
    read_results: std::collections::VecDeque<Result<Word, RequestError>>,
    copyouts: usize,
    copyout_fail_after: Option<usize>,
    granted_result: Option<Result<Word, RequestError>>,
    stat_reply: Option<(Word, Word)>,
    read_direct_result: Option<Result<Word, RequestError>>,
    calls: Vec<Call>,
    result: Option<Result<Word, RequestError>>,
    sync_error: Option<RequestError>,
    size: Word,
    stats: usize,
    dir_reply: Option<Result<(Word, Word), RequestError>>,
    verified_reply: Option<Result<(Word, Word), RequestError>>,
}

struct ReadPayload { bytes: Vec<u8>, control: Word, direct: Word }

thread_local! {
    static BACKEND: RefCell<Backend> = RefCell::new(Backend::default());
}

fn reset() {
    BACKEND.with(|backend| *backend.borrow_mut() = Backend::default());
}

fn record(call: Call) -> Result<Word, RequestError> {
    BACKEND.with(|backend| {
        let mut backend = backend.borrow_mut();
        let granted = matches!(call.code, vfs::VFS_REQUEST_READ_GRANTED | vfs::VFS_REQUEST_READ_VERSIONED_GRANTED
            | vfs::VFS_REQUEST_FSTAT_GRANTED | vfs::VFS_REQUEST_READ_CURSOR_GRANTED | vfs::VFS_REQUEST_SEEK_CURSOR_GRANTED);
        let mut result = if granted {
            backend.granted_result.or(backend.result).unwrap_or(Ok(call.len))
        } else if matches!(call.code, posix::READ_DIRECT | posix::PREAD_DIRECT) {
            backend.read_direct_result.or(backend.result).unwrap_or(Ok(call.len))
        } else { backend.result.unwrap_or(Ok(call.len)) };
        let cursor_read = matches!(call.code, vfs::VFS_REQUEST_READ_CURSOR | vfs::VFS_REQUEST_READ_CURSOR_GRANTED
            | posix::READ | posix::READ_DIRECT);
        let cursor_seek = matches!(call.code, vfs::VFS_REQUEST_SEEK_CURSOR | vfs::VFS_REQUEST_SEEK_CURSOR_GRANTED
            | posix::SEEK);
        if cursor_read || matches!(call.code, vfs::VFS_REQUEST_READ_GRANTED | vfs::VFS_REQUEST_READ | vfs::VFS_REQUEST_READ_DELEGATED | vfs::VFS_REQUEST_READ_STREAM
            | posix::PREAD_DIRECT | posix::PREAD) {
            let position = if cursor_read { backend.cursor_position } else { call.offset };
            if let Some(scripted) = backend.read_results.pop_front() {
                result = scripted;
            } else if let Some(payload) = &backend.read_payload {
                result = result.map(|bytes| bytes.min(payload.bytes.len().saturating_sub(position)));
            }
            if let (Ok(bytes), Some(payload)) = (result, &backend.read_payload) {
                if bytes <= call.len && position.checked_add(bytes).is_some_and(|end| end <= payload.bytes.len()) {
                    let output = if matches!(call.code,vfs::VFS_REQUEST_READ_CURSOR|vfs::VFS_REQUEST_READ|vfs::VFS_REQUEST_READ_STREAM)
                        && call.delegate == 0 && backend.vfs_control_target != 0 {
                        backend.vfs_control_target
                    } else if matches!(call.code, posix::PREAD | posix::READ) { payload.control }
                    else { payload.direct };
                    unsafe { std::ptr::copy_nonoverlapping(payload.bytes.as_ptr().add(position), (output + call.buffer) as *mut u8, bytes); }
                }
            }
            if cursor_read {
                if let Ok(bytes) = result {
                    backend.cursor_position = position.saturating_add(bytes);
                    if let Some(error) = backend.cursor_committed_error { result = Err(error); }
                }
            }
        } else if cursor_seek && result.is_ok() {
            let base = match call.len {
                vfs::VFS_CURSOR_SEEK_SET => Some(0),
                vfs::VFS_CURSOR_SEEK_CUR => Some(backend.cursor_position),
                vfs::VFS_CURSOR_SEEK_END => Some(backend.read_payload.as_ref().map_or(13, |p| p.bytes.len())),
                _ => None,
            };
            result = base.map(|base| base.saturating_add(call.offset))
                .ok_or(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT));
            if let Ok(position) = result {
                backend.cursor_position = position;
                if let Some(error) = backend.cursor_committed_error { result = Err(error); }
            }
        }
        backend.calls.push(call);
        result
    })
}

pub fn call_port(
    _port: Word,
    code: Word,
    fd: Word,
    buffer: Word,
    len: Word,
    offset: Word,
    words: Word,
) -> Result<(Word, Word, Word), RequestError> {
    if code == vfs::VFS_REQUEST_FSTATFS {
        assert_eq!((fd, buffer, len, offset, words), (9, 0, 0, 0, 2));
        return Ok((OS_RESPONSE_OK, 0, 0));
    }
    if matches!(code, vfs::VFS_REQUEST_MAP_READ_PAGE | vfs::VFS_REQUEST_UNMAP_READ_PAGE
        | vfs::VFS_REQUEST_MAP_SCRATCH_PAGE | vfs::VFS_REQUEST_MAP_WRITE_PAGE)
    {
        let write = code == vfs::VFS_REQUEST_MAP_WRITE_PAGE;
        assert_eq!((fd, buffer, len), (9, 4096, 0));
        assert_eq!((offset, words), if write { (4608, 5) } else { (0, 4) });
        let value = record(Call { code, handle: fd, offset: buffer, len: offset, delegate: 0, buffer: 0 })?;
        return Ok((OS_RESPONSE_OK, value, 0));
    }
    if code == vfs::VFS_REQUEST_FLOCK {
        assert_eq!((words, offset), (4, 0));
        return ext2::flock_wire(fd, buffer, len);
    }
    if code == vfs::VFS_REQUEST_CLOSE {
        ext2::flock_closed(fd);
    }
    if code == vfs::VFS_REQUEST_CONTROL && fd == vfs::VFS_CONTROL_ATTACH_TRACKED_MEMORY {
        assert_eq!((words, buffer, len, offset), (3, 65536, 0, 0));
        let (base, size) = BACKEND.with_borrow(|b| b.stat_reply.unwrap());
        return Ok((OS_RESPONSE_OK, base, size));
    }
    if code == vfs::VFS_REQUEST_CONTROL && fd == vfs::VFS_CONTROL_FEATURES {
        assert_eq!((words, buffer, len, offset), (2, 0, 0, 0));
        return Ok((OS_RESPONSE_OK, vfs::VFS_FEATURE_APPEND, 0));
    }
    if matches!(code, vfs::VFS_REQUEST_APPEND | vfs::VFS_REQUEST_APPEND_DELEGATED) {
        assert_eq!((words, buffer), (5, 0));
        let (delegate, source) = if code == vfs::VFS_REQUEST_APPEND_DELEGATED {
            (offset >> vfs::VFS_DELEGATE_ID_SHIFT, offset & vfs::VFS_DELEGATE_VALUE_MASK)
        } else {
            (0, offset)
        };
        let start = BACKEND.with_borrow(|b| b.size);
        let bytes = record(Call { code, handle: fd, buffer: source, len, offset: start, delegate })?;
        let end = start + bytes;
        BACKEND.with_borrow_mut(|b| b.size = end);
        return Ok((OS_RESPONSE_OK, bytes, end));
    }
    if matches!(code, vfs::VFS_REQUEST_FILE_SYNC_NOTIFY | vfs::VFS_REQUEST_FILE_SYNC_SUBMIT
        | vfs::VFS_REQUEST_FILE_SYNC_COLLECT
        | vfs::VFS_REQUEST_FILE_READ_NOTIFY | vfs::VFS_REQUEST_FILE_READ_SUBMIT
        | vfs::VFS_REQUEST_FILE_READ_COLLECT)
    {
        return library::queue_tests::wire(_port, code, [fd, buffer, len, offset], words);
    }
    if matches!(code, vfs::VFS_REQUEST_READ_CHANNEL_OPEN | vfs::VFS_REQUEST_READ_CHANNEL_ACCEPT
        | vfs::VFS_REQUEST_READ_CHANNEL_READ | vfs::VFS_REQUEST_READ_CHANNEL_RESET
        | vfs::VFS_REQUEST_READ_CHANNEL_CLOSE)
    {
        return channel_effects::wire(_port, code, [fd, buffer, len, offset], words);
    }
    let positioned = matches!(
        code,
        vfs::VFS_REQUEST_READ_GRANTED
            | vfs::VFS_REQUEST_READ_VERSIONED_GRANTED
            | vfs::VFS_REQUEST_READ_STREAM
            | vfs::VFS_REQUEST_READ_DELEGATED
            | vfs::VFS_REQUEST_READ_CURSOR
            | vfs::VFS_REQUEST_READ_CURSOR_GRANTED
    );
    assert_eq!(
        words,
        if matches!(
            code,
            vfs::VFS_REQUEST_CREATE | vfs::VFS_REQUEST_OPEN_COMPOUND | vfs::VFS_REQUEST_MKDIR
            | vfs::VFS_REQUEST_FALLOCATE
            | vfs::VFS_REQUEST_SYNC_RANGE
        ) {
            5
        } else if code == vfs::VFS_REQUEST_CLOSE {
            2
        } else if matches!(
            code,
            vfs::VFS_REQUEST_FTRUNCATE | vfs::VFS_REQUEST_FSTAT | vfs::VFS_REQUEST_FSTAT_GRANTED
        ) {
            3
        } else if positioned {
            5
        } else {
            4
        }
    );
    let reply = record(Call {
        code,
        handle: fd,
        buffer: if matches!(code, vfs::VFS_REQUEST_READ_GRANTED | vfs::VFS_REQUEST_READ_CURSOR_GRANTED) { offset }
            else if matches!(code, vfs::VFS_REQUEST_READ_CURSOR | vfs::VFS_REQUEST_READ_STREAM | vfs::VFS_REQUEST_READ_DELEGATED) { offset & vfs::VFS_DELEGATE_VALUE_MASK }
            else if matches!(code, vfs::VFS_REQUEST_READ_VERSIONED_GRANTED | vfs::VFS_REQUEST_SEEK_CURSOR | vfs::VFS_REQUEST_SEEK_CURSOR_GRANTED) { 0 }
            else { buffer },
        len,
        offset: if matches!(code, vfs::VFS_REQUEST_READ_GRANTED | vfs::VFS_REQUEST_READ_VERSIONED_GRANTED
            | vfs::VFS_REQUEST_READ_CURSOR | vfs::VFS_REQUEST_READ_CURSOR_GRANTED | vfs::VFS_REQUEST_READ_STREAM | vfs::VFS_REQUEST_READ_DELEGATED
            | vfs::VFS_REQUEST_SEEK_CURSOR | vfs::VFS_REQUEST_SEEK_CURSOR_GRANTED) { buffer } else { offset },
        delegate: if matches!(code, vfs::VFS_REQUEST_READ_CURSOR | vfs::VFS_REQUEST_READ_STREAM | vfs::VFS_REQUEST_READ_DELEGATED) { offset >> vfs::VFS_DELEGATE_ID_SHIFT } else { 0 },
    })
    .map(|bytes| (bytes, if matches!(code, vfs::VFS_REQUEST_READ_STREAM | vfs::VFS_REQUEST_READ_DELEGATED) {
        BACKEND.with_borrow(|b| b.read_revision)
    } else { 0 }));
    if matches!(code, vfs::VFS_REQUEST_FSTAT | vfs::VFS_REQUEST_FSTAT_GRANTED) {
        reply?;
        let (identity, metadata) = BACKEND.with(|b| b.borrow().stat_reply.unwrap_or((0, 0)));
        return Ok((OS_RESPONSE_OK, identity, metadata));
    }
    if code == vfs::VFS_REQUEST_READ_VERSIONED_GRANTED && reply.is_err() { return reply.map(|_| unreachable!()); }
    let (bytes, verified) = if matches!(code, vfs::VFS_REQUEST_READ_VERSIONED_GRANTED) {
        BACKEND.with(|b| b.borrow().verified_reply).unwrap_or(reply)
    } else { reply }?;
    Ok((OS_RESPONSE_OK, bytes, verified))
}

pub mod abi {
    pub const ALTER_IO_OFFSET: usize = 512;
    pub const ALTER_DEFAULT_SHM_BYTES: usize = 65536;
}
mod alter;
mod ext2;
#[path = "linux-sync.rs"]
mod linux_sync;
pub mod posix;
mod library;
pub mod vfs;
