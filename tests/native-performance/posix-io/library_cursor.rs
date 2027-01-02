//! Actual POSIX read/seek/dup/close/truncate with the provider cursor mocked.
use super::*;

#[test]
fn negotiated_read_stream_keeps_one_posix_position_and_leaves_pread_unchanged() {
    let (mut r, control, direct, _window, data) = setup();
    r.open_files[0].vfs_cursor = false;
    r.vfs_features |= vfs::VFS_FEATURE_READ_STREAM;
    assert_eq!(io::read(&mut r, 3, 4, 3, io::ReadAt::Cursor, false), Ok((3, 0)));
    assert_eq!(&control[4..7], &data[123..126]);
    assert_eq!(io::read(&mut r, 4, 10, 6, io::ReadAt::Cursor, true), Ok((6, 0)));
    assert_eq!(&direct[10..16], &data[126..132]);
    assert_eq!(io::read(&mut r, 3, 3, 4, io::ReadAt::Offset(77), true), Ok((4, 0)));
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
    assert_eq!(io::read(&mut r, 3, 2, 5, io::ReadAt::Cursor, true), Ok((5, 0)));
    assert_eq!(&direct[2..7], &data[7..12]);
    // Interleave a peer's direct request, which POSIX must never overwrite.
    assert_eq!(vfs::vfs_read_cursor_granted(22, 71, 3, 8), Ok(3));
    assert_eq!(io::seek(&mut r, 4, 0, POSIX_SEEK_CUR), Ok(15));
    assert_eq!(io::seek(&mut r, 3, 21, POSIX_SEEK_SET), Ok(21));
    assert_eq!(io::read(&mut r, 4, 4, 3, io::ReadAt::Cursor, false), Ok((3, 0)));
    assert_eq!(&control[4..7], &data[21..24]);
    assert_eq!(io::read(&mut r, 3, 16, 4, io::ReadAt::Offset(2), true), Ok((4, 0)));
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
    assert_eq!(io::read(&mut r, 3, 0, 5, io::ReadAt::Cursor, true).unwrap().0, 5);
    assert_eq!(io::read(&mut r, 4, 1, 3, io::ReadAt::Cursor, false), Ok((3, 0)));
    assert_eq!(&other[1..4], &data[12..15]);
    assert_eq!(&direct[..5], &data[7..12]);
    assert_eq!(io::seek(&mut r, 3, 0, POSIX_SEEK_CUR), Ok(15));
    assert!(fd::close(&mut r, 3).is_ok());
    assert_eq!(r.open_files[0].ref_count, 1);
    assert_eq!(io::read(&mut r, 4, 1, 3, io::ReadAt::Cursor, false).unwrap().0, 3);
    assert_eq!(&other[1..4], &data[15..18]);
    assert!(other[..1].iter().chain(other[4..].iter()).all(|&b| b == 0xa5));
    assert_eq!(r.open_files[0].offset, 123);
}

#[test]
fn only_the_negotiated_readonly_description_rejects_content_writes_and_truncation() {
    let (mut r, _control, _direct, _vfs, _) = setup();
    for position in [None, Some(77)] {
        assert_eq!(io::write(&mut r, 3, 0, 4, position, true), Err(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION)));
    }
    assert_eq!(truncate::ftruncate(&mut r, 3, 9), Err(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION)));
    BACKEND.with(|b| assert!(b.borrow().calls.is_empty()));
    // Existing nonnegotiated native descriptions keep their old behavior.
    r.open_files[0].vfs_cursor = false;
    assert_eq!(io::write(&mut r, 3, 0, 4, None, true), Ok(4));
    assert_eq!(r.open_files[0].offset, 127);
}

#[test]
fn uncertain_provider_replies_do_not_replay_or_replace_the_provider_position() {
    let (mut r, _control, _direct, _vfs, _) = setup();
    BACKEND.with(|b| b.borrow_mut().cursor_committed_error = Some(RequestError::Transport));
    assert_eq!(io::read(&mut r, 3, 0, 4, io::ReadAt::Cursor, true), Err(RequestError::Transport));
    BACKEND.with(|b| { let b = b.borrow(); assert_eq!((b.cursor_position,b.calls.len()),(11,1)); });
    assert_eq!(r.open_files[0].offset, 123);
    BACKEND.with(|b| b.borrow_mut().cursor_committed_error = None);
    assert_eq!(io::seek(&mut r, 4, 0, POSIX_SEEK_CUR), Ok(11));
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
    assert_eq!(io::seek(&mut r, 3, (-23isize) as Word, POSIX_SEEK_CUR), Ok(100));
    assert_eq!(io::seek(&mut r, 4, (-1isize) as Word, POSIX_SEEK_SET), Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    assert_eq!(io::seek(&mut r, 4, (-101isize) as Word, POSIX_SEEK_CUR), Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    assert_eq!(r.open_files[0].offset, 100);
    let limit = isize::MAX as Word;
    assert_eq!(io::seek(&mut r, 3, limit, POSIX_SEEK_SET), Ok(limit));
    assert_eq!(io::seek(&mut r, 4, 1, POSIX_SEEK_CUR), Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)));
    assert_eq!(r.open_files[0].offset, limit);
}

