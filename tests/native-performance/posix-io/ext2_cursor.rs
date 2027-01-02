use super::*;

fn fixture() -> (Ext2Runtime, Vec<u8>, Vec<u8>, Word) {
    let mut control = vec![0xa5; 128];
    let mut direct = control.clone();
    let mut r = runtime(&[]);
    r.delegated_sessions[0].shm_local = direct.as_mut_ptr() as Word;
    r.delegated_sessions[0].shm_size = direct.len();
    r.session = Some(ClientSession { active: true, pid: 10,
        shm_local: control.as_mut_ptr() as Word, shm_size: control.len() });
    r.snapshot_bytes = Some((0..40).collect());
    r.handles[0].size = 40;
    r.handles[0].cursor = Some(0);
    let token = read_grants::issue(&mut r, 0, 10, 1);
    assert_ne!(token, 0);
    (r, control, direct, token)
}

fn peer(token: Word, len: Word, output: Word) -> ServiceRequest {
    ServiceRequest { identifier: 16, arg0: token, arg2: len, arg3: output, ..ServiceRequest::default() }
}
fn owner(len: Word, output: Word) -> ServiceRequest {
    ServiceRequest { identifier: 10, arg0: 0, arg2: len, arg3: output, ..ServiceRequest::default() }
}
fn seek(token: Word, offset: Word, whence: Word) -> ServiceRequest {
    ServiceRequest { identifier: 16, arg0: token, arg1: offset, arg2: whence, ..ServiceRequest::default() }
}

