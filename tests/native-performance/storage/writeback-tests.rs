use super::*;

#[test]
fn failed_writeback_keeps_readonly_opens_available_without_allowing_mutations() {
    let mut r = runtime(vec![]);
    write_block(&mut r, 100).unwrap();
    FAKE.with_borrow_mut(|fake| fake.flush_error = Some(RequestError::Transport));
    assert_eq!(flush_blocks(&mut r), Err(RequestError::Transport));
    for flags in [0, vfs::VFS_OPEN_DIRECTORY] {
        let request = ServiceRequest {
            identifier: 16, code: vfs::VFS_REQUEST_OPEN_COMPOUND, arg0: 0, arg2: flags,
        };
        assert_eq!(writeback::check_request(&r, request), Ok(()));
    }
    for flags in [vfs::VFS_OPEN_CREATE, vfs::VFS_OPEN_TRUNCATE,
        vfs::VFS_OPEN_CREATE | vfs::VFS_OPEN_TRUNCATE] {
        let request = ServiceRequest {
            identifier: 16, code: vfs::VFS_REQUEST_OPEN_COMPOUND, arg0: 0, arg2: flags,
        };
        assert_eq!(writeback::check_request(&r, request), Err(RequestError::Transport));
    }
    for code in [vfs::VFS_REQUEST_CREATE, vfs::VFS_REQUEST_MKDIR, vfs::VFS_REQUEST_WRITE,
        vfs::VFS_REQUEST_WRITE_DELEGATED, vfs::VFS_REQUEST_REMOVE, vfs::VFS_REQUEST_LINK,
        vfs::VFS_REQUEST_RENAME, vfs::VFS_REQUEST_FTRUNCATE, vfs::VFS_REQUEST_FALLOCATE] {
        let request = ServiceRequest { identifier: 16, code, arg0: 0, arg2: 0 };
        assert_eq!(writeback::check_request(&r, request), Err(RequestError::Transport));
    }
    FAKE.with_borrow(|fake| assert_eq!(fake.events, [('W', 100, 1), ('F', 0, 0)]));
}

#[test]
fn frozen_mount_allows_readonly_compound_opens_but_not_create_or_truncate() {
    let mut r = runtime(vec![]);
    r.frozen_by = Some(8);
    for flags in [0, vfs::VFS_OPEN_DIRECTORY, vfs::VFS_OPEN_CREATE, vfs::VFS_OPEN_TRUNCATE] {
        let request = ServiceRequest {
            identifier: 16, code: vfs::VFS_REQUEST_OPEN_COMPOUND, arg0: 0, arg2: flags,
        };
        let expected = if flags & (vfs::VFS_OPEN_CREATE | vfs::VFS_OPEN_TRUNCATE) != 0 {
            Err(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION))
        } else {
            Ok(())
        };
        assert_eq!(writeback::check_request(&r, request), expected);
    }
    FAKE.with_borrow(|fake| assert!(fake.events.is_empty()));
}

