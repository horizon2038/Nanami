use super::*;
use posix::{constants, constants::*};

struct Posix {
    state: RefCell<Runtime>,
    queue: RefCell<queued_io::Queue>,
}
#[path = "../../../nanami/servers/libs/nanami-posix/src/state.rs"]
mod state;
#[path = "../../../nanami/servers/libs/nanami-posix/src/metadata.rs"]
mod metadata;
#[path = "../../../nanami/servers/libs/nanami-posix/src/read_window.rs"]
mod read_window;
#[path = "../../../nanami/servers/libs/nanami-posix/src/path.rs"]
mod path;
#[path = "../../../nanami/servers/libs/nanami-posix/src/filesystem.rs"]
mod filesystem;
#[path = "../../../nanami/servers/libs/nanami-posix/src/mapping.rs"]
mod mapping;
#[path = "../../../nanami/servers/libs/nanami-posix/src/environment.rs"]
mod environment;
use state::*;
#[path = "library_cursor.rs"]
mod cursor_tests;
#[path = "../../../nanami/servers/libs/nanami-posix/src/queued_io.rs"]
mod queued_io;
#[path = "queue_tests.rs"]
pub(crate) mod queue_tests;
#[path = "../../../nanami/servers/libs/nanami-posix/src/fd.rs"]
mod fd;
#[path = "../../../nanami/servers/libs/nanami-posix/src/flock.rs"]
mod flock;
#[path = "../../../nanami/servers/libs/nanami-posix/src/sync.rs"]
mod sync;
#[path = "../../../nanami/servers/libs/nanami-posix/src/truncate.rs"]
mod truncate;

fn flock(runtime: &mut Runtime, fd: Word, operation: Word) -> Result<bool, RequestError> {
    flock::flock(runtime, fd, operation, true)
}

fn contended_runtime() -> Runtime {
    ext2::reset_flocks();
    let mut runtime = runtime();
    runtime.open_files[1] = OpenFile {
        ref_count: 1,
        vfs_handle: 10,
        ..runtime.open_files[0]
    };
    runtime.session.fds[5] = FileDescriptor {
        open_file: 1,
        ..runtime.session.fds[3]
    };
    runtime
}

#[test]
fn flock_uses_open_descriptions_and_not_descriptor_or_process_numbers() {
    let mut runtime = contended_runtime();
    assert_eq!(
        flock(&mut runtime, 3, POSIX_FLOCK_EXCLUSIVE),
        Ok(true)
    );
    assert_eq!(
        flock(&mut runtime, 4, POSIX_FLOCK_EXCLUSIVE),
        Ok(true)
    );
    assert_eq!(
        flock(&mut runtime, 5, POSIX_FLOCK_SHARED),
        Ok(false)
    );
    assert_eq!(flock(&mut runtime, 4, POSIX_FLOCK_UNLOCK), Ok(true));
    assert_eq!(flock(&mut runtime, 5, POSIX_FLOCK_SHARED), Ok(true));
    assert_eq!(flock(&mut runtime, 3, POSIX_FLOCK_SHARED), Ok(true));
    assert_eq!(
        flock(&mut runtime, 3, POSIX_FLOCK_EXCLUSIVE),
        Ok(false)
    );
    // Linux upgrades release the old lock before trying the new one.
    assert_eq!(runtime.open_files[0].lock, 0);
    assert_eq!(
        flock(&mut runtime, 5, POSIX_FLOCK_EXCLUSIVE),
        Ok(true)
    );
}

#[test]
fn flock_releases_only_on_final_close_and_wakes_the_event_loop() {
    let mut runtime = contended_runtime();
    assert_eq!(
        flock(&mut runtime, 3, POSIX_FLOCK_EXCLUSIVE),
        Ok(true)
    );
    assert!(fd::close(&mut runtime, 3).is_ok());
    assert_eq!(
        flock(&mut runtime, 5, POSIX_FLOCK_EXCLUSIVE),
        Ok(false)
    );
    assert!(!runtime.locks_changed);
    assert!(fd::close(&mut runtime, 4).is_ok());
    assert!(runtime.locks_changed);
    assert_eq!(
        flock(&mut runtime, 5, POSIX_FLOCK_EXCLUSIVE),
        Ok(true)
    );
}

#[test]
fn flock_validates_operations_and_does_not_wake_on_contention() {
    let mut runtime = contended_runtime();
    assert_eq!(
        flock(&mut runtime, 99, POSIX_FLOCK_EXCLUSIVE),
        Err(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR))
    );
    assert_eq!(flock(&mut runtime, 3, 3), Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    assert_eq!(
        flock(&mut runtime, 3, POSIX_FLOCK_EXCLUSIVE),
        Ok(true)
    );
    assert_eq!(
        flock(&mut runtime, 5, POSIX_FLOCK_EXCLUSIVE),
        Ok(false)
    );
    assert!(!runtime.locks_changed);
}

