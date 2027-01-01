use super::*;

impl Alpha {
    pub(super) fn configure_process_affinity(
        &mut self,
        pcb: CapabilityDescriptor,
        requested: Option<Word>,
        placement_class: Word,
        reserved: Option<Word>,
    ) -> Result<Word, CapabilityError> {
        // The available cores come from the environment. A newly created, suspended
        // PCB starts on core 0; no affinity probing is needed.
        let affinity = if crate::nanami_core::process::SAME_CORE_DIAGNOSTIC {
            0
        } else {
            self.process_policies
                .select_affinity(placement_class, requested, || {
                    reserved.unwrap_or_else(|| self.processes.allocate_affinity())
                })
        };
        if affinity >= self.processes.online_core_count() {
            return Err(CapabilityError::InvalidArgument);
        }
        if affinity == 0 {
            return Ok(affinity);
        }

        match configure_pcb_affinity(pcb, affinity) {
            Ok(()) => Ok(affinity),
            Err(error) => {
                if requested.is_some() {
                    return Err(error);
                }
                error!(
                    "[smp.warn] affinity assignment failed requested={} err={:?}; keeping core=0",
                    affinity, error
                );
                Ok(0)
            }
        }
    }

    pub(super) fn ensure_process_frame_chunks(
        &mut self,
        pid: usize,
        process_root: CapabilityDescriptor,
        start_slot: usize,
        page_count: usize,
    ) -> Result<(), CapabilityError> {
        if page_count == 0 {
            return Ok(());
        }
        let end_slot = start_slot
            .checked_add(page_count)
            .ok_or(CapabilityError::InvalidArgument)?;
        if end_slot > PROCESS_FRAME_TOTAL_PAGES {
            return Err(CapabilityError::InvalidArgument);
        }

        let frame_directory = process_frame_directory_descriptor(process_root);
        let root_slot = self.process_root_slot(process_root)?;
        let mut chunk = start_slot / PROCESS_FRAME_CHUNK_PAGES;
        let last_chunk = (end_slot - 1) / PROCESS_FRAME_CHUNK_PAGES;
        while chunk <= last_chunk {
            if !self.processes.has_frame_chunk(pid, chunk) {
                let process_generic =
                    self.memory
                        .process_frame_arena(root_slot, chunk, PROCESS_FRAME_NODE_RADIX)?;
                arch::generic::convert(
                    process_generic,
                    CapabilityType::Node,
                    PROCESS_FRAME_NODE_RADIX as Word,
                    1,
                    frame_directory,
                    chunk as Word,
                ).map_err(|error| {
                    error!(
                        "[mem.err] frame node allocation failed pid={} chunk={} slots={}..{} arena={:#x} err={:?}",
                        pid, chunk, start_slot, end_slot, process_generic, error
                    );
                    error
                })?;
                self.processes.register_frame_chunk(pid, chunk)?;
            }
            chunk += 1;
        }
        Ok(())
    }

    pub(super) fn process_arena_for_root(
        &self,
        process_root: CapabilityDescriptor,
    ) -> Result<CapabilityDescriptor, CapabilityError> {
        self.memory
            .process_arena_descriptor(self.process_root_slot(process_root)?)
    }

    pub(super) fn process_directory(&self) -> CapabilityDescriptor {
        #[cfg(all(target_arch = "x86_64", feature = "alpha-entry"))]
        if !self.workers.is_empty() {
            return make_root_slot_descriptor(self.root.root_radix, vm_worker::PROCESSES);
        }
        self.root.root_descriptor
    }

    pub(super) fn process_descriptor(&self, index: usize) -> CapabilityDescriptor {
        let directory = self.process_directory();
        if directory == self.root.root_descriptor {
            make_root_slot_descriptor(self.root.root_radix, index)
        } else {
            make_child_slot_descriptor(directory, self.root.root_radix, index)
        }
    }

    pub(super) fn process_root_slot(
        &self,
        process_root: CapabilityDescriptor,
    ) -> Result<usize, CapabilityError> {
        let payload_bits = nun::WORD_BITS - nun::BYTE_BITS
            - if self.process_directory() == self.root.root_descriptor { 0 } else { self.root.root_radix };
        let slot_shift = payload_bits
            .checked_sub(self.root.root_radix)
            .ok_or(CapabilityError::InvalidArgument)?;
        let slot_mask = (1usize << self.root.root_radix) - 1;
        let root_slot = (process_root >> slot_shift) & slot_mask;
        if self.process_descriptor(root_slot) != process_root {
            return Err(CapabilityError::InvalidArgument);
        }
        Ok(root_slot)
    }

    pub(super) fn allocate_process_frame(
        &mut self,
        pid: usize,
        process_root: CapabilityDescriptor,
        slot: usize,
    ) -> Result<usize, CapabilityError> {
        self.ensure_process_frame_chunks(pid, process_root, slot, 1)?;
        self.memory.allocate_process_frame(
            process_frame_chunk_descriptor(process_root, slot / PROCESS_FRAME_CHUNK_PAGES),
            PROCESS_FRAME_NODE_RADIX,
            slot % PROCESS_FRAME_CHUNK_PAGES,
        )
    }

