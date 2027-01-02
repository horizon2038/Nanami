//! Exercise Alter CPU accounting with a deterministic local counter.
use super::*;

const HZ: usize = 1_000_000_000;

fn at(ns: usize) {
    FAKE.with_borrow_mut(|f| {
        f.ticks = ns;
        // Deliberately different offset and scale from the timer.
        f.local_stamp = Some(53 + 7 * ns as u64);
    });
}

fn start() -> Runtime {
    let r = runtime(HZ);
    FAKE.with_borrow_mut(|f| f.continuous_hz = Some(HZ));
    at(0);
    r
}

fn same_cpu_group() -> Runtime {
    let mut r = start();
    for pid in 1..=4 {
        r.managed[pid - 1].tgid = 1;
        r.note_guest_cpu(pid, Some(0));
    }
    r.resume_guest(1, 1).unwrap();
    r
}

#[test]
fn consecutive_single_wakes_credit_the_shared_interval_to_the_observed_runner() {
    let mut r = same_cpu_group();
    at(100);
    r.resume_guest_by(2, 2, Some(1)).unwrap();
    at(300);
    r.resume_guest_by(3, 3, Some(2)).unwrap();
    at(330);
    r.pause_guest(1);
    at(530);
    r.resume_guest_by(4, 4, Some(3)).unwrap();
    assert_eq!(r.thread_cpu_ns(1, 530, HZ), Some(110));
    assert_eq!(r.thread_cpu_ns(2, 530, HZ), Some(200));
    assert_eq!(r.thread_cpu_ns(3, 530, HZ), Some(220));
    assert_eq!(r.thread_cpu_ns(4, 530, HZ), Some(0));
    assert_eq!(r.process_cpu_ns(1, 530, HZ), Some(530));
}

#[test]
fn ordinary_resumes_and_failed_wakes_cannot_claim_a_preceding_interval() {
    let mut r = same_cpu_group();
    at(100);
    r.resume_guest_by(2, 2, Some(1)).unwrap();
    at(200);
    FAKE.with_borrow_mut(|f| f.resume_error = true);
    assert!(r.resume_guest_by(3, 3, Some(2)).is_err());
    FAKE.with_borrow_mut(|f| f.resume_error = false);
    at(300);
    r.resume_guest(3, 3).unwrap();
    assert_eq!(r.thread_cpu_ns(1, 300, HZ), Some(200));
    assert_eq!(r.thread_cpu_ns(2, 300, HZ), Some(100));
    assert_eq!(r.thread_cpu_ns(3, 300, HZ), Some(0));
}

#[test]
fn single_wakes_preserve_prior_cpu_observations_across_many_rounds() {
    let mut r = same_cpu_group();
    let mut last = [0; 4];
    // Three runnable members for 30 ns, two for 200 ns and one for
    // 100 ns each round. Each interval divides exactly.
    for round in 0..96 {
        let a = (2 * round) % 4 + 1;
        let b = a % 4 + 1;
        let c = b % 4 + 1;
        let start = round * 330;
        at(start + 100);
        r.resume_guest_by(b, b, Some(a)).unwrap();
        at(start + 300);
        r.resume_guest_by(c, c, Some(b)).unwrap();
        at(start + 330);
        r.pause_guest(a);
        r.pause_guest(b);
        if round % 7 == 4 || round == 95 {
            let mut sum = 0;
            for (i, value) in last.iter_mut().enumerate() {
                let current = r.thread_cpu_ns(i + 1, start + 330, HZ).unwrap();
                assert!(current >= *value);
                *value = current;
                sum += current;
            }
            assert_eq!(sum, start + 330);
            assert_eq!(r.process_cpu_ns(c, start + 330, HZ), Some(sum));
        }
    }
}