#[test]
fn uncertain_flock_replies_never_leave_an_authoritative_cached_mode() {
    let mut runtime = contended_runtime();
    assert_eq!(flock(&mut runtime, 3, POSIX_FLOCK_EXCLUSIVE), Ok(true));
    BACKEND.with_borrow_mut(|backend| backend.result = Some(Err(RequestError::Transport)));
    // The same mode through an alias is already held locally.
    assert_eq!(flock(&mut runtime, 4, POSIX_FLOCK_EXCLUSIVE), Ok(true));
    assert_eq!(flock(&mut runtime, 4, POSIX_FLOCK_UNLOCK), Err(RequestError::Transport));
    BACKEND.with_borrow_mut(|backend| backend.result = None);
    assert_eq!(flock(&mut runtime, 5, POSIX_FLOCK_SHARED), Ok(true));
    assert_eq!(flock(&mut runtime, 3, POSIX_FLOCK_EXCLUSIVE), Ok(false));
}

#[test]
fn truncate_keeps_dup_offset_and_only_syncs_when_requested() {
    for flags in [0, POSIX_O_SYNC] {
        let mut runtime = runtime();
        runtime.open_files[0].status_flags = flags;
        assert_eq!(
            truncate::ftruncate(&mut runtime, 4, 19), Ok(()));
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
        truncate::ftruncate(&mut runtime, usize::MAX, 19), Err(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR)));
    runtime.open_files[0].kind = FdKind::Directory;
    assert_eq!(
        truncate::ftruncate(&mut runtime, 3, 19), Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    BACKEND.with(|backend| assert!(backend.borrow().calls.is_empty()));
    runtime.open_files[0].kind = FdKind::Regular;
    BACKEND.with(|backend| backend.borrow_mut().result = Some(Err(RequestError::Transport)));
    assert_eq!(
        truncate::ftruncate(&mut runtime, 3, 19), Err(RequestError::Transport));
    assert_eq!(runtime.open_files[0].offset, 123);
}

#[test]
fn allocation_checks_write_intent_keeps_dup_cursor_and_preserves_storage_errors() {
    let mut runtime = runtime();
    let flags = vfs::VFS_ALLOCATE_KEEP_SIZE;
    assert_eq!(truncate::fallocate(&mut runtime, 4, 8192, 4096, flags), Err(RequestError::Status(OS_RESPONSE_PERMISSION_DENIED)));
    BACKEND.with(|backend| assert!(backend.borrow().calls.is_empty()));
    runtime.open_files[0].status_flags = POSIX_O_WRITABLE | POSIX_O_SYNC;
    assert_eq!(truncate::fallocate(&mut runtime, 4, 8192, 4096, flags), Ok(()));
    assert_eq!(runtime.open_files[0].offset, 123);
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.calls[0].code, vfs::VFS_REQUEST_FALLOCATE);
        assert_eq!(backend.calls[0].handle, 9);
        assert_eq!(backend.calls.len(), 2);
        assert_eq!(backend.calls[1].code, vfs::VFS_REQUEST_FSYNC);
    });
    BACKEND.with(|backend| backend.borrow_mut().result = Some(Err(RequestError::Status(vfs::VFS_RESPONSE_NO_SPACE))));
    assert_eq!(truncate::fallocate(&mut runtime, 4, 8192, 4096, flags), Err(RequestError::Status(vfs::VFS_RESPONSE_NO_SPACE)));
    assert_eq!(runtime.open_files[0].offset, 123);
}

#[test]
fn open_and_fcntl_keep_write_intent_without_allowing_setfl_to_grant_it() {
    let mut runtime = runtime();
    let descriptor = fd::alloc_open_file_and_fd(
        &mut runtime, FdKind::Regular, 9, POSIX_O_WRITABLE,
    ).unwrap();
    let index = runtime.session.fds[descriptor].open_file;
    assert_eq!(runtime.open_files[index].status_flags, POSIX_O_WRITABLE);
    assert_eq!(fd::status_flags(&mut runtime, descriptor, Some(POSIX_O_NONBLOCK)), Ok(0));
    assert_eq!(runtime.open_files[index].status_flags, POSIX_O_WRITABLE | POSIX_O_NONBLOCK);
    runtime.open_files[index].status_flags = 0;
    let flags = POSIX_O_WRITABLE | POSIX_O_NONBLOCK;
    assert_eq!(fd::status_flags(&mut runtime, descriptor, Some(flags)), Ok(0));
    assert_eq!(runtime.open_files[index].status_flags, POSIX_O_NONBLOCK);
}

#[path = "../../../nanami/servers/libs/nanami-posix/src/io.rs"]
mod io;

