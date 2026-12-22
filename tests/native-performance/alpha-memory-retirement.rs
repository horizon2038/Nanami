//! Production deferred retirement with only capability and RAM release mocked.
use super::*;
use std::cell::RefCell;
const PAGE_SIZE: usize = 4096;
const PROCESS_FRAME_CHUNK_PAGES: usize = 4;
const PROCESS_ROOT_RADIX: usize = 8;
const PROCESS_SLOT_ADDRESS_SPACE: usize = 2;
fn make_root_slot_descriptor(_: usize, slot: usize) -> usize { slot << 8 }
fn make_child_slot_descriptor(root: usize, _: usize, slot: usize) -> usize { root | slot }

#[derive(Default)]
struct Calls {
    removed: Vec<(usize, usize)>,
    fail_remove: Option<usize>,
}
thread_local! { static CALLS: RefCell<Calls> = RefCell::new(Calls::default()); }
mod arch {
    pub mod node {
        pub fn remove(node: usize, slot: usize) -> Result<(), crate::CapabilityError> {
            super::super::CALLS.with(|calls| {
                let mut calls = calls.borrow_mut();
                let index = calls.removed.len();
                calls.removed.push((node, slot));
                if calls.fail_remove == Some(index) {
                    return Err(crate::CapabilityError::Fatal);
                }
                Ok(())
            })
        }
    }
}
fn process_frame_chunk_descriptor(root: usize, chunk: usize) -> usize {
    root + chunk
}
#[derive(Default)]
struct Memory {
    freed: Vec<(usize, usize)>,
    fail_free: bool,
    fail_at: Option<usize>,
    attempts: usize,
    fail_arena: bool,
    fail_tables: bool,
    arenas_reset: Vec<usize>,
    tables_released: Vec<usize>,
}
impl Memory {
    fn reset_process_arena(&mut self, slot: usize) -> Result<(), CapabilityError> {
        if self.fail_arena {
            return Err(CapabilityError::Fatal);
        }
        self.arenas_reset.push(slot);
        Ok(())
    }
    fn release_page_tables(&mut self, space: usize) -> Result<(), CapabilityError> {
        if self.fail_tables {
            return Err(CapabilityError::Fatal);
        }
        assert!(!self.arenas_reset.is_empty(), "tables released before object teardown");
        self.tables_released.push(space);
        Ok(())
    }
    fn free_physical(&mut self, address: usize, size: usize) -> Result<(), CapabilityError> {
        let index = self.attempts;
        self.attempts += 1;
        if self.fail_free || self.fail_at == Some(index) {
            return Err(CapabilityError::Fatal);
        }
        assert!(!self.freed.contains(&(address, size)), "double RAM release");
        self.freed.push((address, size));
        Ok(())
    }
}
struct Alpha {
    processes: ProcessManager,
    memory: Memory,
    root: Root,
    fail_invalidate: bool,
}
struct Root { root_radix: usize }
impl Alpha {
    fn process_descriptor(&self, slot: usize) -> usize {
        make_root_slot_descriptor(self.root.root_radix, slot)
    }

    fn new() -> Self {
        CALLS.with(|calls| *calls.borrow_mut() = Calls::default());
        let mut processes = manager();
        install(&mut processes, 1, 201);
        install(&mut processes, 2, 202);
        Self {
            processes,
            memory: Memory::default(),
            root: Root { root_radix: 12 },
            fail_invalidate: false,
        }
    }
    fn deferred(&mut self, pid: usize, slot: usize, physical: usize, pages: usize) {
        self.processes
            .register_physical_allocation(pid, slot * PAGE_SIZE, slot, physical, pages)
            .unwrap();
        self.processes
            .defer_active_physical_allocation(pid, slot * PAGE_SIZE, pages)
            .unwrap();
    }
    fn invalidate_process_copy_mappings(&mut self, _: usize) -> Result<(), CapabilityError> {
        if self.fail_invalidate {
            return Err(CapabilityError::Fatal);
        }
        Ok(())
    }
}
#[path = "../../nanami/src/nanami_core/alpha/memory_retirement.rs"]
mod production;
#[path = "../../nanami/src/nanami_core/alpha/spawn_cleanup.rs"]
mod spawn_cleanup;

