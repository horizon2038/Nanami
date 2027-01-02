//! Run the real POSIX endpoint, descriptor table and client wire encoding.
//! Only the two shared mappings, notification syscalls and VFS peer are fake.
use super::*;
use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use queued_io::Endpoint;

const SUFFIX: Word = 4096;
const HANDLE: Word = 9;
const OTHER: Word = 10;
const TICKET: Word = 100;

#[repr(C, align(4096))]
struct Page<T>(T);

#[derive(Default)]
struct Peer {
    control: Word,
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

pub fn request_shared_memory(owner: Word, size: Word) -> Result<(Word, Word), RequestError> {
    assert_eq!((owner, size), (16, POSIX_FILE_IO_CONTROL_BYTES));
    PEER.with_borrow(|p| Ok((p.control, p.control)))
}

pub fn notification_wait(_: Word) -> Result<Word, RequestError> {
    panic!("a different open description must not wait")
}

pub fn preserve_interrupted_notification(bits: Word) {
    assert_eq!(bits, 0);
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
    runtime: Runtime,
    endpoint: Endpoint,
    mailbox: Box<Page<FileIoMailbox>>,
    completion: Box<Page<vfs::FileReadCompletion>>,
}

impl Fixture {
    fn new() -> Self {
        let mailbox = Box::new(Page(FileIoMailbox {
            ticket: 0.into(),
            operation: 0.into(),
            fd: 0.into(),
            offset: 0.into(),
            length: 0.into(),
            status: 0.into(),
            bytes: 0.into(),
            completed: 0.into(),
            consumed_bytes: 0.into(),
            consumed: 0.into(),
        }));
        let completion = Box::new(Page(vfs::FileReadCompletion {
            ticket: 0.into(),
            status: 0.into(),
            bytes: 0.into(),
        }));
        PEER.with_borrow_mut(|p| {
            *p = Peer {
                control: &mailbox.0 as *const _ as Word,
                completion: &completion.0 as *const _ as Word,
                ..Peer::default()
            }
        });
        ipc::NOTIFIED.with_borrow_mut(Vec::clear);
        let mut runtime = contended_runtime();
        runtime.sessions[0].direct_io_size = SUFFIX + POSIX_FILE_IO_CAPACITY;
        let mut endpoint = Endpoint::new();
        let mut attach = request(
            POSIX_REQUEST_ATTACH_FILE_IO,
            8,
            SUFFIX,
            POSIX_FILE_IO_CONSUMPTION_PROTOCOL,
        );
        attach.arg3 = 0;
        assert!(matches!(endpoint.attach(&mut runtime, attach),
            ReplyAction::Reply(OS_RESPONSE_OK, _, flags) if flags & POSIX_FILE_IO_HAS_ASYNC_CURSOR != 0));
        Self {
            runtime,
            endpoint,
            mailbox,
            completion,
        }
    }

    fn submit(&mut self, sequence: Word, operation: Word, fd: Word) {
        let mailbox = &self.mailbox.0;
        mailbox.operation.store(operation, Relaxed);
        mailbox.fd.store(fd, Relaxed);
        mailbox.length.store(32, Relaxed);
        mailbox.offset.store(700, Relaxed);
        mailbox.ticket.store(sequence, Release);
        self.endpoint.work(&mut self.runtime);
    }

    fn finish(&mut self, ticket: Word, status: Word, bytes: Word) {
        let page = &self.completion.0;
        page.status.store(status, Relaxed);
        page.bytes.store(bytes, Relaxed);
        page.ticket.store(ticket, Release);
        self.endpoint.complete(&mut self.runtime, false);
    }

    fn consume(&mut self, sequence: Word, bytes: Word) {
        self.mailbox.0.consumed_bytes.store(bytes, Relaxed);
        self.mailbox.0.consumed.store(sequence, Release);
        self.endpoint.work(&mut self.runtime);
    }

    fn result(&self) -> (Word, Word, Word) {
        let m = &self.mailbox.0;
        (
            m.completed.load(Acquire),
            m.status.load(Relaxed),
            m.bytes.load(Relaxed),
        )
    }