#[test]
fn versioned_pread_forwards_the_identity_without_advancing_the_shared_offset() {
    let mut runtime = runtime();
    let identity = 3 << 32 | 7;
    assert_eq!(io::read(&mut runtime, 3, 0, 1024, io::ReadAt::Version(identity), true), Ok((1024, identity)));
    assert_eq!(runtime.open_files[0].offset, 123);
    BACKEND.with(|backend| assert_eq!(backend.borrow().calls.as_slice(), &[Call {
        code: vfs::VFS_REQUEST_READ_VERSIONED, handle: 9, offset: identity,
        len: 1024, delegate: 5, buffer: 0,
    }]));
    assert_eq!(io::read(&mut runtime, 3, 1, 1024, io::ReadAt::Version(identity), true), Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    BACKEND.with(|backend| assert_eq!(backend.borrow().calls.len(), 1));
}

fn directory_runtime(cursor: Word) -> (Runtime, Vec<u8>, Vec<u8>) {
    let mut runtime = runtime();
    let mut source = vec![0x31u8; 65536];
    let mut output = vec![0xaau8; 65536];
    runtime.vfs_shm = source.as_mut_ptr() as Word;
    runtime.vfs_shm_size = source.len();
    runtime.session.shm_local = output.as_mut_ptr() as Word;
    runtime.session.shm_size = output.len();
    runtime.open_files[0].kind = FdKind::Directory;
    runtime.open_files[0].offset = cursor;
    (runtime, source, output)
}

#[test]
fn biased_readdir_translates_the_shared_open_description_without_seek_requests() {
    let (mut runtime, _source, output) = directory_runtime(6);
    BACKEND.with(|b| b.borrow_mut().dir_reply = Some(Ok((2, 5))));
    assert_eq!(io::read_dir(&mut runtime, 3, 2, 0, 3), Ok((2, 5)));
    assert_eq!(runtime.open_files[0].offset, 8);
    let bytes = 2 * vfs::VFS_DIRECTORY_ENTRY_RECORD_BYTES;
    assert!(output[..bytes].iter().all(|byte| *byte == 0x31));
    assert!(output[bytes..].iter().all(|byte| *byte == 0xaa));
    BACKEND.with(|b| { let b = b.borrow(); assert_eq!(b.calls.len(), 1); assert_eq!(b.calls[0].offset, 3); });
    // dup shares exactly the same biased cursor.
    BACKEND.with(|b| b.borrow_mut().dir_reply = Some(Ok((0, 5))));
    assert_eq!(io::read_dir(&mut runtime, 4, 2, 0, 3), Ok((0, 5)));
    BACKEND.with(|b| assert_eq!(b.borrow().calls[1].offset, 5));
    assert_eq!(runtime.open_files[0].offset, 8);
}

#[test]
fn biased_readdir_rejects_a_cursor_before_the_bias() {
    let (mut runtime, _source, output) = directory_runtime(2);
    assert_eq!(io::read_dir(&mut runtime, 3, 2, 0, 3), Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    assert_eq!(runtime.open_files[0].offset, 2);
    assert!(output.iter().all(|byte| *byte == 0xaa));
    BACKEND.with(|b| assert!(b.borrow().calls.is_empty()));
}

#[test]
fn biased_readdir_rejects_oversized_and_overflowing_replies_before_copy_or_commit() {
    for reply in [(3, 9), (2, 1), (1, Word::MAX)] {
        let (mut runtime, _source, output) = directory_runtime(6);
        BACKEND.with(|b| b.borrow_mut().dir_reply = Some(Ok(reply)));
        assert_eq!(io::read_dir(&mut runtime, 3, 2, 0, 3), Err(RequestError::Status(if reply.1 == Word::MAX { OS_RESPONSE_INVALID_ARGUMENT } else { OS_RESPONSE_FATAL })));
        assert_eq!(runtime.open_files[0].offset, 6);
        assert!(output.iter().all(|byte| *byte == 0xaa));
    }
}

#[test]
fn biased_readdir_preserves_cursor_on_storage_failure_and_validates_the_descriptor() {
    let (mut runtime, _source, output) = directory_runtime(6);
    BACKEND.with(|b| b.borrow_mut().dir_reply = Some(Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT))));
    assert_eq!(io::read_dir(&mut runtime, 3, 2, 0, 3), Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    assert_eq!(runtime.open_files[0].offset, 6);
    assert!(output.iter().all(|byte| *byte == 0xaa));
    assert_eq!(io::read_dir(&mut runtime, 99, 2, 0, 3), Err(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR)));
    BACKEND.with(|b| assert_eq!(b.borrow().calls.len(), 1));
}

fn runtime() -> Runtime {
    reset();
    let mut runtime = Runtime {
        vfs_port: 23,
        vfs_provider_pid: 42,
        vfs_features: vfs::VFS_FEATURE_APPEND,
        metadata: Default::default(),
        read_window: Default::default(),
        vfs_shm: 0,
        vfs_shm_size: 0,
        session: Box::new(Session::EMPTY),
        open_files: vec![OpenFile::EMPTY; 4],
        first_open: 0,
        locks_changed: false,
    };
    let session = &mut runtime.session;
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
        cursor_busy: false,
        kind: FdKind::Regular,
        offset: 123,
        status_flags: 0,
        vfs_handle: 9,
        ref_count: 2,
        pins: 0,
        lock: 0,
    };
    runtime
}

#[test]
fn fsync_forwards_shared_file_handles_and_rejects_invalid_fds() {
    let mut runtime = runtime();
    for fd in [3, 4] {
        assert_eq!(
            sync::sync(&mut runtime, Some(fd)), Ok(()));
    }
    assert_eq!(
        sync::sync(&mut runtime, Some(usize::MAX)), Err(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR)));
    runtime.open_files[0].kind = FdKind::Directory;
    assert_eq!(
        sync::sync(&mut runtime, Some(3)), Ok(()));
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
        sync::sync(&mut runtime, None), Err(RequestError::Transport));
}

