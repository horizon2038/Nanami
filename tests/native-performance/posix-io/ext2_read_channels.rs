use super::*;
use crate::channel_effects::{self, EFFECTS};
use vfs::*;

const WORKER: Word = 71;
const CONTROLLER: Word = 16;
const BYTES: Word = 4096;

fn send(r: &mut Ext2Runtime, who: Word, code: Word, args: [Word; 4]) -> (Word, Word, Word) {
    read_channels::handle(
        ServiceRequest {
            identifier: who,
            code,
            arg0: args[0],
            arg1: args[1],
            arg2: args[2],
            arg3: args[3],
        },
        r,
    )
}

fn setup() -> (Ext2Runtime, Word, Word) {
    channel_effects::reset();
    let mut r = runtime(&[]);
    r.snapshot_bytes = Some(b"positioned source bytes, not a second payload copy".to_vec());
    r.handles[0].size = r.snapshot_bytes.as_ref().unwrap().len() as u32;
    r.handles[0].cursor = Some(19);
    let grant = read_grants::issue(&mut r, 0, 10, 1);
    let (status, token, bytes) = send(
        &mut r,
        WORKER,
        VFS_REQUEST_READ_CHANNEL_OPEN,
        [CONTROLLER, BYTES, 0, 0],
    );
    assert_eq!((status, bytes), (OS_RESPONSE_OK, BYTES));
    (r, token, grant)
}

fn accept(r: &mut Ext2Runtime, token: Word) -> Word {
    let (status, view, bytes) = send(
        r,
        CONTROLLER,
        VFS_REQUEST_READ_CHANNEL_ACCEPT,
        [token, BYTES, 0, 0],
    );
    assert_eq!((status, bytes), (OS_RESPONSE_OK, BYTES));
    assert_eq!(view & 4095, 0);
    view
}

fn read(
    r: &mut Ext2Runtime,
    token: Word,
    grant: Word,
    offset: Word,
    bytes: Word,
    output: Word,
) -> (Word, Word, Word) {
    send(
        r,
        WORKER,
        VFS_REQUEST_READ_CHANNEL_READ,
        [
            token,
            grant,
            offset,
            (output << VFS_DELEGATE_ID_SHIFT) | bytes,
        ],
    )
}

#[test]
fn worker_requires_exact_controller_consent_and_never_gets_its_data_mapping() {
    let (mut r, token, grant) = setup();
    assert_eq!(
        read(&mut r, token, grant, 0, 8, 0).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    for who in [0, WORKER, CONTROLLER + 1] {
        assert_eq!(
            send(
                &mut r,
                who,
                VFS_REQUEST_READ_CHANNEL_ACCEPT,
                [token, BYTES, 0, 0]
            )
            .0,
            OS_RESPONSE_PERMISSION_DENIED
        );
    }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.allocations.len(), 1);
        assert!(e.shares.is_empty());
        assert_eq!(e.liveness, [CONTROLLER]);
    });
    let view = accept(&mut r, token);
    EFFECTS.with_borrow(|e| assert_eq!(e.shares, [(CONTROLLER, view, BYTES)]));
    assert_eq!(r.snapshot_reads, 0);
}

#[test]
fn shared_window_is_written_once_and_original_grant_and_cursor_stay_live() {
    let (mut r, token, grant) = setup();
    let view = accept(&mut r, token);
    let (status, count, identity) = read(&mut r, token, grant, 2, 12, 8);
    assert_eq!((status, count), (OS_RESPONSE_OK, 12));
    assert_eq!(identity as u32, 7);
    assert_ne!(identity >> 32, 0);
    let data = unsafe { std::slice::from_raw_parts(view as *const u8, BYTES) };
    assert_eq!(&data[8..20], &r.snapshot_bytes.as_ref().unwrap()[2..14]);
    assert!(data[..8].iter().all(|&byte| byte == 0));
    assert!(data[20..].iter().all(|&byte| byte == 0));
    assert_eq!(r.handles[0].cursor, Some(19));
    assert!(read_grants::resolve(&r, CONTROLLER, grant).is_some());
    assert_eq!(r.snapshot_reads, 1);
    for who in [0, CONTROLLER, WORKER + 1] {
        assert_eq!(
            send(
                &mut r,
                who,
                VFS_REQUEST_READ_CHANNEL_READ,
                [token, grant, 0, 1]
            )
            .0,
            OS_RESPONSE_PERMISSION_DENIED
        );
    }
    assert_eq!(r.snapshot_reads, 1);
}

