use super::*;
use ipc::ServiceRequest;
use posix::*;
#[path = "../../../nanami/servers/apps/posix-server/src/state.rs"]
mod state;
use process::find_session;
use state::*;
#[path = "server_cursor.rs"]
mod cursor_tests;
#[path = "../../../nanami/servers/apps/posix-server/src/queued_io.rs"]
mod queued_io;
#[path = "queue_tests.rs"]
pub(crate) mod queue_tests;
use fd::release_open_file;
use io::{handle_read_direct, handle_seek, handle_write_direct};
fn log_request_error(_: &str, _: RequestError) {}
fn map_request_error_to_status(error: RequestError) -> Word {
    if let RequestError::Status(status) = error {
        status
    } else {
        OS_RESPONSE_FATAL
    }
}
#[path = "../../../nanami/servers/apps/posix-server/src/fd.rs"]
mod fd;
#[path = "../../../nanami/servers/apps/posix-server/src/flock.rs"]
mod flock;
#[path = "../../../nanami/servers/apps/posix-server/src/sync.rs"]
mod sync;
#[path = "../../../nanami/servers/apps/posix-server/src/truncate.rs"]
mod truncate;

fn flock(runtime: &mut Runtime, fd: Word, operation: Word) -> Word {
    flock::handle(runtime, request(POSIX_REQUEST_FLOCK, fd, operation, 0)).0
}

fn contended_runtime() -> Runtime {
    let mut runtime = runtime();
    runtime.open_files[1] = OpenFile {
        ref_count: 1,
        vfs_handle: 10,
        ..runtime.open_files[0]
    };
    runtime.sessions[0].fds[5] = FileDescriptor {
        open_file: 1,
        ..runtime.sessions[0].fds[3]
    };
    runtime
}

#[test]
fn flock_uses_open_descriptions_and_not_descriptor_or_process_numbers() {
    let mut runtime = contended_runtime();
    assert_eq!(
        flock(&mut runtime, 3, POSIX_FLOCK_EXCLUSIVE),
        OS_RESPONSE_OK
    );
    assert_eq!(
        flock(&mut runtime, 4, POSIX_FLOCK_EXCLUSIVE),
        OS_RESPONSE_OK
    );
    assert_eq!(
        flock(&mut runtime, 5, POSIX_FLOCK_SHARED),
        POSIX_FLOCK_WOULD_BLOCK
    );
    assert_eq!(flock(&mut runtime, 4, POSIX_FLOCK_UNLOCK), OS_RESPONSE_OK);
    assert_eq!(flock(&mut runtime, 5, POSIX_FLOCK_SHARED), OS_RESPONSE_OK);
    assert_eq!(flock(&mut runtime, 3, POSIX_FLOCK_SHARED), OS_RESPONSE_OK);
    assert_eq!(
        flock(&mut runtime, 3, POSIX_FLOCK_EXCLUSIVE),
        POSIX_FLOCK_WOULD_BLOCK
    );
    // Linux upgrades release the old lock before trying the new one.
    assert_eq!(runtime.open_files[0].lock, 0);
    assert_eq!(
        flock(&mut runtime, 5, POSIX_FLOCK_EXCLUSIVE),
        OS_RESPONSE_OK
    );
}

#[test]
fn flock_releases_only_on_final_close_and_notifies_other_sessions() {
    let mut runtime = contended_runtime();
    runtime.sessions[1] = Session {
        active: true,
        owner_pid: 200,
        lock_notification: 33,
        ..Session::EMPTY
    };
    ipc::NOTIFIED.with(|values| values.borrow_mut().clear());
    assert_eq!(
        flock(&mut runtime, 3, POSIX_FLOCK_EXCLUSIVE),
        OS_RESPONSE_OK
    );
    assert_eq!(
        fd::handle_close(&mut runtime, request(POSIX_REQUEST_CLOSE, 3, 0, 0)).0,
        OS_RESPONSE_OK
    );
    assert_eq!(
        flock(&mut runtime, 5, POSIX_FLOCK_EXCLUSIVE),
        POSIX_FLOCK_WOULD_BLOCK
    );
    ipc::NOTIFIED.with(|values| assert!(values.borrow().is_empty()));
    assert_eq!(
        fd::handle_close(&mut runtime, request(POSIX_REQUEST_CLOSE, 4, 0, 0)).0,
        OS_RESPONSE_OK
    );
    ipc::NOTIFIED.with(|values| assert_eq!(*values.borrow(), vec![33]));
    assert_eq!(
        flock(&mut runtime, 5, POSIX_FLOCK_EXCLUSIVE),
        OS_RESPONSE_OK
    );
}