#[test]
fn sync_range_forwards_aliases_and_preserves_the_shared_file_offset() {
    let mut runtime = runtime();
    for fd in [3, 4] {
        assert_eq!(sync::sync_range(&mut runtime, fd, 17, 4095, vfs::SYNC_RANGE_FLAGS), Ok(()));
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
fn sync_range_rejects_invalid_descriptors_and_directories() {
    let mut runtime = runtime();
    for fd in [0, usize::MAX] {
        assert_eq!(sync::sync_range(&mut runtime, fd, 0, 0, 0), Err(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR)));
    }
    runtime.open_files[0].active = false;
    assert_eq!(sync::sync_range(&mut runtime, 3, 0, 0, 0), Err(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR)));
    runtime.open_files[0].active = true;
    runtime.open_files[0].kind = FdKind::Directory;
    assert_eq!(sync::sync_range(&mut runtime, 3, 0, 0, 0), Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    BACKEND.with(|backend| assert!(backend.borrow().calls.is_empty()));
}

#[test]
fn sync_range_preserves_vfs_errors_without_moving_the_cursor() {
    let mut runtime = runtime();
    for error in [RequestError::Transport, RequestError::Status(vfs::VFS_RESPONSE_NO_SPACE)]
    {
        BACKEND.with(|backend| backend.borrow_mut().result = Some(Err(error)));
        assert_eq!(sync::sync_range(&mut runtime, 3, 0, 0, 0), Err(error));
        assert_eq!(runtime.open_files[0].offset, 123);
    }
}

#[test]
fn sync_write_waits_for_flush_on_normal_and_positioned_direct_paths() {
    for position in [None, Some(77)] {
        let mut runtime = runtime();
        runtime.open_files[0].status_flags = POSIX_O_SYNC;
        assert_eq!(
            io::write(&mut runtime, 3, 0, 100, position, true), Ok(100));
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
        io::write(&mut runtime, 3, 0, 65536, None, true), Ok(65536));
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
        io::write(&mut runtime, 4, 11, 20, None, true), Ok(3));
    assert_eq!(runtime.open_files[0].offset, 126);
    io::write(&mut runtime, 3, 2, 20, Some(77), true).unwrap();
    assert_eq!(runtime.open_files[0].offset, 126);
    io::read(&mut runtime, 3, 0, 20, io::ReadAt::Cursor, true).unwrap();
    assert_eq!(runtime.open_files[0].offset, 129);
    io::read(&mut runtime, 4, 0, 20, io::ReadAt::Offset(77), true).unwrap();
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
        assert_eq!(fd::duplicate(&mut runtime, 3, None), Ok(expected));
        assert_eq!(runtime.session.fds[expected as usize].open_file, 0);
    }
    assert_eq!(runtime.open_files[0].ref_count, original_refs + 3);
    for target in 0..=2 {
        BACKEND.with(|backend| backend.borrow_mut().result = Some(Ok(3)));
        assert_eq!(io::read(&mut runtime, target, 0, 20, io::ReadAt::Offset(77), true), Ok((3, 0)));
        assert!(fd::close(&mut runtime, target).is_ok());
    }
    assert_eq!(runtime.open_files[0].ref_count, original_refs);
    assert!(runtime.open_files[0].active && runtime.session.fds[3].active);
}

