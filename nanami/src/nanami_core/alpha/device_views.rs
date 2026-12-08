//! Device aliases retain cache/access provenance, never RAM allocation refs.
use super::*;
use crate::nanami_core::vm_space::DevicePage;
use crate::nanami_core::process::{ProcessEntry, SharedMemoryReservation};
use nun::capability_call::address_space::Attribute;

impl Alpha {
    pub(super) fn handle_readonly_device_view(&mut self, request: OsRequestEvent)
        -> Result<(usize, usize), CapabilityError> {
        if request.identifier == 0 { return Err(CapabilityError::PermissionDenied); }
        if request.arg0 == 0 && request.arg1 == 0 && request.arg2 == 0 && request.arg3 == 0 {
            return Ok((nanami_uapi::os::OS_READONLY_DEVICE_VIEW_MAGIC,
                nanami_uapi::os::OS_READONLY_DEVICE_VIEW_VERSION));
        }
        if request.arg1 == 0 || (request.arg1 | request.arg2) & (PAGE_SIZE - 1) != 0
            || request.arg3 != 0 { return Err(CapabilityError::InvalidArgument); }
        let caller = self.processes.find_entry_by_pid(request.identifier)
            .filter(|entry| !entry.exited && !entry.capabilities_sealed && !entry.resource_quarantined)
            .ok_or(CapabilityError::PermissionDenied)?;
        let target = if request.arg0 == 0 { caller.pid } else { request.arg0 };
        let entry = self.processes.find_entry_by_pid(target)
            .filter(|entry| !entry.exited && !entry.resource_quarantined)
            .ok_or(CapabilityError::InvalidArgument)?;
        if target != caller.pid && (!entry.capabilities_sealed || entry.reaper_pid != caller.pid) {
            return Err(CapabilityError::PermissionDenied);
        }
        let vm = self.processes.vm_space(caller.pid).ok_or(CapabilityError::InvalidArgument)?;
        let mut page = vm.device_page(request.arg1).filter(|page|
            !page.view && vm.find_frame(request.arg1) == Some(page.frame)
                && !vm.mapping_is_uncertain(request.arg1) && vm.permissions(request.arg1) & 1 != 0)
            .ok_or(CapabilityError::PermissionDenied)?;
        page.maximum = 1;
        let base = self.copy_device_view(target, request.arg2, page, 1)?;
        Ok((base, PAGE_SIZE))
    }

    /// Internal fork path only. A copied canonical cap is a sibling of the
    /// parent's alias, so parent cap revocation cannot revoke this child view.
    pub(super) fn clone_device_view(&mut self, source: usize, va: usize,
        target: usize, destination: usize, expected: DevicePage, permissions: usize)
        -> Result<(), CapabilityError> {
        let vm = self.processes.vm_space(source).ok_or(CapabilityError::InvalidArgument)?;
        if vm.device_page(va) != Some(expected) || vm.find_frame(va) != Some(expected.frame)
            || vm.mapping_is_uncertain(va) || vm.permissions(va) != permissions {
            return Err(CapabilityError::IllegalOperation);
        }
        self.copy_device_view(target, destination, expected, permissions).map(|_| ())
    }

    fn copy_device_view(&mut self, target: usize, requested: usize,
        source: DevicePage, permissions: usize) -> Result<usize, CapabilityError> {
        if permissions & !source.maximum != 0 { return Err(CapabilityError::PermissionDenied); }
        if requested != 0 { self.validate_device_destination(target, requested)?; }
        let entry = self.processes.memory_entry(target).ok_or(CapabilityError::InvalidArgument)?;
        let reservation = self.processes.reserve_device_view_at(target, PROCESS_FRAME_TOTAL_PAGES, requested)?;
        let va = reservation.base_va;
        // Even an allocator hint cannot establish absence. A failed collision
        // leaves the reservation owned for reap, not recycled onto live RAM.
        self.validate_device_destination(target, va)?;
        self.ensure_process_frame_chunks(target, entry.root_node, reservation.start_slot, 1)?;
        let frame = process_frame_descriptor(entry.root_node, reservation.start_slot);
        let page = DevicePage { frame, view: true, ..source };
        let vm = self.processes.vm_space_mut(target).ok_or(CapabilityError::InvalidArgument)?;
        vm.record_device_page(va, page).map_err(|_| CapabilityError::IllegalOperation)?;
        vm.confirm_unmapped(va);
        // The reservation/tag precedes this fallible copy. Unknown cap effects
        // retain ownership; never replay construction onto this same address.
        arch::node::copy(process_frame_chunk_descriptor(entry.root_node,
            reservation.start_slot / PROCESS_FRAME_CHUNK_PAGES),
            (reservation.start_slot % PROCESS_FRAME_CHUNK_PAGES) as Word, source.canonical)?;
        if permissions == 0 {
            // Backing cap only, no leaf or page-table readiness is inferred.
            vm.record_frame(va, frame).map_err(|_| CapabilityError::Fatal)?;
            vm.invalidate_page_table_region(va);
        } else { self.map_device_page(target, entry.address_space, va, permissions)?; }
        Ok(va)
    }

