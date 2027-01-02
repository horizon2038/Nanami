//! Exercise the local queue against a fake VFS peer. Only VFS owns a
//! completion page and receives IPC. The guest controller drives Posix directly.
use super::*;
use core::sync::atomic::Ordering::{Relaxed, Release};
use FileOp::*;
use FileResult::{Complete, Error, Unfenced};

const SUFFIX: Word = 4096;
const HANDLE: Word = 9;
const OTHER: Word = 10;
const TICKET: Word = 100;

#[repr(C, align(4096))]
struct Page<T>(T);

#[derive(Default)]
struct Peer {
    completion: Word,
    reads: Vec<(Word, Word, Word)>,
    probes: usize,
    fail_probe: bool,
    async_sync: bool,
    sync_handles: Vec<Word>,
    lose_submit_reply: bool,
    sync_result: Option<(Word, Word)>,
}

thread_local! {
    static PEER: RefCell<Peer> = RefCell::new(Peer::default());
}

pub(crate) fn wire(
    port: Word,
    code: Word,
    args: [Word; 4],
    words: Word,
) -> Result<(Word, Word, Word), RequestError> {
    assert_eq!(port, 23);
    PEER.with_borrow_mut(|peer| match code {
        vfs::VFS_REQUEST_FILE_SYNC_NOTIFY => {
            assert_eq!((args, words), ([PROCESS_SLOT_NOTIFICATION, 0, 0, 0], 2));
            Ok((if peer.async_sync { OS_RESPONSE_OK } else { OS_RESPONSE_INVALID_ARGUMENT }, 0, 0))
        }
        vfs::VFS_REQUEST_FILE_SYNC_SUBMIT => {
            assert!(peer.async_sync);
            assert_eq!((args[1..].to_vec(), words), (vec![0; 3], 2));
            peer.sync_handles.push(args[0]);
            if peer.lose_submit_reply {
                return Err(RequestError::Transport);
            }
            Ok((OS_RESPONSE_OK, TICKET, 0))
        }
        vfs::VFS_REQUEST_FILE_SYNC_COLLECT => {
            assert_eq!((args, words), ([TICKET, 0, 0, 0], 2));
            let (status, id) = peer.sync_result.unwrap_or((vfs::VFS_RESPONSE_FILE_SYNC_PENDING, TICKET));
            Ok((status, id, 0))
        }
        vfs::VFS_REQUEST_FILE_READ_NOTIFY => {
            assert_eq!((args, words), ([PROCESS_SLOT_NOTIFICATION, 0, 0, 0], 2));
            Ok((
                OS_RESPONSE_OK,
                peer.completion,
                vfs::VFS_FILE_READ_COMPLETION_BYTES,
            ))
        }
        vfs::VFS_REQUEST_FILE_READ_SUBMIT => {
            assert_eq!(words, 5);
            assert_eq!(args[3], (5 << vfs::VFS_DELEGATE_ID_SHIFT) | SUFFIX);
            peer.reads.push((args[0], args[1], args[2]));
            Ok((OS_RESPONSE_OK, TICKET + peer.reads.len() - 1, 0))
        }
        vfs::VFS_REQUEST_FILE_READ_COLLECT => {
            assert_eq!((args, words), ([TICKET + peer.reads.len() - 1, 0, 0, 0], 2));
            peer.probes += 1;
            if peer.fail_probe {
                return Err(RequestError::Transport);
            }
            Ok((vfs::VFS_RESPONSE_READ_CHANNEL_PENDING, 0, 0))
        }
        _ => unreachable!(),
    })
}

struct Fixture {
    posix: Posix,
    completion: Box<Page<vfs::FileReadCompletion>>,
}

impl Fixture {
    fn new() -> Self {
        let completion = Box::new(Page(vfs::FileReadCompletion {
            ticket: 0.into(),
            status: 0.into(),
            bytes: 0.into(),
        }));
        PEER.with_borrow_mut(|p| {
            *p = Peer {
                completion: &completion.0 as *const _ as Word,
                ..Peer::default()
            }
        });
        let mut runtime = contended_runtime();
        runtime.session.direct_io_size = SUFFIX + POSIX_FILE_IO_CAPACITY;
        let posix = Posix { state: runtime.into(), queue: Default::default() };
        assert_eq!(posix.attach_queue(FileIoQueue::Transfers, SUFFIX), Ok(true));
        Self { posix, completion }
    }