#[test]
fn duplicated_regular_files_at_standard_fd_numbers_keep_positioned_io_semantics() {
    for target in 0..=2 {
        let mut runtime = runtime();
        BACKEND.with(|backend| backend.borrow_mut().result = Some(Ok(3)));
        assert_eq!(fd::duplicate(&mut runtime, 3, Some(target)), Ok(target));
        assert_eq!(io::read(&mut runtime, target, 0, 20, io::ReadAt::Offset(77), true), Ok((3, 0)));
        assert_eq!(io::write(&mut runtime, target, 0, 20, Some(77), true), Ok(3));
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
    assert_eq!(io::write(&mut runtime, 3, 11, 20, None, true), Ok(20));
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
    assert_eq!(io::write(&mut runtime, 3, 11, 20, None, true), Ok(20));
    assert_eq!(runtime.open_files[0].offset, 1020);
    assert_eq!(io::write(&mut runtime, 4, 13, 20, Some(77), true), Ok(20));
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
    runtime.session.shm_local = input.as_ptr() as Word;
    runtime.session.shm_size = input.len();
    runtime.vfs_shm = scratch.as_mut_ptr() as Word;
    runtime.vfs_shm_size = scratch.len();
    runtime.open_files[0].status_flags = POSIX_O_APPEND | POSIX_O_SYNC;
    BACKEND.with_borrow_mut(|b| { b.size = 7; b.result = Some(Ok(5)); });
    assert_eq!(io::write(&mut runtime, 3, 4, 18, None, false), Ok(5));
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
        assert_eq!(io::write(&mut runtime, 4, 0, 20, None, true), Err(RequestError::Transport));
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
    runtime.session.shm_local = input.as_ptr() as Word;
    runtime.session.shm_size = input.len();
    runtime.vfs_shm = scratch.as_mut_ptr() as Word;
    runtime.vfs_shm_size = scratch.len();
    assert_eq!(
        io::write(&mut runtime, 3, 4, 40, None, false), Ok(32));
    assert_eq!(&scratch[VFS_IO_OFFSET..], &input[4..36]);
    assert!(scratch[..VFS_IO_OFFSET].iter().all(|b| *b == 0xcc));
    BACKEND.with(|backend| assert_eq!(backend.borrow().calls[0].code, vfs::VFS_REQUEST_WRITE));
}

#[test]
fn errors_do_not_advance_offset_or_retry_write() {
    let mut runtime = runtime();
    BACKEND.with(|backend| backend.borrow_mut().result = Some(Err(RequestError::Status(99))));
    assert_eq!(
        io::write(&mut runtime, 3, 0, 20, None, true), Err(RequestError::Status(99)));
    assert_eq!(runtime.open_files[0].offset, 123);
    BACKEND.with(|backend| assert_eq!(backend.borrow().calls.len(), 1));
}

#[test]
fn sync_write_returns_flush_failure_without_replaying_the_accepted_write() {
    let mut runtime = runtime();
    runtime.open_files[0].status_flags = POSIX_O_SYNC;
    BACKEND.with(|backend| backend.borrow_mut().sync_error = Some(RequestError::Transport));
    assert_eq!(
        io::write(&mut runtime, 3, 0, 20, None, true), Err(RequestError::Transport));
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
    runtime.session.shm_local = input.as_ptr() as Word;
    runtime.session.shm_size = input.len();
    runtime.vfs_shm = scratch.as_mut_ptr() as Word;
    runtime.vfs_shm_size = scratch.len();
    runtime.open_files[0].status_flags = POSIX_O_SYNC;
    assert_eq!(
        io::write(&mut runtime, 3, 0, 20, None, false), Ok(20));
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
            io::write(&mut runtime, 3, buffer, len, None, true), Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    }
    assert_eq!(
        io::write(&mut runtime, MAX_FDS, 0, 1, None, true), Err(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR)));
    assert_eq!(
        io::write(&mut runtime, 1, 0, 1, None, true), Err(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION)));
    // Validate stdout's conventional buffer before constructing a raw slice.
    assert_eq!(
        io::write(&mut runtime, 1, usize::MAX, 2, None, false), Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    runtime.session.direct_vfs_delegate = 0;
    assert_eq!(
        io::write(&mut runtime, 3, 0, 1, None, true), Err(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION)));
    BACKEND.with(|backend| assert!(backend.borrow().calls.is_empty()));
}

#[test]
fn oversized_storage_counts_never_reach_scratch_or_advance_the_position() {
    let mut runtime = runtime();
    let mut scratch = [0xa5u8; 32];
    let mut window = vec![0x31u8; VFS_IO_OFFSET + 32];
    runtime.session.shm_local = scratch.as_mut_ptr() as Word;
    runtime.session.shm_size = scratch.len();
    runtime.vfs_shm = window.as_mut_ptr() as Word;
    runtime.vfs_shm_size = window.len();
    BACKEND.with_borrow_mut(|b| b.result = Some(Ok(17)));
    for direct in [false, true] {
        assert_eq!(io::read(&mut runtime, 3, 16, 16, io::ReadAt::Cursor, direct), Err(RequestError::Status(OS_RESPONSE_FATAL)));
        assert_eq!(scratch, [0xa5; 32]);
        assert_eq!(io::write(&mut runtime, 3, 16, 16, None, direct), Err(RequestError::Status(OS_RESPONSE_FATAL)));
        assert_eq!(runtime.open_files[0].offset, 123);
    }
}

#[test]
fn native_open_separates_vfs_creation_bits_from_shared_status_flags() {
    let mut r = runtime();
    let mut scratch = *b"/new-file";
    let mut window = vec![0u8; VFS_SHM_BYTES];
    r.session.shm_local = scratch.as_mut_ptr() as Word;
    r.session.shm_size = scratch.len();
    r.vfs_shm = window.as_mut_ptr() as Word;
    r.vfs_shm_size = window.len();
    let status = POSIX_O_APPEND | POSIX_O_SYNC | POSIX_O_WRITABLE;
    let flags = status | POSIX_O_TRUNC | POSIX_O_CREAT;
    let mode = POSIX_MODE_PRESENT | 0o641;
    let fd = filesystem::open(&mut r, 0, scratch.len(), flags, mode).unwrap();
    assert_eq!(fd::status_flags(&mut r, fd, None), Ok(status));
    assert_eq!(&window[..scratch.len()], &scratch);
    BACKEND.with_borrow(|b| {
        assert_eq!(b.calls.len(), 1);
        let call = &b.calls[0];
        assert_eq!(call.code, vfs::VFS_REQUEST_OPEN_COMPOUND);
        assert_eq!(call.buffer, scratch.len());
        assert_eq!(call.len, vfs::VFS_OPEN_WRITABLE | vfs::VFS_OPEN_CREATE | vfs::VFS_OPEN_TRUNCATE);
        assert_eq!(call.offset, mode);
    });
}

