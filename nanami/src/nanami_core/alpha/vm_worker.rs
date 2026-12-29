//! Each worker owns a private root and VM. Disjoint grants run independently.
//! Lifecycle and CoW transactions temporarily borrow the shared process and
//! memory managers under MANAGER, with a separate scratch VM on every CPU.
use super::*;
use nanami_uapi::os::{OS_REQUEST_VM_WORKER_PAGE, VM_WORKER_VERSION};
use nun::capability_call::address_space::Attribute;
use window::{Scope, Shared, Window, PAGES};

mod boot;
mod local;
mod supervisor;
mod tsc;
pub(super) use supervisor::MANAGER;
pub(super) const PROCESSES: usize = 70;
const ROOT_BITS: usize = 12;
mod window;

const DIRECTORY: usize = 69;
const BITS: usize = 6;
const PCB: usize = 1;
const SPACE: usize = 2;
const ROOT: usize = 3;
const CONTROL: usize = 4;
const IPC: usize = 5;
const STACK_PAGES: usize = 48;

// Worker CSpace, reached via ROOT in the primary.
const PORT: usize = 128;
const TARGET: usize = 129;
const POOL: usize = 136;

// Same addresses in each *private* worker VM.
const STATE: usize = 0x400_0000;
const BUFFER: usize = STATE + PAGE_SIZE;
const STACK_TOP: usize = BUFFER + (1 + STACK_PAGES) * PAGE_SIZE;
const SCRATCH: usize = STACK_TOP + PAGE_SIZE;
const SHARED_BASE: usize = 0x6c00_0000;

// Keep the existing grant at the start of the control page. The
// rendezvous is private to the two Alpha contexts at worker startup.
#[repr(C)]
struct ControlPage {
    shared: Shared,
    clock: tsc::Probe,
}
const _: () = assert!(core::mem::size_of::<ControlPage>() <= PAGE_SIZE);

pub(super) struct Worker {
    tsc_hz: Option<u64>,
    cpu: Word,
    root: Word,
    space: Word,
    shared: &'static Shared,
    frames: [Option<Word>; PAGES],
    active: Option<Grant>,
    disabled: bool,
    pub(super) scratch: supervisor::Scratch,
}

struct Grant {
    owner: Word,
    pid: Word,
    first: Word,
    pages: Word,
}

fn child(node: Word, index: Word) -> Word {
    make_child_slot_descriptor(node, BITS, index)
}

impl Alpha {
    pub(super) fn tsc_hz(&self) -> Option<u64> {
        tsc::common_rate(self.processes.online_core_count(), tsc::local_hz(),
            self.workers.iter().map(|w| w.tsc_hz))
    }

    pub(super) fn bind_vm_worker(
        &mut self,
        req: OsRequestEvent,
    ) -> Result<(Word, Word), CapabilityError> {
        if req.arg1 != VM_WORKER_VERSION || req.arg2 | req.arg3 != 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        let task = self
            .processes
            .find_entry_by_pid(req.identifier)
            .filter(|t| {
                t.pid != 0 && !t.exited && !t.capabilities_sealed && !t.resource_quarantined
            })
            .ok_or(CapabilityError::PermissionDenied)?;
        if !self
            .communication
            .resolve_service_with_owner("alter-linux")
            .is_some_and(|(_, pid)| pid == task.pid)
        {
            return Err(CapabilityError::PermissionDenied);
        }
        let Some(w) = self
            .workers
            .iter()
            .find(|w| w.cpu == task.affinity && !w.disabled)
        else {
            return Ok((0, 0));
        };
        self.validate_legacy_destination(task.pid, req.arg0)?;
        let cap = make_child_slot_descriptor(task.root_node, PROCESS_ROOT_RADIX, req.arg0);
        arch::node::copy(task.root_node, req.arg0, make_child_slot_descriptor(w.root, ROOT_BITS, PORT))?;
        arch::ipc_port::identify(cap, task.pid)
            .and_then(|_| arch::node::demote(task.root_node, req.arg0, IDENTIFIED_IPC_RIGHTS))
            .inspect_err(|_| {
                let _ = arch::node::remove(task.root_node, req.arg0);
            })?;
        crate::force_info!("[alpha.vm] bind pid={} cpu={}", task.pid, w.cpu);
        Ok((VM_WORKER_VERSION, w.cpu))
    }

    pub(super) fn grant_vm_window(&mut self, req: OsRequestEvent) -> Result<Word, CapabilityError> {
        let result = self.grant_for(req, None);
        if option_env!("NANAMI_VM_WORKER_TRACE") == Some("1") {
            crate::force_info!(
                "[alpha.vm.grant] caller={} pid={} page={:#x} result={:?}",
                req.identifier,
                req.arg0,
                req.arg1,
                result
            );
        }
        result
    }