#[test]
fn diagnostic_preserves_first_write_or_flush_failure_and_never_retries() {
    for (metadata, flush, operation) in [
        (false, false, vfs::VFS_STORAGE_WRITE_DATA),
        (false, true, vfs::VFS_STORAGE_FLUSH_DATA),
        (true, false, vfs::VFS_STORAGE_WRITE_METADATA),
        (true, true, vfs::VFS_STORAGE_FLUSH_METADATA),
    ] {
        let mut r = runtime(vec![]);
        if metadata {
            write_block(&mut r, 100).unwrap();
        } else {
            write_blocks(&mut r, 100, 1).unwrap();
        }
        FAKE.with_borrow_mut(|fake| {
            if flush {
                fake.flush_error = Some(RequestError::Transport);
            } else {
                fake.write_result = Some(Err(RequestError::Transport));
            }
        });
        assert_eq!(flush_blocks(&mut r), Err(RequestError::Transport));
        let before = FAKE.with_borrow(|fake| fake.events.clone());
        let request = ServiceRequest {
            identifier: 16, code: vfs::VFS_REQUEST_CONTROL, arg0: vfs::VFS_CONTROL_STORAGE_STATUS,
            arg2: 0,
        };
        for _ in 0..2 {
            assert_eq!(writeback::handle_status(request, &r),
                (OS_RESPONSE_OK, core::mem::size_of::<vfs::StorageStatus>(), 0));
            let report = unsafe { (r.scratch.as_ptr() as *const vfs::StorageStatus).read_unaligned() };
            assert_eq!(report.flags, vfs::VFS_STORAGE_WRITEBACK_FAILED);
            assert_eq!(report.operation, operation);
            assert_eq!(report.status, OS_RESPONSE_FATAL);
            assert_eq!(report.dirty_blocks, 1);
            if flush {
                assert_eq!((report.block, report.blocks), (0, 0));
            } else {
                assert_eq!((report.block, report.blocks), (100, 1));
            }
            // Even a recovered device must not replay the uncertain operation.
            FAKE.with_borrow_mut(|fake| {
                fake.flush_error = None;
                fake.write_result = None;
            });
            assert_eq!(flush_blocks(&mut r), Err(RequestError::Transport));
        }
        FAKE.with_borrow(|fake| assert_eq!(fake.events, before));
    }
}

#[test]
fn diagnostic_checks_client_and_reports_freeze_without_device_io() {
    let mut r = runtime(vec![]);
    r.frozen_by = Some(8);
    let mut request = ServiceRequest {
        identifier: 17, code: vfs::VFS_REQUEST_CONTROL, arg0: vfs::VFS_CONTROL_STORAGE_STATUS,
        arg2: 0,
    };
    let before = r.scratch.clone();
    assert_eq!(writeback::handle_status(request, &r).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(r.scratch, before);
    request.identifier = 16;
    assert_eq!(writeback::handle_status(request, &r).0, OS_RESPONSE_OK);
    let report = unsafe { (r.scratch.as_ptr() as *const vfs::StorageStatus).read_unaligned() };
    assert_eq!(report.flags, vfs::VFS_STORAGE_FROZEN);
    assert_eq!((report.operation, report.status, report.dirty_blocks), (0, 0, 0));
    FAKE.with_borrow(|fake| assert!(fake.events.is_empty()));
}

#[test]
fn writes_coalesce_until_sync_and_data_barrier_precedes_metadata() {
    let mut runtime = runtime(vec![]);
    runtime.scratch[..BLOCK_SIZE].fill(0x11);
    write_block(&mut runtime, 5).unwrap();
    for value in [0x22, 0x33, 0x44] {
        runtime.scratch[..2 * BLOCK_SIZE].fill(value);
        write_blocks(&mut runtime, 100, 2).unwrap();
    }
    FAKE.with(|fake| assert!(fake.borrow().events.is_empty()));
    runtime.scratch.fill(0xcc);
    flush_blocks(&mut runtime).unwrap();
    assert!(runtime.scratch.iter().all(|b| *b == 0xcc));
    assert!(!runtime.block_cache.is_dirty());
    flush_blocks(&mut runtime).unwrap(); // No redundant barrier after a clean sync.
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(
            fake.events,
            [('W', 100, 2), ('F', 0, 0), ('W', 5, 1), ('F', 0, 0)]
        );
        assert!(fake.durable[100 * BLOCK_SIZE..102 * BLOCK_SIZE]
            .iter()
            .all(|b| *b == 0x44));
        assert!(fake.durable[5 * BLOCK_SIZE..6 * BLOCK_SIZE]
            .iter()
            .all(|b| *b == 0x11));
    });
}

#[test]
fn mixed_multiblock_reads_preserve_dirty_hits_and_batch_misses_at_their_offsets() {
    let mut runtime = runtime(vec![]);
    for (block, value) in [(100, 0x11), (103, 0x33)] {
        runtime.scratch[..BLOCK_SIZE].fill(value);
        write_blocks(&mut runtime, block, 1).unwrap();
    }
    read_blocks(&mut runtime, 100, 6).unwrap();
    for (index, value) in [0x11, 0x77, 0x77, 0x33, 0x77, 0x77].into_iter().enumerate() {
        assert!(
            runtime.scratch[index * BLOCK_SIZE..(index + 1) * BLOCK_SIZE]
                .iter()
                .all(|b| *b == value)
        );
    }
    read_blocks(&mut runtime, 100, 6).unwrap();
    FAKE.with(|fake| {
        assert_eq!(fake.borrow().reads, [(101, 2), (104, 2)]);
        assert!(fake.borrow().writes.is_empty());
    });
}