/// Many live descriptions model opening a large browser profile. Measure
/// only local table work, without VFS or disk latency.
#[test]
#[ignore = "manual descriptor table scaling"]
fn descriptor_scaling() {
    use std::time::Instant;
    for n in [1024, 4096, 16384] {
        let mut r = runtime();
        r.open_files.clear();
        r.session.fds.clear();
        let start = Instant::now();
        for index in 0..n {
            assert!(fd::can_allocate_open_file_and_fd(&mut r));
            assert_eq!(fd::alloc_open_file_and_fd(&mut r, FdKind::DevNull, 0, 0), Ok(index + 3));
        }
        let open = start.elapsed();
        let start = Instant::now();
        for index in 0..n {
            let number = fd::duplicate(&mut r, 3, None).unwrap();
            assert_eq!(number, if index < 3 { index } else { n + index });
        }
        let dup = start.elapsed();
        std::hint::black_box(&r);
        println!("descriptors={n} open_ns={} dup_ns={}", open.as_nanos(), dup.as_nanos());
    }
}

#[test]
fn slot_hints_preserve_lowest_free_numbers_across_sparse_dup_and_close() {
    let mut r = runtime();
    let mut live = vec![false; 8192];
    live[3] = true;
    live[4] = true;
    let mut seed = 97u32;
    for round in 0..12000 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let target = (seed >> 16) as usize % live.len();
        match seed & 7 {
            0 | 5 => {
                assert!(fd::can_allocate_open_file_and_fd(&mut r));
                if round % 5 == 0 { continue; } // A failed open after preflight.
                let free = (3..live.len()).find(|&i| !live[i]).unwrap();
                let expected = r.open_files.iter().position(|f| !f.active).unwrap_or(r.open_files.len());
                assert_eq!(fd::alloc_open_file_and_fd(&mut r, FdKind::DevNull, 0, 0),
                           Ok(free));
                assert_eq!(r.session.fds[free].open_file, expected);
                live[free] = true;
            }
            1 => {
                let free = live.iter().position(|&active| !active).unwrap();
                assert_eq!(fd::duplicate(&mut r, 3, None), Ok(free));
                live[free] = true;
            }
            2 | 3 => {
                assert_eq!(fd::duplicate(&mut r, 3, Some(target)), Ok(target));
                live[target] = true;
            }
            _ if target != 3 && live[target] => {
                assert!(fd::close(&mut r, target).is_ok());
                live[target] = false;
            }
            _ => {}
        }
    }
    fd::release_session_fds(&mut r);
    assert_eq!(fd::alloc_open_file_and_fd(&mut r, FdKind::DevNull, 0, 0), Ok(3));
    assert_eq!(r.session.fds[3].open_file, 0);
    assert_eq!(fd::duplicate(&mut r, 3, None), Ok(0));
}

#[test]
fn last_alias_retires_the_id_even_while_a_read_keeps_storage_pinned() {
    let mut r = runtime();
    let id = fd::description(&r, 3).unwrap();
    assert_eq!(id, 0);
    assert_eq!(fd::duplicate(&mut r, 4, Some(65536)).unwrap(), 65536);
    assert_eq!(fd::description(&r, 65536), Ok(id));
    r.open_files[id].ref_count += 1;
    r.open_files[id].pins += 1;
    assert_eq!(fd::close(&mut r, 3), Ok(None));
    assert_eq!(fd::close(&mut r, 4), Ok(None));
    assert_eq!(fd::close(&mut r, 65536), Ok(Some(id)));
    assert!(r.open_files[id].active);
    assert!(fd::close(&mut r, 65536).is_err());
    assert_eq!(fd::alloc_open_file_and_fd(&mut r, FdKind::DevNull, 0, 0).unwrap(), 3);
    assert_ne!(fd::description(&r, 3).unwrap(), id);
    fd::release_pin(&mut r, id);
    assert!(!r.open_files[id].active);
    assert_eq!(fd::alloc_open_file_and_fd(&mut r, FdKind::DevNull, 0, 0).unwrap(), 4);
    assert_eq!(fd::description(&r, 4), Ok(id));
}

#[test]
fn a_private_file_query_rejects_aliases_pins_and_external_positions() {
    let mut r = runtime();
    assert_eq!(fd::private_file(&r, 3), None);
    assert_eq!(fd::close(&mut r, 4), Ok(None));
    assert_eq!(fd::private_file(&r, 3), Some((0, Some(123))));
    assert_eq!(fd::private_file(&r, 4), None);
    r.open_files[0].vfs_cursor = true;
    assert_eq!(fd::private_file(&r, 3), Some((0, None)));
    r.open_files[0].cursor_busy = true;
    assert_eq!(fd::private_file(&r, 3), None);
    r.open_files[0].cursor_busy = false;
    r.open_files[0].ref_count += 1;
    r.open_files[0].pins += 1;
    assert_eq!(fd::private_file(&r, 3), None);
    fd::release_pin(&mut r, 0);
    assert_eq!(fd::duplicate(&mut r, 3, None).unwrap(), 0);
    assert_eq!(fd::private_file(&r, 3), None);
}

