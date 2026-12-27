//! Production membership transitions against a full-table independent oracle.
#![allow(dead_code)]
extern crate alloc;
type Word = usize;
extern crate self as nanami_runtime;
#[path = "../../nanami/servers/apps/alter/shared/src/common/abi.rs"]
mod abi;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/task_slots.rs"]
mod task_slots;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/vm_member_set.rs"]
mod vm_member_set;
use vm_member_set::VmMembers;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/process_index.rs"]
mod process_index;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/vm_members.rs"]
mod production;

#[derive(Clone, Copy)]
struct Process {
    pid: Word,
    vm_group: Word,
    vm_members: VmMembers,
}
impl Process {
    const EMPTY: Self = Self {
        pid: 0,
        vm_group: 0,
        vm_members: VmMembers::EMPTY,
    };
}
struct Runtime {
    managed: Vec<Process>,
    index: process_index::ProcessIndex,
}
impl Runtime {
    fn new(size: usize) -> Self {
        Self {
            managed: vec![Process::EMPTY; size],
            index: process_index::ProcessIndex::new(),
        }
    }
    fn managed_process(&self, pid: Word) -> Option<&Process> {
        self.index
            .find(&self.managed, pid, |p| (p.pid != 0).then_some(p.pid))
            .map(|index| &self.managed[index])
    }
    fn install(&mut self, slot: usize, pid: Word) {
        if self.managed[slot].pid != 0 {
            self.forget_vm_member(slot);
        }
        self.managed[slot] = Process {
            pid,
            vm_group: pid,
            vm_members: VmMembers::singleton(slot),
        };
    }
    fn remove(&mut self, slot: usize) {
        self.forget_vm_member(slot);
        self.managed[slot] = Process::EMPTY;
    }
}
fn check(runtime: &Runtime) {
    for process in &runtime.managed {
        if process.pid == 0 {
            continue;
        }
        let actual: Vec<_> = runtime
            .vm_member_indices(process.pid)
            .filter(|&index| {
                runtime.managed[index].pid != 0
                    && runtime.managed[index].vm_group == process.vm_group
            })
            .collect();
        let expected: Vec<_> = runtime
            .managed
            .iter()
            .enumerate()
            .filter_map(|(index, peer)| {
                (peer.pid != 0 && peer.vm_group == process.vm_group).then_some(index)
            })
            .collect();
        assert_eq!(actual, expected, "pid={}", process.pid);
        if let vm_member_set::MemberIndices::Indexed(mask, 0) = runtime.vm_member_indices(process.pid)
        {
            assert_eq!(mask.indices().collect::<Vec<_>>(), expected);
        }
    }
}

#[test]
fn set_boundaries_sorted_order_and_unknown_leader_fallback_never_alias_pid_bits() {
    for len in 0..=VmMembers::CAPACITY + 2 {
        let set = (0..VmMembers::CAPACITY).rev().fold(VmMembers::EMPTY, VmMembers::with);
        assert_eq!(
            set.bounded(len).indices().collect::<Vec<_>>(),
            (0..len.min(VmMembers::CAPACITY)).collect::<Vec<_>>()
        );
    }
    assert!(VmMembers::singleton(usize::MAX).is_empty());
    let mut runtime = Runtime::new(128);
    for (slot, pid) in [(0, 999999), (63, 1), (64, 129), (127, 257)] {
        runtime.install(slot, pid);
    }
    runtime.share_vm_members(0, 63);
    runtime.share_vm_members(63, 127);
    runtime.share_vm_members(127, 64);
    check(&runtime);
    runtime.remove(0);
    check(&runtime);
    // The group's original PID is gone; asking by that identifier still uses
    // the old full-table candidate enumeration rather than claiming no peers.
    assert_eq!(runtime.vm_member_indices(999999).count(), 128);
    runtime.install(0, 65537);
    check(&runtime);
    assert_eq!(
        runtime.managed[63].vm_members.indices().collect::<Vec<_>>(),
        [63, 64, 127]
    );
    runtime.detach_vm_member(64);
    check(&runtime);
}

