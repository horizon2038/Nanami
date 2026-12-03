use super::*;

impl Alpha {
    pub(super) fn handle_driver_platform_info_request(
        &self,
        request: OsRequestEvent,
    ) -> Result<(usize, usize), CapabilityError> {
        if request.identifier == 0
            || !self
                .processes
                .find_entry_by_pid(request.identifier)
                .is_some_and(|entry| !entry.exited && entry.platform_information_access)
        {
            return Err(CapabilityError::PermissionDenied);
        }
        match request.arg0 {
            crate::nanami_core::communication::DRIVER_PLATFORM_INFO_RSDP_ADDRESS => {
                Ok((self.platform_rsdp_address, 0))
            }
            _ => Err(CapabilityError::InvalidArgument),
        }
    }

    pub(super) fn handle_nanami_control_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(), CapabilityError> {
        let property = decode_control_text(request.arg0, request.arg1);
        let value = decode_control_text(request.arg2, request.arg3);
        #[cfg(target_arch = "x86_64")]
        if option_env!("NANAMI_BOOT_PC_TRACE") == Some("1")
            && bytes_equal(&property, b"boot.pc")
            && bytes_equal(&value, b"sample")
        {
            return self.trace_boot_processes(request.identifier);
        }
        if bytes_equal(&property, b"os.log") {
            if bytes_equal(&value, b"enable") {
                crate::nanami_utils::log::set_info_enabled(true);
                info!("[control] os.log enabled");
                return Ok(());
            }
            if bytes_equal(&value, b"disable") {
                info!("[control] os.log disabled");
                crate::nanami_utils::log::set_info_enabled(false);
                return Ok(());
            }
        }
        Err(CapabilityError::InvalidArgument)
    }

    #[deny(unreachable_patterns)]
    pub(super) fn handle_nanami_info_request(
        &self,
        request: OsRequestEvent,
    ) -> Result<(usize, usize), CapabilityError> {
        if request.identifier == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        match request.arg0 {
            NANAMI_INFO_MEMORY => {
                let info = self.memory.physical_memory_info()?;
                Ok((
                    info.total_pages.saturating_mul(PAGE_SIZE),
                    info.free_pages.saturating_mul(PAGE_SIZE),
                ))
            }
            NANAMI_INFO_PROCESS => {
                let info = self.processes.statistics();
                Ok((info.running, info.exited))
            }
            NANAMI_INFO_SMP => {
                let online_cores = self.processes.online_core_count();
                Ok((online_cores, self.processes.active_core_mask()))
            }
            NANAMI_INFO_ARCHITECTURE_NAME => {
                encode_info_name_chunk(&self.architecture_name, request.arg1)
            }
            NANAMI_INFO_PLATFORM_NAME => encode_info_name_chunk(&self.platform_name, request.arg1),
            NANAMI_INFO_KERNEL_VERSION => {
                version_info::encode_chunk(&self.kernel_version, request.arg1)
            }
            NANAMI_INFO_OS_VERSION => {
                version_info::encode_chunk(env!("CARGO_PKG_VERSION"), request.arg1)
            }
            _ => Err(CapabilityError::InvalidArgument),
        }
    }