#[test]
fn duplicate_open_accept_are_idempotent_but_rebinding_is_forbidden() {
    let (mut r, token, _) = setup();
    let view = accept(&mut r, token);
    assert_eq!(
        send(
            &mut r,
            WORKER,
            VFS_REQUEST_READ_CHANNEL_OPEN,
            [CONTROLLER, BYTES, 0, 0]
        ),
        (OS_RESPONSE_OK, token, BYTES)
    );
    assert_eq!(accept(&mut r, token), view);
    for (controller, bytes) in [(CONTROLLER + 1, BYTES), (CONTROLLER, BYTES * 2)] {
        assert_eq!(
            send(
                &mut r,
                WORKER,
                VFS_REQUEST_READ_CHANNEL_OPEN,
                [controller, bytes, 0, 0]
            )
            .0,
            OS_RESPONSE_PERMISSION_DENIED
        );
    }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.allocations.len(), 1);
        assert_eq!(e.shares.len(), 1);
    });
}

#[test]
fn invalid_handles_regrants_delegates_and_controller_exit_revoke_positioned_authority() {
    for mode in 0..8 {
        let (mut r, token, grant) = setup();
        accept(&mut r, token);
        match mode {
            0 => r.handles[0].active = false,
            1 => r.handles[0].read_grant = read_grants::Grant::EMPTY,
            2 => r.delegated_sessions[0].active = false,
            3 => r.delegated_sessions[0].owner_pid = 99,
            4 => r.delegated_sessions[0].peer_pid = 99,
            5 => EFFECTS.with_borrow_mut(|e| e.alive = Ok(false)),
            6 => EFFECTS.with_borrow_mut(|e| e.alive = Err(RequestError::Transport)),
            _ => {
                r.handles[0].read_grant = read_grants::Grant::EMPTY;
                let fresh = read_grants::issue(&mut r, 0, 10, 1);
                assert_ne!(fresh, grant);
            }
        }
        let result = read(&mut r, token, grant, 0, 8, 0);
        assert_ne!(result.0, OS_RESPONSE_OK, "mode={mode}");
        assert_eq!(r.snapshot_reads, 0);
    }
}

