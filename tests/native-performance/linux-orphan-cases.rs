//! Included by the production signal/lifecycle harness; no orphan algorithm is mocked.
use super::*;

fn add(r: &mut Runtime, pid: Word, parent: Word, group: Word, scope: Word) {
    let mut process = r.managed[0];
    process.pid = pid;
    process.tgid = group;
    process.parent_pid = parent;
    process.child_subreaper = false;
    process.orphaned = false;
    process.children_may_exist = false;
    process.rootfs.leader = scope;
    process.exited = false;
    process.exit_status = 0;
    process.pcb = pid + 100;
    process.signal_state = Box::into_raw(Box::new(Signals::new())) as Word;
    r.managed.push(process);
    let parent_group = r.thread_group(parent);
    if let Some(parent) = r.managed_process_mut(parent_group) {
        parent.children_may_exist = true;
    }
}

fn exit(r: &mut Runtime, pid: Word, status: Word) {
    r.mark_process_exited(pid, status);
    delivery::notify_child(r, pid, 1, status);
}

#[test]
fn adoption_revokes_each_live_thread_before_the_parent_changes() {
    let mut r = Runtime::new();
    add(&mut r, 20, 10, 20, 0);
    add(&mut r, 30, 20, 30, 0);
    add(&mut r, 31, 20, 30, 0);
    add(&mut r, 32, 10, 32, 0);
    exit(&mut r, 20, 7);
    BACKEND.with_borrow(|b| assert_eq!(b.revocations, [(30, 20), (31, 20)]));
    for pid in [30, 31] {
        assert_eq!(r.managed_process(pid).unwrap().parent_pid, 0);
    }
}

#[test]
fn a_failed_orphan_handback_stops_the_stale_receiver() {
    let mut r = Runtime::new();
    add(&mut r, 20, 10, 20, 0);
    add(&mut r, 30, 20, 30, 0);
    BACKEND.with_borrow_mut(|b| b.fail_suspend = true);
    exit(&mut r, 20, 7);
    BACKEND.with_borrow(|b| {
        assert_eq!(b.revocations, [(30, 20)]);
        assert!(b.calls.contains(&"kill"));
    });
}

#[test]
fn live_orphans_are_adopted_then_reaped_without_losing_supervised_roots() {
    let mut r = Runtime::new();
    add(&mut r, 20, 10, 20, 0);
    add(&mut r, 30, 20, 30, 0);
    exit(&mut r, 20, 7);
    let orphan = r.managed_process(30).unwrap();
    assert_eq!(orphan.parent_pid, 0);
    assert!(orphan.orphaned && !orphan.exited);
    assert_eq!(r.managed_process(20).unwrap().exit_status, 7);
    assert!(BACKEND.with_borrow(|backend| backend.reaped.is_empty()));
    exit(&mut r, 30, 11);
    assert!(r.managed_process(30).is_none());
    assert!(BACKEND.with_borrow(|backend| backend.reaped == [30]));
    assert!(BACKEND.with_borrow(|backend| backend.pidfd_exits.contains(&30)));
    exit(&mut r, 10, 0);
    assert!(r.managed_process(10).is_some(), "external supervisor still needs its root status");
}

#[test]
fn already_dead_children_are_reaped_when_their_parent_terminates() {
    let mut r = Runtime::new();
    add(&mut r, 20, 10, 20, 0);
    add(&mut r, 30, 20, 30, 0);
    exit(&mut r, 30, 3);
    assert!(r.managed_process(30).is_some(), "default SIGCHLD keeps normal wait status");
    assert!(BACKEND.with_borrow(|backend| backend.reaped.is_empty()));
    exit(&mut r, 20, 0);
    assert!(r.managed_process(30).is_none());
    assert!(BACKEND.with_borrow(|backend| backend.reaped == [30]));
    assert!(r.managed_process(20).is_some());
}

#[test]
fn nearest_live_subreaper_adopts_and_receives_existing_zombie_status() {
    let mut r = Runtime::new();
    r.managed[0].child_subreaper = true;
    add(&mut r, 20, 10, 20, 0);
    r.managed_process_mut(20).unwrap().child_subreaper = true;
    r.managed_process_mut(20).unwrap().signals_mut().set_action(signals::SIGCHLD,
        Action { handler: 0x2000, ..Action::default() });
    add(&mut r, 30, 20, 30, 0);
    add(&mut r, 40, 30, 40, 0);
    exit(&mut r, 40, 23);
    exit(&mut r, 30, 0);
    let adopted = r.managed_process(40).unwrap();
    assert_eq!(adopted.parent_pid, 20);
    assert!(!adopted.orphaned && adopted.exited);
    assert!(r.managed_process(20).unwrap().children_may_exist);
    assert_eq!(adopted.exit_status, 23);
    assert!(BACKEND.with_borrow(|backend| backend.reaped.is_empty()));
    let state = r.managed_process_mut(20).unwrap().signals_mut();
    assert!(state.take_matching_record(signals::bit(signals::SIGCHLD)).is_some());
}