    pub(super) fn receiver_pager(
        &mut self,
        task: &crate::nanami_core::process::ProcessEntry,
        page: Word,
    ) -> Result<Option<Word>, CapabilityError> {
        if task.affinity == 0 {
            return Ok(Some(self.communication.os_port));
        }
        if page & nanami_uapi::os::VM_RECEIVER_COW != 0 {
            return Ok(self.workers.iter()
                .find(|w| w.cpu == task.affinity && !w.disabled && w.scratch.enabled)
                .map(|w| make_child_slot_descriptor(w.root, ROOT_BITS, PORT)));
        }
        let granted = self.grant_for(
            OsRequestEvent {
                identifier: task.reaper_pid,
                code: nanami_uapi::os::OS_REQUEST_VM_WORKER_GRANT,
                arg0: task.pid,
                arg1: page,
                arg2: 0,
                arg3: 0,
            },
            Some(task.affinity),
        )?;
        Ok(self
            .workers
            .iter()
            .find(|w| granted == 1 && w.cpu == task.affinity)
            .map(|w| make_child_slot_descriptor(w.root, ROOT_BITS, PORT)))
    }

    pub(super) fn primary_receiver_fault(
        &mut self,
        req: OsRequestEvent,
    ) -> Result<Word, CapabilityError> {
        if req.arg0 & nanami_uapi::os::VM_RECEIVER_COW != 0 && req.arg1 | req.arg2 | req.arg3 == 0 {
            return self.repair_receiver_cow(0, req.identifier, req.arg0);
        }
        let pid = req.identifier ^ nanami_uapi::os::FAULT_RECEIVER_BADGE;
        if pid == 0 || req.arg0 == 0 || req.arg1 | req.arg2 | req.arg3 != 0
            || !self.receivers.iter().any(|(id,state)| *id == pid
                && matches!(state, fault_receiver::Receiver::Running { pager, .. } if *pager == req.arg0))
        { return Err(CapabilityError::PermissionDenied); }
        let task = self
            .processes
            .find_entry_by_pid(pid)
            .filter(|t| t.affinity == 0)
            .ok_or(CapabilityError::PermissionDenied)?;
        self.try_populate_fresh_anonymous_page(task.reaper_pid, pid, req.arg0)
            .map(Word::from)
    }