    fn submit(&self, sequence: Word, operation: FileOp, fd: Word) {
        self.posix.submit_file(sequence, operation, fd, 32, 700).unwrap();
    }

    fn finish(&self, ticket: Word, status: Word, bytes: Word) {
        let page = &self.completion.0;
        page.status.store(status, Relaxed);
        page.bytes.store(bytes, Relaxed);
        page.ticket.store(ticket, Release);
        self.posix.progress_file(vfs::VFS_FILE_READ_NOTIFICATION, false);
    }

    fn reuse_fd(&self) {
        let mut r = self.posix.state.borrow_mut();
        assert_eq!(fd::close(&mut r, 3).0, OS_RESPONSE_OK);
        assert_eq!(fd::dup2(&mut r, 5, 3).0, OS_RESPONSE_OK);
        assert_eq!(r.session.fds[3].open_file, 1);
        assert_eq!(io::seek(&mut r, 3, 0, POSIX_SEEK_CUR), (OS_RESPONSE_OK, 123, 0));
        assert_eq!(io::seek(&mut r, 4, 0, POSIX_SEEK_CUR).0, OS_RESPONSE_ILLEGAL_OPERATION);
    }
}

#[test]
fn close_and_reuse_during_short_read_commits_only_the_consumed_prefix_on_the_old_description() {
    let f = Fixture::new();
    f.submit(1, Read, 3);
    assert_eq!(f.posix.state.borrow().open_files[0].ref_count, 3);
    f.reuse_fd();
    f.finish(TICKET - 1, OS_RESPONSE_OK, 30);
    assert!(!f.posix.file_result_ready());
    f.posix.progress_file(0, true);
    PEER.with_borrow(|p| {
        assert_eq!(p.probes, 1);
        assert_eq!(p.reads, [(HANDLE, 123, 32)]);
    });
    f.finish(TICKET, OS_RESPONSE_OK, 13);
    assert_eq!(f.posix.take_file_result(), Some((1, Complete(13))));
    assert_eq!(f.posix.state.borrow().open_files[0].offset, 123);
    f.posix.consume_file(1, 5).unwrap();
    f.posix.consume_file(1, 5).unwrap();
    assert_eq!(f.posix.state.borrow().open_files[0].offset, 128);
    assert_eq!(f.posix.state.borrow().open_files[0].ref_count, 1);
    assert_eq!(f.posix.state.borrow().open_files[1].offset, 123);
    f.submit(2, Read, 4);
    f.finish(TICKET + 1, OS_RESPONSE_OK, 0);
    assert_eq!(f.posix.take_file_result(), Some((2, Complete(0))));
    assert_eq!(f.posix.state.borrow().open_files[0].ref_count, 1);
    f.submit(3, Pread, 3);
    f.finish(TICKET + 2, OS_RESPONSE_OK, 8);
    assert_eq!(f.posix.take_file_result(), Some((3, Complete(8))));
    PEER.with_borrow(|p| {
        assert_eq!(
            p.reads,
            [(HANDLE, 123, 32), (HANDLE, 128, 32), (OTHER, 700, 32)]
        )
    });
    assert_eq!(f.posix.state.borrow().open_files[1].offset, 123);
}

#[test]
fn stream_decline_after_fd_reuse_never_uses_the_replacement_handle() {
    let f = Fixture::new();
    f.posix.state.borrow_mut().vfs_features |= vfs::VFS_FEATURE_READ_STREAM;
    f.submit(1, Read, 3);
    f.reuse_fd();
    f.finish(TICKET, vfs::VFS_RESPONSE_FILE_READ_DECLINED, 0);
    assert_eq!(f.posix.take_file_result(), Some((1, Complete(32))));
    f.posix.consume_file(1, 17).unwrap();
    BACKEND.with_borrow(|backend| {
        assert_eq!(backend.calls.len(), 1);
        let call = &backend.calls[0];
        assert_eq!((call.code, call.handle, call.offset, call.delegate, call.buffer),
            (vfs::VFS_REQUEST_READ_STREAM, HANDLE, 123, 5, SUFFIX));
    });
    assert_eq!(f.posix.state.borrow().open_files[0].offset, 140);
    assert_eq!(f.posix.state.borrow().open_files[1].offset, 123);
}