#[test]
fn reset_fences_old_generation_and_slot_reuse_never_resurrects_old_tokens() {
    let (mut r, token, grant) = setup();
    let view = accept(&mut r, token);
    assert_eq!(read(&mut r, token, grant, 0, 8, 0).1, 8);
    let (status, next, same) = send(
        &mut r,
        CONTROLLER,
        VFS_REQUEST_READ_CHANNEL_RESET,
        [token, 0, 0, 0],
    );
    assert_eq!((status, same), (OS_RESPONSE_OK, view));
    assert_ne!(next, token);
    assert_eq!(
        read(&mut r, token, grant, 0, 8, 0).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    assert_eq!(r.snapshot_reads, 1);
    assert_eq!(read(&mut r, next, grant, 0, 8, 0).1, 8);
    assert_eq!(
        send(
            &mut r,
            CONTROLLER,
            VFS_REQUEST_READ_CHANNEL_CLOSE,
            [next, 0, 0, 0]
        ),
        (OS_RESPONSE_OK, 0, 0)
    );
    assert_eq!(
        read(&mut r, next, grant, 0, 8, 0).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    let (status, fresh, _) = send(
        &mut r,
        WORKER,
        VFS_REQUEST_READ_CHANNEL_OPEN,
        [CONTROLLER, BYTES, 0, 0],
    );
    assert_eq!(status, OS_RESPONSE_OK);
    assert_ne!(fresh, token);
    assert_ne!(fresh, next);
    assert_eq!(fresh & 0xffff_ffff, token & 0xffff_ffff);
    assert_eq!(
        read(&mut r, token, grant, 0, 8, 0).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    // Releasing the provider reference does not invalidate a retained peer view.
    assert_eq!(unsafe { *(view as *const u8) }, b'p');
}

#[test]
fn invalid_sizes_ranges_and_reserved_words_cannot_allocate_or_write() {
    channel_effects::reset();
    let mut r = runtime(&[]);
    for args in [
        [0, BYTES, 0, 0],
        [WORKER, BYTES, 0, 0],
        [CONTROLLER, 0, 0, 0],
        [CONTROLLER, BYTES + 1, 0, 0],
        [CONTROLLER, VFS_READ_CHANNEL_MAX_BYTES + BYTES, 0, 0],
        [CONTROLLER, BYTES, 1, 0],
        [CONTROLLER, BYTES, 0, 1],
    ] {
        assert_eq!(
            send(&mut r, WORKER, VFS_REQUEST_READ_CHANNEL_OPEN, args).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    EFFECTS.with_borrow(|e| assert!(e.allocations.is_empty()));
    let (mut r, token, grant) = setup();
    for args in [
        [token, BYTES * 2, 0, 0],
        [token, BYTES, 1, 0],
        [token, BYTES, 0, 1],
    ] {
        assert_eq!(
            send(&mut r, CONTROLLER, VFS_REQUEST_READ_CHANNEL_ACCEPT, args).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    accept(&mut r, token);
    for (offset, bytes, output) in [
        (0, BYTES + 1, 0),
        (0, 1, BYTES),
        (0, 0, BYTES + 1),
        (Word::MAX, 1, 0),
        (isize::MAX as Word, 1, 0),
    ] {
        assert_eq!(
            read(&mut r, token, grant, offset, bytes, output).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    assert_eq!(r.snapshot_reads, 0);
    assert_eq!(read(&mut r, token, grant, 0, 0, BYTES).1, 0);
    assert_eq!(read(&mut r, token, grant, 999, 1, 0).1, 0);
    assert_eq!(r.handles[0].cursor, Some(19));
}

#[test]
fn failed_shares_are_never_retried_and_failed_releases_never_recycle_the_slot() {
    for malformed in [false, true] {
        let (mut r, token, grant) = setup();
        EFFECTS.with_borrow_mut(|e| {
            if malformed {
                e.share_reply = Some(1);
            } else {
                e.share_error = Some(RequestError::Transport);
            }
        });
        for _ in 0..2 {
            assert_ne!(
                send(
                    &mut r,
                    CONTROLLER,
                    VFS_REQUEST_READ_CHANNEL_ACCEPT,
                    [token, BYTES, 0, 0]
                )
                .0,
                OS_RESPONSE_OK
            );
        }
        assert_eq!(
            read(&mut r, token, grant, 0, 8, 0).0,
            OS_RESPONSE_INVALID_DESCRIPTOR
        );
        EFFECTS.with_borrow(|e| assert_eq!(e.shares.len(), 1));
        EFFECTS.with_borrow_mut(|e| e.release_error = Some(RequestError::Transport));
        for _ in 0..2 {
            assert_ne!(
                send(
                    &mut r,
                    CONTROLLER,
                    VFS_REQUEST_READ_CHANNEL_CLOSE,
                    [token, 0, 0, 0]
                )
                .0,
                OS_RESPONSE_OK
            );
        }
        EFFECTS.with_borrow(|e| assert_eq!(e.releases.len(), 1));
        assert_ne!(
            send(
                &mut r,
                WORKER,
                VFS_REQUEST_READ_CHANNEL_OPEN,
                [CONTROLLER, BYTES, 0, 0]
            )
            .0,
            OS_RESPONSE_OK
        );
        EFFECTS.with_borrow(|e| assert_eq!(e.allocations.len(), 1));
    }
}

#[test]
fn unrelated_peers_cannot_reset_or_close_and_channels_cannot_grant_cursor_access() {
    let (mut r, token, grant) = setup();
    accept(&mut r, token);
    for code in [
        VFS_REQUEST_READ_CHANNEL_RESET,
        VFS_REQUEST_READ_CHANNEL_CLOSE,
    ] {
        assert_eq!(
            send(&mut r, 99, code, [token, 0, 0, 0]).0,
            OS_RESPONSE_PERMISSION_DENIED
        );
    }
    let request = ServiceRequest {
        identifier: WORKER,
        arg0: token,
        arg2: 1,
        ..ServiceRequest::default()
    };
    assert_eq!(
        file_cursor::read_granted(request, &mut r).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    assert_eq!(
        file_cursor::seek_granted(request, &mut r).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    assert_eq!(
        file_io::handle_read_granted(request, &mut r).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    assert_eq!(r.handles[0].cursor, Some(19));
    assert_eq!(read(&mut r, token, grant, 0, 1, 0).1, 1);
}

#[test]
fn creating_another_channel_reaps_only_confirmed_dead_peers_and_keeps_unknown_state() {
    for dead in [WORKER, CONTROLLER] {
        let (mut r, token, grant) = setup();
        accept(&mut r, token);
        EFFECTS.with_borrow_mut(|e| {
            e.alive_by_pid.insert(dead, Ok(false));
        });
        assert_eq!(
            send(
                &mut r,
                WORKER + 1,
                VFS_REQUEST_READ_CHANNEL_OPEN,
                [CONTROLLER + 1, BYTES, 0, 0]
            )
            .0,
            OS_RESPONSE_OK
        );
        assert_eq!(
            read(&mut r, token, grant, 0, 1, 0).0,
            OS_RESPONSE_INVALID_DESCRIPTOR
        );
        EFFECTS.with_borrow(|e| assert_eq!(e.releases.len(), 1));
    }
    let (mut r, token, grant) = setup();
    accept(&mut r, token);
    EFFECTS.with_borrow_mut(|e| {
        e.alive_by_pid.insert(WORKER, Err(RequestError::Transport));
        e.alive_by_pid
            .insert(CONTROLLER, Err(RequestError::Transport));
    });
    assert_eq!(
        send(
            &mut r,
            WORKER + 1,
            VFS_REQUEST_READ_CHANNEL_OPEN,
            [CONTROLLER + 1, BYTES, 0, 0]
        )
        .0,
        OS_RESPONSE_OK
    );
    EFFECTS.with_borrow(|e| assert!(e.releases.is_empty()));
    EFFECTS.with_borrow_mut(|e| e.alive_by_pid.clear());
    assert_eq!(read(&mut r, token, grant, 0, 1, 0).1, 1);
}

#[test]
fn nonexistent_controller_or_failed_allocation_never_publishes_a_channel() {
    for mode in 0..3 {
        channel_effects::reset();
        let mut r = runtime(&[]);
        EFFECTS.with_borrow_mut(|e| match mode {
            0 => e.alive = Ok(false),
            1 => e.alive = Err(RequestError::Transport),
            _ => e.create_error = Some(RequestError::Transport),
        });
        assert_ne!(
            send(
                &mut r,
                WORKER,
                VFS_REQUEST_READ_CHANNEL_OPEN,
                [CONTROLLER, BYTES, 0, 0]
            )
            .0,
            OS_RESPONSE_OK
        );
        EFFECTS.with_borrow(|e| assert!(e.allocations.is_empty()));
        EFFECTS.with_borrow_mut(|e| {
            e.alive = Ok(true);
            e.create_error = None;
        });
        assert_eq!(
            send(
                &mut r,
                WORKER,
                VFS_REQUEST_READ_CHANNEL_OPEN,
                [CONTROLLER, BYTES, 0, 0]
            )
            .0,
            OS_RESPONSE_OK
        );
    }
}

#[test]
fn serial_exhaustion_is_fail_closed_and_never_reuses_a_token_or_allocates_a_window() {
    let (mut r, token, grant) = setup();
    accept(&mut r, token);
    r.read_channels.set_next_serial_for_test(Word::MAX);
    assert_eq!(
        send(
            &mut r,
            CONTROLLER,
            VFS_REQUEST_READ_CHANNEL_RESET,
            [token, 0, 0, 0]
        )
        .0,
        OS_RESPONSE_FATAL
    );
    assert_eq!(
        read(&mut r, token, grant, 0, 1, 0).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    assert_eq!(
        send(
            &mut r,
            WORKER + 1,
            VFS_REQUEST_READ_CHANNEL_OPEN,
            [CONTROLLER, BYTES, 0, 0]
        )
        .0,
        OS_RESPONSE_FATAL
    );
    EFFECTS.with_borrow(|e| assert_eq!(e.allocations.len(), 1));
    assert_eq!(
        send(
            &mut r,
            CONTROLLER,
            VFS_REQUEST_READ_CHANNEL_CLOSE,
            [token, 0, 0, 0]
        )
        .0,
        OS_RESPONSE_OK
    );
}

#[test]
fn positioned_provider_errors_and_oversized_replies_do_not_change_the_cursor() {
    for result in [Err(OS_RESPONSE_FATAL), Ok(9)] {
        let (mut r, token, grant) = setup();
        accept(&mut r, token);
        r.snapshot_result = Some(result);
        assert_eq!(read(&mut r, token, grant, 0, 8, 0).0, OS_RESPONSE_FATAL);
        assert_eq!(r.handles[0].cursor, Some(19));
        assert_eq!(r.snapshot_reads, 1);
    }
    let (mut r, token, grant) = setup();
    accept(&mut r, token);
    r.mapped_pages.0 = true;
    assert_eq!(read(&mut r, token, grant, 0, 8, 0), (OS_RESPONSE_OK, 8, 7));
    r.handles[0].mode = EXT2_S_IFSOCK;
    assert_eq!(
        read(&mut r, token, grant, 0, 8, 0).0,
        OS_RESPONSE_ILLEGAL_OPERATION
    );
    assert_eq!(r.snapshot_reads, 1);
}