#[test]
fn leader_exit_defers_adoption_until_the_final_thread_terminates() {
    let mut r = Runtime::new();
    add(&mut r, 20, 10, 20, 0);
    add(&mut r, 21, 10, 20, 0);
    add(&mut r, 30, 20, 30, 0);
    add(&mut r, 31, 20, 30, 0);
    exit(&mut r, 20, 5);
    assert_eq!(r.managed_process(30).unwrap().parent_pid, 20);
    assert_eq!(r.managed_process(31).unwrap().parent_pid, 20);
    exit(&mut r, 21, 0);
    assert!(r.managed_process(21).is_none());
    for pid in [30, 31] {
        let process = r.managed_process(pid).unwrap();
        assert_eq!(process.parent_pid, 0);
        assert!(process.orphaned);
    }
    exit(&mut r, 30, 0);
    assert!(r.managed_process(30).is_some(), "the orphan's own worker still runs");
    exit(&mut r, 31, 0);
    assert!(r.managed_process(30).is_none());
    assert!(r.managed_process(31).is_none());
}

#[test]
fn a_subreaper_with_a_dead_leader_but_live_worker_still_adopts() {
    let mut r = Runtime::new();
    r.managed[0].child_subreaper = true;
    add(&mut r, 20, 10, 20, 0);
    r.managed_process_mut(20).unwrap().child_subreaper = true;
    add(&mut r, 21, 10, 20, 0);
    add(&mut r, 30, 20, 30, 0);
    add(&mut r, 40, 30, 40, 0);
    exit(&mut r, 20, 0);
    exit(&mut r, 30, 0);
    assert_eq!(r.managed_process(40).unwrap().parent_pid, 20);
    assert!(!r.managed_process(40).unwrap().orphaned);
    exit(&mut r, 21, 0);
    assert_eq!(r.managed_process(40).unwrap().parent_pid, 10);
}

#[test]
fn adoption_honors_explicit_sigchld_ignore_and_nocldwait() {
    for action in [Action { handler: signals::SIG_IGN, ..Action::default() },
                   Action { flags: signals::SA_NOCLDWAIT, ..Action::default() }] {
        let mut r = Runtime::new();
        r.managed[0].child_subreaper = true;
        r.managed[0].signals_mut().set_action(signals::SIGCHLD, action);
        add(&mut r, 20, 10, 20, 0);
        add(&mut r, 30, 20, 30, 0);
        exit(&mut r, 30, 4);
        exit(&mut r, 20, 0);
        assert!(r.managed_process(30).is_none());
        assert!(r.managed_process(20).is_none());
        assert!(BACKEND.with_borrow(|backend| backend.reaped == [30, 20]));
    }
}

#[test]
fn failed_orphan_reap_retains_status_and_metadata_until_successful_retry() {
    let mut r = Runtime::new();
    add(&mut r, 20, 10, 20, 0);
    add(&mut r, 30, 20, 30, 0);
    exit(&mut r, 30, 17);
    BACKEND.with_borrow_mut(|backend| backend.fail_reap = Some(30));
    exit(&mut r, 20, 0);
    let retained = r.managed_process(30).unwrap();
    assert!(retained.exited && retained.orphaned);
    assert_eq!(retained.exit_status, 17);
    assert!(BACKEND.with_borrow(|backend| backend.reaped.is_empty()));
    BACKEND.with_borrow_mut(|backend| backend.fail_reap = None);
    delivery::notify_child(&mut r, 30, 1, 17);
    assert!(r.managed_process(30).is_none());
    assert!(BACKEND.with_borrow(|backend| backend.reaped == [30]));
}

#[test]
fn adoption_never_crosses_execution_context_or_personality_boundaries() {
    let mut r = Runtime::new();
    r.managed[0].rootfs.leader = 10;
    r.managed[0].child_subreaper = true;
    add(&mut r, 20, 10, 20, 20);
    add(&mut r, 30, 20, 30, 20);
    add(&mut r, 40, 20, 40, 40);
    add(&mut r, 50, 20, 50, 20);
    r.managed_process_mut(50).unwrap().personality = OsPersonality::FreeBsd;
    exit(&mut r, 20, 0);
    assert_eq!(r.managed_process(30).unwrap().parent_pid, 0);
    assert!(r.managed_process(30).unwrap().orphaned);
    assert_eq!(r.managed_process(40).unwrap().parent_pid, 20);
    assert_eq!(r.managed_process(50).unwrap().parent_pid, 20);
}

#[test]
fn ancestry_cycles_decline_to_the_implicit_reaper_without_allocating_a_visited_set() {
    let mut r = Runtime::new();
    add(&mut r, 20, 10, 20, 0);
    add(&mut r, 30, 20, 30, 0);
    r.managed[0].parent_pid = 20;
    exit(&mut r, 20, 0);
    assert!(r.managed_process(30).unwrap().orphaned);
    assert_eq!(r.managed_process(30).unwrap().parent_pid, 0);
}

#[test]
fn stopped_and_continued_parents_do_not_orphan_live_children() {
    let mut r = Runtime::new();
    add(&mut r, 20, 10, 20, 0);
    add(&mut r, 30, 20, 30, 0);
    delivery::notify_child(&mut r, 20, 5, signals::SIGSTOP);
    delivery::notify_child(&mut r, 20, 6, signals::SIGCONT);
    let child = r.managed_process(30).unwrap();
    assert_eq!(child.parent_pid, 20);
    assert!(!child.orphaned);
    assert!(BACKEND.with_borrow(|backend| backend.reaped.is_empty()));
}