    pub(super) fn handle_irq_control_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(Word, Word), CapabilityError> {
        let pid = request.identifier;
        if pid == 0 || self.interrupt_region == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        let irq = request.arg0;
        let notification_slot = request.arg1;
        let interrupt_slot = request.arg2;
        let flags = request.arg3;
        if flags & !0x3ff != 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        self.validate_legacy_destination(pid, notification_slot)?;
        self.validate_legacy_destination(pid, interrupt_slot)?;
        if notification_slot == interrupt_slot {
            return Err(CapabilityError::InvalidArgument);
        }
        let entry = self.processes.find_entry_by_pid(pid).ok_or(CapabilityError::InvalidArgument)?;
        if entry.irq_count >= crate::nanami_core::process::MAX_IRQS_PER_PROCESS {
            return Err(CapabilityError::PermissionDenied);
        }
        let requested_cpu = flags & 0xff;
        let cpu = if requested_cpu == nanami_uapi::os::IRQ_CPU_AUTO { entry.affinity } else { requested_cpu };
        let trigger = if flags & nanami_uapi::os::IRQ_LEVEL != 0 { a9n_abi::IrqTrigger::Level } else { a9n_abi::IrqTrigger::Edge };
        let polarity = if flags & nanami_uapi::os::IRQ_LOW != 0 { a9n_abi::IrqPolarity::Low } else { a9n_abi::IrqPolarity::High };
        let ordinal = entry.irq_count;
        let alias_slot = select_irq_notification_alias_slot(ordinal, notification_slot, interrupt_slot);
        let descriptor = |slot| make_child_slot_descriptor(entry.root_node, PROCESS_ROOT_RADIX, slot);
        let mut made_port = false;
        let mut made_alias = false;
        let mut made_notification = false;
        let result = (|| -> Result<(Word, Word), CapabilityError> {
            if notification_slot != PROCESS_SLOT_NOTIFICATION_PORT as Word {
                match arch::node::copy(entry.root_node, notification_slot, descriptor(PROCESS_SLOT_NOTIFICATION_PORT)) {
                    Ok(()) => {
                        made_notification = true;
                        self.processes.root_types_mut(pid)?.notification(notification_slot);
                    }
                    Err(error) => {
                        if !entry.root_types.is_notification(notification_slot) {
                            return Err(error);
                        }
                    }
                }
            }
            let logical_irq = irq_receive::allocate(irq, |logical_irq| {
                arch::interrupt_region::make_port(self.interrupt_region, logical_irq, cpu, trigger, polarity,
                    entry.root_node, interrupt_slot)
            })?;
            made_port = true;
            self.processes.root_types_mut(pid)?.other(interrupt_slot);
            let receiver = irq_receive::receiver(logical_irq, cpu, &self.platform_information.irq_cpu_targets)?;
            let encoded_receiver = nanami_uapi::os::encode_irq_receiver(receiver.receive_id, receiver.target_id)
                .ok_or(CapabilityError::Fatal)?;
            let badge = irq_notification_identifier(ordinal)?;
            if alias_slot == notification_slot || alias_slot == interrupt_slot {
                return Err(CapabilityError::InvalidArgument);
            }
            arch::node::copy(entry.root_node, alias_slot, descriptor(notification_slot))?;
            made_alias = true;
            self.processes.root_types_mut(pid)?.notification(alias_slot);
            arch::notification_port::identify(descriptor(alias_slot), badge)?;
            arch::interrupt_port::bind(descriptor(interrupt_slot), descriptor(alias_slot))?;
            self.processes.assign_irq_to_pid(pid)?;
            crate::force_info!("[irq] granted pid={} irq={} cpu={} receive={} badge={:#x} trigger={:?} polarity={:?}",
                pid, logical_irq, cpu, receiver.receive_id, badge, trigger, polarity);
            Ok((badge, encoded_receiver))
        })();
        if result.is_err() {
            // Remove the Port first: it masks/quarantines the receive resource
            // before the notification alias can be reclaimed.
            for (made, slot) in [(made_port, interrupt_slot), (made_alias, alias_slot),
                (made_notification, notification_slot)] {
                if made {
                    arch::node::remove(entry.root_node, slot).map_err(|_| CapabilityError::Fatal)?;
                    self.processes.root_types_mut(pid)?.clear(slot);
                }
            }
        }
        result
    }

    pub(super) fn handle_notification_port_create_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(), CapabilityError> {
        let pid = request.identifier;
        if pid == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        let notification_slot = request.arg0;
        let identifier = request.arg1;
        self.validate_legacy_destination(pid, notification_slot)?;

        let process_entry = self
            .processes
            .find_entry_by_pid(pid)
            .ok_or(CapabilityError::InvalidArgument)?;

        arch::generic::convert(
            self.process_arena_for_root(process_entry.root_node)?,
            CapabilityType::NotificationPort,
            0,
            1,
            process_entry.root_node,
            notification_slot,
        )?;
        self.processes
            .root_types_mut(pid)?
            .notification(notification_slot);

        let notification_descriptor = make_child_slot_descriptor(
            process_entry.root_node,
            PROCESS_ROOT_RADIX,
            notification_slot,
        );
        arch::notification_port::identify(notification_descriptor, identifier)?;

        Ok(())
    }