    fn reuse_fd(&mut self) {
        assert_eq!(
            fd::handle_close(&mut self.runtime, request(POSIX_REQUEST_CLOSE, 3, 0, 0)).0,
            OS_RESPONSE_OK
        );
        assert_eq!(
            fd::handle_dup2(&mut self.runtime, request(POSIX_REQUEST_DUP2, 5, 3, 0)).0,
            OS_RESPONSE_OK
        );
        assert_eq!(self.runtime.sessions[0].fds[3].open_file, 1);
        assert!(self
            .endpoint
            .wait_cursor(&mut self.runtime, request(POSIX_REQUEST_SEEK, 3, 0, 0)));
    }
}

#[test]
fn close_and_reuse_during_short_read_commits_only_the_consumed_prefix_on_the_old_description() {
    let mut f = Fixture::new();
    f.submit(1, POSIX_REQUEST_READ, 3);
    assert_eq!(f.runtime.open_files[0].ref_count, 3);
    f.reuse_fd();
    f.finish(TICKET - 1, OS_RESPONSE_OK, 30);
    assert_eq!(f.result().0, 0);
    f.endpoint.work(&mut f.runtime);
    PEER.with_borrow(|p| {
        assert_eq!(p.probes, 1);
        assert_eq!(p.reads, [(HANDLE, 123, 32)]);
    });
    f.finish(TICKET, OS_RESPONSE_OK, 13);
    assert_eq!(f.result(), (1, OS_RESPONSE_OK, 13));
    assert_eq!(f.runtime.open_files[0].offset, 123);
    f.consume(1, 5);
    f.consume(1, 5);
    assert_eq!(f.runtime.open_files[0].offset, 128);
    assert_eq!(f.runtime.open_files[0].ref_count, 1);
    assert_eq!(f.runtime.open_files[1].offset, 123);
    f.submit(2, POSIX_REQUEST_READ, 4);
    f.finish(TICKET + 1, OS_RESPONSE_OK, 0);
    assert_eq!(f.result(), (2, OS_RESPONSE_OK, 0));
    assert_eq!(f.runtime.open_files[0].ref_count, 1);
    f.submit(3, POSIX_REQUEST_PREAD, 3);
    f.finish(TICKET + 2, OS_RESPONSE_OK, 8);
    assert_eq!(f.result(), (3, OS_RESPONSE_OK, 8));
    PEER.with_borrow(|p| {
        assert_eq!(
            p.reads,
            [(HANDLE, 123, 32), (HANDLE, 128, 32), (OTHER, 700, 32)]
        )
    });
    assert_eq!(f.runtime.open_files[1].offset, 123);
    ipc::NOTIFIED.with_borrow(|n| assert_eq!(n.len(), 3));
}

#[test]
fn stream_decline_after_fd_reuse_never_uses_the_replacement_handle() {
    let mut f = Fixture::new();
    f.runtime.vfs_features |= vfs::VFS_FEATURE_READ_STREAM;
    f.submit(1, POSIX_REQUEST_READ, 3);
    f.reuse_fd();
    f.finish(TICKET, vfs::VFS_RESPONSE_FILE_READ_DECLINED, 0);
    assert_eq!(f.result(), (1, OS_RESPONSE_OK, 32));
    f.consume(1, 17);
    BACKEND.with_borrow(|backend| {
        assert_eq!(backend.calls.len(), 1);
        let call = &backend.calls[0];
        assert_eq!((call.code, call.handle, call.offset, call.delegate, call.buffer),
            (vfs::VFS_REQUEST_READ_STREAM, HANDLE, 123, 5, SUFFIX));
    });
    assert_eq!(f.runtime.open_files[0].offset, 140);
    assert_eq!(f.runtime.open_files[1].offset, 123);
}

#[test]
fn explicit_decline_after_fd_reuse_reads_the_pinned_handle_once() {
    let mut f = Fixture::new();
    f.submit(1, POSIX_REQUEST_READ, 3);
    f.reuse_fd();
    f.finish(TICKET, vfs::VFS_RESPONSE_FILE_READ_DECLINED, 0);
    f.finish(TICKET, vfs::VFS_RESPONSE_FILE_READ_DECLINED, 0);
    assert_eq!(f.result(), (1, OS_RESPONSE_OK, 32));
    f.consume(1, 32);
    BACKEND.with_borrow(|backend| {
        assert_eq!(backend.calls.len(), 1);
        let call = &backend.calls[0];
        assert_eq!(
            (call.handle, call.offset, call.delegate, call.buffer),
            (HANDLE, 123, 5, SUFFIX)
        );
    });
    assert_eq!(f.runtime.open_files[0].offset, 155);
    assert_eq!(f.runtime.open_files[1].offset, 123);
}

#[test]
fn uncertain_probe_future_ticket_and_oversized_result_keep_the_pin_and_never_replay() {
    for error in 0..3 {
        let mut f = Fixture::new();
        f.submit(1, POSIX_REQUEST_READ, 3);
        match error {
            0 => {
                PEER.with_borrow_mut(|p| p.fail_probe = true);
                f.endpoint.work(&mut f.runtime);
            }
            1 => f.finish(TICKET + 1, OS_RESPONSE_OK, 4),
            _ => f.finish(TICKET, OS_RESPONSE_OK, 33),
        }
        assert_eq!(f.result(), (1, POSIX_RESPONSE_FILE_IO_UNFENCED, 0));
        f.finish(TICKET, OS_RESPONSE_OK, 4);
        f.submit(2, POSIX_REQUEST_READ, 4);
        assert_eq!(f.result(), (1, POSIX_RESPONSE_FILE_IO_UNFENCED, 0));
        assert_eq!(f.runtime.open_files[0].ref_count, 3);
        assert_eq!(f.runtime.open_files[0].offset, 123);
        PEER.with_borrow(|p| assert_eq!(p.reads.len(), 1));
        BACKEND.with_borrow(|backend| assert!(backend.calls.is_empty()));
    }
}

#[test]
fn no_next_submit_until_copyout_and_no_cursor_change_on_either_kind_of_failure() {
    let mut f = Fixture::new();
    f.submit(1, POSIX_REQUEST_READ, 3);
    f.finish(TICKET, OS_RESPONSE_OK, 32);
    f.submit(2, POSIX_REQUEST_READ, 4);
    assert_eq!(f.result(), (1, OS_RESPONSE_OK, 32));
    PEER.with_borrow(|p| assert_eq!(p.reads.len(), 1));
    // Zero user bytes survived copyout. One doorbell must also service
    // the waiting descriptor now that the previous window was released.
    f.consume(1, 0);
    PEER.with_borrow(|p| assert_eq!(p.reads, [(HANDLE, 123, 32), (HANDLE, 123, 32)]));
    f.finish(TICKET + 1, OS_RESPONSE_INVALID_DESCRIPTOR, 0);
    assert_eq!(f.result(), (2, OS_RESPONSE_INVALID_DESCRIPTOR, 0));
    assert_eq!(f.runtime.open_files[0].ref_count, 2);
    assert_eq!(f.runtime.open_files[0].offset, 123);
}

#[test]
fn future_or_oversized_consumption_cannot_advance_a_shared_cursor() {
    for (sequence, bytes) in [(2, 3), (1, 8)] {
        let mut f = Fixture::new();
        f.submit(1, POSIX_REQUEST_READ, 3);
        f.finish(TICKET, OS_RESPONSE_OK, 7);
        f.consume(sequence, bytes);
        assert_eq!(f.result(), (1, POSIX_RESPONSE_FILE_IO_UNFENCED, 0));
        f.submit(2, POSIX_REQUEST_READ, 4);
        assert_eq!(f.runtime.open_files[0].ref_count, 3);
        assert_eq!(f.runtime.open_files[0].offset, 123);
        PEER.with_borrow(|p| assert_eq!(p.reads.len(), 1));
    }
}

#[test]
fn queued_fsync_waits_for_consumption_and_uses_the_requested_description() {
    let mut f = Fixture::new();
    f.submit(1, POSIX_REQUEST_READ, 3);
    f.reuse_fd();
    f.finish(TICKET, OS_RESPONSE_OK, 13);

    // FD 4 still names the open description that supplied the bytes. The
    // next notification may arrive before the consumption acknowledgement.
    f.submit(2, POSIX_REQUEST_FSYNC, 4);
    assert_eq!(f.result(), (1, OS_RESPONSE_OK, 13));
    assert_eq!(f.runtime.open_files[0].offset, 123);
    BACKEND.with_borrow(|b| assert!(b.calls.is_empty()));
    f.consume(1, 5);
    assert_eq!(f.result(), (2, OS_RESPONSE_OK, 0));
    assert_eq!(f.runtime.open_files[0].offset, 128);

    // A new request for the reused FD must sync the replacement. Neither
    // notification replay nor synchronization itself advances either offset.
    f.consume(1, 5);
    f.submit(3, POSIX_REQUEST_FSYNC, 3);
    f.endpoint.work(&mut f.runtime);
    assert_eq!(f.result(), (3, OS_RESPONSE_OK, 0));
    assert_eq!(f.runtime.open_files[0].offset, 128);
    assert_eq!(f.runtime.open_files[1].offset, 123);
    BACKEND.with_borrow(|b| {
        assert_eq!(b.calls.len(), 2);
        assert_eq!((b.calls[0].code, b.calls[0].handle), (vfs::VFS_REQUEST_FSYNC, HANDLE));
        assert_eq!((b.calls[1].code, b.calls[1].handle), (vfs::VFS_REQUEST_FSYNC, OTHER));
    });
}

#[test]
fn sync_completion_requires_the_matching_vfs_ticket_and_never_resubmits() {
    for (status, ticket, expected) in [
        (OS_RESPONSE_OK, TICKET, OS_RESPONSE_OK),
        (OS_RESPONSE_FATAL, TICKET, OS_RESPONSE_FATAL),
        (OS_RESPONSE_OK, TICKET + 1, OS_RESPONSE_FATAL),
    ] {
        let mut f = Fixture::new();
        PEER.with_borrow_mut(|p| p.async_sync = true);
        f.endpoint = Endpoint::new();
        let mut req = request(POSIX_REQUEST_ATTACH_FILE_IO, 8, 0, POSIX_FILE_SYNC_PROTOCOL);
        req.arg3 = 0;
        assert!(matches!(f.endpoint.attach(&mut f.runtime, req),
            ReplyAction::Reply(OS_RESPONSE_OK, _, 0)));
        let m = &f.mailbox.0;
        m.operation.store(POSIX_REQUEST_FSYNC, Relaxed);
        m.fd.store(3, Relaxed);
        m.ticket.store(1, Release);
        f.endpoint.work(&mut f.runtime);
        f.endpoint.work(&mut f.runtime);
        f.endpoint.complete_sync(&f.runtime);
        assert_eq!(f.result().0, 0);
        f.reuse_fd();
        PEER.with_borrow_mut(|p| p.sync_result = Some((status, ticket)));
        f.endpoint.work(&mut f.runtime);
        f.endpoint.complete_sync(&f.runtime);
        assert_eq!(f.result(), (1, expected, 0));
        PEER.with_borrow(|p| assert_eq!(p.sync_handles, [HANDLE]));
    }
}

#[test]
fn uncertain_sync_reply_fails_once_and_later_syncs_use_the_regular_path() {
    for lost_submit in [false, true] {
        let mut f = Fixture::new();
        PEER.with_borrow_mut(|p| {
            p.async_sync = true;
            p.lose_submit_reply = lost_submit;
            p.sync_result = Some((OS_RESPONSE_OK, TICKET + 1));
        });
        f.endpoint = Endpoint::new();
        let mut req = request(POSIX_REQUEST_ATTACH_FILE_IO, 8, 0, POSIX_FILE_SYNC_PROTOCOL);
        req.arg3 = 0;
        assert!(matches!(f.endpoint.attach(&mut f.runtime, req),
            ReplyAction::Reply(OS_RESPONSE_OK, _, 0)));
        let m = &f.mailbox.0;
        m.operation.store(POSIX_REQUEST_FSYNC, Relaxed);
        m.fd.store(3, Relaxed);
        m.ticket.store(1, Release);
        f.endpoint.work(&mut f.runtime);
        f.endpoint.complete_sync(&f.runtime);
        f.endpoint.work(&mut f.runtime);
        assert_eq!(f.result(), (1, OS_RESPONSE_FATAL, 0));
        BACKEND.with_borrow(|b| assert!(b.calls.is_empty()));
        m.ticket.store(2, Release);
        f.endpoint.work(&mut f.runtime);
        f.endpoint.complete_sync(&f.runtime);
        assert_eq!(f.result(), (2, OS_RESPONSE_OK, 0));
        PEER.with_borrow(|p| assert_eq!(p.sync_handles, [HANDLE]));
        BACKEND.with_borrow(|b| {
            assert_eq!(b.calls.len(), 1);
            assert_eq!((b.calls[0].code, b.calls[0].handle), (vfs::VFS_REQUEST_FSYNC, HANDLE));
        });
    }
}

#[test]
fn control_only_queue_needs_no_data_suffix_and_rejects_non_sync_operations() {
    let mut f = Fixture::new();
    f.endpoint = Endpoint::new();
    f.runtime.sessions[0].direct_io_size = SUFFIX;
    let mut req = request(POSIX_REQUEST_ATTACH_FILE_IO, 8, SUFFIX, POSIX_FILE_SYNC_PROTOCOL);
    req.arg3 = 0;
    assert!(matches!(f.endpoint.attach(&mut f.runtime, req),
        ReplyAction::Reply(OS_RESPONSE_INVALID_ARGUMENT, _, _)));
    req.arg1 = 0;
    assert!(matches!(f.endpoint.attach(&mut f.runtime, req),
        ReplyAction::Reply(OS_RESPONSE_OK, _, 0)));
    for (ticket, op) in [(1, POSIX_REQUEST_WRITE), (2, POSIX_REQUEST_SEEK),
                         (3, POSIX_REQUEST_READ), (4, POSIX_REQUEST_FSYNC)] {
        f.submit(ticket, op, 3);
        assert_eq!(f.result(), (ticket, OS_RESPONSE_INVALID_ARGUMENT, 0));
    }
    let m = &f.mailbox.0;
    m.length.store(0, Relaxed);
    m.offset.store(0, Relaxed);
    m.ticket.store(5, Release);
    f.endpoint.work(&mut f.runtime);
    f.endpoint.work(&mut f.runtime);
    assert_eq!(f.result(), (5, OS_RESPONSE_OK, 0));
    BACKEND.with_borrow(|b| {
        assert_eq!(b.calls.len(), 1);
        assert_eq!(b.calls[0].code, vfs::VFS_REQUEST_FSYNC);
    });
}

#[test]
fn queued_fsync_reports_a_failed_barrier_once_without_replaying_on_wakeup() {
    let mut f = Fixture::new();
    BACKEND.with_borrow_mut(|b| b.sync_error = Some(RequestError::Transport));
    f.submit(1, POSIX_REQUEST_FSYNC, 3);
    assert_eq!(f.result(), (1, OS_RESPONSE_FATAL, 0));
    BACKEND.with_borrow_mut(|b| b.sync_error = None);
    f.endpoint.work(&mut f.runtime);
    assert_eq!(f.result(), (1, OS_RESPONSE_FATAL, 0));
    f.submit(2, POSIX_REQUEST_FSYNC, usize::MAX);
    assert_eq!(f.result(), (2, OS_RESPONSE_INVALID_DESCRIPTOR, 0));
    f.submit(3, POSIX_REQUEST_FSYNC, 5);
    assert_eq!(f.result(), (3, OS_RESPONSE_OK, 0));
    BACKEND.with_borrow(|b| {
        assert_eq!(b.calls.len(), 2);
        assert_eq!(b.calls[0].handle, HANDLE);
        assert_eq!(b.calls[1].handle, OTHER);
    });
}