    pub(super) fn spawn_process_from_elf(
        &mut self,
        image_name: &str,
        image_bytes: &'static [u8],
        reaper_pid: usize,
        resolver_port: Option<CapabilityDescriptor>,
        auto_resume: bool,
        priority_override: Option<Word>,
        policy: ProcessPolicy,
        preinstall_image_permissions: bool,
        prepared_source: Option<(PageSource, crate::nanami_core::elf_loader::ElfImage)>,
    ) -> Result<usize, CapabilityError> {
        let priority = policy.priority(priority_override)?;
        info!("[proc] parse elf: {}", image_name);
        let elf = match prepared_source {
            Some((_, elf)) => elf,
            None => parse_elf64(image_bytes)?,
        };
        let image_source = prepared_source.map(|(source, _)| source);
        info!(
            "[proc] elf entry={:#018x} segments={:>2}",
            elf.entry_point, elf.segment_count
        );

        let (pid, process_root_slot) = self.processes.alloc_process_slot()?;
        let mut spawn_stage = "process-arena";
        macro_rules! spawn_try {
            ($expr:expr) => {
                match $expr {
                    Ok(value) => value,
                    Err(error) => {
                        error!(
                            "[proc.err] spawn failed pid={} image={} stage={} source-line={} err={:?}",
                            pid,
                            image_name,
                            spawn_stage,
                            line!(),
                            error
                        );
                        self.cleanup_failed_spawn(pid, process_root_slot);
                        return Err(error);
                    }
                }
            };
        }
        let child_root = self.process_descriptor(process_root_slot);
        let child_pcb =
            make_child_slot_descriptor(child_root, PROCESS_ROOT_RADIX, PROCESS_SLOT_PCB);
        let child_os_port =
            make_child_slot_descriptor(child_root, PROCESS_ROOT_RADIX, PROCESS_SLOT_OS_PORT);
        let child_address_space =
            make_child_slot_descriptor(child_root, PROCESS_ROOT_RADIX, PROCESS_SLOT_ADDRESS_SPACE);
        let child_notification = make_child_slot_descriptor(
            child_root,
            PROCESS_ROOT_RADIX,
            PROCESS_SLOT_NOTIFICATION_PORT,
        );
        let process_generic = spawn_try!(self.memory.ensure_process_arena(process_root_slot));

        spawn_stage = "process-root";
        info!(
            "[proc] create child root slot={:>3} desc={:#018x}",
            process_root_slot, child_root
        );
        spawn_try!(arch::generic::convert(
            process_generic,
            CapabilityType::Node,
            PROCESS_ROOT_RADIX as Word,
            1,
            self.process_directory(),
            process_root_slot as Word,
        ));

        spawn_stage = "process-objects";
        info!("[proc] populate child root");
        spawn_try!(arch::generic::convert(
            process_generic,
            CapabilityType::ProcessControlBlock,
            14,
            1,
            child_root,
            PROCESS_SLOT_PCB as Word,
        ));
        spawn_try!(arch::node::copy(
            child_root,
            PROCESS_SLOT_OS_PORT as Word,
            self.processes.alpha_entry().os_port,
        ));
        spawn_try!(arch::generic::convert(
            process_generic,
            CapabilityType::AddressSpace,
            0,
            1,
            child_root,
            PROCESS_SLOT_ADDRESS_SPACE as Word,
        ));
        spawn_try!(arch::generic::convert(
            process_generic,
            CapabilityType::Node,
            PAGE_TABLE_NODE_RADIX as Word,
            1,
            child_root,
            PROCESS_SLOT_L3_NODE as Word,
        ));
        spawn_try!(arch::generic::convert(
            process_generic,
            CapabilityType::Node,
            PAGE_TABLE_NODE_RADIX as Word,
            1,
            child_root,
            PROCESS_SLOT_L2_NODE as Word,
        ));
        spawn_try!(arch::generic::convert(
            process_generic,
            CapabilityType::Node,
            PAGE_TABLE_NODE_RADIX as Word,
            1,
            child_root,
            PROCESS_SLOT_L1_NODE as Word,
        ));
        spawn_try!(arch::generic::convert(
            process_generic,
            CapabilityType::Node,
            PROCESS_FRAME_DIRECTORY_RADIX as Word,
            1,
            child_root,
            PROCESS_SLOT_FRAME_NODE as Word,
        ));
        spawn_try!(arch::generic::convert(
            process_generic,
            CapabilityType::IpcPort,
            0,
            1,
            child_root,
            PROCESS_SLOT_SERVICE_PORT as Word,
        ));
        spawn_try!(arch::generic::convert(
            process_generic,
            CapabilityType::NotificationPort,
            0,
            1,
            child_root,
            PROCESS_SLOT_NOTIFICATION_PORT as Word,
        ));
        let _ = arch::notification_port::identify(child_notification, 0);
        spawn_try!(arch::ipc_port::identify(child_os_port, pid as Word));
        // The caller must not rewrite the identity used for OS authorization.
        // Retain READ|WRITE for A9N's current remove/revoke preconditions, but
        // never COPY or MODIFY. This does not claim receive-side isolation.
        spawn_try!(arch::node::demote(
            child_root,
            PROCESS_SLOT_OS_PORT as Word,
            IDENTIFIED_IPC_RIGHTS
        ));

        let mut image_base = usize::MAX;
        let mut image_end = 0usize;
        let mut i = 0usize;
        while i < elf.segment_count {
            let seg = elf.segments[i];
            if seg.memory_size != 0 {
                image_base = image_base.min(align_down(seg.virtual_address, PAGE_SIZE));
                image_end =
                    image_end.max(align_up(seg.virtual_address + seg.memory_size, PAGE_SIZE));
            }
            i += 1;
        }
        if image_base == usize::MAX || image_end <= image_base {
            return Err(CapabilityError::InvalidArgument);
        }
        let image_pages = (image_end - image_base) / PAGE_SIZE;
        let raw_fault_process = elf.ipc_buffer_start.is_none() && resolver_port.is_some();
        let (stack_base, stack_pages) = stack_population::layout(raw_fault_process, USER_STACK_BASE, USER_STACK_PAGES);
        let total_frames = image_pages + stack_pages;
        let stack_top = stack_base + stack_pages * PAGE_SIZE;
        // Native runtime reads argc, argv[0], and envp[0] from the initial stack.
        // Keep these zero words inside the mapped stack even when argc == 0.
        let initial_stack_pointer = stack_top - 32;
        let heap_base = align_up(image_end.max(USER_ANONYMOUS_MAP_BASE), PAGE_SIZE);
        let heap_limit = spawn_try!(policy.heap_limit(heap_base, USER_HEAP_LIMIT));
        let omit_image_holes = raw_fault_process && !auto_resume && preinstall_image_permissions
            && elf.initial_permissions_complete(PAGE_SIZE,
                stack_base..stack_top);
        let has_image_holes = omit_image_holes
            && (image_base..image_end).step_by(PAGE_SIZE).any(|va| !elf.is_load_page(va, PAGE_SIZE));
        let prepared_pool = memory_pages::prepared_pool_allowed(raw_fault_process, auto_resume, preinstall_image_permissions);
        spawn_stage = "ipc-buffer";
        let (has_ipc_buffer, ipc_buffer_va, ipc_buffer_frame_slot, ipc_buffer_tls_base) =
            match elf.ipc_buffer_start {
                Some(va) => {
                    if va < image_base || va >= image_end || (va & (PAGE_SIZE - 1)) != 0 {
                        error!(
                        "[proc.err] invalid __ipc_buffer_start={:#018x} image=[{:#018x}..{:#018x})",
                        va, image_base, image_end
                    );
                        return Err(CapabilityError::InvalidArgument);
                    }
                    let frame_slot = (va - image_base) / PAGE_SIZE;
                    spawn_try!(self.ensure_process_frame_chunks(pid, child_root, frame_slot, 1));
                    (true, va, frame_slot, arch_impl::ipc_buffer_tls_base(va))
                }
                None if raw_fault_process => {
                    info!("[proc] raw fault-handler ELF without Nanami IPC buffer");
                    (false, 0, 0, 0)
                }
                None => {
                    error!("[proc.err] missing required symbol __ipc_buffer_start");
                    return Err(CapabilityError::InvalidArgument);
                }
            };

        info!(
            "[proc] lazy map plan image=[{:#018x}..{:#018x}) image_pages={:>3} stack_pages={:>3} ipc={:#018x} temp={:#018x}",
            image_base,
            image_end,
            image_pages,
            stack_pages,
            ipc_buffer_va,
            PROCESS_ZERO_TEMP_BASE
        );

        spawn_stage = "vm-tracking";
        spawn_try!(self.processes.ensure_vm_space_for_pid(pid));
        if image_source.is_none() {
            spawn_try!(self.processes.register_lazy_mapping(
                pid, image_base, image_pages, 0,
                ProcessLazyMappingKind::Image { image: image_bytes, elf },
            ));
        }
        spawn_try!(self.processes.register_lazy_mapping(
            pid,
            stack_base,
            stack_pages,
            image_pages,
            ProcessLazyMappingKind::Zero,
        ));
        info!("[proc] lazy vm tracker ready pid={:>3}", pid);

        spawn_stage = "image-pages";
        let image_source_pages = self.prepare_image_initialization_source(image_source);
        // New image pages share one stable lazy plan. Existing backing,
        // overlapping plans, or an installed owner retain the ordinary path.
        // No image-page materialization below mutates the lazy mapping list.
        let image_plan = if image_source.is_none() {
            self.processes.preinstall_lazy_mapping_plan(pid, image_base, image_end)
        } else {
            None
        };
        // A dense batch owns every physical page before construction. Sparse
        // raw images instead allocate only their LOAD pages; retain original
        // VA-relative Frame slot numbers and stack/heap reservation positions.
        let mut image_batch = if !has_image_holes && prepared_pool && (image_source.is_some() || image_plan.is_some()) {
            spawn_try!(self.prepare_preinstall_pool_batch(pid, child_root, image_base, image_pages, 0))
        } else { None };
        let image_result = (|| -> Result<(), CapabilityError> {
            let mut image_page = 0usize;
            while image_page < image_pages {
                let image_va = image_base + image_page * PAGE_SIZE;
                if has_image_holes && !elf.is_load_page(image_va, PAGE_SIZE) {
                    image_page += 1;
                    continue;
                }
                let permissions = if raw_fault_process && preinstall_image_permissions {
                    elf.spawn_page_permissions(image_va, PAGE_SIZE)
                } else { 7 };
                if let Some(batch) = image_batch.as_mut() {
                    let limit = (image_pages - image_page)
                        .min(crate::nanami_core::vm_space::FRAME_WORD_PAGES);
                    let mut count = 1;
                    while count < limit && (!(raw_fault_process && preinstall_image_permissions)
                        || elf.spawn_page_permissions(image_va + count * PAGE_SIZE, PAGE_SIZE) == permissions)
                    { count += 1; }
                    if count >= 3 && permissions != 0 {
                        self.materialize_preinstall_run(pid, child_root, child_address_space, image_va,
                            image_page, count, permissions, batch,
                            &ProcessLazyMappingKind::Image { image: image_bytes, elf },
                            image_source, image_source_pages.as_ref())?;
                        image_page += count;
                        continue;
                    }
                }
                if image_source.is_some() {
                    self.materialize_exec_image_page(
                        pid, child_root, child_address_space,
                        &ProcessLazyMappingKind::Image { image: image_bytes, elf },
                        image_va, image_page, permissions, image_source, prepared_pool,
                        image_source_pages.as_ref(), image_batch.as_mut(),
                    )?;
                } else if let Some(plan) = image_plan {
                    self.materialize_lazy_page_from_plan(
                        pid, child_root, child_address_space, image_va, permissions, prepared_pool, plan,
                        image_batch.as_mut(),
                    )?;
                } else {
                    self.materialize_lazy_page_with_permissions(
                        pid, child_root, child_address_space, image_va, permissions, prepared_pool,
                    )?;
                }
                image_page += 1;
            }
            Ok(())
        })();
        if image_result.is_err() {
            if let Some(batch) = image_batch.take() {
                spawn_try!(self.release_preinstall_pool_batch_tail(batch));
            }
        }
        spawn_try!(image_result);
        #[cfg(not(test))]
        if has_image_holes && option_env!("NANAMI_ELF_GAP_DIAG") == Some("1") {
            let omitted = (image_base..image_end).step_by(PAGE_SIZE)
                .filter(|&va| !elf.is_load_page(va, PAGE_SIZE)).count();
            crate::force_info!("[elf.gaps] pid={} phase=spawn span-pages={} load-pages={} omitted={}",
                pid, image_pages, image_pages - omitted, omitted);
        }
        self.processes.drop_image_lazy_mappings_for_pid(pid);
        let ipc_buffer_frame = if has_ipc_buffer {
            process_frame_descriptor(child_root, ipc_buffer_frame_slot)
        } else {
            0
        };
        spawn_stage = "stack-pages";
        let mut stack_page = stack_population::first_page(raw_fault_process, stack_pages);
        if prepared_pool && spawn_try!(self.try_startup_stack_run(
            pid, child_root, child_address_space, stack_base + stack_page * PAGE_SIZE,
            stack_pages - stack_page, Some(stack_population::initial_permissions(true)),
        )) {
            stack_page = stack_pages;
        }
        while stack_page < stack_pages {
            let stack_va = stack_base + stack_page * PAGE_SIZE;
            spawn_try!(self.materialize_lazy_page_with_permissions(
                pid, child_root, child_address_space, stack_va,
                stack_population::initial_permissions(raw_fault_process && preinstall_image_permissions),
                prepared_pool,
            ));
            stack_page += 1;
        }

        let config = nun::capability_call::process_control_block::ConfigurationInfo::new(
            true,           // address_space
            true,           // root_node
            has_ipc_buffer, // frame_ipc_buffer
            true,           // notification_port
            true,           // ipc_port_resolver
            true,           // instruction_pointer
            true,           // stack_pointer
            has_ipc_buffer, // thread_local_base
            true,           // priority
            false,          // affinity
            true,           // use_fpu
        );

        info!(
            "[proc] configure pcb={:#018x} root={:#018x} as={:#018x} ip={:#018x} sp={:#018x}",
            child_pcb, child_root, child_address_space, elf.entry_point, initial_stack_pointer
        );
        spawn_stage = "pcb-configuration";
        let resolver_port = if let Some(external_resolver) = resolver_port {
            spawn_try!(arch::node::copy(
                child_root,
                PROCESS_SLOT_FAULT_RESOLVER as Word,
                external_resolver,
            ));
            let child_resolver = make_child_slot_descriptor(
                child_root,
                PROCESS_ROOT_RADIX,
                PROCESS_SLOT_FAULT_RESOLVER,
            );
            spawn_try!(arch::ipc_port::identify(child_resolver, pid as Word));
            spawn_try!(arch::node::demote(
                child_root,
                PROCESS_SLOT_FAULT_RESOLVER as Word,
                IDENTIFIED_IPC_RIGHTS
            ));
            child_resolver
        } else {
            child_os_port
        };
        spawn_try!(arch::process_control_block::configure(
            child_pcb,
            config,
            child_address_space,
            child_root,
            ipc_buffer_frame,
            child_notification,
            resolver_port,
            elf.entry_point,
            initial_stack_pointer,
            ipc_buffer_tls_base,
            priority,
            0,
            true,
        ));
        spawn_stage = "affinity";
        let affinity = spawn_try!(self.configure_process_affinity(
            child_pcb,
            policy.affinity,
            policy.placement_class(priority),
            None,
        ));

        spawn_stage = "process-install";
        spawn_try!(self.processes.install_process(
            pid,
            reaper_pid,
            process_root_slot,
            child_root,
            child_pcb,
            child_address_space,
            child_os_port,
            pid as Word,
            affinity,
            total_frames,
            heap_base,
            heap_limit,
        ));
        if resolver_port != child_os_port {
            spawn_try!(self.processes.root_types_mut(pid)).ipc(PROCESS_SLOT_FAULT_RESOLVER);
        }
        // Only raw, suspended guests with automatic placement can later
        // restrict their CPU set. The request itself also requires sealing.
        if raw_fault_process && !auto_resume && policy.affinity.is_none()
            && !crate::nanami_core::process::SAME_CORE_DIAGNOSTIC
        {
            spawn_try!(self.processes.initialize_guest_cpus(pid, None));
        }
        spawn_try!(self
            .processes
            .set_platform_information_access(pid, policy.platform_information));
        spawn_try!(self.processes.set_service_admin(pid, policy.service_admin));
        if auto_resume {
            spawn_stage = "process-resume";
            spawn_try!(arch::process_control_block::resume(child_pcb));
        }
        crate::force_info!(
            "spawn pid={} {} cpu={} prio={}",
            pid,
            image_name,
            affinity,
            priority
        );
        info!(
            "[proc] child {} image={} pid={:>3} priority={:>2} core={:>2} root={:#018x} entry={:#018x}",
            if auto_resume { "resumed" } else { "prepared" },
            image_name,
            pid,
            priority,
            affinity,
            child_root,
            elf.entry_point
        );
        Ok(pid)
    }