#[test]
fn pressure_flush_preserves_pending_payload_and_never_evicts_dirty_on_reads() {
    let mut runtime = runtime(vec![]);
    runtime.block_cache = block_cache::BlockCache::new(BLOCK_SIZE, BUFFER_SIZE, BUFFER_SIZE);
    runtime.scratch.fill(0x42);
    write_blocks(&mut runtime, 100, 16).unwrap();
    read_blocks(&mut runtime, 200, 16).unwrap(); // A full dirty cache bypasses clean insertion.
    read_blocks(&mut runtime, 100, 16).unwrap();
    assert!(runtime.scratch.iter().all(|b| *b == 0x42));
    runtime.scratch.fill(0x24);
    write_blocks(&mut runtime, 200, 16).unwrap(); // Flush old batch, keep staging intact.
    assert!(runtime.scratch.iter().all(|b| *b == 0x24));
    flush_blocks(&mut runtime).unwrap();
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(
            fake.events,
            [('W', 100, 16), ('F', 0, 0), ('W', 200, 16), ('F', 0, 0)]
        );
        assert!(fake.durable[200 * BLOCK_SIZE..216 * BLOCK_SIZE]
            .iter()
            .all(|b| *b == 0x24));
    });
}

#[test]
fn flush_failure_retains_dirty_buffers_and_latches_the_error_without_replay() {
    let mut runtime = runtime(vec![]);
    runtime.scratch[..BLOCK_SIZE].fill(0x22);
    write_blocks(&mut runtime, 100, 1).unwrap();
    zero_block(&mut runtime, 5).unwrap();
    FAKE.with(|fake| fake.borrow_mut().flush_error = Some(RequestError::Transport));
    assert_eq!(flush_blocks(&mut runtime), Err(RequestError::Transport));
    assert!(runtime.block_cache.is_dirty());
    assert_eq!(flush_blocks(&mut runtime), Err(RequestError::Transport));
    assert_eq!(write_block(&mut runtime, 200), Err(RequestError::Transport));
    read_block(&mut runtime, 100).unwrap();
    assert!(runtime.scratch[..BLOCK_SIZE].iter().all(|b| *b == 0x22));
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.events, [('W', 100, 1), ('F', 0, 0)]); // No metadata publication.
        assert!(fake.durable.iter().all(|b| *b == 0x77));
    });
}

#[test]
fn writeback_timer_is_one_shot_and_not_rearmed_by_more_writes_or_an_explicit_sync() {
    let mut runtime = runtime(vec![]);
    writeback::after_request(&mut runtime).unwrap();
    FAKE.with(|fake| assert_eq!(fake.borrow().alarms, 0));
    for block in [100, 101] {
        zero_block(&mut runtime, block).unwrap();
        writeback::after_request(&mut runtime).unwrap();
    }
    flush_blocks(&mut runtime).unwrap();
    zero_block(&mut runtime, 102).unwrap();
    writeback::after_request(&mut runtime).unwrap();
    FAKE.with(|fake| assert_eq!(fake.borrow().alarms, 1));
    // The previously armed alarm is still valid and flushes the new dirties.
    runtime.writeback.armed = false;
    flush_blocks(&mut runtime).unwrap();
    writeback::after_request(&mut runtime).unwrap();
    FAKE.with(|fake| assert_eq!(fake.borrow().alarms, 1));
}

#[test]
fn failed_timer_falls_back_to_synchronous_writeback() {
    let mut runtime = runtime(vec![]);
    FAKE.with(|fake| fake.borrow_mut().timer_error = Some(RequestError::Transport));
    for block in [100, 101] {
        zero_block(&mut runtime, block).unwrap();
        writeback::after_request(&mut runtime).unwrap();
        assert!(!runtime.block_cache.is_dirty());
        assert!(!runtime.writeback.armed);
    }
    FAKE.with(|fake| assert_eq!(fake.borrow().alarms, 1));
}