#[test]
fn every_live_group_matches_linear_oracle_through_install_join_exec_remove_and_slot_reuse() {
    let mut seed = 0x7a50b17u64;
    for size in [1, 8, 64, 65, 128, 129, 192, 193, 256, 257, 448, 449] {
        let mut runtime = Runtime::new(size);
        let mut pid = 65537;
        for step in 0..1500 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let target = seed as usize % size;
            let parent = (seed >> 21) as usize % size;
            match step % 5 {
                0 | 4 => {
                    runtime.install(target, pid);
                    pid += 129;
                }
                1 if parent != target && runtime.managed[parent].pid != 0 => {
                    // CLONE_VM installs a fresh PID/independent row first;
                    // it never moves an existing owner away from its old VM.
                    runtime.install(target, pid);
                    pid += 129;
                    runtime.share_vm_members(parent, target);
                }
                2 if runtime.managed[target].pid != 0 => {
                    // Match sys_execve's existing owner-with-peers preflight.
                    let current = runtime.managed[target];
                    if current.pid != current.vm_group
                        || !runtime.managed.iter().any(|peer| {
                            peer.pid != 0
                                && peer.pid != current.pid
                                && peer.vm_group == current.vm_group
                        })
                    {
                        runtime.detach_vm_member(target);
                    }
                }
                3 if runtime.managed[target].pid != 0 => runtime.remove(target),
                _ => {}
            }
            if step % 13 == 0 {
                check(&runtime);
            }
        }
        check(&runtime);
    }
}

#[test]
fn larger_tables_and_later_shrink_keep_full_semantics_without_a_new_capacity_limit() {
    let mut runtime = Runtime::new(128);
    for slot in 0..128 {
        runtime.install(slot, slot + 1);
    }
    runtime.share_vm_members(1, 127);
    runtime.managed.resize(260, Process::EMPTY);
    runtime.install(259, 10000);
    runtime.install(1, 10001);
    runtime.share_vm_members(259, 1);
    runtime.share_vm_members(1, 126);
    check(&runtime);
    runtime.remove(259);
    runtime.managed.truncate(128);
    check(&runtime);
    runtime.share_vm_members(126, 0);
    runtime.detach_vm_member(1);
    check(&runtime);
}

#[test]
fn hot_group_enumeration_visits_only_members_without_allocating_or_scanning_other_groups() {
    let mut runtime = Runtime::new(128);
    for slot in 0..128 {
        runtime.install(slot, 1000 + slot);
    }
    runtime.share_vm_members(1, 64);
    runtime.share_vm_members(64, 127);
    let mut visited = 0;
    for _ in 0..10000 {
        let mut members = runtime.vm_member_indices(1064);
        assert_eq!(members.next(), Some(1));
        assert_eq!(members.next(), Some(64));
        assert_eq!(members.next(), Some(127));
        assert_eq!(members.next(), None);
        visited += 3;
    }
    assert_eq!(visited, 30000); // Previous candidate traversal:1,280,000.
    assert_eq!(core::mem::size_of::<VmMembers>(), VmMembers::CAPACITY / 8);
}

#[test]
fn desktop_worker_bursts_extend_in_place_and_reuse_root_and_directory_slots() {
    const LIMIT: usize = abi::ALTER_MANAGED_PROCESS_MAX;
    assert_eq!(abi::ALTER_FLAT_PCB_COUNT, 192);
    assert_eq!(LIMIT, 448);
    let mut runtime = Runtime::new(0);
    runtime.managed = task_slots::new();
    assert!(runtime.managed.is_empty());
    let first = runtime.managed.as_ptr();
    let next = |r: &mut Runtime| {
        task_slots::available(&mut r.managed, Process::EMPTY, |row| row.pid == 0)
    };
    for slot in 0..LIMIT {
        assert_eq!(next(&mut runtime), Some(slot));
        assert_eq!(next(&mut runtime), Some(slot)); // failed create before installation
        assert_eq!(runtime.managed.len(), slot + 1);
        runtime.install(slot, slot + 1);
        if slot > 0 { runtime.share_vm_members(0, slot); }
    }
    assert_eq!(next(&mut runtime), None);
    assert_eq!(runtime.managed.as_ptr(), first);
    check(&runtime);
    runtime.remove(127);
    runtime.remove(LIMIT - 1);
    assert_eq!(next(&mut runtime), Some(127));
    runtime.install(127, LIMIT + 1);
    assert_eq!(next(&mut runtime), Some(LIMIT - 1));
    runtime.install(LIMIT - 1, LIMIT + 2);
    runtime.share_vm_members(127, LIMIT - 1);
    runtime.detach_vm_member(128);
    check(&runtime);
}