    pub(super) fn spawn_initramfs_image(
        &mut self,
        image_name: &str,
        reaper_pid: usize,
        resolver_port: Option<CapabilityDescriptor>,
        auto_resume: bool,
        priority_override: Option<Word>,
    ) -> Result<usize, CapabilityError> {
        let entry = cpio::find_image(self.initramfs_image, image_name)?;
        self.spawn_process_from_elf(
            entry.name,
            entry.data,
            reaper_pid,
            resolver_port,
            auto_resume,
            priority_override,
            self.process_policies.for_image(entry.name),
            false,
            None,
        )
    }

    pub(super) fn try_handle_demand_page_fault(
        &mut self,
        fault: KernelFaultEvent,
    ) -> Result<(), CapabilityError> {
        if fault.identifier == 0 || fault.architecture_fault_code & 1 != 0 {
            return Err(CapabilityError::IllegalOperation);
        }

        let page_va = align_down(fault.fault_address, PAGE_SIZE);
        let entry = self
            .processes
            .find_entry_by_pid(fault.identifier)
            .ok_or(CapabilityError::InvalidArgument)?;
        let _ = self.materialize_lazy_page(
            fault.identifier,
            entry.root_node,
            entry.address_space,
            page_va,
        )?;
        debug!(
            "[fault] demand page pid={:>3} va={:#018x}",
            fault.identifier, page_va
        );
        Ok(())
    }