#[test]
fn fsync_checks_handle_ownership_and_sync_reports_persistence_errors() {
    let mut runtime = runtime(vec![]);
    zero_block(&mut runtime, 100).unwrap();
    for (pid, handle, status) in [
        (17, 0, OS_RESPONSE_INVALID_ARGUMENT),
        (16, 1, OS_RESPONSE_INVALID_DESCRIPTOR),
        (16, usize::MAX, OS_RESPONSE_INVALID_DESCRIPTOR),
    ] {
        assert_eq!(
            writeback::handle_sync(
                ServiceRequest {
                    identifier: pid,
                    code: vfs::VFS_REQUEST_FSYNC,
                    arg0: handle,
                    arg2: 0,
                },
                &mut runtime
            )
            .0,
            status
        );
    }
    FAKE.with(|fake| assert!(fake.borrow().events.is_empty()));
    assert_eq!(
        writeback::handle_sync(
            ServiceRequest {
                identifier: 16,
                code: vfs::VFS_REQUEST_FSYNC,
                arg0: 0,
                arg2: 0,
            },
            &mut runtime
        )
        .0,
        OS_RESPONSE_OK
    );
    zero_block(&mut runtime, 101).unwrap();
    FAKE.with(|fake| fake.borrow_mut().flush_error = Some(RequestError::Protocol));
    assert_eq!(
        writeback::handle_sync(
            ServiceRequest {
                identifier: 16,
                code: vfs::VFS_REQUEST_SYNC,
                arg0: 0,
                arg2: 0,
            },
            &mut runtime
        )
        .0,
        OS_RESPONSE_FATAL
    );
}

fn fsync_first_file(runtime: &mut Ext2Runtime) -> Word {
    writeback::handle_sync(
        ServiceRequest {
            identifier: 16,
            code: vfs::VFS_REQUEST_FSYNC,
            arg0: 0,
            arg2: 0,
        },
        runtime,
    )
    .0
}

#[test]
fn file_fsync_preserves_unrelated_dirty_overwrites() {
    let mut runtime = runtime(vec![]);
    let a = runtime.handles[0].inode;
    let b = runtime.handles[1].inode;
    overwrite_file_blocks(&mut runtime, b, 101, 1).unwrap();

    assert_eq!(fsync_first_file(&mut runtime), OS_RESPONSE_OK);
    FAKE.with_borrow(|fake| assert!(fake.events.is_empty()));

    overwrite_file_blocks(&mut runtime, a, 100, 1).unwrap();
    overwrite_file_blocks(&mut runtime, a, 102, 1).unwrap();
    assert_eq!(fsync_first_file(&mut runtime), OS_RESPONSE_OK);
    assert!(!runtime.block_cache.is_dirty());
    assert_eq!(fsync_first_file(&mut runtime), OS_RESPONSE_OK);
    FAKE.with_borrow(|fake| {
        assert_eq!(fake.events, [('W', 100, 3), ('F', 0, 0)]);
        assert_eq!(fake.durable[101 * BLOCK_SIZE], 0xcc);
    });
}

#[test]
fn file_fsync_falls_back_to_ordered_writeback_for_dirty_metadata() {
    let mut runtime = runtime(vec![]);
    let a = runtime.handles[0].inode;
    let b = runtime.handles[1].inode;
    overwrite_file_blocks(&mut runtime, a, 100, 1).unwrap();
    overwrite_file_blocks(&mut runtime, b, 101, 1).unwrap();
    write_block(&mut runtime, 5).unwrap();

    assert_eq!(fsync_first_file(&mut runtime), OS_RESPONSE_OK);
    assert!(!runtime.block_cache.is_dirty());
    FAKE.with_borrow(|fake| {
        assert_eq!(fake.events, [('W', 100, 2), ('F', 0, 0), ('W', 5, 1), ('F', 0, 0)]);
    });
}

