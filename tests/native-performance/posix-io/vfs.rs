use super::*;
#[path = "../../../nanami/servers/uapi/src/vfs.rs"]
mod constants;
pub use constants::*;
#[path = "../../../nanami/servers/libs/nanami-client/src/vfs/read_channels.rs"]
mod read_channels;
pub use read_channels::*;
#[path = "channel_clients.rs"]
mod channel_tests;
#[path = "../../../nanami/servers/libs/nanami-client/src/vfs/truncate.rs"]
mod truncate;
pub use truncate::*;
#[path = "../../../nanami/servers/libs/nanami-client/src/vfs/sync.rs"]
mod sync;
pub use sync::{vfs_sync_range, vfs_file_sync_notify, vfs_file_sync_submit, vfs_file_sync_collect};
#[path = "../../../nanami/servers/libs/nanami-client/src/vfs/service.rs"]
mod service;
pub use service::vfs_read_with_revision;
pub use service::{vfs_append, vfs_file_page, vfs_flock, vfs_fstatfs, vfs_read_stream, FilePage};
pub use service::{vfs_create_node_mode, vfs_fstat_flags, vfs_link, vfs_mkdir_mode, vfs_open,
    vfs_open_compound_mode, vfs_remove, vfs_rename, vfs_stat, vfs_stat_flags};
pub use service::{vfs_close, vfs_file_read_collect, vfs_file_read_notify, vfs_file_read_submit};
pub use service::{vfs_fstat_granted, vfs_pread_granted, vfs_read_versioned_granted};
pub use service::{vfs_read_cursor, vfs_read_cursor_granted, vfs_seek_cursor, vfs_seek_cursor_granted};

#[test]
fn features_query_returns_the_advertised_operations() {
    assert_eq!(service::vfs_features(8), Ok(VFS_FEATURE_APPEND));
}

#[test]
fn append_rejects_invalid_delegates_and_malformed_counts_without_retry() {
    reset();
    for (id, source) in [(0, 0), (VFS_DELEGATE_VALUE_MASK + 1, 0), (1, VFS_DELEGATE_VALUE_MASK + 1)] {
        assert_eq!(vfs_append(7, 1, 4, source, Some(id)), Err(RequestError::InvalidArgument));
    }
    BACKEND.with_borrow_mut(|b| {
        assert!(b.calls.is_empty());
        b.result = Some(Ok(5));
    });
    assert_eq!(vfs_append(7, 1, 4, 0, None), Err(RequestError::Protocol));
    BACKEND.with_borrow_mut(|b| {
        assert_eq!(b.calls.len(), 1);
        b.result = None;
        b.size = VFS_STAT_SIZE_MASK;
    });
    assert_eq!(vfs_append(7, 1, 1, 0, None), Err(RequestError::Protocol));
    BACKEND.with_borrow(|b| assert_eq!(b.calls.len(), 2));
}

#[test]
fn socket_creation_transmits_the_node_type_as_the_fourth_word() {
    reset();
    assert_eq!(
        service::vfs_create_node(8, 128, 17, VFS_FILE_TYPE_SOCKET),
        Ok(VFS_FILE_TYPE_SOCKET)
    );
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.calls.len(), 1);
        assert_eq!(backend.calls[0].code, VFS_REQUEST_CREATE);
        assert_eq!(backend.calls[0].handle, 128);
        assert_eq!(backend.calls[0].buffer, 17);
        assert_eq!(backend.calls[0].len, VFS_FILE_TYPE_SOCKET);
    });
}

pub fn vfs_fsync(_port: Word, handle: Word) -> Result<(), RequestError> {
    record(Call {
        code: VFS_REQUEST_FSYNC,
        handle,
        offset: 0,
        len: 0,
        delegate: 0,
        buffer: 0,
    })
    .and_then(|_| BACKEND.with(|backend| backend.borrow().sync_error.map_or(Ok(()), Err)))
}

pub fn vfs_sync(_port: Word) -> Result<(), RequestError> {
    record(Call {
        code: VFS_REQUEST_SYNC,
        handle: 0,
        offset: 0,
        len: 0,
        delegate: 0,
        buffer: 0,
    })
    .map(|_| ())
}

pub fn vfs_write_delegated(
    _port: Word,
    handle: Word,
    offset: Word,
    len: Word,
    delegate: Word,
    buffer: Word,
) -> Result<Word, RequestError> {
    record(Call {
        code: VFS_REQUEST_WRITE_DELEGATED,
        handle,
        offset,
        len,
        delegate,
        buffer,
    })
}

pub fn vfs_write(
    _port: Word,
    handle: Word,
    offset: Word,
    len: Word,
    buffer: Word,
) -> Result<Word, RequestError> {
    record(Call {
        code: VFS_REQUEST_WRITE,
        handle,
        offset,
        len,
        delegate: 0,
        buffer,
    })
}

pub fn vfs_read_delegated(
    _port: Word,
    handle: Word,
    offset: Word,
    len: Word,
    delegate: Word,
    buffer: Word,
) -> Result<Word, RequestError> {
    record(Call {
        code: VFS_REQUEST_READ_DELEGATED,
        handle,
        offset,
        len,
        delegate,
        buffer,
    })
}

pub fn vfs_read_versioned(
    _port: Word, handle: Word, identity: Word, len: Word, delegate: Word,
) -> Result<(Word, Word), RequestError> {
    record(Call { code: VFS_REQUEST_READ_VERSIONED, handle, offset: identity, len, delegate, buffer: 0 })
        .map(|bytes| (bytes, identity))
}

pub fn vfs_read(
    _port: Word,
    handle: Word,
    offset: Word,
    len: Word,
    buffer: Word,
) -> Result<Word, RequestError> {
    record(Call {
        code: VFS_REQUEST_READ,
        handle,
        offset,
        len,
        delegate: 0,
        buffer,
    })
}

pub fn vfs_fstat(_port: Word, _handle: Word) -> Result<(Word, Word, Word), RequestError> {
    BACKEND.with(|backend| {
        let mut backend = backend.borrow_mut();
        backend.stats += 1;
        Ok((1, backend.size, VFS_FILE_TYPE_REGULAR))
    })
}

pub fn vfs_read_dir(
    _port: Word,
    handle: Word,
    offset: Word,
    len: Word,
    buffer: Word,
) -> Result<(Word, Word), RequestError> {
    BACKEND.with(|backend| {
        let mut backend = backend.borrow_mut();
        let result = backend.dir_reply.expect("unexpected directory I/O");
        backend.calls.push(Call { code: VFS_REQUEST_READ_DIR, handle, offset, len, delegate: 0, buffer });
        result
    })
}

#[test]
fn tracked_vfs_attachment_requires_a_complete_aligned_trailer() {
    reset();
    let attach = service::vfs_attach_tracked_memory;
    for size in [0, 1, 65535, Word::MAX & !4095] {
        assert_eq!(attach(8, size), Err(RequestError::InvalidArgument));
    }
    for base in [0, 1, Word::MAX & !4095] {
        BACKEND.with_borrow_mut(|b| b.stat_reply = Some((base, 65536)));
        assert_eq!(attach(8, 65536), Err(RequestError::Protocol));
    }
    BACKEND.with_borrow_mut(|b| b.stat_reply = Some((4096, 4096)));
    assert_eq!(attach(8, 65536), Err(RequestError::Protocol));
    BACKEND.with_borrow_mut(|b| b.stat_reply = Some((4096, 65536)));
    assert_eq!(attach(8, 65536), Ok((4096, 65536)));
}