    pub(super) fn materialize_lazy_page(
        &mut self,
        pid: usize,
        process_root: CapabilityDescriptor,
        address_space: CapabilityDescriptor,
        page_va: usize,
    ) -> Result<CapabilityDescriptor, CapabilityError> {
        self.materialize_lazy_page_with_permissions(pid, process_root, address_space, page_va, 7, false)
    }

    fn materialize_lazy_page_with_permissions(
        &mut self,
        pid: usize,
        process_root: CapabilityDescriptor,
        address_space: CapabilityDescriptor,
        page_va: usize,
        initial_permissions: usize,
        prepared_pool: bool,
    ) -> Result<CapabilityDescriptor, CapabilityError> {
        if page_va & (PAGE_SIZE - 1) != 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        if let Some(frame) = self
            .processes
            .vm_space_mut(pid)
            .and_then(|vm| vm.find_frame(page_va))
        {
            return Ok(frame);
        }
        let (mapping_index, mapping_base, mapping_slot) = self
            .processes
            .find_lazy_mapping_plan(pid, page_va)
            .ok_or(CapabilityError::InvalidArgument)?;
        if self.processes.memory_entry(pid).is_some()
            && matches!(self.processes.lazy_mapping_kind(mapping_index), Some(ProcessLazyMappingKind::Zero))
        {
            // Copyin/copyout and guest-view grants can populate the stack too,
            // while a VM peer runs. Use the initialized constructor on every
            // installed-process zero-plan path, not just the supervisor's
            // page-fault request. Pre-install spawn has no runnable child or
            // peers yet and uses the original reserved-slot construction below.
            let permissions = self.processes.vm_space_mut(pid)
                .ok_or(CapabilityError::InvalidArgument)?.permissions(page_va);
            let reserved = self.processes.take_fresh_stack_frame_slot(pid, page_va, PROCESS_FRAME_TOTAL_PAGES);
            self.map_process_initialized_pages_with_stack_slot(pid, Some(page_va), 1, None, permissions, reserved)?;
            return self.processes.vm_space_mut(pid).and_then(|vm| vm.find_frame(page_va))
                .ok_or(CapabilityError::Fatal);
        }
        self.materialize_lazy_page_from_plan(
            pid, process_root, address_space, page_va, initial_permissions, prepared_pool,
            (mapping_index, mapping_base, mapping_slot),
            None,
        )
    }