#[test]
fn file_fsync_barrier_failure_preserves_dirty_files_and_latches_the_error() {
    let mut runtime = runtime(vec![]);
    let a = runtime.handles[0].inode;
    let b = runtime.handles[1].inode;
    overwrite_file_blocks(&mut runtime, a, 100, 1).unwrap();
    overwrite_file_blocks(&mut runtime, b, 101, 1).unwrap();
    FAKE.with_borrow_mut(|fake| fake.flush_error = Some(RequestError::Transport));

    assert_eq!(fsync_first_file(&mut runtime), OS_RESPONSE_FATAL);
    assert_eq!(runtime.block_cache.dirty_blocks(), 2);
    assert_eq!(fsync_first_file(&mut runtime), OS_RESPONSE_FATAL);
    FAKE.with_borrow(|fake| assert_eq!(fake.events, [('W', 100, 2), ('F', 0, 0)]));
}

#[test]
fn file_fsync_keeps_allocation_dependencies_after_rewriting_the_block() {
    let mut runtime = runtime(vec![]);
    let a = runtime.handles[0].inode;
    let b = runtime.handles[1].inode;
    write_blocks(&mut runtime, 100, 1).unwrap();
    overwrite_file_blocks(&mut runtime, a, 100, 1).unwrap();
    overwrite_file_blocks(&mut runtime, b, 101, 1).unwrap();

    assert_eq!(fsync_first_file(&mut runtime), OS_RESPONSE_OK);
    assert!(!runtime.block_cache.is_dirty());
    FAKE.with_borrow(|fake| assert_eq!(fake.events, [('W', 100, 2), ('F', 0, 0)]));
}

#[test]
fn writeback_failure_reports_only_a_proven_owner_and_sync_does_not_consume_it() {
    for shared in [false, true] {
        let mut r = runtime(vec![]);
        let a = r.handles[0].inode;
        let b = r.handles[1].inode;
        overwrite_file_blocks(&mut r, a, 100, 1).unwrap();
        overwrite_file_blocks(&mut r, if shared { b } else { a }, 101, 1).unwrap();
        FAKE.with_borrow_mut(|f| f.write_result = Some(Err(RequestError::Transport)));
        assert_eq!(flush_blocks(&mut r), Err(RequestError::Transport));
        let expected = if shared { 0 } else { a as Word };
        let request = ServiceRequest {
            identifier: 16,
            code: vfs::VFS_REQUEST_CONTROL,
            arg0: vfs::VFS_CONTROL_STORAGE_STATUS,
            arg2: 0,
        };
        for reported in [false, true, true] {
            assert_eq!(writeback::handle_status(request, &r).2, expected);
            let info = unsafe { (r.scratch.as_ptr() as *const vfs::StorageStatus).read_unaligned() };
            assert_eq!(info.flags & vfs::VFS_STORAGE_SYNC_ERROR_REPORTED != 0, reported);
            assert_eq!(fsync_first_file(&mut r), OS_RESPONSE_FATAL);
        }
        FAKE.with_borrow(|f| assert_eq!(f.events, [('W', 100, 2)]));
    }
}

#[test]
fn failed_dma_keeps_the_submitted_inode_after_cache_reuse() {
    let mut r = runtime(vec![]);
    let a = r.handles[0].inode;
    let b = r.handles[1].inode;
    let mut window = vec![0; BLOCK_SIZE];
    overwrite_file_blocks(&mut r, a, 100, 1).unwrap();
    assert_eq!(r.block_cache.prepare_background_write(&mut window), Ok(Some((100, 1))));
    overwrite_file_blocks(&mut r, b, 100, 1).unwrap();
    r.block_cache.fail_background_write(block_cache::WritebackFailure {
        error: RequestError::Transport,
        kind: block_cache::BlockKind::Data,
        flush: false,
        block: 100,
        blocks: 1,
    });
    assert_eq!(r.block_cache.error_report(), (a as Word, false));
    assert_eq!(fsync_first_file(&mut r), OS_RESPONSE_FATAL);
    assert_eq!(r.block_cache.error_report(), (a as Word, true));
}