#[test]
fn explicit_decline_after_fd_reuse_reads_the_pinned_handle_once() {
    let f = Fixture::new();
    f.submit(1, Read, 3);
    f.reuse_fd();
    f.finish(TICKET, vfs::VFS_RESPONSE_FILE_READ_DECLINED, 0);
    f.finish(TICKET, vfs::VFS_RESPONSE_FILE_READ_DECLINED, 0);
    assert_eq!(f.posix.take_file_result(), Some((1, Complete(32))));
    f.posix.consume_file(1, 32).unwrap();
    BACKEND.with_borrow(|backend| {
        assert_eq!(backend.calls.len(), 1);
        let call = &backend.calls[0];
        assert_eq!(
            (call.handle, call.offset, call.delegate, call.buffer),
            (HANDLE, 123, 5, SUFFIX)
        );
    });
    assert_eq!(f.posix.state.borrow().open_files[0].offset, 155);
    assert_eq!(f.posix.state.borrow().open_files[1].offset, 123);
}

#[test]
fn uncertain_probe_future_ticket_and_oversized_result_keep_the_pin_and_never_replay() {
    for error in 0..3 {
        let f = Fixture::new();
        f.submit(1, Read, 3);
        match error {
            0 => {
                PEER.with_borrow_mut(|p| p.fail_probe = true);
                f.posix.progress_file(0, true);
            }
            1 => f.finish(TICKET + 1, OS_RESPONSE_OK, 4),
            _ => f.finish(TICKET, OS_RESPONSE_OK, 33),
        }
        assert_eq!(f.posix.take_file_result(), Some((1, Unfenced)));
        f.finish(TICKET, OS_RESPONSE_OK, 4);
        assert_eq!(f.posix.submit_file(2, Read, 4, 32, 700), Err(RequestError::Protocol));
        assert!(!f.posix.file_result_ready());
        assert_eq!(f.posix.state.borrow().open_files[0].ref_count, 3);
        assert_eq!(f.posix.state.borrow().open_files[0].offset, 123);
        PEER.with_borrow(|p| assert_eq!(p.reads.len(), 1));
        BACKEND.with_borrow(|backend| assert!(backend.calls.is_empty()));
    }
}

#[test]
fn no_next_submit_until_copyout_and_no_cursor_change_on_either_kind_of_failure() {
    let f = Fixture::new();
    f.submit(1, Read, 3);
    f.finish(TICKET, OS_RESPONSE_OK, 32);
    assert_eq!(f.posix.submit_file(2, Read, 4, 32, 700), Err(RequestError::Protocol));
    assert_eq!(f.posix.take_file_result(), Some((1, Complete(32))));
    PEER.with_borrow(|p| assert_eq!(p.reads.len(), 1));
    // Zero user bytes survived copyout. Only the caller can commit this prefix.
    assert_eq!(f.posix.submit_file(2, Read, 4, 32, 700), Err(RequestError::Protocol));
    f.posix.consume_file(1, 0).unwrap();
    f.submit(2, Read, 4);
    PEER.with_borrow(|p| assert_eq!(p.reads, [(HANDLE, 123, 32), (HANDLE, 123, 32)]));
    f.finish(TICKET + 1, OS_RESPONSE_INVALID_DESCRIPTOR, 0);
    assert_eq!(f.posix.take_file_result(), Some((2, Error(OS_RESPONSE_INVALID_DESCRIPTOR))));
    assert_eq!(f.posix.state.borrow().open_files[0].ref_count, 2);
    assert_eq!(f.posix.state.borrow().open_files[0].offset, 123);
}

