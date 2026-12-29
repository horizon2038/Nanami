#[path = "../../nanami/src/nanami_core/alpha/vm_worker/window.rs"]
mod window;
use nanami_uapi::os::*;
use window::*;

const BASE: usize = 1 << 32;

fn grant() -> Window {
    Window {
        supervisor: 17,
        pid: 42,
        base: BASE,
        count: PAGES,
        ..Window::default()
    }
}

#[derive(Default)]
struct Mock {
    events: Vec<(usize, usize)>,
    fail: bool,
}

impl Leaves for Mock {
    type Error = ();
    fn zero(&mut self, i: usize) {
        self.events.push((i, 8));
    }
    fn map(&mut self, i: usize, va: usize, r: usize) -> Result<(), ()> {
        assert_eq!(va, BASE + PAGE * i);
        self.events.push((i, r));
        if self.fail {
            return Err(());
        }
        Ok(())
    }
    fn unmap(&mut self, i: usize, va: usize) -> Result<(), ()> {
        assert_eq!(va, BASE + PAGE * i);
        self.events.push((i, 0));
        if self.fail {
            return Err(());
        }
        Ok(())
    }
}

#[test]
fn never_cross_a_leaf_table_or_wrap() {
    assert_eq!(Window::capacity(BASE), PAGES);
    assert_eq!(Window::capacity(BASE - PAGE), 0);
    assert_eq!(Window::capacity(BASE + (1 << 21) - PAGE), 1);
    assert_eq!(Window::capacity((1 << 47) - 2 * PAGE), 2);
    assert_eq!(Window::capacity(1 << 47), 0);
    assert_eq!(Window::capacity(usize::MAX & !(PAGE - 1)), 0);
}

#[test]
fn rejected_requests_do_not_modify_memory() {
    let mut w = grant();
    let mut m = Mock::default();
    for (caller, pid, va, op, rights) in [
        (0, 42, BASE, VM_PAGE_NEW, 3),
        (18, 42, BASE, VM_PAGE_NEW, 3),
        (17, 41, BASE, VM_PAGE_NEW, 3),
        (17, 42, BASE + 1, VM_PAGE_NEW, 3),
        (17, 42, BASE + PAGES * PAGE, VM_PAGE_NEW, 3),
        (17, 42, BASE - PAGE, VM_PAGE_NEW, 3),
        (17, 42, BASE, VM_PAGE_BACKED, 3),
        (17, 42, BASE, VM_PAGE_PRIVATE, 0),
        (17, 42, BASE, VM_PAGE_RELEASE, 0),
        (17, 42, BASE, VM_PAGE_PROTECT, 7),
        (17, 42, BASE, VM_PAGE_NEW, 1),
        (17, 42, BASE, 295, 3),
    ] {
        assert_eq!(w.apply(&mut m, caller, pid, va, op, rights), Ok(false));
    }
    assert!(m.events.is_empty());
}

#[test]
fn zero_new_reuse_and_preserve_across_protection() {
    let mut w = grant();
    let mut m = Mock::default();
    for (op, rights, expected) in [
        (VM_PAGE_EMPTY, 0, true),
        (VM_PAGE_NEW, 3, true),
        (VM_PAGE_EMPTY, 0, false),
        (VM_PAGE_NEW, 3, false),
        (VM_PAGE_BACKED, 1, true),
        (VM_PAGE_PRIVATE, 0, true),
        (VM_PAGE_PROTECT, 3, true),
        (VM_PAGE_RELEASE, 0, true),
        (VM_PAGE_PRIVATE, 0, false),
        (VM_PAGE_NEW, 3, true),
    ] {
        assert_eq!(
            w.apply(&mut m, 17, 42, BASE + 2 * PAGE, op, rights),
            Ok(expected)
        );
    }
    assert_eq!(
        m.events,
        [
            (2, 8),
            (2, 3),
            (2, 0),
            (2, 1),
            (2, 0),
            (2, 3),
            (2, 0),
            (2, 8),
            (2, 3)
        ]
    );
    assert_eq!((w.maps, w.protects, w.unmaps), (2, 2, 1));
    assert_eq!(w.rights[2], 3);
}

#[test]
fn no_reuse_or_retry_after_unconfirmed_publish_or_removal() {
    for present in [false, true] {
        let mut w = grant();
        let mut m = Mock::default();
        if present {
            assert_eq!(w.apply(&mut m, 17, 42, BASE, VM_PAGE_NEW, 3), Ok(true));
        }
        m.fail = true;
        let (op, r) = if present {
            (VM_PAGE_RELEASE, 0)
        } else {
            (VM_PAGE_NEW, 3)
        };
        assert_eq!(w.apply(&mut m, 17, 42, BASE, op, r), Err(()));
        assert_eq!(w.uncertain, 1);
        m.fail = false;
        m.events.clear();
        assert_eq!(w.apply(&mut m, 17, 42, BASE, VM_PAGE_NEW, 3), Ok(false));
        assert!(m.events.is_empty());
    }
}

#[test]
fn handoff_never_exposes_a_partial_transition() {
    use std::sync::Barrier;
    let shared = Shared::new();
    let barrier = Barrier::new(2);
    shared.exchange(grant());
    std::thread::scope(|s| {
        s.spawn(|| {
            shared
                .try_with(|w| {
                    w.rights[0] = 3;
                    barrier.wait();
                    barrier.wait();
                    w.rights[1] = 1;
                })
                .unwrap()
        });
        barrier.wait();
        assert!(shared.try_with(|_| ()).is_none());
        barrier.wait();
        let old = shared.exchange(Window::default());
        assert_eq!(old.rights[..2], [3, 1]);
        assert_eq!(shared.try_with(|w| w.pid), Some(0));
    });
}