    pub(super) fn handle_exit_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(), CapabilityError> {
        let pid = request.identifier;
        if pid == 0 {
            return Err(CapabilityError::PermissionDenied);
        }

        let process_entry = self
            .processes
            .find_entry_by_pid(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        if process_entry.pcb == 0 {
            return Err(CapabilityError::InvalidDescriptor);
        }

        arch::process_control_block::suspend(process_entry.pcb)?;
        let is_ok = request.arg0;
        let error_value = request.arg1;
        self.processes.mark_exited(pid, is_ok, error_value)?;
        if self.communication.bindings.has_live_sessions(pid) {
            self.processes.quarantine_resources(pid)?;
        }
        self.notify_retired_provider_exit(pid);
        info!(
            "[proc] exited pid={:>3} pcb={:#018x} is_ok={} error={:#018x}",
            pid, process_entry.pcb, is_ok, error_value
        );
        Ok(())
    }

    pub(super) fn handle_process_spawn_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<usize, CapabilityError> {
        if request.identifier == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        let (raw_name, raw_len) = decode_service_name_24(request.arg0, request.arg1, request.arg2)
            .ok_or(CapabilityError::InvalidArgument)?;
        let image_name = core::str::from_utf8(&raw_name[..raw_len])
            .map_err(|_| CapabilityError::InvalidArgument)?;

        let pid = self.spawn_initramfs_image(image_name, request.identifier, None, true, None)?;
        info!(
            "[proc] spawned by request caller={:>3} image={} pid={:>3}",
            request.identifier, image_name, pid
        );
        Ok(pid)
    }

    /// Parse the layout without assuming that the executable fits in
    /// Alpha's copy scratch. Callers must admit the source first and keep
    /// it pinned throughout this serialized request. No borrow escapes.
    fn windowed_layout(
        &mut self, caller: usize, address: usize, bytes: usize, mut refill: impl FnMut(usize),
    ) -> Result<crate::nanami_core::elf_loader::ElfImage, CapabilityError> {
        use crate::nanami_core::elf_loader::{parse_elf64_reader, staging::Window};
        let mut scratch = [0u8; PAGE_SIZE];
        // The reader starts with a fresh validity bitmap for every image.
        let prefix = unsafe { &mut *core::ptr::addr_of_mut!(PROCESS_MEMORY_IMAGE_BUFFER) };
        let mut image = Window::new(&mut scratch, bytes, prefix, |offset, dest: &mut [u8]| {
            let source = address.checked_add(offset).ok_or(CapabilityError::InvalidArgument)?;
            refill(dest.len());
            self.copy_process_memory_into(caller, source, dest)
        })?;
        parse_elf64_reader(&mut image)
    }

    /// The fixed scratch limits whole-image copies. For larger native
    /// executables, parse headers through a bounded window and initialize
    /// every destination page directly from the blocked caller. The parsed
    /// layout is owned, no reference to the caller survives the request,
    /// and the normal native IPC buffer keeps its child Frame capability.
    fn stage_native_image(&mut self, caller: usize, address: usize, bytes: usize)
        -> Result<(&'static [u8], Option<(PageSource, crate::nanami_core::elf_loader::ElfImage)>), CapabilityError>
    {
        if bytes <= PROCESS_SPAWN_MEMORY_MAX_BYTES {
            return self.read_process_memory_into_static_buffer(caller, address, bytes)
                .map(|image| (image, None));
        }
        let end = address.checked_add(bytes).ok_or(CapabilityError::InvalidArgument)?;
        let entry = self.processes.find_entry_by_pid(caller)
            .filter(|p| !p.exited && !p.resource_quarantined && !p.capabilities_sealed
                && p.memory_owner == caller && end <= p.user_heap_limit_va)
            .ok_or(CapabilityError::PermissionDenied)?;
        if self.processes.has_memory_peers(entry.pid) {
            return Err(CapabilityError::IllegalOperation);
        }
        let vm = self.processes.vm_space(caller).ok_or(CapabilityError::InvalidArgument)?;
        if vm.has_device_pages(align_down(address, PAGE_SIZE), end)
            || vm.has_uncertain_mappings(align_down(address, PAGE_SIZE), end) {
            return Err(CapabilityError::PermissionDenied);
        }
        let elf = self.windowed_layout(caller, address, bytes, |_| {})?;
        if elf.ipc_buffer_start.is_none() {
            return Err(CapabilityError::InvalidArgument);
        }
        Ok((&[], Some((PageSource { pid: caller, address, bytes }, elf))))
    }

    pub(super) fn handle_process_spawn_memory_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<usize, CapabilityError> {
        if request.identifier == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        let image_vaddr = request.arg0;
        let size_bytes = request.arg1;
        let priority = request.arg2;
        if image_vaddr == 0
            || size_bytes == 0
            || self
                .processes
                .find_entry_by_pid(request.identifier)
                .is_none()
        {
            return Err(CapabilityError::InvalidArgument);
        }

        let (image_bytes, source) = self.stage_native_image(
            request.identifier,
            image_vaddr,
            size_bytes,
        )?;
        let pid = self.spawn_process_from_elf(
            "rootfs-memory.elf",
            image_bytes,
            request.identifier,
            None,
            true,
            Some(priority),
            ProcessPolicy::default(),
            false,
            source,
        )?;
        info!(
            "[proc] spawned from memory caller={:>3} pid={:>3} bytes={:#x} priority={:>2}",
            request.identifier, pid, size_bytes, priority
        );
        Ok(pid)
    }

    pub(super) fn handle_process_spawn_memory_suspended_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<usize, CapabilityError> {
        if request.identifier == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        let caller = self
            .processes
            .find_entry_by_pid(request.identifier)
            .ok_or(CapabilityError::InvalidArgument)?;
        if caller.root_node == 0 {
            return Err(CapabilityError::InvalidDescriptor);
        }
        let image_vaddr = request.arg0;
        let size_bytes = request.arg1;
        let priority = request.arg2;
        let destination_slot = request.arg3;
        self.validate_legacy_destination(request.identifier, destination_slot)?;
        if (20..=22).contains(&destination_slot) {
            return Err(CapabilityError::InvalidArgument);
        }
        if image_vaddr == 0
            || size_bytes == 0
            || destination_slot == 0
            || destination_slot >= (1 << PROCESS_ROOT_RADIX)
        {
            return Err(CapabilityError::InvalidArgument);
        }

        let (image_bytes, source) = self.stage_native_image(
            request.identifier,
            image_vaddr,
            size_bytes,
        )?;
        let pid = self.spawn_process_from_elf(
            "rootfs-memory.elf",
            image_bytes,
            request.identifier,
            None,
            false,
            Some(priority),
            ProcessPolicy::default(),
            false,
            source,
        )?;
        let child = self
            .processes
            .find_entry_by_pid(pid)
            .ok_or(CapabilityError::Fatal)?;
        self.processes
            .root_types_mut(request.identifier)?
            .clear(destination_slot);
        let _ = arch::node::remove(caller.root_node, destination_slot as Word);
        if let Err(error) = arch::node::copy(caller.root_node, destination_slot as Word, child.pcb)
        {
            self.cleanup_failed_spawn(pid, child.root_slot);
            return Err(error);
        }
        self.processes
            .root_types_mut(request.identifier)?
            .other(destination_slot);
        info!(
            "[proc] spawned memory suspended caller={:>3} pid={:>3} pcb_slot={:>3} bytes={:#x} priority={:>2}",
            request.identifier, pid, destination_slot, size_bytes, priority
        );
        Ok(pid)
    }

    fn stage_spawn_image(
        &mut self, caller: usize, address: usize, bytes: usize,
    ) -> Result<(&'static [u8], Option<(PageSource, crate::nanami_core::elf_loader::ElfImage)>), CapabilityError> {
        use crate::nanami_core::elf_loader::{parse_elf64_reader, ElfReader, staging::StagedImage};
        let stream = cfg!(target_arch = "x86_64") && address & (PAGE_SIZE - 1) == 0
            && bytes.checked_add(PAGE_SIZE - 1).is_some_and(|size| {
                self.check_private_snapshot_source(caller, address, size & !(PAGE_SIZE - 1)).is_ok()
            });
        if bytes > PROCESS_SPAWN_MEMORY_MAX_BYTES {
            // A fault-managed guest may only stream a validated immutable
            // snapshot. A native IPC buffer belongs to the native path.
            if !stream {
                return Err(CapabilityError::InvalidArgument);
            }
            let elf = self.windowed_layout(caller, address, bytes, |_| {})?;
            if elf.ipc_buffer_start.is_some() {
                return Err(CapabilityError::InvalidArgument);
            }
            return Ok((&[], Some((PageSource { pid: caller, address, bytes }, elf))));
        }
        if !stream {
            return self.read_process_memory_into_static_buffer(caller, address, bytes)
                .map(|image| (image, None));
        }
        // Immutable owned RAM stays in the caller throughout this serialized
        // spawn. No source slice or authority is retained in the child.
        let buffer = unsafe {
            core::slice::from_raw_parts_mut(
                core::ptr::addr_of_mut!(PROCESS_MEMORY_IMAGE_BUFFER) as *mut u8, bytes,
            )
        };
        let mut image = StagedImage::new(buffer, PAGE_SIZE, |offset, destination: &mut [u8]| {
            let source = address.checked_add(offset).ok_or(CapabilityError::InvalidArgument)?;
            self.copy_process_memory_into(caller, source, destination)
        })?;
        let elf = parse_elf64_reader(&mut image)?;
        let source = if elf.ipc_buffer_start.is_none() {
            Some((PageSource { pid: caller, address, bytes }, elf))
        } else {
            image.read(0, bytes)?;
            None
        };
        Ok((image.finish(), source))
    }

    pub(super) fn handle_process_spawn_memory_fault_handler_suspended_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(usize, usize), CapabilityError> {
        if request.identifier == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        let caller = self
            .processes
            .find_entry_by_pid(request.identifier)
            .ok_or(CapabilityError::InvalidArgument)?;
        if caller.root_node == 0 {
            return Err(CapabilityError::InvalidDescriptor);
        }
        let image_vaddr = request.arg0;
        let size_bytes = request.arg1;
        let priority = request.arg2;
        let destination_slot = request.arg3;
        self.validate_legacy_destination(request.identifier, destination_slot)?;
        if (20..=22).contains(&destination_slot) {
            return Err(CapabilityError::InvalidArgument);
        }
        if image_vaddr == 0
            || size_bytes == 0
            || destination_slot == 0
            || destination_slot >= (1 << PROCESS_ROOT_RADIX)
        {
            error!(
                "[proc.err] memory fault spawn invalid args caller={:>3} image={:#018x} bytes={:#x} priority={:>2} dst_slot={:>3}",
                request.identifier, image_vaddr, size_bytes, priority, destination_slot
            );
            return Err(CapabilityError::InvalidArgument);
        }

        let resolver_port = make_child_slot_descriptor(
            caller.root_node,
            PROCESS_ROOT_RADIX,
            PROCESS_SLOT_SERVICE_PORT,
        );
        let (image_bytes, image_source) = self.stage_spawn_image(request.identifier, image_vaddr, size_bytes)?;
        // The streaming plan carries the exact parsed raw ELF used below.
        // Other images retain the old reply/protection path without reparsing.
        let final_permissions = image_source.is_some_and(|(_, elf)|
            elf.initial_permissions_complete(PAGE_SIZE,
                USER_STACK_BASE..USER_STACK_BASE + USER_STACK_PAGES * PAGE_SIZE));
        let pid = self.spawn_process_from_elf(
            "rootfs-linux.elf",
            image_bytes,
            request.identifier,
            Some(resolver_port),
            false,
            Some(priority),
            ProcessPolicy::default(),
            true,
            image_source,
        )?;
        let child = self
            .processes
            .find_entry_by_pid(pid)
            .ok_or(CapabilityError::Fatal)?;
        self.processes
            .root_types_mut(request.identifier)?
            .clear(destination_slot);
        let _ = arch::node::remove(caller.root_node, destination_slot as Word);
        if let Err(error) = arch::node::copy(caller.root_node, destination_slot as Word, child.pcb)
        {
            error!(
                "[proc.err] memory child pcb copy failed caller={:>3} pid={:>3} dst_slot={:>3} pcb={:#018x} err={:?}",
                request.identifier, pid, destination_slot, child.pcb, error
            );
            self.cleanup_failed_spawn(pid, child.root_slot);
            return Err(error);
        }
        self.processes
            .root_types_mut(request.identifier)?
            .other(destination_slot);
        info!(
            "[proc] spawned memory with fault-handler caller={:>3} pid={:>3} pcb_slot={:>3} bytes={:#x} priority={:>2}",
            request.identifier, pid, destination_slot, size_bytes, priority
        );
        Ok((pid, if final_permissions { nanami_uapi::os::OS_PROCESS_IMAGE_FINAL_PERMISSIONS } else { 0 }))
    }

    pub(super) fn handle_process_exec_memory_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(usize, usize), CapabilityError> {
        let entry = exec_profile::stamp();
        let caller_pid = request.identifier;
        let target_pid = request.arg0;
        let image_vaddr = request.arg1;
        let size_bytes = request.arg2;
        let priority = request.arg3;
        if caller_pid == 0
            || target_pid == 0
            || image_vaddr == 0
            || size_bytes == 0
        {
            return Err(CapabilityError::InvalidArgument);
        }
        let target = self
            .processes
            .find_entry_by_pid(target_pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        if target.reaper_pid != caller_pid && target_pid != caller_pid {
            return Err(CapabilityError::PermissionDenied);
        }
        if target.pcb == 0 || target.root_node == 0 || target.address_space == 0 {
            return Err(CapabilityError::InvalidDescriptor);
        }
        if target.memory_owner != target.pid {
            self.prepare_shared_exec(target)?;
        } else if self.processes.has_memory_peers(target.pid) {
            return Err(CapabilityError::IllegalOperation);
        }

        let snapshot_source = (cfg!(target_arch = "x86_64") && target.capabilities_sealed
            && caller_pid != target_pid && image_vaddr & (PAGE_SIZE - 1) == 0)
            .then_some((caller_pid, image_vaddr))
            .filter(|(caller, source)| {
                size_bytes.checked_add(PAGE_SIZE - 1).is_some_and(|bytes| {
                    self.check_private_snapshot_source(*caller, *source, bytes & !(PAGE_SIZE - 1)).is_ok()
                })
            });
        let mut detail = exec_profile::Image::admitted(entry);
        if size_bytes > PROCESS_SPAWN_MEMORY_MAX_BYTES && snapshot_source.is_some() {
            let elf = self.windowed_layout(
                caller_pid, image_vaddr, size_bytes, |bytes| detail.refill(bytes),
            )?;
            if elf.ipc_buffer_start.is_none() {
                detail.parsed();
                let source = PageSource { pid: caller_pid, address: image_vaddr, bytes: size_bytes };
                let (base, pages) = stack_population::layout(true, USER_STACK_BASE, USER_STACK_PAGES);
                let final_permissions = elf.initial_permissions_complete(
                    PAGE_SIZE, base..base + pages * PAGE_SIZE);
                return self.replace_process_image_from_memory(
                    target_pid, target, &[], elf, priority, snapshot_source, Some(source), detail,
                ).map(|entry| (entry, if final_permissions {
                    nanami_uapi::os::OS_PROCESS_IMAGE_FINAL_PERMISSIONS
                } else { 0 }));
            }
        }
        // Small execs reuse the fixed scratch allocation. Larger inputs own
        // request-local storage: that scratch size is not an ELF size limit.
        // Exec materializes/aliases every image page before returning; unlike
        // legacy spawn, no lazy image plan may retain this borrowed storage.
        let mut owned_image = alloc::vec::Vec::new();
        let buffer = if size_bytes <= PROCESS_SPAWN_MEMORY_MAX_BYTES {
            unsafe {
                core::slice::from_raw_parts_mut(
                    core::ptr::addr_of_mut!(PROCESS_MEMORY_IMAGE_BUFFER) as *mut u8, size_bytes,
                )
            }
        } else {
            owned_image.try_reserve_exact(size_bytes).map_err(|_| CapabilityError::InvalidArgument)?;
            owned_image.resize(size_bytes, 0);
            owned_image.as_mut_slice()
        };
        let (image_bytes, elf) = if snapshot_source.is_some() {
            use crate::nanami_core::elf_loader::{parse_elf64_reader, ElfReader, staging::StagedImage};
            let mut image = StagedImage::new(buffer, PAGE_SIZE, |offset, destination: &mut [u8]| {
                let source = image_vaddr.checked_add(offset).ok_or(CapabilityError::InvalidArgument)?;
                self.copy_process_memory_into(caller_pid, source, destination)
            })?;
            let elf = parse_elf64_reader(&mut image)?;
            if elf.ipc_buffer_start.is_some() {
                image.read(0, size_bytes)?;
            } else {
                image.stage_private_pages(&elf)?;
            }
            (image.finish(), elf)
        } else {
            self.copy_process_memory_into(caller_pid, image_vaddr, buffer)?;
            let elf = parse_elf64(buffer)?;
            (buffer as &[u8], elf)
        };
        detail.parsed();
        let final_permissions = target.capabilities_sealed
            && elf.initial_permissions_complete(PAGE_SIZE,
                USER_STACK_BASE..USER_STACK_BASE + USER_STACK_PAGES * PAGE_SIZE);
        self.replace_process_image_from_memory(
            target_pid, target, image_bytes, elf, priority,
            snapshot_source.filter(|_| elf.ipc_buffer_start.is_none()), None, detail,
        ).map(|entry| (entry, if final_permissions { nanami_uapi::os::OS_PROCESS_IMAGE_FINAL_PERMISSIONS } else { 0 }))
    }

    pub(super) fn replace_process_image_from_memory(
        &mut self,
        pid: usize,
        target: crate::nanami_core::process::ProcessEntry,
        image_bytes: &[u8],
        elf: crate::nanami_core::elf_loader::ElfImage,
        _priority: Word,
        image_source: Option<(usize, usize)>,
        private_source: Option<PageSource>,
        mut detail: exec_profile::Image,
    ) -> Result<usize, CapabilityError> {
        if self.managed_buffers.has_mapping(pid)
            || self.communication.bindings.has_provider_authority(pid)
        {
            return Err(CapabilityError::IllegalOperation);
        }
        let mut image_base = usize::MAX;
        let mut image_end = 0usize;
        let mut i = 0usize;
        while i < elf.segment_count {
            let seg = elf.segments[i];
            if seg.memory_size != 0 {
                image_base = image_base.min(align_down(seg.virtual_address, PAGE_SIZE));
                image_end =
                    image_end.max(align_up(seg.virtual_address + seg.memory_size, PAGE_SIZE));
            }
            i += 1;
        }
        if image_base == usize::MAX || image_end <= image_base {
            return Err(CapabilityError::InvalidArgument);
        }

        let image_pages = (image_end - image_base) / PAGE_SIZE;
        let raw_stack = target.capabilities_sealed && elf.ipc_buffer_start.is_none();
        let (stack_base, stack_pages) = stack_population::layout(raw_stack, USER_STACK_BASE, USER_STACK_PAGES);
        let total_frames = image_pages + stack_pages;
        let heap_base = align_up(image_end.max(USER_ANONYMOUS_MAP_BASE), PAGE_SIZE);
        let omit_image_holes = target.capabilities_sealed
            && elf.initial_permissions_complete(PAGE_SIZE,
                stack_base..stack_base + stack_pages * PAGE_SIZE);

        // Request-local admission selected the staging path. Every alias
        // commit below still revalidates the source after replacing the VM.
        let snapshot_source = image_source;
        let source_pages = self.prepare_image_initialization_source(private_source);

        let installation = (|| -> Result<usize, CapabilityError> {
            let begin = exec_profile::stamp();
            if target.memory_owner == pid {
                self.drop_process_runtime_mappings(pid, target)?;
            }
            let dropped = exec_profile::stamp();
            if target.memory_owner == pid && !target.capabilities_sealed {
                self.recreate_process_address_space_for_exec(target)?;
            } else if target.memory_owner != pid {
                self.detach_shared_exec(target)?;
            }
            let space = exec_profile::stamp();
            self.processes.reset_runtime_memory_for_exec(
                pid,
                total_frames,
                heap_base,
                USER_HEAP_LIMIT,
            )?;
            self.processes.ensure_vm_space_for_pid(pid)?;
            self.processes.register_fresh_stack_mapping(
                pid,
                target.root_node,
                stack_base,
                stack_pages,
                image_pages,
            )?;

            let image_kind = ProcessLazyMappingKind::Image {
                image: image_bytes,
                elf,
            };
            let plan = exec_profile::stamp();
            let mut image_page = 0usize;
            while image_page < image_pages {
                let image_va = image_base + image_page * PAGE_SIZE;
                if omit_image_holes && !elf.is_load_page(image_va, PAGE_SIZE) {
                    image_page += 1;
                    continue;
                }
                if let Some((caller, source)) = snapshot_source {
                    if let Some((offset, permissions)) = elf.snapshot_page(image_va, PAGE_SIZE) {
                        let mut pages = 1usize;
                        while image_page + pages < image_pages
                            && elf.snapshot_page(image_va + pages * PAGE_SIZE, PAGE_SIZE)
                                == Some((offset + pages * PAGE_SIZE, permissions))
                        { pages += 1; }
                        // Source eligibility was checked before replacing the
                        // image. Commit revalidates ownership; any error is fatal
                        // to this exec, never a copy fallback after aliases exist.
                        let start = exec_profile::stamp();
                        self.map_process_private_snapshot_in_slots(
                            caller, pid, source + offset, image_va, pages * PAGE_SIZE, permissions, Some(image_page),
                        )?;
                        detail.alias_range(pages, start);
                        image_page += pages;
                        continue;
                    }
                }
                let start = exec_profile::stamp();
                self.materialize_exec_image_page(
                    pid,
                    target.root_node,
                    target.address_space,
                    &image_kind,
                    image_va,
                    image_page,
                    elf.exec_page_permissions(target.capabilities_sealed, image_va, PAGE_SIZE),
                    private_source,
                    false,
                    source_pages.as_ref(),
                    None,
                )?;
                detail.private_page(start);
                image_page += 1;
            }
            #[cfg(not(test))]
            if omit_image_holes && option_env!("NANAMI_ELF_GAP_DIAG") == Some("1") {
                let omitted = (image_base..image_end).step_by(PAGE_SIZE)
                    .filter(|&va| !elf.is_load_page(va, PAGE_SIZE)).count();
                if omitted != 0 {
                    crate::force_info!("[elf.gaps] pid={} phase=exec span-pages={} load-pages={} omitted={}",
                        pid, image_pages, image_pages - omitted, omitted);
                }
            }
            let image_done = exec_profile::stamp();
            let mut stack_page = stack_population::exec_first_page(
                target.capabilities_sealed, elf.ipc_buffer_start.is_some(), stack_pages,
            );
            if raw_stack && self.try_startup_stack_run(
                pid, target.root_node, target.address_space, stack_base + stack_page * PAGE_SIZE,
                stack_pages - stack_page, None,
            )? {
                stack_page = stack_pages;
            }
            while stack_page < stack_pages {
                let stack_va = stack_base + stack_page * PAGE_SIZE;
                self.materialize_lazy_page_with_permissions(
                    pid, target.root_node, target.address_space, stack_va,
                    stack_population::initial_permissions(target.capabilities_sealed && elf.ipc_buffer_start.is_none()),
                    false,
                )?;
                stack_page += 1;
            }
            let stack_done = exec_profile::stamp();
            exec_profile::report(
                pid,
                image_pages,
                [begin, dropped, space, plan, image_done, stack_done],
                detail,
            );
            info!(
                "[proc] exec memory pid={:>3} image=[{:#018x}..{:#018x}) pages={} entry={:#018x}",
                pid, image_base, image_end, image_pages, elf.entry_point
            );
            Ok(elf.entry_point)
        })();
        if target.capabilities_sealed {
            // Past validation, any error can follow destructive VM changes.
            // The supervisor must terminate, not resume the replaced image.
            installation.map_err(|_| CapabilityError::Fatal)
        } else {
            installation
        }
    }

    pub(super) fn materialize_exec_image_page(
        &mut self,
        pid: usize,
        process_root: CapabilityDescriptor,
        address_space: CapabilityDescriptor,
        kind: &ProcessLazyMappingKind,
        page_va: usize,
        page_index: usize,
        initial_permissions: usize,
        source: Option<PageSource>,
        prepared_pool: bool,
        source_pages: Option<&memory_image::ImageSourceAliases>,
        batch: Option<&mut memory_pages::PreinstallPoolBatch>,
    ) -> Result<(), CapabilityError> {
        let frame_slot = page_index;
        let raw_image = matches!(kind, ProcessLazyMappingKind::Image { elf, .. } if elf.ipc_buffer_start.is_none());
        let (base_page, frame) = if let Some(batch) = batch {
            if !prepared_pool || !raw_image {
                return Err(CapabilityError::InvalidArgument);
            }
            self.claim_preinstall_pool_frame(pid, process_root, page_va, frame_slot, batch)?
        } else if prepared_pool && raw_image {
            self.allocate_preinstall_pool_frame(pid, process_root, page_va, frame_slot)?
        } else {
            self.allocate_image_page_frame(pid, process_root, page_va, frame_slot, raw_image)?
        };
        {
            let vm = self
                .processes
                .vm_space_mut(pid)
                .ok_or(CapabilityError::InvalidArgument)?;
            let attributes = nun::capability_call::address_space::Attribute::from_bits(initial_permissions)
                .ok_or(CapabilityError::InvalidArgument)?;
            self.memory
                .map_frame_strict_with_attribute(address_space, frame, page_va, attributes, vm)?;
            vm.set_permissions(page_va, initial_permissions);
        }

        self.initialize_exec_image_page_content(base_page, kind, page_va, source, source_pages)
    }

    pub(super) fn drop_process_runtime_mappings(
        &mut self,
        pid: usize,
        target: crate::nanami_core::process::ProcessEntry,
    ) -> Result<(), CapabilityError> {
        if target.capabilities_sealed {
            return self.drop_sealed_process_runtime_mappings(pid, target);
        }
        // The legacy native reset path must not erase unresolved PTE ownership.
        if self
            .processes
            .vm_space_mut(pid)
            .is_some_and(|vm| vm.has_uncertain_mappings(0, usize::MAX))
        {
            return Err(CapabilityError::Fatal);
        }
        let begin = exec_profile::stamp();
        self.invalidate_process_copy_mappings(pid)?;
        let allocations =
            self.processes
                .reset_runtime_memory_for_exec(pid, 0, 0, USER_HEAP_LIMIT)?;
        let reset_done = exec_profile::stamp();
        let references = allocations.len();
        let mut phases = [0u64; 4];
        for (allocation, is_last_reference) in allocations {
            let mut i = 0usize;
            while i < allocation.page_count {
                let slot = allocation.start_slot + i;
                let frame = if allocation.owns_frame_cap {
                    process_frame_descriptor(target.root_node, slot)
                } else {
                    self.memory.physical_frame_descriptor_from_index(allocation.base_page + i)
                        .ok_or(CapabilityError::Fatal)?
                };
                let va = allocation.base_va + i * PAGE_SIZE;
                let before_unmap = exec_profile::stamp();
                if let Err(e) = arch::address_space::unmap(target.address_space, frame, va) {
                    info!(
                        "[proc.exec.warn] unmap failed pid={:>3} va={:#018x} frame={:#018x} err={:?}",
                        pid, va, frame, e
                    );
                }
                let after_unmap = exec_profile::stamp();
                if let Err(e) = if allocation.owns_frame_cap { arch::node::remove(
                    process_frame_chunk_descriptor(
                        target.root_node,
                        slot / PROCESS_FRAME_CHUNK_PAGES,
                    ),
                    (slot % PROCESS_FRAME_CHUNK_PAGES) as Word,
                ) } else { Ok(()) } {
                    info!(
                        "[proc.exec.warn] frame cap remove failed pid={:>3} frame={:#018x} slot={} err={:?}",
                        pid, frame, slot, e
                    );
                }
                let after_remove = exec_profile::stamp();
                phases[0] += after_unmap.saturating_sub(before_unmap);
                phases[1] += after_remove.saturating_sub(after_unmap);
                i += 1;
            }
            if is_last_reference {
                let before_free = exec_profile::stamp();
                self.memory.free_physical(
                    allocation.base_page * PAGE_SIZE,
                    allocation.page_count * PAGE_SIZE,
                )?;
                phases[2] += exec_profile::stamp().saturating_sub(before_free);
            }
        }
        let before_deferred = exec_profile::stamp();
        self.free_deferred_process_allocations(pid, Some(target.root_node))?;
        phases[3] = exec_profile::stamp().saturating_sub(before_deferred);
        exec_profile::report_drop(pid, references, reset_done.saturating_sub(begin), phases);
        Ok(())
    }

    pub(super) fn handle_process_spawn_fault_handler_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<usize, CapabilityError> {
        self.handle_process_spawn_fault_handler_request_with_resume(request, true)
    }

    pub(super) fn handle_process_spawn_fault_handler_suspended_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<usize, CapabilityError> {
        self.handle_process_spawn_fault_handler_request_with_resume(request, false)
    }

    pub(super) fn handle_process_spawn_fault_handler_request_with_resume(
        &mut self,
        request: OsRequestEvent,
        auto_resume: bool,
    ) -> Result<usize, CapabilityError> {
        if request.identifier == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        let caller = self
            .processes
            .find_entry_by_pid(request.identifier)
            .ok_or(CapabilityError::InvalidArgument)?;
        if caller.root_node == 0 {
            return Err(CapabilityError::InvalidDescriptor);
        }
        let destination_slot = request.arg3;
        self.validate_legacy_destination(request.identifier, destination_slot)?;
        if (20..=22).contains(&destination_slot) {
            return Err(CapabilityError::InvalidArgument);
        }

        let resolver_port = make_child_slot_descriptor(
            caller.root_node,
            PROCESS_ROOT_RADIX,
            PROCESS_SLOT_SERVICE_PORT,
        );
        let (raw_name, raw_len) = decode_service_name_24(request.arg0, request.arg1, request.arg2)
            .ok_or(CapabilityError::InvalidArgument)?;
        let image_name = core::str::from_utf8(&raw_name[..raw_len])
            .map_err(|_| CapabilityError::InvalidArgument)?;

        let pid = self.spawn_initramfs_image(
            image_name,
            request.identifier,
            Some(resolver_port),
            auto_resume,
            None,
        )?;
        let child = self
            .processes
            .find_entry_by_pid(pid)
            .ok_or(CapabilityError::Fatal)?;
        self.processes
            .root_types_mut(request.identifier)?
            .clear(destination_slot);
        let _ = arch::node::remove(caller.root_node, destination_slot as Word);
        if let Err(error) = arch::node::copy(caller.root_node, destination_slot as Word, child.pcb)
        {
            error!(
                "[proc.err] spawned child pcb copy failed caller={:>3} image={} pid={:>3} dst_slot={:>3} pcb={:#018x} err={:?}",
                request.identifier, image_name, pid, destination_slot, child.pcb, error
            );
            self.cleanup_failed_spawn(pid, child.root_slot);
            return Err(error);
        }
        self.processes
            .root_types_mut(request.identifier)?
            .other(destination_slot);
        info!(
            "[proc] spawned with fault-handler caller={:>3} image={} pid={:>3} pcb_slot={:>3} suspended={}",
            request.identifier, image_name, pid, destination_slot, !auto_resume
        );
        Ok(pid)
    }

    pub(super) fn handle_process_status_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(usize, usize), CapabilityError> {
        if request.identifier == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        let pid = request.arg0;
        if pid == 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        let entry = self
            .processes
            .find_entry_by_pid(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        validate_process_observer(request.identifier, entry.pid, entry.reaper_pid)?;
        Ok((entry.exited as usize, entry.exit_code))
    }

    pub(super) fn handle_process_alive_request(
        &self,
        request: OsRequestEvent,
    ) -> Result<bool, CapabilityError> {
        if request.identifier == 0 || request.arg0 == 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        Ok(self
            .processes
            .find_entry_by_pid(request.arg0)
            .map(|entry| !entry.exited)
            .unwrap_or(false))
    }

    pub(super) fn handle_process_reap_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(), CapabilityError> {
        if request.identifier == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        let pid = request.arg0;
        if pid == 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        let entry = self
            .processes
            .find_entry_by_pid(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        validate_process_observer(request.identifier, entry.pid, entry.reaper_pid)?;
        if !entry.exited {
            return Err(CapabilityError::IllegalOperation);
        }
        if entry.memory_owner == pid && self.processes.has_memory_peers(pid) {
            self.processes.defer_vm_reap(pid);
            return Ok(());
        }
        if entry.resource_quarantined
            || self.communication.bindings.has_live_sessions(pid)
            || self.communication.bindings.has_provider_authority(pid)
            || self.managed_buffers.has_mapping(pid)
        {
            return Err(CapabilityError::Fatal);
        }
        let begin = exec_profile::stamp();
        self.invalidate_process_copy_mappings(pid)?;
        let invalidated = exec_profile::stamp();
        arch::node::revoke(self.process_directory(), entry.root_slot as Word)?;
        let revoked = exec_profile::stamp();
        arch::node::remove(self.process_directory(), entry.root_slot as Word)?;
        let removed = exec_profile::stamp();
        self.memory.release_page_tables(entry.address_space)?;
        let tables = exec_profile::stamp();
        let mut physical_allocations = 0;
        let memory = &mut self.memory;
        self.processes.retire_active_physical_allocations(pid, |allocation, last| {
            if last {
                memory.free_physical(
                    allocation.base_page * PAGE_SIZE, allocation.page_count * PAGE_SIZE,
                )?;
                physical_allocations += 1;
            }
            Ok(())
        })?;
        let freed = exec_profile::stamp();
        // A deferred alias can become the final reference only after this
        // process's active aliases have retired. Keep peer references intact.
        self.free_deferred_process_allocations(pid, None)?;
        let deferred = exec_profile::stamp();
        self.processes.drop_physical_allocations_for_pid(pid);
        let references = exec_profile::stamp();
        self.memory.reset_process_arena(entry.root_slot)?;
        let arena = exec_profile::stamp();
        self.processes.reap_process(pid, true)?;
        #[cfg(target_arch = "x86_64")]
        self.receivers.retain(|(id, _)| *id != pid);
        let reaped = exec_profile::stamp();
        exec_profile::report_reap(
            pid,
            physical_allocations,
            [
                begin,
                invalidated,
                revoked,
                removed,
                tables,
                freed,
                deferred,
                references,
                arena,
                reaped,
            ],
        );
        if entry.memory_owner != pid {
            if let Some(owner) = self.processes.find_entry_by_pid(entry.memory_owner) {
                if owner.deferred_vm_reap && !self.processes.has_memory_peers(owner.pid) {
                    return self.handle_process_reap_request(OsRequestEvent {
                        arg0: owner.pid,
                        ..request
                    });
                }
            }
        }
        info!(
            "[proc] reaped pid={:>3} root_slot={:>3}",
            pid, entry.root_slot
        );
        Ok(())
    }

    pub(super) fn handle_process_kill_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(), CapabilityError> {
        if request.identifier == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        let pid = request.arg0;
        if pid == 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        let entry = self
            .processes
            .find_entry_by_pid(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        validate_process_observer(request.identifier, entry.pid, entry.reaper_pid)?;
        if entry.exited {
            return Ok(());
        }
        arch::process_control_block::suspend(entry.pcb)?;
        #[cfg(target_arch = "x86_64")]
        self.stop_receiver(&entry)?;
        self.processes.mark_exited(pid, 0, request.arg1)?;
        info!(
            "[proc] killed pid={:>3} pcb={:#018x} signal={:#018x}",
            pid, entry.pcb, request.arg1
        );
        Ok(())
    }
}

pub(super) fn configure_pcb_affinity(
    pcb: CapabilityDescriptor,
    affinity: Word,
) -> Result<(), CapabilityError> {
    let config = nun::capability_call::process_control_block::ConfigurationInfo::new(
        false, // address_space
        false, // root_node
        false, // frame_ipc_buffer
        false, // notification_port
        false, // ipc_port_resolver
        false, // instruction_pointer
        false, // stack_pointer
        false, // thread_local_base
        false, // priority
        true,  // affinity
        false, // use_fpu
    );
    arch::process_control_block::configure(pcb, config, 0, 0, 0, 0, 0, 0, 0, 0, 0, affinity, false)
}