    pub(super) fn handle_notification_port_copy_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(), CapabilityError> {
        let caller_pid = request.identifier;
        if caller_pid == 0 || request.arg0 == 0 {
            return Err(CapabilityError::PermissionDenied);
        }

        let source_pid = request.arg0;
        let source_notification_slot = request.arg1;
        let destination_slot = request.arg2;
        let identifier = request.arg3;
        validate_process_device_slot(source_notification_slot)?;
        self.validate_legacy_destination(caller_pid, destination_slot)?;

        let caller_entry = self
            .processes
            .find_entry_by_pid(caller_pid)
            .filter(|entry| !entry.exited)
            .ok_or(CapabilityError::InvalidArgument)?;
        let source_entry = self
            .processes
            .find_entry_by_pid(source_pid)
            .filter(|entry| !entry.exited)
            .ok_or(CapabilityError::InvalidArgument)?;

        if !source_entry
            .root_types
            .is_notification(source_notification_slot)
        {
            return Err(CapabilityError::PermissionDenied);
        }

        let source_notification_descriptor = make_child_slot_descriptor(
            source_entry.root_node,
            PROCESS_ROOT_RADIX,
            source_notification_slot,
        );

        if source_pid == caller_pid && source_notification_slot == destination_slot {
            return arch::notification_port::identify(source_notification_descriptor, identifier);
        }

        // Check COPY authority and configure a verified Notification before
        // touching an existing destination. A denied source never destroys it.
        let temporary =
            make_root_slot_descriptor(self.root.root_radix, NOTIFICATION_COPY_TEMP_SLOT);
        arch::node::copy(
            self.root.root_descriptor,
            NOTIFICATION_COPY_TEMP_SLOT,
            source_notification_descriptor,
        )?;
        let result = (|| {
            arch::notification_port::identify(temporary, identifier)?;
            // A foreign Generic revoke can already have emptied this slot.
            // COPY is safe on any destination; only remove a known Notification
            // if it is still occupied. Never probe its type with an opcode.
            let mut removed = false;
            let installed = crate::nanami_core::process::install_notification_alias(
                caller_entry.root_types.is_notification(destination_slot),
                || arch::node::copy(caller_entry.root_node, destination_slot, temporary),
                || {
                    arch::node::remove(caller_entry.root_node, destination_slot)?;
                    removed = true;
                    Ok(())
                },
            );
            if removed {
                self.processes
                    .root_types_mut(caller_pid)?
                    .clear(destination_slot);
            }
            installed?;
            self.processes
                .root_types_mut(caller_pid)?
                .notification(destination_slot);
            Ok(())
        })();
        if arch::node::remove(self.root.root_descriptor, NOTIFICATION_COPY_TEMP_SLOT).is_err() {
            return Err(CapabilityError::Fatal);
        }

        result
    }

    pub(super) fn handle_service_connect_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<usize, CapabilityError> {
        let pid = request.identifier;
        if pid == 0 {
            return Err(CapabilityError::PermissionDenied);
        }

        let process_entry = self
            .processes
            .find_entry_by_pid(pid)
            .ok_or(CapabilityError::InvalidArgument)?;

        let destination_slot = request.arg0;
        validate_process_device_slot(destination_slot)?;
        let (raw_name, raw_len) = decode_service_name_24(request.arg1, request.arg2, request.arg3)
            .ok_or(CapabilityError::InvalidArgument)?;
        let service_name = core::str::from_utf8(&raw_name[..raw_len])
            .map_err(|_| CapabilityError::InvalidArgument)?;

        if self
            .communication
            .services
            .managed_id(service_name)
            .is_some()
        {
            return Err(CapabilityError::IllegalOperation);
        }

        let (service_port, service_pid) = self
            .communication
            .resolve_service_with_owner(service_name)
            .ok_or(CapabilityError::InvalidArgument)?;
        // A released root slot can be reused by an unrelated process. A stale
        // registry descriptor must never silently connect to that new occupant.
        if !self
            .processes
            .find_entry_by_pid(service_pid)
            .is_some_and(|owner| !owner.exited)
        {
            return Err(CapabilityError::InvalidDescriptor);
        }

        arch::node::copy(process_entry.root_node, destination_slot, service_port)?;
        self.processes.root_types_mut(pid)?.ipc(destination_slot);
        let destination_descriptor = make_child_slot_descriptor(
            process_entry.root_node,
            PROCESS_ROOT_RADIX,
            destination_slot,
        );
        arch::ipc_port::identify(destination_descriptor, pid as Word)?;
        // Authentication belongs to the granted alias, not a caller-editable badge.
        arch::node::demote(
            process_entry.root_node,
            destination_slot,
            IDENTIFIED_IPC_RIGHTS,
        )?;

        info!(
            "[svc] connect name={} pid={:>3} dst_slot={:>3} src_port={:#018x}",
            service_name, pid, destination_slot, service_port
        );

        Ok(service_pid)
    }