#[test]
fn contended_core_does_not_block_a_different_core() {
    let a = Shared::new();
    let b = Shared::new();
    a.exchange(grant());
    b.exchange(grant());
    a.try_with(|_| {
        assert!(a.try_with(|_| ()).is_none());
        assert_eq!(
            b.try_with(|w| w.apply(&mut Mock::default(), 17, 42, BASE, VM_PAGE_NEW, 3)),
            Some(Ok(true))
        );
    })
    .unwrap();
    assert_eq!(b.exchange(Window::default()).maps, 1);
    assert_eq!(a.exchange(Window::default()).maps, 0);
}

#[test]
fn parallel_grants_require_disjoint_cores_and_memory_owners() {
    let current = Scope { cpu: 1, owner: 22 };
    assert!(!current.independent(current));
    assert!(!current.independent(Scope { cpu: 1, owner: 23 }));
    assert!(!current.independent(Scope { cpu: 2, owner: 22 }));
    assert!(current.independent(Scope { cpu: 2, owner: 23 }));
}

#[test]
fn scratch_runs_are_maximal_disjoint_and_cover_only_requested_slots() {
    for mask in 0..(1u16 << PAGES) {
        let mut covered = 0;
        let mut last = None;
        for (first, count) in runs(mask | 0xff00) {
            assert!(count > 0 && first + count <= PAGES);
            assert!(last.is_none_or(|end| end < first));
            last = Some(first + count);
            covered |= ((1u16 << count) - 1) << first;
        }
        assert_eq!(covered, mask);
    }
}

#[test]
fn cow_authority_never_crosses_the_checked_cluster_or_accepts_a_plain_fault() {
    let span = VM_RECEIVER_SPAN;
    let grant = BASE | VM_RECEIVER_COW;
    assert_eq!(vm_cow_interval(BASE, span), Some(BASE));
    assert_eq!(vm_cow_interval(BASE + PAGE, span), None);
    assert_eq!(vm_cow_interval(BASE + PAGE, 2 * span), Some(BASE + span));
    assert_eq!(vm_cow_interval(usize::MAX - PAGE, span), None);
    assert_eq!(vm_cow_interval(1 << 47, span), None);
    for offset in (0..span).step_by(PAGE) {
        assert!(vm_cow_contains(grant, grant + offset));
        assert!(!vm_cow_contains(grant, BASE + offset));
        assert!(!vm_cow_contains(grant, grant + offset + 2));
    }
    assert!(!vm_cow_contains(grant, grant - PAGE));
    assert!(!vm_cow_contains(grant, grant + span));
    assert!(!vm_cow_contains(BASE, grant));
    assert!(!vm_cow_contains(grant + PAGE, grant + PAGE));
    assert!(!vm_cow_contains(1, 1));
}

#[test]
fn supervisor_port_rejects_truncated_requests_and_unrelated_authority() {
    for (code, words) in [
        (OS_REQUEST_PROCESS_FORK, 5), (OS_REQUEST_PROCESS_THREAD_CREATE, 5),
        (OS_REQUEST_PROCESS_PRIVATE_WRITE, 5), (OS_REQUEST_PROCESS_PRIVATE_SNAPSHOT, 5),
        (OS_REQUEST_PROCESS_READ_VIEW, 5), (OS_REQUEST_PROCESS_WRITE_VIEW, 5),
        (OS_REQUEST_PROCESS_READ_VIEWS, 5), (OS_REQUEST_PROCESS_WRITE_VIEWS, 5),
        (OS_REQUEST_MAPPING_RELEASE_VIEWS, 5), (OS_REQUEST_MAPPING_RELEASE, 5),
        (OS_REQUEST_PROCESS_MAP_INITIALIZED_PROTECTED, 5), (OS_REQUEST_PROCESS_MAPPING_PROTECT, 5),
        (OS_REQUEST_PROCESS_PREFER_SUPERVISOR, 5), (OS_REQUEST_PROCESS_BURST_PLACEMENT, 5),
        (OS_REQUEST_VM_WORKER_GRANT, 3), (OS_REQUEST_PROCESS_KILL, 3), (OS_REQUEST_PROCESS_REAP, 2),
        (OS_REQUEST_PROCESS_STATUS, 2), (OS_REQUEST_PROCESS_ALIVE, 2),
    ] {
        for n in 0..=6 { assert_eq!(vm_supervisor_request(code, n), n == words); }
    }
    for n in 0..=6 {
        assert_eq!(vm_supervisor_request(OS_REQUEST_PROCESS_POPULATE_SNAPSHOT, n), matches!(n, 4 | 5));
    }
    for code in [OS_REQUEST_EXIT, OS_REQUEST_PROCESS_EXEC_MEMORY, OS_REQUEST_PROCESS_SPAWN,
                 OS_REQUEST_MAPPING_SHARE, OS_REQUEST_PROCESS_MAP_ANONYMOUS,
                 OS_REQUEST_PROCESS_SEAL_CAPABILITIES, OS_REQUEST_PROCESS_BALANCE_LOCAL_WORKER,
                 VM_RECEIVER_FAULT, OS_REQUEST_VM_WORKER_BIND, OS_REQUEST_VM_WORKER_PAGE] {
        for n in 0..=6 { assert!(!vm_supervisor_request(code, n)); }
    }
}

#[test]
fn only_explicit_sparse_guest_releases_are_admissible() {
    assert_eq!(vm_sparse_release_target(42, OS_MAPPING_RELEASE_ALLOW_HOLES), Some(42));
    assert_eq!(vm_sparse_release_target(0, OS_MAPPING_RELEASE_ALLOW_HOLES), None);
    for flags in [0, 2, 3, usize::MAX] {
        assert_eq!(vm_sparse_release_target(42, flags), None);
    }
}