fn reserve_spawn(alpha: &mut Alpha, install: bool) -> (usize, usize) {
    let (pid, slot) = alpha.processes.alloc_process_slot().unwrap();
    if install {
        let root = make_root_slot_descriptor(12, slot);
        alpha.processes.install_process(pid, 0, slot, root, root | 1, root | 2,
            0, pid, 0, 0, 0x200000, 0x400000).unwrap();
    }
    (pid, slot)
}

#[test]
fn failed_spawn_before_root_creation_recycles_the_reservation_without_probing_an_empty_slot() {
    let mut alpha = Alpha::new();
    alpha.processes = manager();
    for installed in [false, true] {
        let (pid, slot) = reserve_spawn(&mut alpha, installed);
        alpha.cleanup_failed_spawn(pid, slot);
        assert!(alpha.processes.find_entry_by_pid(pid).is_none());
        let (_, next_slot) = reserve_spawn(&mut alpha, false);
        assert_eq!(next_slot, slot);
        alpha.processes.release_process_slot_reservation(next_slot);
    }
    CALLS.with(|calls| assert!(calls.borrow().removed.is_empty()));
}

#[test]
fn failed_spawn_cleanup_never_recycles_slots_or_ram_before_confirmed_teardown() {
    for phase in 0..3 {
        let mut alpha = Alpha::new();
        alpha.processes = manager();
        let (pid, slot) = reserve_spawn(&mut alpha, true);
        alpha.processes.register_physical_allocation(pid, 0x1000, 0, 77, 1).unwrap();
        match phase {
            0 => alpha.fail_invalidate = true,
            1 => alpha.memory.fail_arena = true,
            _ => alpha.memory.fail_tables = true,
        }
        alpha.cleanup_failed_spawn(pid, slot);
        assert!(alpha.processes.find_entry_by_pid(pid).is_some());
        assert!(alpha.memory.freed.is_empty());
        assert_ne!(reserve_spawn(&mut alpha, false).1, slot);
        alpha.fail_invalidate = false;
        alpha.memory.fail_arena = false;
        alpha.memory.fail_tables = false;
        alpha.cleanup_failed_spawn(pid, slot);
        assert!(alpha.processes.find_entry_by_pid(pid).is_none());
        assert_eq!(alpha.memory.freed, [(77 * PAGE_SIZE, PAGE_SIZE)]);
        assert_eq!(reserve_spawn(&mut alpha, false).1, slot);
    }
}

#[test]
fn failed_spawn_ram_release_commits_each_prefix_before_retry() {
    let mut alpha = Alpha::new();
    alpha.processes = manager();
    let (pid, slot) = reserve_spawn(&mut alpha, true);
    for (va, page) in [(0x1000, 77), (0x2000, 99)] {
        alpha.processes.register_physical_allocation(pid, va, va / PAGE_SIZE, page, 1).unwrap();
    }
    alpha.memory.fail_at = Some(1);
    alpha.cleanup_failed_spawn(pid, slot);
    assert_eq!(alpha.memory.freed.len(), 1);
    assert_eq!(alpha.processes.releasable_physical_allocations_for_pid(pid).len(), 1);
    assert!(alpha.processes.find_entry_by_pid(pid).is_some());
    alpha.memory.fail_at = None;
    alpha.cleanup_failed_spawn(pid, slot);
    assert_eq!(alpha.memory.freed.len(), 2);
    assert!(alpha.processes.find_entry_by_pid(pid).is_none());
    assert_eq!(reserve_spawn(&mut alpha, false).1, slot);
}

#[test]
fn failed_shared_task_cleanup_preserves_the_live_owner_vm_and_backing() {
    let mut alpha = Alpha::new();
    alpha.processes = manager();
    let (owner, _) = reserve_spawn(&mut alpha, true);
    alpha.processes.ensure_vm_space_for_pid(owner).unwrap();
    alpha.processes.vm_space_mut(owner).unwrap().record_frame(0x1000, 99).unwrap();
    alpha.processes.register_physical_allocation(owner, 0x1000, 0, 77, 1).unwrap();
    let (child, slot) = reserve_spawn(&mut alpha, true);
    alpha.processes.share_address_space(child, owner).unwrap();
    alpha.cleanup_failed_spawn(child, slot);
    assert!(alpha.processes.find_entry_by_pid(child).is_none());
    assert_eq!(alpha.processes.vm_space(owner).unwrap().find_frame(0x1000), Some(99));
    assert_eq!(alpha.processes.releasable_physical_allocations_for_pid(owner).len(), 1);
    assert!(alpha.memory.freed.is_empty());
}