    pub(super) fn handle_shared_framebuffer_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(usize, usize), CapabilityError> {
        let pid = request.identifier;
        if pid == 0 {
            return Err(CapabilityError::PermissionDenied);
        }

        let peer_pid = request.arg0;
        let physical_address = request.arg1;
        let size_bytes = request.arg2;
        if peer_pid == 0 || peer_pid == pid || physical_address == 0 || size_bytes == 0 {
            return Err(CapabilityError::InvalidArgument);
        }

        let framebuffer_start = self.initial_framebuffer.address;
        let framebuffer_end = framebuffer_start.saturating_add(self.initial_framebuffer.size_bytes);
        let request_end = physical_address.saturating_add(size_bytes);
        if physical_address < framebuffer_start || request_end > framebuffer_end {
            return Err(CapabilityError::PermissionDenied);
        }

        if self.processes.find_entry_by_pid(pid).is_none()
            || self.processes.find_entry_by_pid(peer_pid).is_none()
        {
            return Err(CapabilityError::InvalidArgument);
        }

        let page_base = physical_address & !(PAGE_SIZE - 1);
        let offset = physical_address - page_base;
        let mapped_size = align_up(offset.saturating_add(size_bytes), PAGE_SIZE);
        let page_count = mapped_size / PAGE_SIZE;
        if page_count == 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        info!(
            "[fb-shm] request pid={:>3}->pid={:>3} paddr={:#018x} size={:#x} mapped={:#x} pages={}",
            pid, peer_pid, physical_address, size_bytes, mapped_size, page_count
        );

        // The caller is fb-server, which already mapped the physical framebuffer via MMIO.
        // Only the peer compositor needs a new mapping here; mapping the caller again
        // consumes thousands of process frame slots at 1920x1080.
        let (peer_root, peer_as, peer_base_va, peer_start_slot) = match self
            .processes
            .reserve_process_heap(peer_pid, page_count, PAGE_SIZE, PROCESS_FRAME_TOTAL_PAGES)
        {
            Ok(v) => v,
            Err(e) => {
                match self.processes.find_entry_by_pid(peer_pid) {
                    Some(entry) => {
                        info!(
                            "[fb-shm.err] reserve peer pid={:>3} pages={} next_slot={} max_slots={} heap_next={:#018x} heap_limit={:#018x} err={:?}",
                            peer_pid,
                            page_count,
                            entry.next_frame_slot,
                            PROCESS_FRAME_TOTAL_PAGES,
                            entry.user_heap_next_va,
                            entry.user_heap_limit_va,
                            e
                        );
                    }
                    None => {
                        info!(
                            "[fb-shm.err] reserve peer pid={:>3} missing err={:?}",
                            peer_pid, e
                        );
                    }
                }
                return Err(e);
            }
        };

        let (converted_base_index, skip_pages, converted_page_count) = match self
            .memory
            .ensure_alpha_frames_for_range_from_initial_generic(page_base, mapped_size, true)
        {
            Ok(v) => v,
            Err(e) => {
                info!(
                    "[fb-shm.err] ensure frames paddr={:#018x} mapped={:#x} pages={} err={:?}",
                    page_base, mapped_size, page_count, e
                );
                return Err(e);
            }
        };
        if converted_page_count != page_count {
            info!(
                "[fb-shm.err] converted count mismatch expected={} actual={} base_index={} skip={}",
                page_count, converted_page_count, converted_base_index, skip_pages
            );
            return Err(CapabilityError::InvalidArgument);
        }

        self.ensure_process_frame_chunks(peer_pid, peer_root, peer_start_slot, page_count)?;

        let mut i = 0usize;
        while i < page_count {
            let source_frame = self
                .memory
                .physical_frame_descriptor_from_index(converted_base_index + skip_pages + i)
                .ok_or(CapabilityError::InvalidArgument)?;
            let dst_node = process_frame_chunk_descriptor(
                peer_root,
                (peer_start_slot + i) / PROCESS_FRAME_CHUNK_PAGES,
            );
            let dst_slot = (peer_start_slot + i) % PROCESS_FRAME_CHUNK_PAGES;
            if let Err(e) = arch::node::copy(dst_node, dst_slot as Word, source_frame) {
                info!(
                    "[fb-shm.err] copy frame i={} dst_slot={} src={:#018x} peer_node={:#018x} err={:?}",
                    i,
                    dst_slot,
                    source_frame,
                    dst_node,
                    e
                );
                return Err(e);
            }
            i += 1;
        }

        let memory = &mut self.memory;
        let processes = &mut self.processes;
        let mut j = 0usize;
        while j < page_count {
            let peer_frame = process_frame_descriptor(peer_root, peer_start_slot + j);
            let peer_page_va = peer_base_va + j * PAGE_SIZE;
            let peer_vm = processes
                .vm_space_mut(peer_pid)
                .ok_or(CapabilityError::InvalidArgument)?;
            if let Err(e) = memory.map_frame_with_attribute(
                peer_as,
                peer_frame,
                peer_page_va,
                nun::capability_call::address_space::Attribute::ALL
                    | nun::capability_call::address_space::Attribute::BUFFERED,
                peer_vm,
            ) {
                info!(
                    "[fb-shm.err] map frame j={} va={:#018x} frame={:#018x} as={:#018x} err={:?}",
                    j, peer_page_va, peer_frame, peer_as, e
                );
                return Err(e);
            }
            j += 1;
        }

        let peer_va = peer_base_va.saturating_add(offset);
        info!(
            "[fb-shm] granted pid={:>3}->pid={:>3} size={:#x} paddr={:#018x} peer={:#018x}",
            pid, peer_pid, mapped_size, page_base, peer_va
        );
        Ok((0, peer_va))
    }

