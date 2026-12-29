//! Exercise the actual byte-range table and the controller's readiness pump.
use super::record_locks::{Kind::*, Record, Table};
use super::*;

fn lock(owner: Word, kind: record_locks::Kind, start: i64, len: i64) -> Record {
    Record::new(owner, owner + 100, 9, kind, 0, start, len).unwrap()
}

#[test]
fn signed_ranges_can_include_the_last_byte_but_cannot_wrap() {
    let backward = Record::new(1, 101, 9, Write, 8, -2, -5).unwrap();
    assert_eq!(backward, lock(1, Write, 1, 5));
    assert_eq!(Record::new(1, 101, 9, Write, 8, 0, -9), Err(22));
    assert_eq!(Record::new(1, 101, 9, Read, 1, i64::MAX, 0), Err(75));
    assert_eq!(Record::new(1, 101, 9, Read, 0, i64::MAX, 2), Err(75));
    let mut table = Table::default();
    assert!(table.apply(lock(1, Read, 0, 0)).unwrap());
    assert_eq!(
        table
            .conflict(lock(2, Write, i64::MAX, 1))
            .unwrap()
            .linux_len(),
        0
    );
    assert!(table.apply(lock(1, Unlock, i64::MAX, 1)).unwrap());
    assert_eq!(table.conflict(lock(2, Write, i64::MAX, 1)), None);
    assert_eq!(
        table.conflict(lock(2, Write, 0, 0)).unwrap().linux_len(),
        i64::MAX as u64
    );
}

#[test]
fn conversions_and_partial_unlocks_preserve_the_exact_conflicts() {
    let mut table = Table::default();
    assert!(table.apply(lock(1, Write, 0, 0)).unwrap());
    assert!(table.apply(lock(1, Read, 8, 4)).unwrap());
    assert!(table.apply(lock(1, Unlock, 9, 1)).unwrap());
    assert_eq!(table.conflict(lock(1, Write, 0, 0)), None);
    assert_eq!(
        table.conflict(lock(2, Write, 0, 0)),
        Some(lock(1, Write, 0, 8))
    );
    assert_eq!(
        table.conflict(lock(2, Write, 8, 1)),
        Some(lock(1, Read, 8, 1))
    );
    assert_eq!(table.conflict(lock(2, Write, 9, 1)), None);
    assert_eq!(
        table.conflict(lock(2, Write, 10, 1)),
        Some(lock(1, Read, 10, 2))
    );
    assert_eq!(table.conflict(lock(2, Read, 8, 4)), None);
    assert!(table.apply(lock(2, Read, 8, 4)).unwrap());
    assert!(!table.apply(lock(1, Write, 6, 14)).unwrap());
    assert_eq!(table.conflict(lock(3, Read, 9, 1)), None);
    assert!(table.close(2, 43, 9));
    assert!(table.apply(lock(1, Write, 8, 4)).unwrap());
    assert_eq!(
        table.conflict(lock(2, Write, 11, 1)),
        Some(lock(1, Write, 0, 0))
    );
    assert!(!table.close(1, 44, 7));
    assert!(table.release(1));
    assert!(table.is_empty());
}

#[test]
fn exhaustion_does_not_partially_change_a_lock_or_prevent_unlock() {
    let mut table = Table::default();
    for n in 0..4096 {
        assert!(table.apply(lock(1, Write, n * 4, 3)).unwrap());
    }
    assert_eq!(table.apply(lock(1, Read, 1, 1)), Err(37));
    assert_eq!(
        table.conflict(lock(2, Read, 1, 1)),
        Some(lock(1, Write, 0, 3))
    );
    assert!(table.apply(lock(1, Write, 3, 1)).unwrap());
    assert_eq!(
        table.conflict(lock(2, Read, 3, 1)),
        Some(lock(1, Write, 0, 7))
    );
    assert!(table.apply(lock(1, Unlock, 0, 0)).unwrap());
    assert!(table.is_empty());
}