#[test]
fn wake_observations_do_not_cross_cpu_reads_migrations_class_changes_or_other_resumes() {
    for action in 0..6 {
        let mut r = same_cpu_group();
        at(100);
        r.resume_guest_by(2, 2, Some(1)).unwrap();
        at(200);
        match action {
            0 => assert_eq!(r.thread_cpu_ns(1, 200, HZ), Some(150)),
            1 => assert_eq!(r.process_cpu_ns(1, 200, HZ), Some(200)),
            2 => {
                r.note_guest_cpu(2, Some(1));
                r.note_guest_cpu(2, Some(0));
            }
            3 => {
                r.note_guest_nice(1, 19);
                r.note_guest_nice(1, 0);
            }
            4 => {
                r.resume_guest(4, 4).unwrap();
                r.pause_guest(4);
            }
            _ => {
                r.pause_guest(1);
                r.resume_guest(1, 1).unwrap();
            }
        }
        at(300);
        r.resume_guest_by(3, 3, Some(2)).unwrap();
        assert_eq!(r.thread_cpu_ns(1, 300, HZ), Some(200), "action={action}");
        assert_eq!(r.thread_cpu_ns(2, 300, HZ), Some(100));
    }
}

#[test]
fn no_wake_adjustment_without_a_short_unambiguous_chain_in_one_group() {
    for setup in 0..5 {
        let mut r = same_cpu_group();
        match setup {
            0 => r.managed[1].tgid = 2,
            1 => r.note_guest_cpu(3, Some(1)),
            2 => r.note_guest_nice(3, 19),
            _ => {}
        }
        at(100);
        let by = if setup == 3 { None } else { Some(1) };
        r.resume_guest_by(2, 2, by).unwrap();
        let end = if setup == 4 { 100_000_100 } else { 300 };
        at(end);
        r.resume_guest_by(3, 3, Some(2)).unwrap();
        assert_eq!(r.thread_cpu_ns(1, end, HZ), Some(100 + (end - 100) / 2));
        assert_eq!(r.thread_cpu_ns(2, end, HZ), Some((end - 100) / 2));
    }
    let mut r = same_cpu_group();
    r.resume_guest(4, 4).unwrap();
    at(100);
    r.resume_guest_by(2, 2, Some(1)).unwrap();
    at(400);
    r.resume_guest_by(3, 3, Some(2)).unwrap();
    assert_eq!(r.thread_cpu_ns(1, 400, HZ), Some(150));
    assert_eq!(r.thread_cpu_ns(2, 400, HZ), Some(100));
    assert_eq!(r.thread_cpu_ns(4, 400, HZ), Some(150));
}

fn reads() -> usize {
    FAKE.with_borrow(|f| f.clock_reads)
}

#[test]
fn bursts_of_short_sleeps_use_bounded_storage_and_only_one_fresh_query() {
    let mut r = start();
    r.resume_guest(1, 1).unwrap();
    for i in 1..=8 {
        at(i * 100 - 25);
        r.pause_guest(1);
        r.pause_guest(1);
        at(i * 100);
        r.resume_guest(1, 1).unwrap();
        r.resume_guest(1, 1).unwrap();
    }
    assert_eq!(reads(), 1);
    at(850);
    r.pause_guest(1);
    assert_eq!(reads(), 2);
    at(880);
    r.resume_guest(1, 1).unwrap();
    at(900);
    let mut ts = [0usize; 2];
    r.posix_scratch = ts.as_mut_ptr() as Word;
    assert_eq!(sys_clock_gettime(&mut r, 1, 3, 1), Ok(0));
    assert_eq!(ts, [0, 670]);
    assert_eq!(reads(), 3);
    at(1_000_000_000);
    r.pause_guest(1);
    assert_eq!(reads(), 4);
    assert_eq!(r.thread_cpu_ns(1, 1_000_000_000, HZ), Some(999_999_770));
}