#[test]
fn owner_supplied_positions_train_only_contiguous_full_reads_without_moving_a_cursor() {
    let (mut r, control, direct, _token) = fixture();
    let stream = |offset, output| ServiceRequest {
        code: vfs::VFS_REQUEST_READ_STREAM, arg1: offset, ..owner(4, output)
    };
    assert_eq!(file_cursor::read_owned(stream(0, 0), &mut r).0, OS_RESPONSE_ILLEGAL_OPERATION);
    r.handles[0].cursor = None;
    let mut wrong_owner = stream(0, 0);
    wrong_owner.identifier = 11;
    assert_eq!(file_cursor::read_owned(wrong_owner, &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    assert_eq!(file_cursor::read_owned(stream(3, 0), &mut r), (OS_RESPONSE_OK, 4, 0));
    assert_eq!(&control[..4], &[3, 4, 5, 6]);
    assert_eq!(r.last_read_window, 4);
    let delegate = (1 << vfs::VFS_DELEGATE_ID_SHIFT) | 10;
    assert_eq!(file_cursor::read_owned(stream(7, delegate), &mut r), (OS_RESPONSE_OK, 4, 0));
    assert_eq!(&direct[10..14], &[7, 8, 9, 10]);
    assert_eq!(r.last_read_window, 8);
    assert_eq!(file_cursor::read_owned(stream(11, 126), &mut r).0, OS_RESPONSE_INVALID_ARGUMENT);
    r.error = Some(OS_RESPONSE_FATAL);
    assert_eq!(file_cursor::read_owned(stream(11, 0), &mut r).0, OS_RESPONSE_FATAL);
    r.error = None;
    assert_eq!(r.handles[0].stream_end, 11);
    assert_eq!(r.handles[0].cursor, None);
    assert_eq!(file_io::handle_read(owner(4, 0), &mut r).0, OS_RESPONSE_OK);
    assert_eq!(r.last_read_window, 0);
    assert_eq!(file_cursor::read_owned(stream(11, 0), &mut r).1, 4);
    assert_eq!(r.last_read_window, 16);
    assert_eq!(file_cursor::read_owned(stream(38, 0), &mut r).1, 2);
    assert_eq!(r.last_read_window, 4);
    assert_eq!(r.handles[0].sequential_reads, 0);
    assert_eq!(r.handles[0].cursor, None);
}

#[test]
fn owner_control_peer_and_owner_delegated_reads_share_one_position_and_exact_buffers() {
    let (mut r, control, direct, token) = fixture();
    assert_eq!(file_cursor::read_owned(owner(3, 4), &mut r), (OS_RESPONSE_OK, 3, 3));
    assert_eq!(&control[4..7], &[0, 1, 2]);
    assert!(direct.iter().all(|&b| b == 0xa5));
    assert_eq!(file_cursor::read_granted(peer(token, 5, 6), &mut r), (OS_RESPONSE_OK, 5, 8));
    assert_eq!(&direct[6..11], &[3, 4, 5, 6, 7]);
    let destination = (1 << vfs::VFS_DELEGATE_ID_SHIFT) | 80;
    assert_eq!(file_cursor::read_owned(owner(2, destination), &mut r), (OS_RESPONSE_OK, 2, 10));
    assert_eq!(&direct[80..82], &[8, 9]);
    assert_eq!(&control[..4], &[0xa5; 4]);
    assert!(control[7..].iter().all(|&b| b == 0xa5));
    assert_eq!(r.handles[0].cursor, Some(10));
    assert_eq!(r.snapshot_reads, 3);
}

#[test]
fn independent_opens_of_the_same_inode_never_share_their_cursors_or_tokens() {
    let (mut r, _control, direct, first) = fixture();
    r.handles[1] = FileHandle { read_grant: read_grants::Grant::EMPTY, ..r.handles[0] };
    let second = read_grants::issue(&mut r, 1, 10, 1);
    assert_ne!(first, second);
    assert_eq!(file_cursor::read_granted(peer(first, 3, 0), &mut r).1, 3);
    assert_eq!(file_cursor::read_granted(peer(second, 5, 8), &mut r).1, 5);
    assert_eq!(&direct[8..13], &[0, 1, 2, 3, 4]);
    assert_eq!((r.handles[0].cursor, r.handles[1].cursor), (Some(3), Some(5)));
    assert_eq!(file_cursor::seek_granted(seek(first, 19, 0), &mut r).1, 19);
    assert_eq!(file_cursor::read_granted(peer(second, 1, 0), &mut r).1, 1);
    assert_eq!(direct[0], 5);
    assert_eq!((r.handles[0].cursor, r.handles[1].cursor), (Some(19), Some(6)));
}

#[test]
fn owner_and_peer_seek_share_the_cursor_while_positioned_and_versioned_reads_do_not_mutate_it() {
    let (mut r, _control, direct, token) = fixture();
    assert_eq!(file_cursor::seek_granted(seek(token, 11, vfs::VFS_CURSOR_SEEK_SET), &mut r), (OS_RESPONSE_OK, 11, 0));
    let request = ServiceRequest { identifier: 10, arg0: 0, arg1: 2, arg2: vfs::VFS_CURSOR_SEEK_CUR, ..ServiceRequest::default() };
    assert_eq!(file_cursor::seek_owned(request, &mut r), (OS_RESPONSE_OK, 13, 0));
    assert_eq!(file_cursor::read_granted(peer(token, 2, 0), &mut r), (OS_RESPONSE_OK, 2, 15));
    assert_eq!(&direct[..2], &[13, 14]);
    let mut positioned = peer(token, 3, 5); positioned.arg1 = 1;
    assert_eq!(file_io::handle_read_granted(positioned, &mut r), (OS_RESPONSE_OK, 3, 0));
    assert_eq!(&direct[5..8], &[1, 2, 3]);
    let file = r.handles[0];
    let identity = file_io::versioned_file_identity(&mut r, file);
    let mut versioned = peer(token, 40, 64); versioned.arg1 = identity;
    assert_eq!(file_io::handle_read_versioned_granted(versioned, &mut r), (OS_RESPONSE_OK, 40, identity));
    assert_eq!(&direct[64..104], &(0..40).collect::<Vec<_>>());
    assert_eq!(r.handles[0].cursor, Some(15));
    // SEEK_END observes the same current handle size as FSTAT.
    r.handles[0].size = 47;
    assert_eq!(file_cursor::seek_granted(seek(token, 0, vfs::VFS_CURSOR_SEEK_END), &mut r), (OS_RESPONSE_OK, 47, 0));
}

#[test]
fn cursor_mutation_requires_the_live_owner_or_exact_peer_delegate_and_serial() {
    let (mut r, _control, direct, token) = fixture();
    for caller in [0, 10, 17] {
        let mut request = peer(token, 3, 0); request.identifier = caller;
        assert_eq!(file_cursor::read_granted(request, &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
        request.arg2 = vfs::VFS_CURSOR_SEEK_SET; request.arg1 = 9;
        assert_eq!(file_cursor::seek_granted(request, &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    }
    for bad in [0, token ^ 64, Word::MAX] {
        assert_eq!(file_cursor::read_granted(peer(bad, 3, 0), &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    }
    let mut wrong_owner = owner(3, 0); wrong_owner.identifier = 16;
    assert_eq!(file_cursor::read_owned(wrong_owner, &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    r.delegated_sessions[0].active = false;
    assert_eq!(file_cursor::read_granted(peer(token, 3, 0), &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    assert_eq!(file_cursor::seek_granted(seek(token, 9, 0), &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    assert_eq!(r.handles[0].cursor, Some(0));
    assert_eq!(r.snapshot_reads, 0);
    assert!(direct.iter().all(|&b| b == 0xa5));
}

#[test]
fn a_positioned_only_grant_never_acquires_cursor_authority_from_the_new_opcode() {
    let (mut r, _control, direct, token) = fixture();
    r.handles[0].cursor = None;
    assert_eq!(file_cursor::read_granted(peer(token, 3, 0), &mut r).0, OS_RESPONSE_ILLEGAL_OPERATION);
    assert_eq!(file_cursor::seek_granted(seek(token, 9, 0), &mut r).0, OS_RESPONSE_ILLEGAL_OPERATION);
    assert_eq!(file_cursor::read_owned(owner(3, 0), &mut r).0, OS_RESPONSE_ILLEGAL_OPERATION);
    let mut positioned = peer(token, 3, 0); positioned.arg1 = 4;
    assert_eq!(file_io::handle_read_granted(positioned, &mut r), (OS_RESPONSE_OK, 3, 0));
    assert_eq!(&direct[..3], &[4, 5, 6]);
    assert_eq!(r.handles[0].cursor, None);
}

#[test]
fn invalid_ranges_reserved_offsets_and_types_are_rejected_before_read_or_cursor_commit() {
    let (mut r, _control, direct, token) = fixture();
    for (bytes, output) in [(1, 128), (2, Word::MAX), (0, Word::MAX)] {
        assert_eq!(file_cursor::read_granted(peer(token, bytes, output), &mut r).0, OS_RESPONSE_INVALID_ARGUMENT);
    }
    let mut request = peer(token, 3, 0); request.arg1 = 1;
    assert_eq!(file_cursor::read_granted(request, &mut r).0, OS_RESPONSE_INVALID_ARGUMENT);
    r.handles[0].mode = EXT2_S_IFDIR;
    assert_eq!(file_cursor::read_granted(peer(token, 3, 0), &mut r).0, OS_RESPONSE_ILLEGAL_OPERATION);
    assert_eq!(file_cursor::seek_granted(seek(token, 9, 0), &mut r).0, OS_RESPONSE_ILLEGAL_OPERATION);
    assert_eq!(r.handles[0].cursor, Some(0));
    assert_eq!((r.inode_reads, r.snapshot_reads), (0, 0));
    assert!(direct.iter().all(|&b| b == 0xa5));
}

#[test]
fn storage_failure_does_not_advance_and_a_retry_starts_at_the_same_provider_position() {
    let (mut r, _control, direct, token) = fixture();
    r.error = Some(OS_RESPONSE_FATAL);
    assert_eq!(file_cursor::read_granted(peer(token, 3, 0), &mut r).0, OS_RESPONSE_FATAL);
    assert_eq!(r.handles[0].cursor, Some(0));
    assert!(direct.iter().all(|&b| b == 0xa5));
    r.error = None;
    assert_eq!(file_cursor::read_granted(peer(token, 3, 0), &mut r), (OS_RESPONSE_OK, 3, 3));
    assert_eq!(&direct[..3], &[0, 1, 2]);
}

#[test]
fn negative_relative_seeks_read_the_actual_tail_without_changing_file_bytes() {
    let (mut r, _control, direct, token) = fixture();
    assert_eq!(file_cursor::seek_granted(seek(token, (-5isize) as Word, vfs::VFS_CURSOR_SEEK_END), &mut r), (OS_RESPONSE_OK, 35, 0));
    assert_eq!(file_cursor::read_granted(peer(token, 3, 0), &mut r), (OS_RESPONSE_OK, 3, 38));
    assert_eq!(&direct[..3], &[35, 36, 37]);
    assert_eq!(file_cursor::seek_granted(seek(token, (-7isize) as Word, vfs::VFS_CURSOR_SEEK_CUR), &mut r), (OS_RESPONSE_OK, 31, 0));
    assert_eq!(file_cursor::read_granted(peer(token, 3, 0), &mut r), (OS_RESPONSE_OK, 3, 34));
    assert_eq!(&direct[..3], &[31, 32, 33]);
    let mut owner = owner(0, 0);
    owner.arg1 = (-4isize) as Word;
    owner.arg2 = vfs::VFS_CURSOR_SEEK_CUR;
    assert_eq!(file_cursor::seek_owned(owner, &mut r), (OS_RESPONSE_OK, 30, 0));
}

#[test]
fn invalid_signed_seeks_preserve_the_cursor_and_eof_never_wraps_or_reads_storage() {
    let (mut r, _control, _direct, token) = fixture();
    for (offset, whence) in [(Word::MAX, 0), (Word::MAX, 1), ((-41isize) as Word, 2), (isize::MIN as Word, 2)] {
        assert_eq!(file_cursor::seek_granted(seek(token, offset, whence), &mut r).0, OS_RESPONSE_INVALID_ARGUMENT);
        assert_eq!(r.handles[0].cursor, Some(0));
    }
    let limit = isize::MAX as Word;
    assert_eq!(file_cursor::seek_granted(seek(token, limit, 0), &mut r), (OS_RESPONSE_OK, limit, 0));
    assert_eq!(file_cursor::seek_granted(seek(token, 1, 1), &mut r).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(file_cursor::read_granted(peer(token, 3, 0), &mut r), (OS_RESPONSE_OK, 0, limit));
    assert_eq!(file_cursor::read_granted(peer(token, 0, Word::MAX), &mut r).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(file_cursor::seek_granted(seek(token, 9, 3), &mut r).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(r.handles[0].cursor, Some(limit));
    assert_eq!(r.snapshot_reads, 0);
}

#[test]
fn frozen_close_revokes_cursor_tokens_and_reopening_a_slot_uses_an_independent_position() {
    let (mut r, _control, direct, token) = fixture();
    assert_eq!(file_cursor::read_granted(peer(token, 3, 0), &mut r).1, 3);
    r.frozen_by = Some(10);
    assert_eq!(file_io::handle_close(owner(0, 0), &mut r).0, OS_RESPONSE_OK);
    assert!(r.handles[0].close_pending);
    assert_eq!(file_cursor::read_granted(peer(token, 3, 0), &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    assert_eq!(file_cursor::seek_granted(seek(token, 0, 0), &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    r.frozen_by = None;
    r.handles[0] = FileHandle { active: true, owner_pid: 10, inode: 7, size: 40,
        mode: EXT2_S_IFREG, cursor: Some(0), ..FileHandle::EMPTY };
    let fresh = read_grants::issue(&mut r, 0, 10, 1);
    assert_ne!(fresh, token);
    assert_eq!(file_cursor::read_granted(peer(token, 3, 0), &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    assert_eq!(file_cursor::read_granted(peer(fresh, 3, 0), &mut r), (OS_RESPONSE_OK, 3, 3));
    assert_eq!(&direct[..3], &[0, 1, 2]);
}

#[test]
fn sequential_window_follows_the_shared_cursor_and_resets_on_position_change() {
    let (mut r, _owner, _direct, token) = fixture();
    assert_eq!(file_cursor::read_owned(owner(2, 0), &mut r).1, 2);
    assert_eq!(r.last_read_window, 2);
    assert_eq!(file_cursor::read_granted(peer(token, 2, 0), &mut r).1, 2);
    assert_eq!(r.last_read_window, 4);
    assert_eq!(file_cursor::seek_granted(seek(token, 0, vfs::VFS_CURSOR_SEEK_CUR), &mut r).1, 4);
    r.error = Some(OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(file_cursor::read_granted(peer(token, 2, 0), &mut r).0, OS_RESPONSE_INVALID_ARGUMENT);
    r.error = None;
    assert_eq!(r.handles[0].cursor, Some(4));
    for expected in [8, 16, 32, 64, 128, 128] {
        assert_eq!(file_cursor::read_owned(owner(2, 0), &mut r).1, 2);
        assert_eq!(r.last_read_window, expected);
    }
    assert_eq!(file_cursor::seek_granted(seek(token, 37, vfs::VFS_CURSOR_SEEK_SET), &mut r).1, 37);
    assert_eq!(file_cursor::read_owned(owner(2, 0), &mut r).1, 2);
    assert_eq!(r.last_read_window, 2);
    assert_eq!(file_cursor::read_owned(owner(2, 0), &mut r).1, 1);
    assert_eq!(r.handles[0].sequential_reads, 0);
}

#[test]
fn long_cursor_streams_use_large_hints_without_advancing_past_demand() {
    for (chunk, maximum) in [(4096, 256 * 1024), (65536, 4 * 1024 * 1024)] {
        let (mut r, mut owner_buf, _direct, token) = fixture();
        owner_buf.resize(chunk, 0);
        let session = r.session.as_mut().unwrap();
        session.shm_local = owner_buf.as_mut_ptr() as Word;
        session.shm_size = chunk;
        r.snapshot_bytes = Some(vec![0x5a; chunk * 10]);
        r.handles[0].size = (chunk * 10) as u32;
        for index in 0..9 {
            assert_eq!(file_cursor::read_owned(owner(chunk, 0), &mut r),
                (OS_RESPONSE_OK, chunk, (index + 1) * chunk));
            assert_eq!(r.last_read_window, (chunk << index).min(maximum));
        }
        assert_eq!(file_cursor::seek_granted(seek(token, 0, vfs::VFS_CURSOR_SEEK_SET), &mut r).1, 0);
        assert_eq!(file_cursor::read_owned(owner(chunk, 0), &mut r).1, chunk);
        assert_eq!(r.last_read_window, chunk);
    }
}

#[test]
fn lent_cursor_tracks_one_position_and_revocation_rejects_stale_tokens() {
    let (mut r, control, direct, existing) = fixture();
    let lend = ServiceRequest { identifier: 10, arg0: 0, arg1: 16, arg2: 4, ..ServiceRequest::default() };
    let reclaim = |token| ServiceRequest { identifier: 10, arg0: 0, arg1: token, ..ServiceRequest::default() };
    assert_eq!(read_grants::lend(lend, &mut r).0, OS_RESPONSE_ILLEGAL_OPERATION);
    assert_eq!(read_grants::reclaim(reclaim(existing), &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    r.handles[0].read_grant = read_grants::Grant::EMPTY;
    r.handles[0].cursor = None;
    for bad in [
        ServiceRequest { identifier: 12, ..lend },
        ServiceRequest { arg1: 10, ..lend },
        ServiceRequest { arg1: 0, ..lend },
        ServiceRequest { arg2: Word::MAX, ..lend },
    ] {
        assert_ne!(read_grants::lend(bad, &mut r).0, OS_RESPONSE_OK);
        assert_eq!(r.handles[0].cursor, None);
    }
    let (status, token, _) = read_grants::lend(lend, &mut r);
    assert_eq!(status, OS_RESPONSE_OK);
    assert_ne!(token, 0);
    assert_eq!(read_grants::lend(lend, &mut r).0, OS_RESPONSE_ILLEGAL_OPERATION);
    assert_eq!(file_cursor::read_granted(peer(token, 2, 0), &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    assert_eq!(file_cursor::read_owned(owner(3, 1), &mut r), (OS_RESPONSE_OK, 3, 7));
    assert_eq!(&control[1..4], &[4, 5, 6]);
    r.session.as_mut().unwrap().pid = 16;
    assert_eq!(file_cursor::read_granted(peer(token, 2, 5), &mut r), (OS_RESPONSE_OK, 2, 9));
    assert_eq!(&control[5..7], &[7, 8]);
    assert!(direct.iter().all(|&b| b == 0xa5));
    assert!(read_grants::resolve(&r, 10, token).is_none());
    assert_eq!(read_grants::reclaim(ServiceRequest { identifier: 16, ..reclaim(token) }, &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    assert_eq!(read_grants::reclaim(reclaim(token), &mut r), (OS_RESPONSE_OK, 9, 0));
    assert_eq!(r.handles[0].cursor, None);
    assert_eq!(file_cursor::read_granted(peer(token, 2, 0), &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    let (status, next, _) = read_grants::lend(lend, &mut r);
    assert_eq!(status, OS_RESPONSE_OK);
    assert_ne!(token, next);
    assert_eq!(read_grants::reclaim(reclaim(token), &mut r).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    assert!(read_grants::resolve(&r, 16, next).is_some());
}

#[test]
fn tracked_reads_offer_a_revision_only_for_stable_owner_data() {
    use std::sync::atomic::{AtomicUsize, Ordering::Acquire};
    let revision = AtomicUsize::new(0);
    let (mut r, _control, direct, _) = fixture();
    r.handles[0].cursor = None;
    unsafe { r.file_versions.replace_reader(0, 10, revision.as_ptr() as usize); }
    let out = (1 << vfs::VFS_DELEGATE_ID_SHIFT) | 4;
    let stream = ServiceRequest { code: vfs::VFS_REQUEST_READ_STREAM, ..owner(4, out) };
    let read = ServiceRequest { code: vfs::VFS_REQUEST_READ_DELEGATED, ..stream };
    let (status, n, ticket) = file_cursor::read_owned(stream, &mut r);
    assert_eq!((status, n), (OS_RESPONSE_OK, 4));
    assert_eq!(&direct[4..8], &[0, 1, 2, 3]);
    assert_ne!(ticket, 0);
    assert_eq!(revision.load(Acquire), ticket);
    assert_eq!(file_io::handle_read_delegated(read, &mut r), (OS_RESPONSE_OK, 4, ticket));
    r.file_versions.invalidate(7);
    assert_eq!(revision.load(Acquire), 0);
    r.mapped_pages.0 = true;
    assert_eq!(file_cursor::read_owned(stream, &mut r), (OS_RESPONSE_OK, 4, 0));
    assert_eq!(file_io::handle_read_delegated(read, &mut r), (OS_RESPONSE_OK, 4, 0));
    r.mapped_pages.0 = false;
    let renewed = file_io::handle_read_delegated(read, &mut r).2;
    assert_ne!(renewed, ticket);
    assert_ne!(renewed, 0);
    unsafe { r.file_versions.replace_reader(0, 10, 0); }
    assert_eq!(revision.load(Acquire), 0);
    assert_eq!(file_cursor::read_owned(stream, &mut r), (OS_RESPONSE_OK, 4, 0));
}
