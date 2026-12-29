//! Suspended raw tasks: shared VM for threads, private snapshot for fork.
//! Roots and PCBs are independent; shared frame arenas outlive their last task.
use super::*;
use nanami_uapi::os::{TaskPcbSlot, TASK_PCB_DIRECTORY_RADIX, TASK_PCB_DIRECTORY_SLOT};

impl Alpha {
    /// Piggyback the final CPU on the operation that establishes it.
    /// Only called after the operation has checked the supervisor.
    pub(super) fn placement_word(&self, pid: Word, source: Option<Word>) -> Word {
        let cpu = |target| self.processes.find_entry_by_pid(target).map(|p| p.affinity);
        nanami_uapi::os::TaskPlacement {
            cpu: cpu(pid),
            source_cpu: source.and_then(cpu),
        }.encode()
    }

    pub(super) fn handle_supervised_affinity(
        &mut self, request: OsRequestEvent,
    ) -> Result<Word, CapabilityError> {
        if request.arg2 | request.arg3 != 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        #[cfg(target_arch = "x86_64")]
        if request.arg1 != 0 {
            self.require_receiver_detached(request.arg0)?;
        }
        self.processes.supervised_affinity(
            request.identifier, request.arg0, request.arg1,
            super::process_requests::configure_pcb_affinity,
        )
    }

    pub(super) fn handle_balance_local_worker(
        &mut self, request: OsRequestEvent,
    ) -> Result<(), CapabilityError> {
        if request.arg2 | request.arg3 != 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        #[cfg(target_arch = "x86_64")]
        self.require_receiver_detached(request.arg0)?;
        self.processes.balance_local_worker(
            request.identifier, request.arg0, request.arg1,
            super::process_requests::configure_pcb_affinity,
        )
    }

    pub(super) fn handle_prefer_supervisor(
        &mut self, request: OsRequestEvent,
    ) -> Result<(), CapabilityError> {
        if request.arg1 | request.arg2 | request.arg3 != 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        #[cfg(target_arch = "x86_64")]
        self.require_receiver_detached(request.arg0)?;
        self.processes.prefer_supervisor_cpu(
            request.identifier, request.arg0, super::process_requests::configure_pcb_affinity,
        )
    }

    pub(super) fn handle_burst_placement(
        &mut self, request: OsRequestEvent,
    ) -> Result<Word, CapabilityError> {
        if request.arg1 > 1 || request.arg2 | request.arg3 != 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        #[cfg(target_arch = "x86_64")]
        self.require_receiver_detached(request.arg0)?;
        self.processes.burst_placement(
            request.identifier, request.arg0, request.arg1 != 0,
            super::process_requests::configure_pcb_affinity,
        ).map(Word::from)
    }