#[test]
fn mixed_pool_and_child_cap_aliases_keep_failed_child_and_free_ram_once() {
    let mut alpha = Alpha::new();
    alpha.deferred(1, 1, 77, 1);
    alpha.processes.register_pool_alias(1, 2 * PAGE_SIZE, 2, 77).unwrap();
    alpha.processes.defer_active_physical_allocation(1, 2 * PAGE_SIZE, 1).unwrap();
    CALLS.with(|calls| calls.borrow_mut().fail_remove = Some(0));
    assert_eq!(alpha.free_deferred_process_allocations(1, Some(100)), Err(CapabilityError::Fatal));
    assert!(alpha.memory.freed.is_empty());
    let remaining: Vec<_> = alpha.processes.deferred_physical_allocations_for_pid(1).collect();
    assert_eq!(remaining.len(), 1);
    assert!(remaining[0].owns_frame_cap);
    CALLS.with(|calls| calls.borrow_mut().fail_remove = None);
    alpha.free_deferred_process_allocations(1, Some(100)).unwrap();
    assert_eq!(alpha.memory.freed, [(77 * PAGE_SIZE, PAGE_SIZE)]);
}

#[test]
fn sole_pool_alias_survives_ram_release_failure_without_cap_removal() {
    let mut alpha = Alpha::new();
    alpha.processes.register_pool_alias(1, PAGE_SIZE, 1, 77).unwrap();
    alpha.processes.defer_active_physical_allocation(1, PAGE_SIZE, 1).unwrap();
    alpha.memory.fail_free = true;
    assert_eq!(alpha.free_deferred_process_allocations(1, Some(100)), Err(CapabilityError::Fatal));
    assert!(!alpha.processes.deferred_physical_allocations_for_pid(1).next().unwrap().owns_frame_cap);
    CALLS.with(|calls| assert!(calls.borrow().removed.is_empty()));
    alpha.memory.fail_free = false;
    alpha.free_deferred_process_allocations(1, Some(100)).unwrap();
    assert_eq!(alpha.memory.freed, [(77 * PAGE_SIZE, PAGE_SIZE)]);
}

#[test]
fn exec_removes_every_alias_before_releasing_the_shared_physical_extent_once() {
    let mut alpha = Alpha::new();
    for slot in [1, 3, 5] {
        alpha.deferred(1, slot, 77, 2);
    }
    assert_eq!(
        alpha.free_deferred_process_allocations(1, Some(100)),
        Ok(())
    );
    CALLS.with(|calls| {
        assert_eq!(
            calls.borrow().removed,
            [(101, 1), (101, 2), (100, 3), (101, 0), (100, 1), (100, 2)]
        );
    });
    assert_eq!(alpha.memory.freed, [(77 * PAGE_SIZE, 2 * PAGE_SIZE)]);
    assert_eq!(
        alpha
            .processes
            .deferred_physical_allocations_for_pid(1)
            .count(),
        0
    );
}

#[test]
fn exec_removes_local_caps_even_when_a_different_process_retains_ram() {
    let mut alpha = Alpha::new();
    alpha.deferred(1, 3, 77, 2);
    alpha
        .processes
        .register_physical_allocation(2, 0x1000, 1, 77, 2)
        .unwrap();
    assert_eq!(
        alpha.free_deferred_process_allocations(1, Some(100)),
        Ok(())
    );
    CALLS.with(|calls| assert_eq!(calls.borrow().removed, [(100, 3), (101, 0)]));
    assert!(alpha.memory.freed.is_empty());
    assert_eq!(
        alpha
            .processes
            .releasable_physical_allocations_for_pid(2)
            .len(),
        1
    );
}

#[test]
fn reap_after_root_revocation_needs_no_individual_capability_removal() {
    let mut alpha = Alpha::new();
    for slot in [1, 2, 3] {
        alpha.deferred(1, slot, 77, 1);
    }
    assert_eq!(alpha.free_deferred_process_allocations(1, None), Ok(()));
    CALLS.with(|calls| assert!(calls.borrow().removed.is_empty()));
    assert_eq!(alpha.memory.freed, [(77 * PAGE_SIZE, PAGE_SIZE)]);
    assert_eq!(alpha.free_deferred_process_allocations(1, None), Ok(()));
    assert_eq!(alpha.memory.freed.len(), 1);
}