#[test]
fn tracked_short_reads_share_private_bytes_without_replaying_the_provider_cursor() {
    use core::sync::atomic::{AtomicUsize, Ordering::Release};
    use io::ReadAt::{Cursor, Offset};
    let word = AtomicUsize::new(6);
    let (mut r, _control, mut direct, _vfs, data) = setup();
    r.open_files[0].vfs_cursor = false;
    r.vfs_features |= vfs::VFS_FEATURE_READ_STREAM;
    unsafe { r.read_window.attach(word.as_ptr() as Word, direct.as_mut_ptr() as Word, direct.len()); }
    BACKEND.with_borrow_mut(|b| b.read_revision = 6);
    let calls = || BACKEND.with_borrow(|b| b.calls.len());
    assert_eq!(io::read(&mut r, 3, 16, 32, Cursor, true), Ok((32, 0)));
    assert_eq!(&direct[16..48], &data[123..155]);
    direct.fill(0xaa);
    for i in 0..1024 {
        let offset = 123 + i % 25;
        assert_eq!(io::read(&mut r, 4, 0, 8, Offset(offset), true), Ok((8, 0)));
        assert_eq!(&direct[..8], &data[offset..offset+8]);
    }
    assert_eq!(r.open_files[0].offset, 155);
    assert_eq!(io::seek(&mut r, 4, 130, POSIX_SEEK_SET), Ok(130));
    assert_eq!(io::read(&mut r, 3, 24, 10, Cursor, true), Ok((10, 0)));
    assert_eq!(r.open_files[0].offset, 140);
    assert_eq!(&direct[24..34], &data[130..140]);
    assert_eq!(calls(), 1);
    // A partial overlap cannot satisfy the complete request.
    assert_eq!(io::read(&mut r, 3, 0, 8, Offset(150), true), Ok((8, 0)));
    assert_eq!(calls(), 2);
    // A mutation between the reply and the next lookup must force a miss.
    word.store(7, Release);
    BACKEND.with_borrow_mut(|b| {
        b.read_revision = 7;
        b.read_payload.as_mut().unwrap().bytes[150] = 42;
    });
    assert_eq!(io::read(&mut r, 4, 0, 8, Offset(150), true), Ok((8, 0)));
    assert_eq!(direct[0], 42);
    assert_eq!(calls(), 3);
    word.store(0, Release);
    BACKEND.with_borrow_mut(|b| b.read_revision = 0);
    for _ in 0..2 {
        assert_eq!(io::read(&mut r, 4, 0, 8, Offset(150), true), Ok((8, 0)));
    }
    assert_eq!(calls(), 5);
}

#[test]
fn reopening_requires_a_validated_inode_even_if_the_description_slot_is_reused() {
    use core::sync::atomic::{AtomicUsize, Ordering::Release};
    let words = [AtomicUsize::new(2), AtomicUsize::new(17)];
    let (mut r, _control, mut direct, _vfs, _) = setup();
    r.open_files[0].vfs_cursor = false;
    unsafe {
        r.metadata.track(words[0].as_ptr() as Word);
        r.read_window.attach(r.metadata.read_word().unwrap(), direct.as_mut_ptr() as Word, direct.len());
    }
    let seed = |r: &Runtime, inode: u32| {
        r.metadata.put(2, 0, STAT_ATTRIBUTES, ((inode as Word, 200, POSIX_FILE_TYPE_REGULAR, 0, 0),
            vfs::StatAttributes { inode, block_size: 4096, ..Default::default() }));
    };
    let reads = || BACKEND.with_borrow(|b|
        b.calls.iter().filter(|c| c.code == vfs::VFS_REQUEST_READ_DELEGATED).count());
    BACKEND.with_borrow_mut(|b| b.read_revision = 17);
    seed(&r, 7);
    assert_eq!(io::read(&mut r, 3, 4, 8, io::ReadAt::Offset(0), true), Ok((8, 0)));
    fd::close(&mut r, 3).unwrap();
    fd::close(&mut r, 4).unwrap();
    for (inode, expected) in [(7, 1), (9, 2), (0, 3), (7, 4)] {
        let opened = fd::alloc_open_file_and_fd(&mut r, FdKind::Regular, 9, 0).unwrap();
        assert_eq!(fd::description(&r, opened), Ok(0));
        if inode != 0 { seed(&r, inode); }
        if expected == 4 { words[0].store(3, Release); }
        assert_eq!(io::read(&mut r, opened, 4, 8, io::ReadAt::Cursor, true), Ok((8, 0)));
        assert_eq!(reads(), expected);
        fd::close(&mut r, opened).unwrap();
    }
}