    pub(super) fn handle_thread_create(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<Word, CapabilityError> {
        self.handle_raw_task_create(request, true)
    }

    pub(super) fn handle_raw_task_create(
        &mut self,
        request: OsRequestEvent,
        shared_vm: bool,
    ) -> Result<Word, CapabilityError> {
        let source = self
            .processes
            .find_entry_by_pid(request.arg0)
            .filter(|entry| !entry.exited && entry.reaper_pid == request.identifier)
            .ok_or(CapabilityError::PermissionDenied)?;
        let caller = self
            .processes
            .find_entry_by_pid(request.identifier)
            .filter(|entry| !entry.exited && entry.pid != 0)
            .ok_or(CapabilityError::PermissionDenied)?;
        let slot = TaskPcbSlot::decode(request.arg1, request.arg3, shared_vm)
            .ok_or(CapabilityError::InvalidArgument)?;
        let share_readonly = request.arg3 & nanami_uapi::os::OS_FORK_SHARE_READONLY != 0;
        if (share_readonly && !source.capabilities_sealed) || request.arg2 > 31 {
            return Err(CapabilityError::InvalidArgument);
        }
        #[cfg(target_arch = "x86_64")]
        if shared_vm {
            self.require_receiver_detached(source.pid)?;
        }
        match slot {
            TaskPcbSlot::Root(index) => self.validate_legacy_destination(caller.pid, index)?,
            TaskPcbSlot::Directory(_) => {
                if !source.capabilities_sealed
                    || caller.capabilities_sealed
                    || caller.resource_quarantined
                {
                    return Err(CapabilityError::PermissionDenied);
                }
                if !caller.root_types.has_pcb_directory() {
                    self.validate_legacy_destination(caller.pid, TASK_PCB_DIRECTORY_SLOT)?;
                    if caller.root_types.occupied(TASK_PCB_DIRECTORY_SLOT) {
                        return Err(CapabilityError::PermissionDenied);
                    }
                    // The node belongs to the supervisor's arena. Task
                    // retirement revokes child PCB copies independently.
                    arch::generic::convert(
                        self.memory.process_arena_descriptor(caller.root_slot)?,
                        CapabilityType::Node,
                        TASK_PCB_DIRECTORY_RADIX,
                        1,
                        caller.root_node,
                        TASK_PCB_DIRECTORY_SLOT,
                    )?;
                    self.processes.root_types_mut(caller.pid)?.record_pcb_directory();
                }
            }
        }
        let (pid, root_slot) = if shared_vm && source.capabilities_sealed {
            self.processes.alloc_thread_slot()?
        } else {
            self.processes.alloc_process_slot()?
        };
        let mut stage = "process-arena";
        let result = self.create_raw_task(
            pid,
            root_slot,
            source,
            caller,
            slot,
            request.arg2,
            shared_vm,
            share_readonly,
            &mut stage,
        );
        if let Err(error) = &result {
            let free_pages = self.memory.physical_memory_info().map(|info| info.free_pages);
            crate::force_info!("[proc.fork.failed] source={} target={} root-slot={} shared-vm={} stage={} free-pages={:?} error={:?}",
                source.pid, pid, root_slot, shared_vm, stage, free_pages, error);
            self.cleanup_failed_spawn(pid, root_slot);
        }
        result.map(|()| pid)
    }

    fn create_raw_task(
        &mut self,
        pid: Word,
        root_slot: usize,
        source: crate::nanami_core::process::ProcessEntry,
        caller: crate::nanami_core::process::ProcessEntry,
        destination: TaskPcbSlot,
        priority: Word,
        shared_vm: bool,
        share_readonly: bool,
        stage: &mut &'static str,
    ) -> Result<(), CapabilityError> {
        let root = self.process_descriptor(root_slot);
        let generic = if shared_vm && source.capabilities_sealed {
            self.memory.ensure_thread_arena(root_slot)?
        } else {
            self.memory.ensure_process_arena(root_slot)?
        };
        *stage = "process-root";
        arch::generic::convert(
            generic,
            CapabilityType::Node,
            PROCESS_ROOT_RADIX as Word,
            1,
            self.process_directory(),
            root_slot,
        )?;
        *stage = "process-objects";
        arch::generic::convert(
            generic,
            CapabilityType::ProcessControlBlock,
            14,
            1,
            root,
            PROCESS_SLOT_PCB,
        )?;
        if shared_vm {
            arch::node::copy(root, PROCESS_SLOT_ADDRESS_SPACE, source.address_space)?;
        } else {
            arch::generic::convert(
                generic,
                CapabilityType::AddressSpace,
                0,
                1,
                root,
                PROCESS_SLOT_ADDRESS_SPACE,
            )?;
            for slot in [
                PROCESS_SLOT_L3_NODE,
                PROCESS_SLOT_L2_NODE,
                PROCESS_SLOT_L1_NODE,
            ] {
                arch::generic::convert(
                    generic,
                    CapabilityType::Node,
                    PAGE_TABLE_NODE_RADIX,
                    1,
                    root,
                    slot,
                )?;
            }
            arch::generic::convert(
                generic,
                CapabilityType::Node,
                PROCESS_FRAME_DIRECTORY_RADIX,
                1,
                root,
                PROCESS_SLOT_FRAME_NODE,
            )?;
        }
        *stage = "fault-resolver";
        let resolver = make_child_slot_descriptor(
            caller.root_node,
            PROCESS_ROOT_RADIX,
            PROCESS_SLOT_SERVICE_PORT,
        );
        arch::node::copy(root, PROCESS_SLOT_FAULT_RESOLVER, resolver)?;
        let fault_port =
            make_child_slot_descriptor(root, PROCESS_ROOT_RADIX, PROCESS_SLOT_FAULT_RESOLVER);
        arch::ipc_port::identify(fault_port, pid)?;
        arch::node::demote(root, PROCESS_SLOT_FAULT_RESOLVER, IDENTIFIED_IPC_RIGHTS)?;
        let pcb = make_child_slot_descriptor(root, PROCESS_ROOT_RADIX, PROCESS_SLOT_PCB);
        let address_space =
            make_child_slot_descriptor(root, PROCESS_ROOT_RADIX, PROCESS_SLOT_ADDRESS_SPACE);
        *stage = "execution-root";
        let execution_root = if source.capabilities_sealed {
            self.sealed_capability_root()?
        } else {
            root
        };
        let config = nun::capability_call::process_control_block::ConfigurationInfo::new(
            true, true, false, false, true, false, false, false, true, false, true,
        );
        *stage = "pcb-configure";
        arch::process_control_block::configure(
            pcb,
            config,
            address_space,
            execution_root,
            0,
            0,
            fault_port,
            0,
            0,
            0,
            priority,
            0,
            true,
        )?;
        *stage = "affinity";
        // Reserve the ordinary CPU even when the child starts close to its
        // supervisor. Other processes keep their round-robin assignments.
        let constrained = self.processes.constrained_child_cpu(&source, pid);
        let fork_home = (constrained.is_none() && !crate::nanami_core::process::SAME_CORE_DIAGNOSTIC
            && self.process_policies.local_fork(priority, source.capabilities_sealed, shared_vm))
            .then(|| self.processes.allocate_affinity());
        let worker = shared_vm
            && self.process_policies.locality_enabled(priority, source.capabilities_sealed);
        let mut reserved = if worker {
            self.processes.reserve_worker_cpu(source.pid, caller.affinity)
        } else {
            None
        };
        if shared_vm && reserved.is_none() && source.pending_fork_home().is_some() {
            reserved = Some(source.affinity);
        }
        let affinity = self.configure_process_affinity(
            pcb, constrained.or_else(|| fork_home.map(|_| caller.affinity)), priority,
            reserved,
        )?;
        *stage = "process-record";
        let memory = self
            .processes
            .memory_entry(source.pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        self.processes.install_process(
            pid,
            caller.pid,
            root_slot,
            root,
            pcb,
            address_space,
            0,
            pid,
            affinity,
            0,
            memory.user_heap_next_va,
            memory.user_heap_limit_va,
        )?;
        if source.capabilities_sealed {
            self.processes.seal_capabilities(pid)?;
            self.processes.initialize_guest_cpus(pid, Some(&source))?;
        }
        *stage = "vm-clone";
        if shared_vm {
            self.processes.share_address_space(pid, source.pid)?;
        } else {
            self.processes.ensure_vm_space_for_pid(pid)?;
            // Walk only backed pages, including retained PROT_NONE backing.
            // No ELF parsing, pathname lookup, initial stack or zero-fill pass.
            if share_readonly {
                self.clone_process_vm_private_cow(source.pid, pid)?;
            } else {
                self.clone_process_vm(source.pid, pid)?;
            }
        }
        let types = self.processes.root_types_mut(pid)?;
        *types = crate::nanami_core::process::RootSlotTypes::empty();
        types.other(PROCESS_SLOT_PCB);
        types.other(PROCESS_SLOT_ADDRESS_SPACE);
        if !shared_vm {
            for slot in [
                PROCESS_SLOT_L3_NODE,
                PROCESS_SLOT_L2_NODE,
                PROCESS_SLOT_L1_NODE,
                PROCESS_SLOT_FRAME_NODE,
            ] {
                types.other(slot);
            }
        }
        types.ipc(PROCESS_SLOT_FAULT_RESOLVER);
        *stage = "publish-pcb";
        match destination {
            TaskPcbSlot::Root(slot) => {
                self.processes.root_types_mut(caller.pid)?.clear(slot);
                let _ = arch::node::remove(caller.root_node, slot);
                arch::node::copy(caller.root_node, slot, pcb)?;
                self.processes.root_types_mut(caller.pid)?.other(slot);
            }
            TaskPcbSlot::Directory(slot) => {
                let node = make_child_slot_descriptor(
                    caller.root_node,
                    PROCESS_ROOT_RADIX,
                    TASK_PCB_DIRECTORY_SLOT,
                );
                // Reaping a child revokes its PCB aliases. Reject a busy
                // leaf instead of deleting another live task's handle.
                arch::node::copy(node, slot, pcb)?;
            }
        }
        if let Some(home) = fork_home {
            self.processes.remember_fork_home(pid, home);
        }
        if shared_vm {
            // A worker starting on the supervisor CPU may later wake
            // beside a busy peer. Keep the same policy as its siblings.
            if worker {
                self.processes.remember_worker_placement(pid);
            }
            self.processes.finish_fork_placement(
                source.pid, super::process_requests::configure_pcb_affinity,
            );
        }
        // Success traces are opt-in: each formatted character is a native
        // debug call and synchronous UART output. Keep failures unconditional
        // above, but never serialize ordinary fork throughput on the console.
        if !shared_vm && option_env!("NANAMI_PROCESS_TRACE") == Some("1") {
            crate::force_info!(
                "spawn pid={} fork-vm cpu={} prio={}",
                pid,
                affinity,
                priority
            );
        }
        Ok(())
    }
}