#[test]
fn future_or_oversized_consumption_cannot_advance_a_shared_cursor() {
    for (sequence, bytes) in [(2, 3), (1, 8)] {
        let f = Fixture::new();
        f.submit(1, Read, 3);
        f.finish(TICKET, OS_RESPONSE_OK, 7);
        assert_eq!(f.posix.take_file_result(), Some((1, Complete(7))));
        assert_eq!(f.posix.consume_file(sequence, bytes), Err(RequestError::Protocol));
        assert_eq!(f.posix.submit_file(2, Read, 4, 32, 700), Err(RequestError::Protocol));
        assert_eq!(f.posix.state.borrow().open_files[0].ref_count, 3);
        assert_eq!(f.posix.state.borrow().open_files[0].offset, 123);
        PEER.with_borrow(|p| assert_eq!(p.reads.len(), 1));
    }
}

#[test]
fn queued_fsync_waits_for_consumption_and_uses_the_requested_description() {
    let f = Fixture::new();
    f.submit(1, Read, 3);
    f.reuse_fd();
    f.finish(TICKET, OS_RESPONSE_OK, 13);

    // FD 4 still names the open description that supplied the bytes. The
    // next notification may arrive before the consumption acknowledgement.
    assert_eq!(f.posix.submit_file(2, Sync, 4, 0, 0), Err(RequestError::Protocol));
    assert_eq!(f.posix.take_file_result(), Some((1, Complete(13))));
    assert_eq!(f.posix.state.borrow().open_files[0].offset, 123);
    BACKEND.with_borrow(|b| assert!(b.calls.is_empty()));
    f.posix.consume_file(1, 5).unwrap();
    f.submit(2, Sync, 4);
    assert_eq!(f.posix.take_file_result(), Some((2, Complete(0))));
    assert_eq!(f.posix.state.borrow().open_files[0].offset, 128);

    // A new request for the reused FD must sync the replacement. Neither
    // notification replay nor synchronization itself advances either offset.
    f.posix.consume_file(1, 5).unwrap();
    f.submit(3, Sync, 3);
    f.posix.progress_file(0, true);
    assert_eq!(f.posix.take_file_result(), Some((3, Complete(0))));
    assert_eq!(f.posix.state.borrow().open_files[0].offset, 128);
    assert_eq!(f.posix.state.borrow().open_files[1].offset, 123);
    BACKEND.with_borrow(|b| {
        assert_eq!(b.calls.len(), 2);
        assert_eq!((b.calls[0].code, b.calls[0].handle), (vfs::VFS_REQUEST_FSYNC, HANDLE));
        assert_eq!((b.calls[1].code, b.calls[1].handle), (vfs::VFS_REQUEST_FSYNC, OTHER));
    });
}

fn sync_only(provider_async: bool) -> Posix {
    let mut r = contended_runtime();
    r.session.direct_vfs_delegate = 0;
    r.session.direct_io_size = 0;
    PEER.with_borrow_mut(|p| *p = Peer { async_sync: provider_async, ..Peer::default() });
    let posix = Posix { state: r.into(), queue: Default::default() };
    assert_eq!(posix.attach_queue(FileIoQueue::Sync, 0), Ok(false));
    posix
}

#[test]
fn sync_completion_requires_the_matching_vfs_ticket_and_never_resubmits() {
    for (ticket, result) in [(TICKET, Complete(0)), (TICKET + 1, Error(OS_RESPONSE_FATAL))] {
        let posix = sync_only(true);
        posix.submit_file(1, Sync, 4, 0, 0).unwrap();
        posix.progress_file(vfs::VFS_FILE_SYNC_NOTIFICATION, false);
        assert_eq!(posix.take_file_result(), None);
        assert_eq!(posix.submit_file(2, Sync, 4, 0, 0), Err(RequestError::Protocol));
        PEER.with_borrow_mut(|p| p.sync_result = Some((OS_RESPONSE_OK, ticket)));
        posix.progress_file(vfs::VFS_FILE_READ_NOTIFICATION, false);
        assert!(!posix.file_result_ready());
        posix.progress_file(0, true);
        assert_eq!(posix.take_file_result(), Some((1, result)));
        posix.progress_file(vfs::VFS_FILE_SYNC_NOTIFICATION, false);
        assert!(!posix.file_result_ready());
        assert_eq!(posix.submit_file(1, Sync, 4, 0, 0), Err(RequestError::Protocol));
        PEER.with_borrow(|p| assert_eq!(p.sync_handles, [HANDLE]));
        BACKEND.with_borrow(|b| assert!(b.calls.is_empty()));
    }
}

