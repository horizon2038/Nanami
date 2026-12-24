//! Serialize lifecycle transactions, including their rollback, across the
//! Alpha address spaces. Never acquire MANAGER while holding a grant lock.
use super::*;
use alloc::boxed::Box;
use crate::nanami_core::vm_space::BootstrapVmSpace;
use nanami_uapi::os::*;

pub(in super::super) static MANAGER: spin::Mutex<usize> = spin::Mutex::new(0);

pub(in super::super) struct Scratch {
    pub(in super::super) enabled: bool,
    space: Word,
    vm: *mut BootstrapVmSpace,
    pub(in super::super) copy: Box<memory_copy::CopyWindow>,
    init: Box<memory_init::InitializationWindow>,
}

impl Scratch {
    pub(super) fn new(space: Word) -> Self {
        Self {
            enabled: true,
            space,
            vm: Box::into_raw(Box::new(BootstrapVmSpace::new())),
            copy: Box::new(memory_copy::CopyWindow::new()),
            init: Box::new(memory_init::InitializationWindow::new()),
        }
    }
}

impl Alpha {
    pub(in super::super) fn mirror_worker_heaps(&mut self, start: usize, first: usize, bytes: usize) {
        for worker in &mut self.workers {
            if worker.scratch.enabled {
                let mut vm = crate::nanami_core::vm_space::VmSpace::new();
                if let Err(error) = self.memory.mirror_permanent_heap(
                    worker.space, start, first, bytes / PAGE_SIZE, &mut vm,
                ) {
                    // The initial worker vector is permanent. Reject before
                    // reading any data potentially placed in the new extent.
                    worker.scratch.enabled = false;
                    crate::force_info!("[alpha.vm] heap unavailable cpu={} error={:?}", worker.cpu, error);
                }
            }
        }
    }

    // Every cache is keyed by a VA in exactly one AS. Switch the cache
    // together with its AS and tracker, including during remote retirement.
    pub(in super::super) fn exchange_scratch(&mut self, index: usize) {
        let scratch = &mut self.workers[index].scratch;
        self.memory.select_private_large_space(scratch.space);
        self.processes.exchange_supervisor_space(&mut scratch.space, &mut scratch.vm);
        core::mem::swap(&mut scratch.copy, &mut self.copy_window);
        core::mem::swap(&mut scratch.init, &mut self.initialization_window);
    }
}

pub(super) fn dispatch(cpu: usize, request: OsRequestEvent) -> (Word, Word, Word) {
    const DECLINE: (Word, Word, Word) = (VM_WORKER_DECLINED, 0, 0);
    let Some(guard) = MANAGER.try_lock() else { return DECLINE };
    if *guard == 0 { return DECLINE; }
    // SAFETY: published once by the primary after bootstrap. All mutable
    // access to this state, including the primary dispatcher, takes MANAGER.
    let alpha = unsafe { &mut *(*guard as *mut Alpha) };
    let Some(index) = alpha.workers.iter().position(|w| w.cpu == cpu && !w.disabled && w.scratch.enabled)
        else { return DECLINE; };
    if !alpha.communication.resolve_service_with_owner("alter-linux")
        .is_some_and(|(_, pid)| pid == request.identifier)
        || !alpha.processes.find_entry_by_pid(request.identifier).is_some_and(|t|
            t.pid != 0 && !t.exited && !t.resource_quarantined && !t.capabilities_sealed && t.affinity == cpu)
    {
        return (OS_RESPONSE_PERMISSION_DENIED, 0, 0);
    }
    if crate::nanami_utils::heap::GLOBAL_ALLOCATOR.growth_bytes() != 0 {
        return DECLINE;
    }
    // MAPPING_RELEASE uses arg0 for the base VA. Validate the actual
    // guest before reconciling grants or touching the worker's scratch VM.
    let guest = if request.code == OS_REQUEST_MAPPING_RELEASE {
        let Some(pid) = vm_sparse_release_target(request.arg2, request.arg3) else {
            return (OS_RESPONSE_PERMISSION_DENIED, 0, 0);
        };
        pid
    } else {
        request.arg0
    };
    // RELEASE_VIEWS names an array in the authenticated supervisor's own
    // address space. Its handler always releases in that same space, even
    // after the guest has exited. All other operations name a sealed guest.
    if request.code != OS_REQUEST_MAPPING_RELEASE_VIEWS
        && !alpha.processes.find_entry_by_pid(guest).is_some_and(|t|
            t.reaper_pid == request.identifier && t.capabilities_sealed && !t.resource_quarantined)
    {
        return DECLINE;
    }
    alpha.reconcile_vm_workers(CommunicationEvent::OsRequest(request));
    alpha.exchange_scratch(index);
    let response = alpha.handle_os_request(request);
    alpha.exchange_scratch(index);
    if option_env!("NANAMI_VM_WORKER_TRACE") == Some("1") {
        crate::force_info!("[alpha.vm.process] cpu={} apic={} code={:#x} pid={} status={}",
            cpu, core::arch::x86_64::__cpuid(1).ebx >> 24, request.code, request.arg0, response.0);
    }
    response
}

