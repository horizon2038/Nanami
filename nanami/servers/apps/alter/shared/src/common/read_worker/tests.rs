use super::*;

fn job() -> ReadJob {
    ReadJob {
        grant: 17,
        offset: 4096,
        bytes: 8193,
        identity: (11 << 32) | 7,
        window_offset: 0,
    }
}

#[test]
fn one_descriptor_owns_the_window_until_a_matched_complete_response() {
    let mut queue = Queue::new();
    assert_eq!(queue.pending(), None);
    let first = queue.begin(job(), WINDOW_BYTES).unwrap();
    assert_ne!(first, 0);
    assert!(queue.begin(job(), WINDOW_BYTES).is_err());
    assert_eq!(queue.pending(), Some((first, job())));
    assert_eq!(
        queue
            .complete(first, 0, job().bytes, job().identity)
            .unwrap(),
        Ok(job())
    );
    assert_eq!(queue.pending(), None);
    let next = queue.begin(job(), WINDOW_BYTES).unwrap();
    assert!(next > first);
}

#[test]
fn invalid_or_delayed_completion_quarantines_without_dropping_the_io_hold() {
    for (sequence, bytes, identity) in [
        (0, job().bytes, job().identity),
        (2, job().bytes, job().identity),
        (1, 0, job().identity),
        (1, job().bytes - 1, job().identity),
        (1, job().bytes + 1, job().identity),
        (1, job().bytes, job().identity + (1 << 32)),
    ] {
        let mut queue = Queue::new();
        let first = queue.begin(job(), WINDOW_BYTES).unwrap();
        assert!(queue.complete(sequence, 0, bytes, identity).is_err());
        assert_eq!(queue.pending(), Some((first, job())));
        assert!(queue.begin(job(), WINDOW_BYTES).is_err());
        assert!(queue
            .complete(first, 0, job().bytes, job().identity)
            .is_err());
        assert_eq!(queue.pending(), Some((first, job())));
    }
    let mut queue = Queue::new();
    let first = queue.begin(job(), WINDOW_BYTES).unwrap();
    queue
        .complete(first, 0, job().bytes, job().identity)
        .unwrap()
        .unwrap();
    let next = queue.begin(job(), WINDOW_BYTES).unwrap();
    assert!(queue
        .complete(first, 0, job().bytes, job().identity)
        .is_err());
    assert_eq!(queue.pending(), Some((next, job())));
}

#[test]
fn uncertain_transport_retains_the_pending_descriptor_and_rejects_reuse() {
    let mut queue = Queue::new();
    let sequence = queue.begin(job(), WINDOW_BYTES).unwrap();
    queue.quarantine();
    queue.quarantine();
    assert_eq!(queue.pending(), Some((sequence, job())));
    assert!(queue.begin(job(), WINDOW_BYTES).is_err());
    assert!(queue
        .complete(sequence, 0, job().bytes, job().identity)
        .is_err());
    assert_eq!(queue.pending(), Some((sequence, job())));
}

#[test]
fn reported_read_failure_drains_without_ever_accepting_partial_payload() {
    for bytes in [0, 17, job().bytes] {
        let mut queue = Queue::new();
        let sequence = queue.begin(job(), WINDOW_BYTES).unwrap();
        assert_eq!(queue.complete(sequence, 3, bytes, 0).unwrap(), Err(3));
        assert_eq!(queue.pending(), None);
        assert!(queue.begin(job(), WINDOW_BYTES).unwrap() > sequence);
    }
    let mut queue = Queue::new();
    let sequence = queue.begin(job(), WINDOW_BYTES).unwrap();
    assert!(queue.complete(sequence, 3, job().bytes + 1, 0).is_err());
    assert_eq!(queue.pending(), Some((sequence, job())));
}