#[test]
fn local_descriptor_flags_preserve_alias_boundaries_and_errors() {
    let mut r = runtime();
    fd::set_descriptor_flags(&mut r, 3, POSIX_FD_CLOEXEC).unwrap();
    assert_eq!(fd::descriptor_flags(&r, 3), Ok(POSIX_FD_CLOEXEC));
    assert_eq!(fd::descriptor_flags(&r, 4), Ok(0));
    assert_eq!(fd::set_descriptor_flags(&mut r, 3, 2),
        Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    assert_eq!(fd::set_descriptor_flags(&mut r, Word::MAX, 2),
        Err(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR)));
    assert_eq!(fd::duplicate(&mut r, 3, Some(3)), Ok(3));
    assert_eq!(fd::descriptor_flags(&r, 3), Ok(POSIX_FD_CLOEXEC));
    assert_eq!(fd::duplicate(&mut r, 4, Some(3)), Ok(3));
    assert_eq!(fd::descriptor_flags(&r, 3), Ok(0));
    assert_eq!(fd::status_flags(&mut r, 4, Some(POSIX_O_APPEND)), Ok(0));
    assert_eq!(fd::status_flags(&mut r, 3, None), Ok(POSIX_O_APPEND));
    assert_eq!(fd::close(&mut r, 3), Ok(None));
    assert_eq!(fd::status_flags(&mut r, 3, None),
        Err(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR)));
    BACKEND.with_borrow(|b| assert!(b.calls.is_empty()));
}

#[test]
fn stat_and_fstat_of_virtual_devices_agree_without_vfs() {
    let mut r = runtime();
    for (mut path, minor) in [(*b"/dev/null", 3), (*b"/dev/zero", 5)] {
        r.session.shm_local = path.as_mut_ptr() as Word;
        r.session.shm_size = path.len();
        let stat = (0, 0, POSIX_FILE_TYPE_CHAR_DEVICE, 1, minor);
        assert_eq!(filesystem::stat(&mut r, 0, path.len(), 0), Ok(stat));
        let fd = filesystem::open(&mut r, 0, path.len(), 0, 0).unwrap();
        assert_eq!(filesystem::fstat(&r, fd, 0), Ok(stat));
        fd::close(&mut r, fd).unwrap();
        assert_eq!(filesystem::fstat(&r, fd, 0), Err(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR)));
    }
    BACKEND.with_borrow(|b| assert!(b.calls.is_empty()));
}

#[test]
fn file_page_checks_rights_and_validates_the_vfs_address_before_exposure() {
    use vfs::FilePage::*;
    let mut r = runtime();
    let map = |r: &Runtime, mode| mapping::map_page(r, 4, 4096, mode);
    for mode in [Scratch, Write { observed_size: 4608 }] {
        assert_eq!(map(&r, mode), Err(RequestError::Status(OS_RESPONSE_PERMISSION_DENIED)));
    }
    assert_eq!(mapping::map_page(&r, 7, 4096, Read), Err(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR)));
    BACKEND.with_borrow(|b| assert!(b.calls.is_empty()));
    r.open_files[0].status_flags = POSIX_O_WRITABLE;
    for mode in [Read, Scratch, Write { observed_size: 4608 }] {
        for malformed in [0, 1, 4097] {
            BACKEND.with_borrow_mut(|b| b.result = Some(Ok(malformed)));
            assert_eq!(map(&r, mode), Err(RequestError::Protocol));
        }
        BACKEND.with_borrow_mut(|b| b.result = Some(Ok(0x5000)));
        assert_eq!(map(&r, mode), Ok(0x5000));
        BACKEND.with_borrow_mut(|b| b.result = Some(Ok(0)));
        assert_eq!(map(&r, Unmap), Ok(0));
    }
}

#[test]
fn statfs_returns_metadata_without_overwriting_the_callers_scratch() {
    let mut r = runtime();
    let mut stats = vfs::FilesystemStats { blocks: 123, files: 42, ..Default::default() };
    r.vfs_shm = &mut stats as *mut _ as Word;
    r.vfs_shm_size = core::mem::size_of_val(&stats);
    let mut sentinel = [0xbb; 256];
    r.session.shm_local = sentinel.as_mut_ptr() as Word;
    r.session.shm_size = sentinel.len();
    let observed = mapping::statfs(&r, 3).unwrap();
    assert_eq!((observed.blocks, observed.files), (123, 42));
    r.open_files[0].kind = FdKind::DevZero;
    assert_eq!(mapping::statfs(&r, 4).unwrap().block_size, 4096);
    assert_eq!(sentinel, [0xbb; 256]);
}

