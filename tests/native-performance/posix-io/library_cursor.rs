//! Actual POSIX read/seek/dup/close/truncate with the provider cursor mocked.
use super::*;

#[test]
fn negotiated_read_stream_keeps_one_posix_position_and_leaves_pread_unchanged() {
    let (mut r, control, direct, _window, data) = setup();
    r.open_files[0].vfs_cursor = false;
    r.vfs_features |= vfs::VFS_FEATURE_READ_STREAM;
    assert_eq!(io::read(&mut r, 3, 4, 3, io::ReadAt::Cursor, false), (OS_RESPONSE_OK, 3, 0));
    assert_eq!(&control[4..7], &data[123..126]);
    assert_eq!(io::read(&mut r, 4, 10, 6, io::ReadAt::Cursor, true), (OS_RESPONSE_OK, 6, 0));
    assert_eq!(&direct[10..16], &data[126..132]);
    assert_eq!(io::read(&mut r, 3, 3, 4, io::ReadAt::Offset(77), true), (OS_RESPONSE_OK, 4, 0));
    assert_eq!(&direct[3..7], &data[77..81]);
    assert_eq!(r.open_files[0].offset, 132);
    BACKEND.with_borrow(|b| {
        assert_eq!(b.cursor_position, 7);
        assert_eq!(b.calls.iter().map(|c| c.code).collect::<Vec<_>>(), [
            vfs::VFS_REQUEST_READ_STREAM, vfs::VFS_REQUEST_READ_STREAM, vfs::VFS_REQUEST_READ_DELEGATED,
        ]);
    });
}

fn setup() -> (Runtime, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut r = runtime();
    let mut control = vec![0xa5; 65536];
    let mut direct = control.clone(); let mut vfs_window = control.clone();
    let data: Vec<_> = (0..200).map(|i| i as u8).collect();
    r.vfs_shm = vfs_window.as_mut_ptr() as Word; r.vfs_shm_size = vfs_window.len();
    r.session.shm_local = control.as_mut_ptr() as Word; r.session.shm_size = control.len();
    r.open_files[0].vfs_cursor = true;
    BACKEND.with(|b| {
        let mut b = b.borrow_mut(); b.cursor_position = 7; b.vfs_control_target = r.vfs_shm;
        b.read_payload = Some(ReadPayload { bytes: data.clone(), control: control.as_mut_ptr() as Word, direct: direct.as_mut_ptr() as Word });
    });
    (r, control, direct, vfs_window, data)
}

#[test]
fn proxy_and_direct_reads_and_both_dup_fds_observe_one_provider_position() {
    let (mut r, control, direct, _vfs, data) = setup();
    assert_eq!(io::read(&mut r, 3, 2, 5, io::ReadAt::Cursor, true), (OS_RESPONSE_OK, 5, 0));
    assert_eq!(&direct[2..7], &data[7..12]);
    // Interleave a peer's direct request, which POSIX must never overwrite.
    assert_eq!(vfs::vfs_read_cursor_granted(22, 71, 3, 8), Ok(3));
    assert_eq!(io::seek(&mut r, 4, 0, POSIX_SEEK_CUR), (OS_RESPONSE_OK, 15, 0));
    assert_eq!(io::seek(&mut r, 3, 21, POSIX_SEEK_SET), (OS_RESPONSE_OK, 21, 0));
    assert_eq!(io::read(&mut r, 4, 4, 3, io::ReadAt::Cursor, false), (OS_RESPONSE_OK, 3, 0));
    assert_eq!(&control[4..7], &data[21..24]);
    assert_eq!(io::read(&mut r, 3, 16, 4, io::ReadAt::Offset(2), true), (OS_RESPONSE_OK, 4, 0));
    assert_eq!(&direct[16..20], &data[2..6]);
    assert_eq!(r.open_files[0].offset, 123); // Inert legacy field, never a mirror.
    BACKEND.with(|b| {
        let b = b.borrow(); assert_eq!(b.cursor_position, 24);
        assert_eq!(b.calls.iter().map(|c| c.code).collect::<Vec<_>>(), [
            vfs::VFS_REQUEST_READ_CURSOR, vfs::VFS_REQUEST_READ_CURSOR_GRANTED,
            vfs::VFS_REQUEST_SEEK_CURSOR, vfs::VFS_REQUEST_SEEK_CURSOR,
            vfs::VFS_REQUEST_READ_CURSOR, vfs::VFS_REQUEST_READ_DELEGATED]);
    });
}