#[test]
fn cyclic_wait_is_rejected_and_cancellation_drops_the_edge() {
    let mut table = Table::default();
    for owner in 1..=3 {
        assert!(table.apply(lock(owner, Write, owner as i64, 1)).unwrap());
    }
    table.wait(11, 5, lock(1, Write, 2, 1)).unwrap();
    table.wait(12, 5, lock(2, Write, 3, 1)).unwrap();
    assert_eq!(table.wait(13, 5, lock(3, Write, 1, 1)), Err(35));
    assert_eq!(table.pending(13), None);
    table.cancel(12);
    assert!(table.wait(13, 5, lock(3, Write, 1, 1)).is_ok());
}

#[test]
fn release_wakes_once_and_close_or_signal_cannot_retarget_a_waiter() {
    for mode in 0..3 {
        let mut r = runtime();
        let request = lock(2, Write, 0, 1);
        assert!(r.record_locks.apply(lock(1, Write, 0, 0)).unwrap());
        r.record_locks.wait(1, 4, request).unwrap();
        assert!(r.park_readiness_wait(
            1,
            ReadinessWait {
                context: LinuxSyscallContext {
                    number: 72,
                    args: [4, 7, usize::MAX, 0, 0, 0]
                },
                unix_io_resource: 0,
                entries: [PollFd::EMPTY; PollFd::INLINE],
                count: 0,
                sources: READY_RECORD_LOCK,
                files_generation: 0,
                unix_interests: Default::default(),
                deadline: None,
                select: false,
            }
        ));
        wake_readiness_waiters(&mut r, READY_RECORD_LOCK);
        assert_eq!(r.record_locks.pending(1), Some(request));
        RETURNS.with(|v| assert!(v.borrow().is_empty()));
        match mode {
            0 => assert!(!r.record_locks.close(2, 5, 9)),
            1 => assert!(r.record_locks.close(2, 4, 9)),
            _ => assert_eq!(r.clear_readiness_wait(1), Some(0)),
        }
        assert!(r.record_locks.release(1));
        r.readiness_changes |= READY_RECORD_LOCK;
        poll_wait::handle_readiness_changes(&mut r);
        wake_readiness_waiters(&mut r, READY_RECORD_LOCK);
        assert_eq!(r.record_locks.pending(1), None);
        assert!(r.managed[0].readiness_wait.is_none());
        assert_eq!(r.record_locks.is_empty(), mode != 0);
        RETURNS.with(|v| match mode {
            0 => assert_eq!(&*v.borrow(), &[(101, 0)]),
            1 => assert_eq!(&*v.borrow(), &[(101, -(EBADF as isize))]),
            _ => assert!(v.borrow().is_empty()),
        });
    }
}

#[test]
fn description_locks_share_ranges_across_aliases_but_not_reused_slots() {
    let mut table = Table::default();
    table.duplicate(3, 0).unwrap();
    let id = table.description(0).unwrap();
    let held = lock(1, Write, 2, 5).for_description(id);
    assert!(table.apply(held).unwrap());
    assert_eq!(table.conflict(lock(id, Read, 1, 2)).unwrap().pid as i32, -1);
    assert!(!table.release(id));
    assert!(!table.close(id, 0, 9));
    assert!(!table.dropped(3));
    let reopened = table.description(3).unwrap();
    assert_ne!(id, reopened);
    assert_eq!(table.conflict(held.for_description(reopened)), Some(held));
    assert_eq!(table.conflict(held), None);
    table.duplicate(0, 4).unwrap();
    assert!(!table.dropped(0));
    assert!(table.dropped(4));
    assert!(table.is_empty());
}

#[test]
fn blocked_ofd_lock_is_not_a_traditional_deadlock_edge_and_cancels_on_final_drop() {
    let mut table = Table::default();
    let a = table.description(9).unwrap();
    let b = table.description(10).unwrap();
    for (tid, id, first) in [(11, a, 1), (12, b, 2)] {
        assert!(table.apply(lock(tid, Write, first, 1).for_description(id)).unwrap());
        table.wait(tid, 7, lock(tid, Write, 3 - first, 1).for_description(id)).unwrap();
    }
    assert!(!table.close(11, 7, 9));
    assert!(table.dropped(9));
    assert!(table.pending(11).is_none());
    assert!(table.apply(table.pending(12).unwrap()).unwrap());
    assert!(table.dropped(10));
    assert!(table.is_empty());
}