#[test]
fn environment_is_local_to_the_context_and_checks_both_buffer_lengths() {
    let mut r = runtime();
    let mut scratch = [0xa5; 64];
    scratch[..8].copy_from_slice(b"PATH/bin");
    r.session.shm_local = scratch.as_mut_ptr() as Word;
    r.session.shm_size = scratch.len();
    environment::init_default_environment(&mut r.session);
    let count = environment::env_count(&r);
    environment::setenv(&mut r, 0, 4, 4, 4).unwrap();
    assert_eq!(environment::env_count(&r), count);
    for (offset, size) in [(Word::MAX, 4), (61, 4), (32, 3)] {
        assert_eq!(environment::getenv(&mut r, 0, 4, offset, size),
            Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    }
    assert!(scratch[8..].iter().all(|&v| v == 0xa5));
    assert_eq!(environment::getenv(&mut r, 0, 4, 60, 4), Ok(4));
    assert_eq!(&scratch[60..], b"/bin");
    assert_eq!(environment::env_at(&mut r, 0, 16, 9), Ok((4, 4)));
    assert_eq!(&scratch[16..25], b"PATH=/bin");
    environment::unsetenv(&mut r, 0, 4).unwrap();
    assert_eq!(environment::env_count(&r), count - 1);
    assert_eq!(environment::getenv(&mut r, 0, 4, 60, 4),
        Err(RequestError::Status(OS_RESPONSE_INVALID_DESCRIPTOR)));
    BACKEND.with_borrow(|backend| assert!(backend.calls.is_empty()));
}

#[test]
fn stat_reuse_requires_the_same_live_description_flags_and_revision() {
    use core::sync::atomic::{AtomicUsize, Ordering::Release};
    let revision = AtomicUsize::new(1);
    let mut r = runtime();
    unsafe { r.metadata.track(revision.as_ptr() as Word); }
    let set_size = |size| BACKEND.with_borrow_mut(|b| {
        b.stat_reply = Some((42, size | (vfs::VFS_FILE_TYPE_REGULAR << vfs::VFS_STAT_TYPE_SHIFT)));
    });
    let queries = || BACKEND.with_borrow(|b| b.calls.iter()
        .filter(|c| c.code == vfs::VFS_REQUEST_FSTAT).count());
    set_size(55);
    assert_eq!(filesystem::fstat(&r, 3, 0).unwrap().1, 55);
    assert_eq!(filesystem::fstat(&r, 4, 0).unwrap().1, 55);
    assert_eq!(queries(), 1);
    assert_eq!(filesystem::fstat(&r, 4, POSIX_STAT_INCLUDE_MODE).unwrap().1, 55);
    assert_eq!(queries(), 2);
    set_size(62);
    revision.store(2, Release);
    assert_eq!(filesystem::fstat(&r, 3, POSIX_STAT_INCLUDE_MODE).unwrap().1, 62);
    assert_eq!(queries(), 3);
    for _ in 0..2 {
        filesystem::fstat(&r, 3, POSIX_STAT_INCLUDE_VERSION).unwrap();
    }
    assert_eq!(queries(), 5);
    fd::close(&mut r, 3).unwrap();
    assert_eq!(filesystem::fstat(&r, 4, POSIX_STAT_INCLUDE_MODE).unwrap().1, 62);
    assert_eq!(queries(), 5);
    fd::close(&mut r, 4).unwrap();
    // Both the descriptor and the VFS handle can be reused without a mutation.
    assert_eq!(fd::alloc_open_file_and_fd(&mut r, FdKind::Regular, 9, 0), Ok(3));
    set_size(17);
    assert_eq!(filesystem::fstat(&r, 3, POSIX_STAT_INCLUDE_MODE).unwrap().1, 17);
    assert_eq!(queries(), 6);
    revision.store(0, Release);
    for _ in 0..2 {
        filesystem::fstat(&r, 3, POSIX_STAT_INCLUDE_MODE).unwrap();
    }
    assert_eq!(queries(), 8);
}

#[test]
fn failed_stats_and_inherited_grants_always_consult_vfs() {
    use core::sync::atomic::AtomicUsize;
    let revision = AtomicUsize::new(44);
    let mut r = runtime();
    unsafe { r.metadata.track(revision.as_ptr() as Word); }
    BACKEND.with_borrow_mut(|b| b.result = Some(Err(RequestError::Transport)));
    for _ in 0..2 {
        assert_eq!(filesystem::fstat(&r, 3, 0), Err(RequestError::Transport));
    }
    BACKEND.with_borrow_mut(|b| {
        assert_eq!(b.calls.len(), 2);
        b.result = None;
        b.stat_reply = Some((42, 1 | (vfs::VFS_FILE_TYPE_REGULAR << vfs::VFS_STAT_TYPE_SHIFT)));
    });
    r.open_files[0].kind = FdKind::Inherited;
    assert_eq!(filesystem::fstat(&r, 3, 0).unwrap().1, 1);
    BACKEND.with_borrow_mut(|b| b.granted_result = Some(Err(RequestError::Protocol)));
    assert_eq!(filesystem::fstat(&r, 3, 0), Err(RequestError::Protocol));
    BACKEND.with_borrow(|b| assert_eq!(b.calls.len(), 4));
}