#[test]
fn calibrated_transitions_do_not_depend_on_a_later_stamp() {
    let mut r = start();
    r.clock_reader.native_offset = Some(0);
    r.resume_guest(1, 1).unwrap();
    at(75);
    r.pause_guest(1);
    // A missing stamp at a later observation cannot erase an interval
    // whose endpoints were both available in calibrated nanoseconds.
    at(100);
    FAKE.with_borrow_mut(|f| f.local_stamp = None);
    assert_eq!(r.thread_cpu_ns(1, 100, HZ), Some(75));
    at(150);
    r.resume_guest(1, 1).unwrap();
    at(175);
    assert_eq!(r.thread_cpu_ns(1, 175, HZ), Some(100));
}

#[test]
fn pending_pause_is_charged_to_the_old_group_before_slot_reuse() {
    let mut r = start();
    r.managed[1].tgid = 1;
    r.resume_guest(2, 2).unwrap();
    at(75);
    r.pause_guest(2);
    assert_eq!(reads(), 1);
    at(98);
    r.retire_cpu_time(1);
    r.managed[1] = Process {
        pid: 9,
        tgid: 9,
        ..Process::default()
    };
    at(123);
    r.resume_guest(9, 2).unwrap();
    at(163);
    assert_eq!(r.process_cpu_ns(1, 163, HZ), Some(75));
    assert_eq!(r.thread_cpu_ns(9, 163, HZ), Some(40));
}

#[test]
fn lost_sources_do_not_bridge_sleep_or_corrupt_the_runnable_count() {
    for fault in 0..4 {
        let mut r = start();
        r.resume_guest(1, 1).unwrap();
        at(60);
        assert_eq!(r.thread_cpu_ns(1, 60, HZ), Some(60));
        at(85);
        r.pause_guest(1);
        at(100_000);
        FAKE.with_borrow_mut(|f| match fault {
            0 => f.local_stamp = None,
            1 => f.local_stamp = Some(1),
            2 => f.continuous_hz = None,
            _ => {}
        });
        assert_eq!(
            r.thread_cpu_ns(1, 100_000, if fault == 3 { 0 } else { HZ }),
            Some(60)
        );
        at(200_000);
        r.resume_guest(1, 1).unwrap();
        at(200_030);
        assert_eq!(r.thread_cpu_ns(1, 200_030, HZ), Some(90));
    }
}

#[test]
fn replay_matches_sampling_each_change_across_cpu_and_priority_changes() {
    fn run(batch: bool, calibrated: bool) -> (Vec<[Word; 5]>, usize) {
        let mut r = start();
        r.clock_reader.native_offset = calibrated.then_some(0);
        if !batch {
            FAKE.with_borrow_mut(|f| f.continuous_hz = None);
        }
        for pid in 1..=4 {
            r.managed[pid - 1].tgid = 1;
            r.note_guest_cpu(pid, Some(pid % 2));
        }
        let mut observed = Vec::new();
        let mut now = 0;
        let mut rng = 7u32;
        for step in 1..=4096 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let pid = 1 + (rng >> 30) as Word;
            now += (1 + rng % 200) as Word;
            if step % 119 == 0 {
                now += 10_000_000;
            }
            at(now);
            match (rng >> 21) % 32 {
                0 => r.note_guest_cpu(pid, Some((rng % 3) as Word)),
                1 => r.note_guest_nice(pid, (rng % 20) as i32),
                2..=16 => r.pause_guest(pid),
                _ => r.resume_guest(pid, pid).unwrap(),
            }
            if step % 64 == 0 {
                let mut row = [0; 5];
                row[0] = r.process_cpu_ns(1, now, HZ).unwrap();
                for (tid, ns) in row.iter_mut().enumerate().skip(1) {
                    *ns = r.thread_cpu_ns(tid, now, HZ).unwrap();
                }
                observed.push(row);
            }
        }
        (observed, reads())
    }
    let (direct, full_reads) = run(false, false);
    let (replayed, batch_reads) = run(true, false);
    let (local, _) = run(true, true);
    assert_eq!(direct, local);
    assert_eq!(direct, replayed);
    assert!(batch_reads * 4 < full_reads);
}