#[test]
fn flock_validates_operations_and_subscribes_before_waiting() {
    let mut runtime = contended_runtime();
    assert_eq!(
        flock(&mut runtime, 99, POSIX_FLOCK_EXCLUSIVE),
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    assert_eq!(flock(&mut runtime, 3, 3), OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(
        flock(&mut runtime, 3, POSIX_FLOCK_EXCLUSIVE),
        OS_RESPONSE_OK
    );
    assert_eq!(
        flock::handle(
            &mut runtime,
            request(POSIX_REQUEST_FLOCK, 5, POSIX_FLOCK_EXCLUSIVE, 21)
        )
        .0,
        POSIX_FLOCK_WOULD_BLOCK
    );
    assert_eq!(runtime.sessions[0].lock_notification, 32);
}

#[test]
fn truncate_keeps_dup_offset_and_only_syncs_when_requested() {
    for flags in [0, POSIX_O_SYNC] {
        let mut runtime = runtime();
        runtime.open_files[0].status_flags = flags;
        assert_eq!(
            truncate::handle_ftruncate(&mut runtime, request(POSIX_REQUEST_FTRUNCATE, 4, 19, 0)).0,
            OS_RESPONSE_OK
        );
        assert_eq!(runtime.open_files[0].offset, 123);
        BACKEND.with(|backend| {
            let backend = backend.borrow();
            assert_eq!(backend.calls[0].code, vfs::VFS_REQUEST_FTRUNCATE);
            assert_eq!(backend.calls[0].handle, 9);
            assert_eq!(backend.calls[0].buffer, 19);
            assert_eq!(backend.calls.len(), if flags == 0 { 1 } else { 2 });
        });
    }
}

#[test]
fn truncate_rejects_invalid_fds_and_nonfiles_and_reports_backend_error() {
    let mut runtime = runtime();
    assert_eq!(
        truncate::handle_ftruncate(
            &mut runtime,
            request(POSIX_REQUEST_FTRUNCATE, usize::MAX, 19, 0)
        )
        .0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    runtime.open_files[0].kind = FdKind::Directory;
    assert_eq!(
        truncate::handle_ftruncate(&mut runtime, request(POSIX_REQUEST_FTRUNCATE, 3, 19, 0)).0,
        OS_RESPONSE_INVALID_ARGUMENT
    );
    BACKEND.with(|backend| assert!(backend.borrow().calls.is_empty()));
    runtime.open_files[0].kind = FdKind::Regular;
    BACKEND.with(|backend| backend.borrow_mut().result = Some(Err(RequestError::Transport)));
    assert_eq!(
        truncate::handle_ftruncate(&mut runtime, request(POSIX_REQUEST_FTRUNCATE, 3, 19, 0)).0,
        OS_RESPONSE_FATAL
    );
    assert_eq!(runtime.open_files[0].offset, 123);
}

#[test]
fn allocation_checks_write_intent_keeps_dup_cursor_and_preserves_storage_errors() {
    let mut runtime = runtime();
    let mut request = request(POSIX_REQUEST_FALLOCATE, 4, 8192, 4096);
    request.arg3 = vfs::VFS_ALLOCATE_KEEP_SIZE;
    assert_eq!(truncate::handle_fallocate(&mut runtime, request).0, OS_RESPONSE_PERMISSION_DENIED);
    BACKEND.with(|backend| assert!(backend.borrow().calls.is_empty()));
    runtime.open_files[0].status_flags = POSIX_O_WRITABLE | POSIX_O_SYNC;
    assert_eq!(truncate::handle_fallocate(&mut runtime, request).0, OS_RESPONSE_OK);
    assert_eq!(runtime.open_files[0].offset, 123);
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.calls[0].code, vfs::VFS_REQUEST_FALLOCATE);
        assert_eq!(backend.calls[0].handle, 9);
        assert_eq!(backend.calls.len(), 2);
        assert_eq!(backend.calls[1].code, vfs::VFS_REQUEST_FSYNC);
    });
    BACKEND.with(|backend| backend.borrow_mut().result = Some(Err(RequestError::Status(vfs::VFS_RESPONSE_NO_SPACE))));
    assert_eq!(truncate::handle_fallocate(&mut runtime, request).0, vfs::VFS_RESPONSE_NO_SPACE);
    assert_eq!(runtime.open_files[0].offset, 123);
}