#[test]
fn invalid_read_ranges_and_windows_have_no_pending_descriptor() {
    for invalid in [
        ReadJob { grant: 0, ..job() },
        ReadJob {
            grant: Word::MAX,
            ..job()
        },
        ReadJob { bytes: 0, ..job() },
        ReadJob {
            bytes: WINDOW_BYTES + 1,
            ..job()
        },
        ReadJob {
            identity: 7,
            ..job()
        },
        ReadJob {
            offset: Word::MAX,
            ..job()
        },
        ReadJob {
            offset: isize::MAX as Word,
            ..job()
        },
        ReadJob {
            offset: Word::MAX - 17,
            ..job()
        },
    ] {
        let mut queue = Queue::new();
        assert!(queue.begin(invalid, WINDOW_BYTES).is_err());
        assert_eq!(queue.pending(), None);
        assert_eq!(queue.begin(job(), WINDOW_BYTES).unwrap(), 1);
    }
    for window in [0, 1, 4096, WINDOW_BYTES - 1, WINDOW_BYTES + 4096, Word::MAX] {
        let mut queue = Queue::new();
        assert!(queue.begin(job(), window).is_err());
        assert_eq!(queue.pending(), None);
    }
    let mut queue = Queue::new();
    assert!(queue.begin(ReadJob { bytes: 17, ..job() }, 4096).is_ok());
}

#[test]
fn exhausted_sequence_never_wraps_or_prevents_draining_the_final_job() {
    let mut queue = Queue {
        next: Word::MAX,
        pending: None,
        quarantined: false,
    };
    assert_eq!(queue.begin(job(), WINDOW_BYTES).unwrap(), Word::MAX);
    assert_eq!(
        queue
            .complete(Word::MAX, 0, job().bytes, job().identity)
            .unwrap(),
        Ok(job())
    );
    assert!(queue.begin(job(), WINDOW_BYTES).is_err());
    assert_eq!(queue.pending(), None);
}

#[test]
fn mailbox_layout_and_monotonic_publication_match_the_native_actor() {
    assert_eq!(core::mem::size_of::<Mailbox>(), 48);
    assert_eq!(core::mem::offset_of!(Mailbox, sequence), 0);
    assert_eq!(core::mem::offset_of!(Mailbox, grant), 8);
    assert_eq!(core::mem::offset_of!(Mailbox, offset), 16);
    assert_eq!(core::mem::offset_of!(Mailbox, bytes), 24);
    assert_eq!(core::mem::offset_of!(Mailbox, identity), 32);
    assert_eq!(core::mem::offset_of!(Mailbox, window_offset), 40);
    let mut mailbox = Mailbox::new();
    assert_eq!(mailbox.sequence.load(Ordering::Acquire), 0);
    assert!(unsafe { mailbox.publish(0, job()) }.is_err());
    assert!(unsafe { mailbox.publish(1, ReadJob { bytes: 0, ..job() }) }.is_err());
    assert_eq!(mailbox.sequence.load(Ordering::Acquire), 0);
    unsafe { mailbox.publish(1, job()) }.unwrap();
    assert_eq!(mailbox.sequence.load(Ordering::Acquire), 1);
    assert_eq!(
        [
            mailbox.grant,
            mailbox.offset,
            mailbox.bytes,
            mailbox.identity
        ],
        [job().grant, job().offset, job().bytes, job().identity]
    );
    let next = ReadJob {
        offset: 8192,
        bytes: 17,
        window_offset: WINDOW_BYTES / 2,
        ..job()
    };
    assert!(unsafe { mailbox.publish(1, next) }.is_err());
    assert_eq!(mailbox.offset, job().offset);
    unsafe { mailbox.publish(2, next) }.unwrap();
    assert_eq!(mailbox.sequence.load(Ordering::Acquire), 2);
    assert_eq!(mailbox.window_offset, WINDOW_BYTES / 2);
    assert_eq!(
        [
            mailbox.grant,
            mailbox.offset,
            mailbox.bytes,
            mailbox.identity
        ],
        [next.grant, next.offset, next.bytes, next.identity]
    );
}

#[test]
fn a_descriptor_cannot_cross_the_end_of_its_provider_window() {
    let mut queue = Queue::new();
    for window_offset in [1, WINDOW_BYTES - 4096, WINDOW_BYTES, Word::MAX & !4095] {
        assert!(queue.begin(ReadJob { window_offset, ..job() }, WINDOW_BYTES).is_err());
    }
    assert!(queue.begin(ReadJob { window_offset: WINDOW_BYTES / 2, ..job() }, WINDOW_BYTES).is_ok());
}