#[test]
fn short_eof_and_stale_replies_never_authorize_bytes_outside_the_read() {
    use core::sync::atomic::AtomicUsize;
    let word = AtomicUsize::new(12);
    let (mut r, _control, mut direct, _vfs, _) = setup();
    r.open_files[0].vfs_cursor = false;
    unsafe { r.read_window.attach(word.as_ptr() as Word, direct.as_mut_ptr() as Word, direct.len()); }
    assert!(!r.read_window.accepts(Word::MAX, 2));
    assert!(!r.read_window.accepts(0, 4097));
    let read = |r: &mut Runtime, len| io::read(r, 3, 0, len, io::ReadAt::Offset(197), true);
    BACKEND.with_borrow_mut(|b| b.read_revision = 11);
    assert_eq!(read(&mut r, 13), Ok((3, 0)));
    BACKEND.with_borrow_mut(|b| b.read_revision = 12);
    assert_eq!(read(&mut r, 2), Ok((2, 0)));
    assert_eq!(read(&mut r, 13), Ok((3, 0)));
    assert_eq!(read(&mut r, 3), Ok((3, 0)));
    assert_eq!(BACKEND.with_borrow(|b| b.calls.len()), 3);
}

#[test]
fn sequential_misses_do_not_displace_the_saved_header() {
    let revision = core::sync::atomic::AtomicUsize::new(88);
    let (mut r, _control, mut direct, _vfs, data) = setup();
    r.open_files[0].vfs_cursor = false;
    r.open_files[0].offset = 0;
    r.vfs_features |= vfs::VFS_FEATURE_READ_STREAM;
    unsafe { r.read_window.attach(revision.as_ptr() as Word, direct.as_mut_ptr() as Word, direct.len()); }
    BACKEND.with_borrow_mut(|b| b.read_revision = 88);
    for offset in (0..192).step_by(16) {
        assert_eq!(io::read(&mut r, 3, 0, 16, io::ReadAt::Cursor, true), Ok((16, 0)));
        assert_eq!(&direct[..16], &data[offset..offset+16]);
    }
    assert_eq!(io::read(&mut r, 4, 0, 16, io::ReadAt::Offset(0), true), Ok((16, 0)));
    assert_eq!(&direct[..16], &data[..16]);
    assert_eq!(BACKEND.with_borrow(|b| b.calls.len()), 12);
    assert_eq!(r.open_files[0].offset, 192);
}

#[test]
fn adjacent_short_reads_use_bounded_control_io_without_overwriting_the_output_tail() {
    use core::sync::atomic::{AtomicUsize, Ordering::Release};
    for positioned in [false, true] {
        let word = AtomicUsize::new(101);
        let (mut r, _control, mut direct, _vfs, _) = setup();
        let mut content: Vec<u8> = (0..24000).map(|i| (i % 241) as u8).collect();
        r.open_files[0].vfs_cursor = false;
        r.open_files[0].offset = 0;
        r.vfs_features |= vfs::VFS_FEATURE_READ_STREAM;
        unsafe { r.read_window.attach(word.as_ptr() as Word, direct.as_mut_ptr() as Word, direct.len()); }
        BACKEND.with_borrow_mut(|b| {
            b.read_revision = 101;
            b.read_payload.as_mut().unwrap().bytes.clone_from(&content);
        });
        for n in 0..5 {
            let pos = if positioned { io::ReadAt::Offset(n * 4096) } else { io::ReadAt::Cursor };
            direct.fill(0xac);
            assert_eq!(io::read(&mut r, 4, 5, 4096, pos, true), Ok((4096, 0)));
            assert_eq!(&direct[5..4101], &content[n * 4096..(n + 1) * 4096]);
            assert_eq!(&direct[..5], &[0xac; 5]);
            assert!(direct[4101..].iter().all(|&v| v == 0xac));
        }
        assert_eq!(r.open_files[0].offset, if positioned { 0 } else { 20480 });
        BACKEND.with_borrow(|b| {
            assert_eq!(b.calls.len(), 2);
            assert_eq!(b.calls[0].len, 4096);
            assert_eq!(b.calls[1], Call {
                code: if positioned { vfs::VFS_REQUEST_READ } else { vfs::VFS_REQUEST_READ_STREAM },
                offset: 4096, len: 16384, handle: 9, delegate: 0, buffer: VFS_IO_OFFSET,
            });
        });
        assert_eq!(io::read(&mut r, 3, 10, 4096, io::ReadAt::Offset(20480), true), Ok((3520, 0)));
        assert_eq!(&direct[10..3530], &content[20480..]);
        assert_eq!(io::read(&mut r, 3, 0, 12, io::ReadAt::Offset(0), true), Ok((12, 0)));
        assert_eq!(BACKEND.with_borrow(|b| b.calls.len()), 3);
        // A new read revision must invalidate both the header and tail.
        word.store(102, Release);
        content.fill(0x55);
        BACKEND.with_borrow_mut(|b| {
            b.read_revision = 102;
            b.read_payload.as_mut().unwrap().bytes = content;
        });
        for offset in [8192, 0] {
            assert_eq!(io::read(&mut r, 3, 0, 20, io::ReadAt::Offset(offset), true), Ok((20, 0)));
            assert_eq!(&direct[..20], &[0x55; 20]);
        }
    }
}