#[test]
fn open_and_fcntl_keep_write_intent_without_allowing_setfl_to_grant_it() {
    let mut runtime = runtime();
    let (status, descriptor, _) = fd::alloc_open_file_and_fd(
        &mut runtime, 0, FdKind::Regular, 9, POSIX_O_WRITABLE,
    );
    assert_eq!(status, OS_RESPONSE_OK);
    let index = runtime.sessions[0].fds[descriptor].open_file;
    assert_eq!(runtime.open_files[index].status_flags, POSIX_O_WRITABLE);
    let mut req = request(POSIX_REQUEST_FCNTL, descriptor, POSIX_F_SETFL, POSIX_O_NONBLOCK);
    assert_eq!(fd::handle_fcntl(&mut runtime, req).0, OS_RESPONSE_OK);
    assert_eq!(runtime.open_files[index].status_flags, POSIX_O_WRITABLE | POSIX_O_NONBLOCK);
    runtime.open_files[index].status_flags = 0;
    req.arg2 = POSIX_O_WRITABLE | POSIX_O_NONBLOCK;
    assert_eq!(fd::handle_fcntl(&mut runtime, req).0, OS_RESPONSE_OK);
    assert_eq!(runtime.open_files[index].status_flags, POSIX_O_NONBLOCK);
}

// Session lookup is outside the I/O handlers under test.
mod process {
    use super::*;
    pub(crate) fn find_session(runtime: &mut Runtime, owner: Word) -> Option<usize> {
        runtime
            .sessions
            .iter()
            .position(|s| s.active && s.owner_pid == owner)
    }
}
#[path = "../../../nanami/servers/apps/posix-server/src/io.rs"]
mod io;

#[test]
fn versioned_pread_forwards_the_identity_without_advancing_the_shared_offset() {
    let mut runtime = runtime();
    let identity = 3 << 32 | 7;
    let mut req = request(POSIX_REQUEST_PREAD_VERSIONED, 3, 0, 1024);
    req.arg3 = identity;
    assert_eq!(io::handle_read_direct(&mut runtime, req), (OS_RESPONSE_OK, 1024, identity));
    assert_eq!(runtime.open_files[0].offset, 123);
    BACKEND.with(|backend| assert_eq!(backend.borrow().calls.as_slice(), &[Call {
        code: vfs::VFS_REQUEST_READ_VERSIONED, handle: 9, offset: identity,
        len: 1024, delegate: 5, buffer: 0,
    }]));
    req.arg1 = 1;
    assert_eq!(io::handle_read_direct(&mut runtime, req), (OS_RESPONSE_INVALID_ARGUMENT, 0, 0));
    BACKEND.with(|backend| assert_eq!(backend.borrow().calls.len(), 1));
}

fn directory_runtime(cursor: Word) -> (Runtime, Vec<u8>, Vec<u8>) {
    let mut runtime = runtime();
    let mut source = vec![0x31u8; 65536];
    let mut output = vec![0xaau8; 65536];
    runtime.vfs_shm = source.as_mut_ptr() as Word;
    runtime.vfs_shm_size = source.len();
    runtime.sessions[0].shm_local = output.as_mut_ptr() as Word;
    runtime.sessions[0].shm_size = output.len();
    runtime.open_files[0].kind = FdKind::Directory;
    runtime.open_files[0].offset = cursor;
    (runtime, source, output)
}

#[test]
fn biased_readdir_translates_the_shared_open_description_without_seek_requests() {
    let (mut runtime, _source, output) = directory_runtime(6);
    BACKEND.with(|b| b.borrow_mut().dir_reply = Some(Ok((2, 5))));
    let mut request = request(POSIX_REQUEST_READ_DIR_BIASED, 3, 2, 0);
    request.arg3 = 3;
    assert_eq!(io::handle_read_dir_biased(&mut runtime, request), (OS_RESPONSE_OK, 2, 5));
    assert_eq!(runtime.open_files[0].offset, 8);
    let bytes = 2 * vfs::VFS_DIRECTORY_ENTRY_RECORD_BYTES;
    assert!(output[..bytes].iter().all(|byte| *byte == 0x31));
    assert!(output[bytes..].iter().all(|byte| *byte == 0xaa));
    BACKEND.with(|b| { let b = b.borrow(); assert_eq!(b.calls.len(), 1); assert_eq!(b.calls[0].offset, 3); });
    request.arg0 = 4; // dup shares exactly the same biased cursor.
    BACKEND.with(|b| b.borrow_mut().dir_reply = Some(Ok((0, 5))));
    assert_eq!(io::handle_read_dir_biased(&mut runtime, request), (OS_RESPONSE_OK, 0, 5));
    BACKEND.with(|b| assert_eq!(b.borrow().calls[1].offset, 5));
    assert_eq!(runtime.open_files[0].offset, 8);
}