    fn validate_device_destination(&self, target: usize, va: usize) -> Result<(), CapabilityError> {
        let end = va.checked_add(PAGE_SIZE).ok_or(CapabilityError::InvalidArgument)?;
        if va == 0 || va & (PAGE_SIZE - 1) != 0 { return Err(CapabilityError::InvalidArgument); }
        let vm = self.processes.vm_space(target).ok_or(CapabilityError::InvalidArgument)?;
        if vm.has_backed_pages(va, end) || vm.has_uncertain_mappings(va, end)
            || vm.has_device_pages(va, end) || self.processes.has_lazy_mapping_at_pages(target, va, end)
            || self.processes.physical_ownership_overlaps(target, va, end) {
            return Err(CapabilityError::IllegalOperation);
        }
        Ok(())
    }

    pub(super) fn map_device_page(&mut self, pid: usize, space: usize,
        va: usize, permissions: usize) -> Result<(), CapabilityError> {
        let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::InvalidArgument)?;
        let page = vm.device_page(va).ok_or(CapabilityError::InvalidArgument)?;
        if permissions == 0 || !vm.frame_mapping_allowed(va, page.frame, permissions | page.cache) {
            return Err(CapabilityError::PermissionDenied);
        }
        let attributes = Attribute::from_bits(permissions | page.cache).ok_or(CapabilityError::InvalidArgument)?;
        if !vm.page_tables_ready(va) { self.memory.ensure_page_tables(space, va, vm)?; }
        vm.mark_mapping_uncertain(va);
        arch::address_space::map(space, page.frame, va, attributes)?;
        vm.record_frame(va, page.frame).map_err(|_| CapabilityError::Fatal)?;
        vm.confirm_device_mapping(va, permissions).map_err(|_| CapabilityError::Fatal)
    }

    pub(super) fn release_device_view(&mut self, entry: ProcessEntry,
        reservation: SharedMemoryReservation) -> Result<(), CapabilityError> {
        if !reservation.is_device() || reservation.page_count != 1 {
            return Err(CapabilityError::InvalidArgument);
        }
        let va = reservation.base_va;
        let expected = process_frame_descriptor(entry.root_node, reservation.start_slot);
        let page = self.processes.vm_space(entry.pid).and_then(|vm| vm.device_page(va))
            .filter(|page| page.view && page.frame == expected).ok_or(CapabilityError::IllegalOperation)?;
        self.invalidate_process_copy_mappings(entry.pid)?;
        let vm = self.processes.vm_space_mut(entry.pid).ok_or(CapabilityError::InvalidArgument)?;
        if vm.frame_may_be_present(va) {
            if let Err(error) = arch::address_space::unmap(entry.address_space, page.frame, va) {
                vm.mark_mapping_uncertain(va);
                return Err(error);
            }
            vm.confirm_unmapped(va);
        }
        arch::node::remove(process_frame_chunk_descriptor(entry.root_node,
            reservation.start_slot / PROCESS_FRAME_CHUNK_PAGES),
            (reservation.start_slot % PROCESS_FRAME_CHUNK_PAGES) as Word)?;
        vm.forget_frame(va);
        // The physical device and canonical Alpha cap remain owned. Never
        // free, decrement a RAM reference, or recycle before both ACKs above.
        self.processes.recycle_shared_memory(entry.pid, reservation);
        Ok(())
    }
}