// A guest receiver has no process-management authority. Its fixed badge
// selects only its own stopped thread and an active supervisor grant.
pub(super) fn receiver_cow(cpu: Word, caller: Word, fault: Word) -> Result<bool, CapabilityError> {
    let Some(guard) = MANAGER.try_lock() else { return Ok(false) };
    if *guard == 0 { return Ok(false); }
    let alpha = unsafe { &mut *(*guard as *mut Alpha) };
    let Some(index) = alpha.workers.iter().position(|w| w.cpu == cpu && !w.disabled && w.scratch.enabled)
        else { return Ok(false); };
    if crate::nanami_utils::heap::GLOBAL_ALLOCATOR.growth_bytes() != 0 { return Ok(false); }
    // A private receiver has no simultaneous leaf grant for its owner.
    alpha.exchange_scratch(index);
    let result = alpha.repair_receiver_cow(cpu, caller, fault);
    alpha.exchange_scratch(index);
    result.map(|v| v == 1)
}

impl Alpha {
    pub(super) fn repair_receiver_cow(
        &mut self, cpu: Word, caller: Word, fault: Word,
    ) -> Result<Word, CapabilityError> {
        let pid = caller ^ FAULT_RECEIVER_BADGE;
        let page = fault & !VM_RECEIVER_COW;
        if pid == 0 || !self.receivers.iter().any(|(id, state)| *id == pid &&
            matches!(state, fault_receiver::Receiver::Running { pager, .. }
                if vm_cow_contains(*pager, fault))) {
            return Err(CapabilityError::PermissionDenied);
        }
        let task = self.processes.find_entry_by_pid(pid)
            .filter(|p| p.affinity == cpu && p.memory_owner == pid && p.capabilities_sealed
                && !p.exited && !p.resource_quarantined && p.reaper_pid != 0)
            .ok_or(CapabilityError::PermissionDenied)?;
        if self.processes.has_memory_peers(pid)
            || self.workers.iter().any(|w| w.active.as_ref().is_some_and(|g| g.owner == pid))
            || !self.processes.vm_space(pid).is_some_and(|vm|
                vm.private_page_cow_write(page) && vm.permissions(page) == 3
                && !vm.mapping_is_uncertain(page) && vm.find_frame(page).is_some())
        {
            return Ok(0);
        }
        let done = self.handle_process_private_write(OsRequestEvent {
            identifier: task.reaper_pid, code: OS_REQUEST_PROCESS_PRIVATE_WRITE,
            arg0: pid, arg1: page, arg2: PAGE_SIZE, arg3: OS_PRIVATE_WRITE_DETACH_POPULATE,
        })?;
        let writable = done == 1 && self.processes.vm_space(pid).is_some_and(|vm|
            vm.hardware_permissions(page) & 2 != 0 && !vm.mapping_is_uncertain(page)
            && !vm.private_page_cow_write(page));
        if option_env!("NANAMI_VM_WORKER_TRACE") == Some("1") {
            nun::println!("[alpha.vm.cow] cpu={} apic={} pid={} page={:#x} writable={}",
                cpu, core::arch::x86_64::__cpuid(1).ebx >> 24, pid, page, writable);
        }
        Ok(Word::from(writable))
    }
}