#[test]
fn biased_readdir_wraps_genuine_invalid_argument_without_a_legacy_fallback_signal() {
    let (mut runtime, _source, output) = directory_runtime(2);
    let mut request = request(POSIX_REQUEST_READ_DIR_BIASED, 3, 2, 0);
    request.arg3 = 3;
    assert_eq!(io::handle_read_dir_biased(&mut runtime, request), (POSIX_READ_DIR_BIASED_ERROR, OS_RESPONSE_INVALID_ARGUMENT, 0));
    assert_eq!(runtime.open_files[0].offset, 2);
    assert!(output.iter().all(|byte| *byte == 0xaa));
    BACKEND.with(|b| assert!(b.borrow().calls.is_empty()));
}

#[test]
fn biased_readdir_rejects_oversized_and_overflowing_replies_before_copy_or_commit() {
    for reply in [(3, 9), (2, 1), (1, Word::MAX)] {
        let (mut runtime, _source, output) = directory_runtime(6);
        BACKEND.with(|b| b.borrow_mut().dir_reply = Some(Ok(reply)));
        let mut request = request(POSIX_REQUEST_READ_DIR_BIASED, 3, 2, 0);
        request.arg3 = 3;
        assert_eq!(io::handle_read_dir_biased(&mut runtime, request).0, POSIX_READ_DIR_BIASED_ERROR);
        assert_eq!(runtime.open_files[0].offset, 6);
        assert!(output.iter().all(|byte| *byte == 0xaa));
    }
}

#[test]
fn biased_readdir_preserves_cursor_on_storage_failure_and_validates_ownership() {
    let (mut runtime, _source, output) = directory_runtime(6);
    BACKEND.with(|b| b.borrow_mut().dir_reply = Some(Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT))));
    let mut request = request(POSIX_REQUEST_READ_DIR_BIASED, 3, 2, 0);
    request.arg3 = 3;
    assert_eq!(io::handle_read_dir_biased(&mut runtime, request), (POSIX_READ_DIR_BIASED_ERROR, OS_RESPONSE_INVALID_ARGUMENT, 0));
    assert_eq!(runtime.open_files[0].offset, 6);
    assert!(output.iter().all(|byte| *byte == 0xaa));
    request.identifier = 999;
    assert_eq!(io::handle_read_dir_biased(&mut runtime, request).0, POSIX_READ_DIR_BIASED_ERROR);
    BACKEND.with(|b| assert_eq!(b.borrow().calls.len(), 1));
}

fn runtime() -> Runtime {
    reset();
    let mut runtime = Runtime {
        vfs_port: 23,
        vfs_provider_pid: 42,
        vfs_features: vfs::VFS_FEATURE_APPEND,
        vfs_shm: 0,
        vfs_shm_size: 0,
        sessions: vec![Session::EMPTY; MAX_SESSIONS],
        open_files: vec![OpenFile::EMPTY; 4],
        next_posix_pid: 100,
        cached_owner_pid: 0,
        cached_session_index: INVALID_SESSION_INDEX,
    };
    let session = &mut runtime.sessions[0];
    session.active = true;
    session.owner_pid = 16;
    session.direct_vfs_delegate = 5;
    session.direct_io_size = 65536;
    assert!(session.ensure_fds(8));
    session.fds[3] = FileDescriptor {
        active: true,
        open_file: 0,
        flags: 0,
    };
    session.fds[4] = session.fds[3]; // dup: both descriptors refer to the same offset.
    runtime.open_files[0] = OpenFile {
        active: true,
        vfs_cursor: false,
        kind: FdKind::Regular,
        offset: 123,
        status_flags: 0,
        vfs_handle: 9,
        ref_count: 2,
        lock_inode: 0,
        lock: 0,
    };
    runtime
}

fn request(code: Word, fd: Word, buffer: Word, len: Word) -> ServiceRequest {
    ServiceRequest {
        identifier: 16,
        code,
        arg0: fd,
        arg1: buffer,
        arg2: len,
        arg3: 77,
    }
}

#[test]
fn fsync_forwards_shared_file_handles_and_rejects_invalid_fds() {
    let mut runtime = runtime();
    for fd in [3, 4] {
        assert_eq!(
            sync::handle_sync(&mut runtime, request(POSIX_REQUEST_FSYNC, fd, 0, 0)).0,
            OS_RESPONSE_OK
        );
    }
    assert_eq!(
        sync::handle_sync(&mut runtime, request(POSIX_REQUEST_FSYNC, usize::MAX, 0, 0)).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    runtime.open_files[0].kind = FdKind::Directory;
    assert_eq!(
        sync::handle_sync(&mut runtime, request(POSIX_REQUEST_FSYNC, 3, 0, 0)).0,
        OS_RESPONSE_OK
    );
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.calls.len(), 3);
        assert!(backend
            .calls
            .iter()
            .all(|call| call.code == vfs::VFS_REQUEST_FSYNC && call.handle == 9));
    });
    BACKEND.with(|backend| backend.borrow_mut().result = Some(Err(RequestError::Transport)));
    assert_eq!(
        sync::handle_sync(&mut runtime, request(POSIX_REQUEST_SYNC, 0, 0, 0)).0,
        OS_RESPONSE_FATAL
    );
}