    fn grant_for(
        &mut self,
        req: OsRequestEvent,
        direct_cpu: Option<usize>,
    ) -> Result<Word, CapabilityError> {
        if !self
            .communication
            .resolve_service_with_owner("alter-linux")
            .is_some_and(|(_, pid)| pid == req.identifier)
        {
            return Err(CapabilityError::PermissionDenied);
        }
        let (pid, base) = (req.arg0, req.arg1);
        let mut count = Window::capacity(base);
        if req.arg2 | req.arg3 != 0 || count == 0 {
            return Ok(0);
        }
        let caller = self
            .processes
            .find_entry_by_pid(req.identifier)
            .filter(|t| {
                t.pid != 0 && !t.exited && !t.capabilities_sealed && !t.resource_quarantined
            })
            .ok_or(CapabilityError::PermissionDenied)?;
        let Some(index) = self
            .workers
            .iter()
            .position(|w| w.cpu == direct_cpu.unwrap_or(caller.affinity) && !w.disabled)
        else {
            return Ok(0);
        };
        self.processes
            .authorize_memory_inspection(caller.pid, pid, true)?;
        let task = self
            .processes
            .find_entry_by_pid(pid)
            .filter(|t| {
                t.reaper_pid == caller.pid
                    && t.pid != caller.pid
                    && t.capabilities_sealed
                    && !t.exited
                    && !t.resource_quarantined
            })
            .ok_or(CapabilityError::PermissionDenied)?;
        if !self.processes.vm_users_sealed(pid) {
            return Ok(0);
        }
        let owner = self
            .processes
            .memory_entry(task.pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        if owner.resource_quarantined
            || base < owner.user_heap_limit_va
            || self.receivers.iter().any(|(other, state)| {
                matches!(
                    state,
                    fault_receiver::Receiver::Running { .. }
                        | fault_receiver::Receiver::Quarantined
                ) && self.processes.memory_owner_pid(*other) == owner.pid
            })
        {
            return Ok(0);
        }
        if direct_cpu.is_some() {
            count = 1;
        }
        while !self.fresh_memory_range(pid, base, base + count * PAGE_SIZE)? {
            if count == 1 {
                // munmap may have kept a deferred RAM reference for reuse.
                // Retire at most one confirmed, unmapped pool page, then
                // repeat the complete absence proof, including other aliases.
                let memory = &mut self.memory;
                if !self.processes.retire_unmapped_pool_page(pid, base, |frame| {
                    memory.free_physical(frame * PAGE_SIZE, PAGE_SIZE)
                })? || !self.fresh_memory_range(pid, base, base + PAGE_SIZE)?
                {
                    return Ok(0);
                }
                break;
            }
            count /= 2;
        }
        self.invalidate_process_copy_mappings(pid)?;
        let vm = self
            .processes
            .vm_space_mut(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        self.memory
            .ensure_page_tables(owner.address_space, base, vm)?;
        let w = &mut self.workers[index];
        if w.active.is_some() || !w.refill(&mut self.memory, count)? {
            return Ok(0);
        }
        // Slots are owned before the first guest PTE can become visible.
        // These fixed high addresses cannot advance the native heap cursor.
        let Ok((_, space, first)) =
            self.processes
                .reserve_private_replacement_slots(pid, count, PROCESS_FRAME_TOTAL_PAGES)
        else {
            return Ok(0);
        };
        if let Err(e) = arch::node::copy(w.root, TARGET, space) {
            self.processes
                .recycle_private_frame_slots(pid, first, count);
            w.disabled = true;
            return Err(e);
        }
        w.active = Some(Grant {
            owner: owner.pid,
            pid,
            first,
            pages: count,
        });
        let supervisor = if direct_cpu.is_some() {
            pid | nanami_uapi::os::FAULT_RECEIVER_BADGE
        } else {
            caller.pid
        };
        w.shared.exchange(Window {
            supervisor,
            pid,
            base,
            count,
            ..Window::default()
        });
        Ok(1)
    }

    // Only grant operations have a single new destination and no alias
    // source. All other operations conservatively synchronize every owner.
    fn requested_scope(&self, event: CommunicationEvent) -> Option<Scope> {
        use nanami_uapi::os::{OS_REQUEST_PROCESS_FAULT_RECEIVER_VM, OS_REQUEST_VM_WORKER_GRANT};
        let CommunicationEvent::OsRequest(r) = event else {
            return None;
        };
        let cpu = match r.code {
            OS_REQUEST_VM_WORKER_GRANT => self.processes.find_entry_by_pid(r.identifier)?.affinity,
            OS_REQUEST_PROCESS_FAULT_RECEIVER_VM => {
                self.processes.find_entry_by_pid(r.arg0)?.affinity
            }
            _ => return None,
        };
        Some(Scope {
            cpu,
            owner: self.processes.memory_entry(r.arg0)?.pid,
        })
    }

    pub(super) fn reconcile_vm_workers(&mut self, event: CommunicationEvent) {
        use nanami_uapi::os::{OS_REQUEST_PROCESS_ALIVE, OS_REQUEST_PROCESS_STATUS};
        // Both are read-only queries of the process table. Neither observes a PTE.
        if matches!(event, CommunicationEvent::OsRequest(r)
            if matches!(r.code, OS_REQUEST_PROCESS_STATUS | OS_REQUEST_PROCESS_ALIVE))
        {
            return;
        }
        let next = self.requested_scope(event);
        for worker in &mut self.workers {
            if let (Some(g), Some(scope)) = (&worker.active, next) {
                let current = Scope {
                    cpu: worker.cpu,
                    owner: g.owner,
                };
                if current.independent(scope) {
                    continue;
                }
            }
            if let Some(grant) = worker.active.take() {
                let window = worker.shared.exchange(Window::default());
                if option_env!("NANAMI_VM_WORKER_TRACE") == Some("1") {
                    let (code, from) = match event {
                        CommunicationEvent::OsRequest(r) => (r.code, r.identifier),
                        CommunicationEvent::KernelFault(f) => (f.reason, f.identifier),
                        _ => (0, 0),
                    };
                    crate::force_info!(
                        "[alpha.vm.drain] next={:#x} from={} page={:#x} caller={:#x} apic={}",
                        code,
                        from,
                        window.base,
                        window.supervisor,
                        window.apic
                    );
                }
                // A failed ownership handoff must never let a subsequent
                // dispatch reuse live RAM. No IPC is issued under the lock.
                if let Err(error) =
                    worker.reconcile(&grant, window, &mut self.memory, &mut self.processes)
                {
                    // The endpoint now observes an empty grant. Never recycle
                    // remaining slots or a frame with a possibly live alias.
                    // Mark even the unpublished suffix before the next event.
                    worker.disabled = true;
                    self.processes.quarantine_vm_group(grant.owner);
                    if let Some(vm) = self.processes.vm_space_mut(grant.pid) {
                        for i in 0..grant.pages {
                            if window.rights[i] != 0 || window.uncertain & (1 << i) != 0 {
                                vm.mark_mapping_uncertain(window.base + i * PAGE_SIZE);
                            }
                        }
                    }
                    crate::force_info!(
                        "[alpha.vm] quarantined cpu={} owner={} error={:?}",
                        worker.cpu,
                        grant.owner,
                        error
                    );
                }
            }
        }
    }
}

impl Worker {
    // All scratch slots belong to one worker node and leaf table. If a
    // range acknowledgement is incomplete, the caller disables the worker
    // and retains every frame. A scalar retry could reuse a live alias.
    fn scratch(&self, mask: u16, install: bool) -> Result<(), CapabilityError> {
        use super::range_status::RangeFailure;
        let rw = Attribute::READ | Attribute::WRITE;
        for (start, count) in window::runs(mask) {
            let va = SCRATCH + start * PAGE_SIZE;
            let slot = POOL + start;
            if count >= 3 {
                let reply = if install {
                    arch::address_space::map_range(self.space, va, rw, self.root, slot, count)
                } else {
                    arch::address_space::unmap_range(self.space, va, self.root, slot, count)
                };
                RangeFailure::check_count(reply, count).map_err(|failure| failure.error)?;
            } else {
                for i in 0..count {
                    let frame = make_child_slot_descriptor(self.root, ROOT_BITS, slot + i);
                    if install {
                        arch::address_space::map(self.space, frame, va + i * PAGE_SIZE, rw)?;
                    } else {
                        arch::address_space::unmap(self.space, frame, va + i * PAGE_SIZE)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn refill(
        &mut self,
        memory: &mut MemoryManager,
        pages: usize,
    ) -> Result<bool, CapabilityError> {
        let mut added = 0;
        for i in 0..pages {
            if self.frames[i].is_some() {
                continue;
            }
            let physical = match memory.allocate_process_frame(self.root, ROOT_BITS, POOL + i) {
                Ok(frame) => frame,
                Err(e) => {
                    crate::force_info!("[alpha.vm] cpu={} refill failed {:?}", self.cpu, e);
                    self.disabled = true;
                    return Ok(false);
                }
            };
            self.frames[i] = Some(physical);
            added |= 1 << i;
        }
        if let Err(error) = self.scratch(added, true) {
            self.disabled = true;
            return Err(error);
        }
        Ok(true)
    }

    fn reconcile(
        &mut self,
        grant: &Grant,
        state: Window,
        memory: &mut MemoryManager,
        processes: &mut ProcessManager,
    ) -> Result<(), CapabilityError> {
        if state.pid != grant.pid || state.count != grant.pages {
            return Err(CapabilityError::Fatal);
        }
        arch::node::remove(self.root, TARGET)?;
        let mut retire = state.uncertain;
        for i in 0..grant.pages {
            if state.rights[i] != 0 {
                retire |= 1 << i;
            }
        }
        self.scratch(retire, false)?;
        let mut first_free = 0;
        for i in 0..grant.pages {
            let uncertain = state.uncertain & (1 << i) != 0;
            if state.rights[i] == 0 && !uncertain {
                continue;
            }
            let va = state.base + i * PAGE_SIZE;
            let physical = self.frames[i].ok_or(CapabilityError::Fatal)?;
            let frame = memory
                .physical_frame_descriptor_from_index(physical)
                .ok_or(CapabilityError::Fatal)?;
            arch::node::remove(self.root, POOL + i)?;
            self.frames[i] = None;
            processes.register_pool_alias(grant.pid, va, grant.first + first_free, physical)?;
            first_free += 1;
            let vm = processes
                .vm_space_mut(grant.pid)
                .ok_or(CapabilityError::Fatal)?;
            vm.record_frame(va, frame)
                .map_err(|_| CapabilityError::Fatal)?;
            vm.set_permissions(va, state.rights[i] as usize);
            if uncertain {
                vm.mark_mapping_uncertain(va);
            }
        }
        processes.recycle_private_frame_slots(
            grant.pid,
            grant.first + first_free,
            grant.pages - first_free,
        );
        if option_env!("NANAMI_VM_WORKER_TRACE") == Some("1") {
            crate::force_info!(
                "[alpha.vm] cpu={} pid={} map={} unmap={} protect={} kept={}",
                self.cpu,
                grant.pid,
                state.maps,
                state.unmaps,
                state.protects,
                first_free
            );
        }
        Ok(())
    }
}