    pub(super) fn handle_io_port_control_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(), CapabilityError> {
        let pid = request.identifier;
        if pid == 0 || self.root_io_port == 0 {
            return Err(CapabilityError::PermissionDenied);
        }

        let range_min = request.arg0;
        let range_max = request.arg1;
        let io_port_slot = request.arg2;

        if range_min > range_max {
            return Err(CapabilityError::InvalidArgument);
        }

        validate_process_device_slot(io_port_slot)?;

        let process_entry = self
            .processes
            .find_entry_by_pid(pid)
            .ok_or(CapabilityError::InvalidArgument)?;

        a9n_abi::arch::io_port::mint(
            self.root_io_port,
            range_min,
            range_max,
            process_entry.root_node,
            io_port_slot,
        )?;
        self.processes.root_types_mut(pid)?.other(io_port_slot);

        self.processes
            .add_io_range_to_pid(pid, range_min, range_max)?;

        info!(
            "[io] granted pid={:>3} range=[{:#018x}..={:#018x}] slot={:>3}",
            pid, range_min, range_max, io_port_slot
        );

        Ok(())
    }

    pub(super) fn handle_service_register_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<usize, CapabilityError> {
        let pid = request.identifier;
        if pid == 0 {
            return Err(CapabilityError::PermissionDenied);
        }

        let process_entry = self.processes.find_entry_by_pid(pid).ok_or_else(|| {
            error!("[svc.err] register unknown pid={:>3}", pid);
            CapabilityError::InvalidArgument
        })?;

        let (raw_name, raw_len) = decode_service_name_24(request.arg0, request.arg1, request.arg2)
            .ok_or_else(|| {
                error!(
                    "[svc.err] register decode failed pid={:>3} args=[{:#018x},{:#018x},{:#018x}] slot={:#x}",
                    pid, request.arg0, request.arg1, request.arg2, request.arg3
                );
                CapabilityError::InvalidArgument
            })?;
        let service_name = core::str::from_utf8(&raw_name[..raw_len]).map_err(|_| {
            error!(
                "[svc.err] register non-utf8 pid={:>3} len={} args=[{:#018x},{:#018x},{:#018x}]",
                pid, raw_len, request.arg0, request.arg1, request.arg2
            );
            CapabilityError::InvalidArgument
        })?;
        let service_slot = request.arg3;
        if !process_entry.root_types.is_ipc(service_slot) {
            return Err(CapabilityError::PermissionDenied);
        }
        validate_process_device_slot(service_slot).map_err(|e| {
            error!(
                "[svc.err] register invalid slot pid={:>3} name={} slot={:#x}",
                pid, service_name, service_slot
            );
            e
        })?;
        let service_port =
            make_child_slot_descriptor(process_entry.root_node, PROCESS_ROOT_RADIX, service_slot);

        self.communication
            .register_service(pid, service_name, service_port)?;

        info!(
            "[svc] registered name={} pid={:>3} port={:#018x}",
            service_name, pid, service_port
        );

        Ok(pid)
    }

    pub(super) fn handle_service_list_request(
        &self,
        request: OsRequestEvent,
    ) -> Option<(usize, usize)> {
        self.communication
            .service_info_by_ordinal(request.arg0, request.arg1)
    }
}