#[test]
fn sync_range_forwards_aliases_and_preserves_the_shared_file_offset() {
    let mut runtime = runtime();
    for fd in [3, 4] {
        let mut request = request(POSIX_REQUEST_SYNC_RANGE, fd, 17, 4095);
        request.arg3 = vfs::SYNC_RANGE_FLAGS;
        assert_eq!(sync::handle_sync_range(&mut runtime, request).0, OS_RESPONSE_OK);
        assert_eq!(runtime.open_files[0].offset, 123);
    }
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.calls.len(), 2);
        for call in &backend.calls {
            assert_eq!(call, &Call { code: vfs::VFS_REQUEST_SYNC_RANGE, handle: 9,
                buffer: 17, len: 4095, offset: vfs::SYNC_RANGE_FLAGS, delegate: 0 });
        }
    });
}

#[test]
fn sync_range_rejects_unknown_sessions_invalid_descriptors_and_directories() {
    let mut runtime = runtime();
    let mut unknown = request(POSIX_REQUEST_SYNC_RANGE, 3, 0, 0);
    unknown.identifier = 999;
    assert_eq!(sync::handle_sync_range(&mut runtime, unknown).0, OS_RESPONSE_INVALID_ARGUMENT);
    for fd in [0, usize::MAX] {
        assert_eq!(sync::handle_sync_range(&mut runtime,
            request(POSIX_REQUEST_SYNC_RANGE, fd, 0, 0)).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    }
    runtime.open_files[0].active = false;
    assert_eq!(sync::handle_sync_range(&mut runtime,
        request(POSIX_REQUEST_SYNC_RANGE, 3, 0, 0)).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    runtime.open_files[0].active = true;
    runtime.open_files[0].kind = FdKind::Directory;
    assert_eq!(sync::handle_sync_range(&mut runtime,
        request(POSIX_REQUEST_SYNC_RANGE, 3, 0, 0)).0, OS_RESPONSE_INVALID_ARGUMENT);
    BACKEND.with(|backend| assert!(backend.borrow().calls.is_empty()));
}

#[test]
fn sync_range_preserves_vfs_errors_without_moving_the_cursor() {
    let mut runtime = runtime();
    for (error, expected) in [(RequestError::Transport, OS_RESPONSE_FATAL),
        (RequestError::Status(vfs::VFS_RESPONSE_NO_SPACE), vfs::VFS_RESPONSE_NO_SPACE)]
    {
        BACKEND.with(|backend| backend.borrow_mut().result = Some(Err(error)));
        assert_eq!(sync::handle_sync_range(&mut runtime,
            request(POSIX_REQUEST_SYNC_RANGE, 3, 0, 0)).0, expected);
        assert_eq!(runtime.open_files[0].offset, 123);
    }
}

#[test]
fn sync_write_waits_for_flush_on_normal_and_positioned_direct_paths() {
    for code in [POSIX_REQUEST_WRITE_DIRECT, POSIX_REQUEST_PWRITE_DIRECT] {
        let mut runtime = runtime();
        runtime.open_files[0].status_flags = POSIX_O_SYNC;
        assert_eq!(
            io::handle_write_direct(&mut runtime, request(code, 3, 0, 100)).0,
            OS_RESPONSE_OK
        );
        BACKEND.with(|backend| {
            let backend = backend.borrow();
            assert_eq!(backend.calls.len(), 2);
            assert_eq!(backend.calls[0].code, vfs::VFS_REQUEST_WRITE_DELEGATED);
            assert_eq!(backend.calls[1].code, vfs::VFS_REQUEST_FSYNC);
        });
    }
}

#[test]
fn direct_write_uses_full_buffer_without_accessing_posix_scratch() {
    let mut runtime = runtime(); // Both intermediate pointers are deliberately null.
    assert_eq!(
        io::handle_write_direct(
            &mut runtime,
            request(POSIX_REQUEST_WRITE_DIRECT, 3, 0, 65536)
        ),
        (OS_RESPONSE_OK, 65536, 0)
    );
    assert_eq!(runtime.open_files[0].offset, 123 + 65536);
    BACKEND.with(|backend| {
        assert_eq!(
            backend.borrow().calls,
            [Call {
                code: vfs::VFS_REQUEST_WRITE_DELEGATED,
                handle: 9,
                offset: 123,
                len: 65536,
                delegate: 5,
                buffer: 0,
            }]
        )
    });
}

#[test]
fn shared_offsets_positioned_offsets_and_short_writes_are_preserved() {
    let mut runtime = runtime();
    BACKEND.with(|backend| backend.borrow_mut().result = Some(Ok(3)));
    assert_eq!(
        io::handle_write_direct(&mut runtime, request(POSIX_REQUEST_WRITE_DIRECT, 4, 11, 20)),
        (OS_RESPONSE_OK, 3, 0)
    );
    assert_eq!(runtime.open_files[0].offset, 126);
    io::handle_write_direct(&mut runtime, request(POSIX_REQUEST_PWRITE_DIRECT, 3, 2, 20));
    assert_eq!(runtime.open_files[0].offset, 126);
    io::handle_read_direct(&mut runtime, request(POSIX_REQUEST_READ_DIRECT, 3, 0, 20));
    assert_eq!(runtime.open_files[0].offset, 129);
    io::handle_read_direct(&mut runtime, request(POSIX_REQUEST_PREAD_DIRECT, 4, 0, 20));
    assert_eq!(runtime.open_files[0].offset, 129);
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(
            backend.calls.iter().map(|c| c.offset).collect::<Vec<_>>(),
            [123, 77, 126, 77]
        );
        assert_eq!(backend.calls[0].buffer, 11);
    });
}