#[test]
fn dup_descriptors_share_the_cursor_across_distinct_output_buffers() {
    let (mut r, other, direct, _vfs, data) = setup();
    assert_eq!(io::read(&mut r, 3, 0, 5, io::ReadAt::Cursor, true).1, 5);
    assert_eq!(io::read(&mut r, 4, 1, 3, io::ReadAt::Cursor, false), (OS_RESPONSE_OK, 3, 0));
    assert_eq!(&other[1..4], &data[12..15]);
    assert_eq!(&direct[..5], &data[7..12]);
    assert_eq!(io::seek(&mut r, 3, 0, POSIX_SEEK_CUR), (OS_RESPONSE_OK, 15, 0));
    assert_eq!(fd::close(&mut r, 3).0, OS_RESPONSE_OK);
    assert_eq!(r.open_files[0].ref_count, 1);
    assert_eq!(io::read(&mut r, 4, 1, 3, io::ReadAt::Cursor, false).1, 3);
    assert_eq!(&other[1..4], &data[15..18]);
    assert!(other[..1].iter().chain(other[4..].iter()).all(|&b| b == 0xa5));
    assert_eq!(r.open_files[0].offset, 123);
}

#[test]
fn only_the_negotiated_readonly_description_rejects_content_writes_and_truncation() {
    let (mut r, _control, _direct, _vfs, _) = setup();
    for position in [None, Some(77)] {
        assert_eq!(io::write(&mut r, 3, 0, 4, position, true).0, OS_RESPONSE_ILLEGAL_OPERATION);
    }
    assert_eq!(truncate::ftruncate(&mut r, 3, 9).0, OS_RESPONSE_ILLEGAL_OPERATION);
    BACKEND.with(|b| assert!(b.borrow().calls.is_empty()));
    // Existing nonnegotiated native descriptions keep their old behavior.
    r.open_files[0].vfs_cursor = false;
    assert_eq!(io::write(&mut r, 3, 0, 4, None, true), (OS_RESPONSE_OK, 4, 0));
    assert_eq!(r.open_files[0].offset, 127);
}

#[test]
fn uncertain_provider_replies_do_not_replay_or_replace_the_provider_position() {
    let (mut r, _control, _direct, _vfs, _) = setup();
    BACKEND.with(|b| b.borrow_mut().cursor_committed_error = Some(RequestError::Transport));
    assert_eq!(io::read(&mut r, 3, 0, 4, io::ReadAt::Cursor, true), (OS_RESPONSE_FATAL, 0, 0));
    BACKEND.with(|b| { let b = b.borrow(); assert_eq!((b.cursor_position,b.calls.len()),(11,1)); });
    assert_eq!(r.open_files[0].offset, 123);
    BACKEND.with(|b| b.borrow_mut().cursor_committed_error = None);
    assert_eq!(io::seek(&mut r, 4, 0, POSIX_SEEK_CUR), (OS_RESPONSE_OK,11,0));
    assert_eq!(r.open_files[0].offset, 123);
}

#[test]
fn cursor_and_lock_flags_fit_in_the_compact_open_description() {
    assert_eq!(std::mem::size_of::<OpenFile>(), 5 * std::mem::size_of::<Word>());
}

#[test]
fn legacy_posix_seeks_apply_signed_offsets_without_wrapping_or_committing_errors() {
    let (mut r, _control, _direct, _vfs, _) = setup();
    r.open_files[0].vfs_cursor = false;
    assert_eq!(io::seek(&mut r, 3, (-23isize) as Word, POSIX_SEEK_CUR), (OS_RESPONSE_OK, 100, 0));
    assert_eq!(io::seek(&mut r, 4, (-1isize) as Word, POSIX_SEEK_SET).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(io::seek(&mut r, 4, (-101isize) as Word, POSIX_SEEK_CUR).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(r.open_files[0].offset, 100);
    let limit = isize::MAX as Word;
    assert_eq!(io::seek(&mut r, 3, limit, POSIX_SEEK_SET), (OS_RESPONSE_OK, limit, 0));
    assert_eq!(io::seek(&mut r, 4, 1, POSIX_SEEK_CUR).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(r.open_files[0].offset, limit);
}
