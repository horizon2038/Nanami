//! Common lazy-page construction after point or uniform-range preflight.
use super::*;

impl Alpha {
    /// The fresh stack is still private to spawn/exec. Only its startup
    /// tail is eligible. Keep overlaps and per-page slot tokens on the
    /// ordinary path, and never retry a partially published range.
    pub(super) fn try_startup_stack_run(
        &mut self, pid: usize, root: usize, space: usize, start: usize, pages: usize,
        preinstall_permissions: Option<usize>,
    ) -> Result<bool, CapabilityError> {
        if !(3..=crate::nanami_core::vm_space::FRAME_WORD_PAGES).contains(&pages) {
            return Ok(false);
        }
        let end = pages.checked_mul(PAGE_SIZE).and_then(|n| start.checked_add(n))
            .ok_or(CapabilityError::InvalidArgument)?;
        let Some((index, base, first)) = self.processes.uniform_lazy_mapping_plan(pid, start, end)
            else { return Ok(false); };
        if !matches!(self.processes.lazy_mapping_kind(index), Some(ProcessLazyMappingKind::Zero)) {
            return Ok(false);
        }
        let vm = self.processes.vm_space(pid).ok_or(CapabilityError::InvalidArgument)?;
        if vm.has_backed_pages(start, end) || vm.has_uncertain_mappings(start, end) {
            return Ok(false);
        }
        if let Some(permissions) = preinstall_permissions {
            let slot = first.checked_add((start - base) / PAGE_SIZE)
                .ok_or(CapabilityError::InvalidArgument)?;
            let Some(mut batch) = self.prepare_preinstall_pool_batch(pid, root, start, pages, slot)?
                else { return Ok(false); };
            if let Err(error) = self.materialize_preinstall_run(pid, root, space, start, slot, pages,
                permissions, &mut batch, &ProcessLazyMappingKind::Zero, None, None)
            {
                self.release_preinstall_pool_batch_tail(batch)?;
                return Err(error);
            }
        } else {
            // register_fresh_stack_mapping tracks individual original slots
            // only for plans of at most 64 pages. Larger plans already use
            // ordinary heap slots and the VM's current logical permissions.
            if end - base <= u64::BITS as usize * PAGE_SIZE { return Ok(false); }
            let permissions = vm.permissions(start);
            if permissions == 0 || (start..end).step_by(PAGE_SIZE).any(|va| vm.permissions(va) != permissions) {
                return Ok(false);
            }
            self.map_process_initialized_pages_protected(pid, Some(start), pages, None, permissions)?;
        }
        Ok(true)
    }

    /// A dense preinstall batch belongs to an unstarted process. Initialize
    /// its pages in VA order before publishing any leaf in this rights run.
    pub(super) fn materialize_preinstall_run(
        &mut self, pid: usize, root: usize, space: usize, base: usize, slot: usize, pages: usize,
        permissions: usize, batch: &mut memory_pages::PreinstallPoolBatch,
        kind: &ProcessLazyMappingKind, source: Option<memory_pages::PageSource>,
        aliases: Option<&memory_image::ImageSourceAliases>,
    ) -> Result<(), CapabilityError> {
        let attr = nun::capability_call::address_space::Attribute::from_bits(permissions)
            .ok_or(CapabilityError::InvalidArgument)?;
        let mut frames = [0; crate::nanami_core::vm_space::FRAME_WORD_PAGES];
        if pages > frames.len() { return Err(CapabilityError::InvalidArgument); }
        let mut first = 0;
        for (i, frame) in frames[..pages].iter_mut().enumerate() {
            let va = base + i * PAGE_SIZE;
            let (physical, descriptor) = self.claim_preinstall_pool_frame(pid, root, va, slot + i, batch)?;
            if i == 0 { first = physical; }
            *frame = descriptor;
            self.initialize_exec_image_page_content(physical, kind, va, source, aliases)?;
        }
        let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::InvalidArgument)?;
        let mut offset = 0;
        while offset < pages {
            let va = base + offset * PAGE_SIZE;
            if let Some((node, start, count)) = super::range_status::map_prefix(va, pages - offset,
                |n| self.memory.ready_ram_slots(first + offset, n))
            {
                if !vm.page_tables_ready(va) { self.memory.ensure_page_tables(space, va, vm)?; }
                vm.prepare_frame_word(va, count);
                super::range_status::publish_new_frames(vm, va, &frames[offset..offset + count],
                    permissions, &mut offset, || self.memory.map_initialized_frames(
                        space, va, attr, node, start, count))?;
            } else {
                self.memory.map_frame_strict_with_attribute(space, frames[offset], va, attr, vm)?;
                vm.set_permissions(va, permissions);
                offset += 1;
            }
        }
        Ok(())
    }

    /// Only physical/VM metadata changes until fill completes. The lazy plan
    /// remains stable throughout this synchronous, non-reentrant construction.
    pub(super) fn materialize_lazy_page_from_plan(
        &mut self,
        pid: usize,
        process_root: CapabilityDescriptor,
        address_space: CapabilityDescriptor,
        page_va: usize,
        initial_permissions: usize,
        prepared_pool: bool,
        plan: (usize, usize, usize),
        batch: Option<&mut memory_pages::PreinstallPoolBatch>,
    ) -> Result<CapabilityDescriptor, CapabilityError> {
        let (mapping_index, mapping_base, mapping_slot) = plan;
        let page_offset = (page_va - mapping_base) / PAGE_SIZE;
        let frame_slot = mapping_slot + page_offset;
        let (base_page, frame) = if let Some(batch) = batch {
            if !prepared_pool || !matches!(self.processes.lazy_mapping_kind(mapping_index),
                Some(ProcessLazyMappingKind::Image { elf, .. }) if elf.ipc_buffer_start.is_none())
            {
                return Err(CapabilityError::InvalidArgument);
            }
            self.claim_preinstall_pool_frame(pid, process_root, page_va, frame_slot, batch)?
        } else if prepared_pool {
            self.allocate_preinstall_pool_frame(pid, process_root, page_va, frame_slot)?
        } else {
            let base_page = self.allocate_process_frame(pid, process_root, frame_slot)?;
            self.processes.register_physical_allocation(pid, page_va, frame_slot, base_page, 1)?;
            (base_page, process_frame_descriptor(process_root, frame_slot))
        };
        {
            let vm = self
                .processes
                .vm_space_mut(pid)
                .ok_or(CapabilityError::InvalidArgument)?;
            let attributes = nun::capability_call::address_space::Attribute::from_bits(initial_permissions)
                .ok_or(CapabilityError::InvalidArgument)?;
            self.memory.map_frame_with_attribute(address_space, frame, page_va, attributes, vm)?;
            vm.set_permissions(page_va, initial_permissions);
        }

        let temp_va = self.map_initialization_page(base_page)?;
        // Allocation/Frame registration/VM mapping above do not modify the
        // lazy mapping list, and no reentrant dispatch occurs. Reborrow only
        // now: no mapping reference survives those mutable Alpha operations.
        let kind = self.processes.lazy_mapping_kind(mapping_index)
            .ok_or(CapabilityError::Fatal)?;
        fill_lazy_page(kind, page_va, temp_va)?;
        Ok(frame)
    }
}