#[test]
fn backend_dup_uses_low_numbers_without_losing_io_or_early_releasing_the_description() {
    let mut runtime = runtime();
    let original_refs = runtime.open_files[0].ref_count;
    for expected in 0..=2 {
        let (status, duplicate, _) = fd::handle_dup(&mut runtime,
            request(POSIX_REQUEST_DUP, 3, 0, 0));
        assert_eq!((status, duplicate), (OS_RESPONSE_OK, expected));
        assert_eq!(runtime.sessions[0].fds[expected as usize].open_file, 0);
    }
    assert_eq!(runtime.open_files[0].ref_count, original_refs + 3);
    for target in 0..=2 {
        BACKEND.with(|backend| backend.borrow_mut().result = Some(Ok(3)));
        assert_eq!(io::handle_read_direct(&mut runtime, request(POSIX_REQUEST_PREAD_DIRECT, target, 0, 20)),
            (OS_RESPONSE_OK, 3, 0));
        assert_eq!(fd::handle_close(&mut runtime, request(POSIX_REQUEST_CLOSE, target, 0, 0)).0,
            OS_RESPONSE_OK);
    }
    assert_eq!(runtime.open_files[0].ref_count, original_refs);
    assert!(runtime.open_files[0].active && runtime.sessions[0].fds[3].active);
}

#[test]
fn duplicated_regular_files_at_standard_fd_numbers_keep_positioned_io_semantics() {
    for target in 0..=2 {
        let mut runtime = runtime();
        BACKEND.with(|backend| backend.borrow_mut().result = Some(Ok(3)));
        let (status, duplicate, _) = fd::handle_dup2(&mut runtime,
            ServiceRequest { identifier: 16, arg0: 3, arg1: target, ..request(POSIX_REQUEST_DUP2, 3, 0, 0) });
        assert_eq!((status, duplicate), (OS_RESPONSE_OK, target));
        assert_eq!(io::handle_read_direct(&mut runtime, request(POSIX_REQUEST_PREAD_DIRECT, target, 0, 20)),
            (OS_RESPONSE_OK, 3, 0));
        assert_eq!(io::handle_write_direct(&mut runtime, request(POSIX_REQUEST_PWRITE_DIRECT, target, 0, 20)),
            (OS_RESPONSE_OK, 3, 0));
        assert_eq!(runtime.open_files[0].offset, 123);
        BACKEND.with(|backend| {
            let backend = backend.borrow();
            assert_eq!(backend.calls.len(), 2);
            assert!(backend.calls.iter().all(|call| call.handle == 9 && call.offset == 77));
        });
    }
}