#[test]
fn capability_failure_retains_ownership_and_never_releases_ram() {
    let mut alpha = Alpha::new();
    alpha.deferred(1, 3, 77, 2);
    CALLS.with(|calls| calls.borrow_mut().fail_remove = Some(1));
    assert_eq!(
        alpha.free_deferred_process_allocations(1, Some(100)),
        Err(CapabilityError::Fatal)
    );
    assert!(alpha.memory.freed.is_empty());
    assert_eq!(
        alpha
            .processes
            .deferred_physical_allocations_for_pid(1)
            .count(),
        1
    );
    assert_eq!(
        alpha
            .processes
            .releasable_deferred_physical_allocations_for_pid(1)
            .len(),
        1
    );
}

#[test]
fn ram_release_failure_does_not_silently_drop_deferred_ownership() {
    let mut alpha = Alpha::new();
    alpha.deferred(1, 3, 77, 2);
    alpha.memory.fail_free = true;
    assert_eq!(
        alpha.free_deferred_process_allocations(1, None),
        Err(CapabilityError::Fatal)
    );
    assert_eq!(
        alpha
            .processes
            .deferred_physical_allocations_for_pid(1)
            .count(),
        1
    );
    alpha.memory.fail_free = false;
    assert_eq!(alpha.free_deferred_process_allocations(1, None), Ok(()));
    assert_eq!(alpha.memory.freed, [(77 * PAGE_SIZE, 2 * PAGE_SIZE)]);
}

#[test]
fn raw_shared_vm_child_cleanup_never_drops_owner_references() {
    let mut alpha = Alpha::new();
    alpha.deferred(1, 3, 77, 2);
    alpha.processes.share_address_space(2, 1).unwrap();
    assert_eq!(alpha.free_deferred_process_allocations(2, None), Ok(()));
    assert!(alpha.memory.freed.is_empty());
    assert_eq!(
        alpha
            .processes
            .releasable_deferred_physical_allocations_for_pid(1)
            .len(),
        1
    );
}

#[test]
fn failed_ram_release_preserves_only_the_unreleased_suffix() {
    let mut alpha = Alpha::new();
    alpha.deferred(1, 1, 77, 1);
    alpha.deferred(1, 2, 99, 1);
    alpha.memory.fail_at = Some(1);
    assert_eq!(
        alpha.free_deferred_process_allocations(1, None),
        Err(CapabilityError::Fatal)
    );
    assert_eq!(alpha.memory.freed, [(99 * PAGE_SIZE, PAGE_SIZE)]);
    let remaining: Vec<_> = alpha
        .processes
        .deferred_physical_allocations_for_pid(1)
        .collect();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].base_page, 77);
    alpha.memory.fail_at = None;
    assert_eq!(alpha.free_deferred_process_allocations(1, None), Ok(()));
    assert_eq!(
        alpha.memory.freed,
        [(99 * PAGE_SIZE, PAGE_SIZE), (77 * PAGE_SIZE, PAGE_SIZE)]
    );
}

#[test]
fn failed_capability_removal_does_not_restore_already_freed_prefix_ownership() {
    let mut alpha = Alpha::new();
    alpha.deferred(1, 1, 77, 1);
    alpha.deferred(1, 2, 99, 1);
    CALLS.with(|calls| calls.borrow_mut().fail_remove = Some(1));
    assert_eq!(
        alpha.free_deferred_process_allocations(1, Some(100)),
        Err(CapabilityError::Fatal)
    );
    assert_eq!(alpha.memory.freed, [(99 * PAGE_SIZE, PAGE_SIZE)]);
    assert_eq!(
        alpha
            .processes
            .deferred_physical_allocations_for_pid(1)
            .count(),
        1
    );
    // The outer reaper may destroy the remaining root, then release only the
    // retained suffix. Do not retry an already removed capability slot.
    assert_eq!(alpha.free_deferred_process_allocations(1, None), Ok(()));
    assert_eq!(
        alpha.memory.freed,
        [(99 * PAGE_SIZE, PAGE_SIZE), (77 * PAGE_SIZE, PAGE_SIZE)]
    );
}