#[test]
fn after_a_worker_burst_only_the_empty_tail_leaves_the_active_table() {
    let mut runtime = Runtime::new(0);
    runtime.managed = task_slots::new();
    let table = runtime.managed.as_ptr();
    let limit = abi::ALTER_MANAGED_PROCESS_MAX;
    let next = |r: &mut Runtime| {
        task_slots::available(&mut r.managed, Process::EMPTY, |p| p.pid == 0)
    };
    let trim = |r: &mut Runtime| task_slots::trim(&mut r.managed, |p| p.pid == 0);
    for i in 0..limit {
        assert_eq!(next(&mut runtime), Some(i));
        runtime.install(i, 100 + i);
    }
    runtime.share_vm_members(0, 256);
    // Warm the index at a high slot, then remove the task. Its stale
    // lookup must miss both after shrinking and after slot reuse.
    assert!(runtime.managed_process(99 + limit).is_some());
    for i in (1..limit).filter(|&i| i != 256) { runtime.remove(i); }
    trim(&mut runtime);
    assert_eq!(runtime.managed.len(), 257);
    assert!(runtime.managed_process(99 + limit).is_none());
    check(&runtime);
    runtime.remove(256);
    trim(&mut runtime);
    assert_eq!(runtime.managed.len(), 1);
    check(&runtime);
    assert_eq!(next(&mut runtime), Some(1));
    trim(&mut runtime); // launch failed before installation
    assert_eq!(runtime.managed.len(), 1);
    runtime.remove(0);
    trim(&mut runtime);
    assert!(runtime.managed.is_empty());
    for i in 0..limit {
        assert_eq!(next(&mut runtime), Some(i));
        runtime.install(i, 5000 + i);
    }
    assert_eq!(runtime.managed.as_ptr(), table);
    assert!(runtime.managed_process(99 + limit).is_none());
    assert_eq!(runtime.managed_process(4999 + limit).unwrap().pid, 4999 + limit);
}

#[test]
fn pcb_slots_do_not_wrap_into_service_or_sibling_capabilities() {
    use nanami_uapi::os::{TaskPcbSlot, OS_FORK_SHARE_READONLY, OS_TASK_PCB_DIRECTORY};
    let mut descriptors = std::collections::HashSet::new();
    for index in 0..abi::ALTER_MANAGED_PROCESS_MAX {
        let slot = task_slots::pcb_slot(index).unwrap();
        let (leaf, options) = slot.request();
        assert_eq!(TaskPcbSlot::decode(leaf, options, true), Some(slot));
        assert_eq!(TaskPcbSlot::decode(leaf, options | OS_FORK_SHARE_READONLY, false), Some(slot));
        let expected = if index < 192 {
            0x0800_0000_0000_0000 | ((40 + index) << 48)
        } else {
            0x10e8_0000_0000_0000 | ((index - 192) << 40)
        };
        assert_eq!(slot.descriptor(), Some(expected));
        assert!(descriptors.insert(expected));
    }
    for index in [448, usize::MAX] { assert_eq!(task_slots::pcb_slot(index), None); }
    for index in [0, 1, 7, 20, 21, 22, 256, usize::MAX] {
        assert_eq!(TaskPcbSlot::Root(index).descriptor(), None);
    }
    for index in [256, 257, usize::MAX] {
        assert_eq!(TaskPcbSlot::Directory(index).descriptor(), None);
    }
    assert_eq!(TaskPcbSlot::decode(40, OS_TASK_PCB_DIRECTORY | OS_FORK_SHARE_READONLY, true), None);
    assert_eq!(TaskPcbSlot::decode(40, 4, false), None);
}