#[test]
fn provider_without_append_gets_stat_and_write_without_attempting_append() {
    let mut runtime = runtime();
    runtime.vfs_features = 0;
    runtime.open_files[0].status_flags = POSIX_O_APPEND;
    BACKEND.with_borrow_mut(|b| b.size = 1000);
    assert_eq!(io::handle_write_direct(&mut runtime, request(POSIX_REQUEST_WRITE_DIRECT, 3, 11, 20)),
        (OS_RESPONSE_OK, 20, 0));
    assert_eq!(runtime.open_files[0].offset, 1020);
    BACKEND.with_borrow(|b| {
        assert_eq!((b.stats, b.calls.len()), (1, 1));
        assert_eq!(b.calls[0], Call { code: vfs::VFS_REQUEST_WRITE_DELEGATED, handle: 9,
            offset: 1000, len: 20, delegate: 5, buffer: 11 });
    });
}

#[test]
fn append_uses_current_size_including_positioned_writes() {
    let mut runtime = runtime();
    runtime.open_files[0].status_flags = POSIX_O_APPEND;
    BACKEND.with(|backend| backend.borrow_mut().size = 1000);
    assert_eq!(io::handle_write_direct(&mut runtime, request(POSIX_REQUEST_WRITE_DIRECT, 3, 11, 20)),
        (OS_RESPONSE_OK, 20, 0));
    assert_eq!(runtime.open_files[0].offset, 1020);
    assert_eq!(io::handle_write_direct(&mut runtime, request(POSIX_REQUEST_PWRITE_DIRECT, 4, 13, 20)),
        (OS_RESPONSE_OK, 20, 0));
    assert_eq!(runtime.open_files[0].offset, 1020);
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!((backend.stats, backend.calls.len(), backend.size), (0, 2, 1040));
        assert!(backend.calls.iter().all(|c| c.code == vfs::VFS_REQUEST_APPEND_DELEGATED
            && c.handle == 9 && c.delegate == 5));
        assert_eq!((backend.calls[0].offset, backend.calls[0].buffer), (1000, 11));
        assert_eq!((backend.calls[1].offset, backend.calls[1].buffer), (1020, 13));
    });
}

#[test]
fn copied_append_uses_actual_short_count_for_the_shared_position_and_flushes() {
    let mut runtime = runtime();
    let input: Vec<u8> = (0..32).collect();
    let mut scratch = [0xcc; VFS_IO_OFFSET + 12];
    runtime.sessions[0].shm_local = input.as_ptr() as Word;
    runtime.sessions[0].shm_size = input.len();
    runtime.vfs_shm = scratch.as_mut_ptr() as Word;
    runtime.vfs_shm_size = scratch.len();
    runtime.open_files[0].status_flags = POSIX_O_APPEND | POSIX_O_SYNC;
    BACKEND.with_borrow_mut(|b| { b.size = 7; b.result = Some(Ok(5)); });
    assert_eq!(io::handle_write(&mut runtime, request(POSIX_REQUEST_WRITE, 3, 4, 18)),
        (OS_RESPONSE_OK, 5, 0));
    assert_eq!(&scratch[VFS_IO_OFFSET..], &input[4..16]);
    assert_eq!(runtime.open_files[0].offset, 12);
    BACKEND.with_borrow(|b| {
        assert_eq!((b.stats, b.calls.len()), (0, 2));
        assert_eq!(b.calls[0], Call { code: vfs::VFS_REQUEST_APPEND, handle: 9, offset: 7, len: 12,
            delegate: 0, buffer: VFS_IO_OFFSET });
        assert_eq!(b.calls[1].code, vfs::VFS_REQUEST_FSYNC);
    });
}

#[test]
fn failed_append_does_not_replay_or_move_the_cursor() {
    for sync in [false, true] {
        let mut runtime = runtime();
        runtime.open_files[0].status_flags = POSIX_O_APPEND | POSIX_O_SYNC;
        BACKEND.with_borrow_mut(|b| {
            if sync { b.sync_error = Some(RequestError::Transport); }
            else { b.result = Some(Err(RequestError::Transport)); }
        });
        assert_eq!(io::handle_write_direct(&mut runtime, request(POSIX_REQUEST_WRITE_DIRECT, 4, 0, 20)),
            (OS_RESPONSE_FATAL, 0, 0));
        assert_eq!(runtime.open_files[0].offset, 123);
        BACKEND.with_borrow(|b| {
            assert_eq!((b.stats, b.calls.len()), (0, 1 + usize::from(sync)));
            assert_eq!(b.calls[0].code, vfs::VFS_REQUEST_APPEND_DELEGATED);
            if sync { assert_eq!(b.calls[1].code, vfs::VFS_REQUEST_FSYNC); }
        });
    }
}