#[test]
fn speculative_failure_retries_the_exact_range_without_advancing_twice() {
    let word = core::sync::atomic::AtomicUsize::new(6);
    let (mut r, _control, mut direct, _vfs, _) = setup();
    r.open_files[0].vfs_cursor = false;
    r.open_files[0].offset = 0;
    r.vfs_features |= vfs::VFS_FEATURE_READ_STREAM;
    unsafe { r.read_window.attach(word.as_ptr() as Word, direct.as_mut_ptr() as Word, direct.len()); }
    BACKEND.with_borrow_mut(|b| {
        b.read_revision = 6;
        b.read_payload.as_mut().unwrap().bytes = vec![0xf2; 1024];
        b.read_results.extend([Ok(512), Err(RequestError::Status(OS_RESPONSE_FATAL)), Ok(512)]);
    });
    for _ in 0..2 {
        direct.fill(0x55);
        assert_eq!(io::read(&mut r, 3, 7, 512, io::ReadAt::Cursor, true), Ok((512, 0)));
        assert_eq!(&direct[7..519], &[0xf2; 512]);
    }
    assert_eq!(r.open_files[0].offset, 1024);
    BACKEND.with_borrow(|b| assert_eq!(b.calls.iter().map(|c| (c.offset, c.len)).collect::<Vec<_>>(),
        [(0, 512), (512, 4096), (512, 512)]));
}

#[test]
fn writes_during_and_after_a_read_ahead_revoke_the_entire_tail() {
    use core::sync::atomic::{AtomicUsize, Ordering::Release};
    for intervening_write in [false, true] {
        let word = AtomicUsize::new(42);
        let (mut r, _control, mut direct, _vfs, _) = setup();
        r.open_files[0].vfs_cursor = false;
        r.open_files[0].offset = 0;
        r.vfs_features |= vfs::VFS_FEATURE_READ_STREAM;
        unsafe { r.read_window.attach(word.as_ptr() as Word, direct.as_mut_ptr() as Word, direct.len()); }
        BACKEND.with_borrow_mut(|b| {
            b.read_revision = 42;
            b.read_payload.as_mut().unwrap().bytes = vec![17; 8192];
        });
        let read = |r: &mut Runtime| io::read(r, 3, 0, 1024, io::ReadAt::Cursor, true);
        assert_eq!(read(&mut r), Ok((1024, 0)));
        // A writable mapping established during the larger read can
        // produce valid data without a reusable revision.
        if intervening_write { BACKEND.with_borrow_mut(|b| b.read_revision = 0); }
        assert_eq!(read(&mut r), Ok((1024, 0)));
        assert_eq!(direct[0], 17);
        if !intervening_write { word.store(43, Release); }
        BACKEND.with_borrow_mut(|b| {
            if !intervening_write { b.read_revision = 43; }
            b.read_payload.as_mut().unwrap().bytes[2048] = 105;
        });
        assert_eq!(read(&mut r), Ok((1024, 0)));
        assert_eq!(direct[0], 105);
        assert_eq!(r.open_files[0].offset, 3072);
        assert_eq!(BACKEND.with_borrow(|b| b.calls.len()), 3);
    }
}