#[test]
fn uncertain_sync_reply_fails_once_and_later_syncs_use_the_regular_path() {
    let posix = sync_only(true);
    PEER.with_borrow_mut(|p| p.lose_submit_reply = true);
    posix.submit_file(1, Sync, 3, 0, 0).unwrap();
    assert_eq!(posix.take_file_result(), Some((1, Error(OS_RESPONSE_FATAL))));
    posix.progress_file(0, true);
    assert!(!posix.file_result_ready());
    BACKEND.with_borrow(|b| assert!(b.calls.is_empty()));
    posix.submit_file(2, Sync, 5, 0, 0).unwrap();
    assert_eq!(posix.take_file_result(), Some((2, Complete(0))));
    PEER.with_borrow(|p| assert_eq!(p.sync_handles, [HANDLE]));
    BACKEND.with_borrow(|b| {
        assert_eq!(b.calls.len(), 1);
        assert_eq!((b.calls[0].code, b.calls[0].handle), (vfs::VFS_REQUEST_FSYNC, OTHER));
    });
}

#[test]
fn control_only_queue_needs_no_data_suffix_and_rejects_non_sync_operations() {
    let posix = sync_only(false);
    for (i, op) in [Read, ReadBatch, Pread, Write, Pwrite, Seek, Sync].into_iter().enumerate() {
        posix.submit_file(i + 1, op, 3, 1, 0).unwrap();
        assert_eq!(posix.take_file_result(), Some((i + 1, Error(OS_RESPONSE_INVALID_ARGUMENT))));
    }
    BACKEND.with_borrow(|b| assert!(b.calls.is_empty()));
    posix.submit_file(8, Sync, 3, 0, 0).unwrap();
    assert_eq!(posix.take_file_result(), Some((8, Complete(0))));
    BACKEND.with_borrow(|b| assert_eq!(b.calls.len(), 1));
}

#[test]
fn queued_fsync_reports_a_failed_barrier_once_without_replaying_on_wakeup() {
    let f = Fixture::new();
    BACKEND.with_borrow_mut(|b| b.sync_error = Some(RequestError::Status(OS_RESPONSE_FATAL)));
    f.submit(1, Sync, 3);
    assert_eq!(f.posix.take_file_result(), Some((1, Error(OS_RESPONSE_FATAL))));
    f.posix.progress_file(0, true);
    assert!(!f.posix.file_result_ready());
    f.submit(2, Sync, Word::MAX);
    assert_eq!(f.posix.take_file_result(), Some((2, Error(OS_RESPONSE_INVALID_DESCRIPTOR))));
    BACKEND.with_borrow_mut(|b| b.sync_error = None);
    f.submit(3, Sync, 5);
    assert_eq!(f.posix.take_file_result(), Some((3, Complete(0))));
    BACKEND.with_borrow(|b| assert_eq!(b.calls.iter().map(|c| c.handle).collect::<Vec<_>>(), [HANDLE, OTHER]));
}

#[test]
fn batch_decline_leaves_the_cursor_and_the_window_untouched() {
    let f = Fixture::new();
    f.posix.state.borrow_mut().open_files[0].vfs_cursor = true;
    f.submit(1, ReadBatch, 3);
    assert_eq!(f.posix.take_file_result(), Some((1, FileResult::BatchDeclined)));
    assert_eq!(f.posix.state.borrow().open_files[0].ref_count, 2);
    assert_eq!(f.posix.state.borrow().open_files[0].offset, 123);
    PEER.with_borrow(|p| assert!(p.reads.is_empty()));
    BACKEND.with_borrow(|b| assert!(b.calls.is_empty()));
}