#[test]
fn conventional_write_keeps_the_copy_path_and_capacity_limit() {
    let mut runtime = runtime();
    let input: Vec<u8> = (0..80).collect();
    let mut scratch = [0xcc; VFS_IO_OFFSET + 32];
    runtime.sessions[0].shm_local = input.as_ptr() as Word;
    runtime.sessions[0].shm_size = input.len();
    runtime.vfs_shm = scratch.as_mut_ptr() as Word;
    runtime.vfs_shm_size = scratch.len();
    assert_eq!(
        io::handle_write(&mut runtime, request(POSIX_REQUEST_WRITE, 3, 4, 40)),
        (OS_RESPONSE_OK, 32, 0)
    );
    assert_eq!(&scratch[VFS_IO_OFFSET..], &input[4..36]);
    assert!(scratch[..VFS_IO_OFFSET].iter().all(|b| *b == 0xcc));
    BACKEND.with(|backend| assert_eq!(backend.borrow().calls[0].code, vfs::VFS_REQUEST_WRITE));
}

#[test]
fn errors_do_not_advance_offset_or_retry_write() {
    let mut runtime = runtime();
    BACKEND.with(|backend| backend.borrow_mut().result = Some(Err(RequestError::Status(99))));
    assert_eq!(
        io::handle_write_direct(&mut runtime, request(POSIX_REQUEST_WRITE_DIRECT, 3, 0, 20)),
        (99, 0, 0)
    );
    assert_eq!(runtime.open_files[0].offset, 123);
    BACKEND.with(|backend| assert_eq!(backend.borrow().calls.len(), 1));
}

#[test]
fn sync_write_returns_flush_failure_without_replaying_the_accepted_write() {
    let mut runtime = runtime();
    runtime.open_files[0].status_flags = POSIX_O_SYNC;
    BACKEND.with(|backend| backend.borrow_mut().sync_error = Some(RequestError::Transport));
    assert_eq!(
        io::handle_write_direct(&mut runtime, request(POSIX_REQUEST_WRITE_DIRECT, 3, 0, 20)),
        (OS_RESPONSE_FATAL, 0, 0)
    );
    assert_eq!(runtime.open_files[0].offset, 123);
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.calls.len(), 2);
        assert_eq!(backend.calls[0].code, vfs::VFS_REQUEST_WRITE_DELEGATED);
        assert_eq!(backend.calls[1].code, vfs::VFS_REQUEST_FSYNC);
    });
}

#[test]
fn conventional_sync_write_also_waits_for_the_barrier() {
    let mut runtime = runtime();
    let input = [0x22; 20];
    let mut scratch = [0; VFS_IO_OFFSET + 32];
    runtime.sessions[0].shm_local = input.as_ptr() as Word;
    runtime.sessions[0].shm_size = input.len();
    runtime.vfs_shm = scratch.as_mut_ptr() as Word;
    runtime.vfs_shm_size = scratch.len();
    runtime.open_files[0].status_flags = POSIX_O_SYNC;
    assert_eq!(
        io::handle_write(&mut runtime, request(POSIX_REQUEST_WRITE, 3, 0, 20)).0,
        OS_RESPONSE_OK
    );
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.calls.len(), 2);
        assert_eq!(backend.calls[0].code, vfs::VFS_REQUEST_WRITE);
        assert_eq!(backend.calls[1].code, vfs::VFS_REQUEST_FSYNC);
    });
}

#[test]
fn bad_ranges_descriptors_and_missing_delegates_never_reach_vfs() {
    let mut runtime = runtime();
    for (buffer, len) in [(65536, 1), (usize::MAX, 2)] {
        assert_eq!(
            io::handle_write_direct(
                &mut runtime,
                request(POSIX_REQUEST_WRITE_DIRECT, 3, buffer, len)
            )
            .0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    assert_eq!(
        io::handle_write_direct(
            &mut runtime,
            request(POSIX_REQUEST_WRITE_DIRECT, MAX_FDS, 0, 1)
        )
        .0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    assert_eq!(
        io::handle_write_direct(&mut runtime, request(POSIX_REQUEST_WRITE_DIRECT, 1, 0, 1)).0,
        OS_RESPONSE_ILLEGAL_OPERATION
    );
    // Validate stdout's conventional buffer before constructing a raw slice.
    assert_eq!(
        io::handle_write(&mut runtime, request(POSIX_REQUEST_WRITE, 1, usize::MAX, 2)).0,
        OS_RESPONSE_INVALID_ARGUMENT
    );
    runtime.sessions[0].direct_vfs_delegate = 0;
    assert_eq!(
        io::handle_write_direct(&mut runtime, request(POSIX_REQUEST_WRITE_DIRECT, 3, 0, 1)).0,
        OS_RESPONSE_ILLEGAL_OPERATION
    );
    BACKEND.with(|backend| assert!(backend.borrow().calls.is_empty()));
}
