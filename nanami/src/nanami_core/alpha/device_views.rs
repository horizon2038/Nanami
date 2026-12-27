//! Device aliases retain cache/access provenance, never RAM allocation refs.
use super::*;
use alloc::rc::Rc;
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
        let base = self.copy_device_view(target, request.arg2, page, 1, None)?;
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
        let token = if expected.view && expected.maximum & 2 != 0 {
            let token = vm.render_loan(va).ok_or(CapabilityError::PermissionDenied)?;
            for pid in [source, target] {
                if !self.processes.find_entry_by_pid(pid).is_some_and(|p| !p.exited
                    && !p.resource_quarantined && p.capabilities_sealed && p.reaper_pid == **token) {
                    return Err(CapabilityError::PermissionDenied);
                }
            }
            Some(token.clone())
        } else { None };
        self.copy_device_view(target, destination, expected, permissions, token).map(|_| ())
    }

    pub(super) fn share_render_device_page(&mut self, request: OsRequestEvent)
        -> Result<(usize, usize), CapabilityError> {
        let pid = request.identifier;
        let va = request.arg1;
        if request.arg2 != PAGE_SIZE || request.arg3 == 0 ||
            !self.processes.find_entry_by_pid(pid).is_some_and(|p| !p.exited &&
                !p.capabilities_sealed && !p.resource_quarantined && p.memory_owner == pid)
            || !self.processes.find_entry_by_pid(request.arg0).is_some_and(|p| !p.exited &&
                p.capabilities_sealed && !p.resource_quarantined && p.reaper_pid == pid) {
            return Err(CapabilityError::PermissionDenied);
        }
        let vm = self.processes.vm_space(pid).ok_or(CapabilityError::InvalidArgument)?;
        let page = vm.device_page(va).filter(|page| page.view && page.maximum == 3 &&
            vm.find_frame(va) == Some(page.frame) && vm.permissions(va) == 3 &&
            !vm.mapping_is_uncertain(va)).ok_or(CapabilityError::PermissionDenied)?;
        let token = vm.render_loan(va).filter(|t| ***t == pid)
            .ok_or(CapabilityError::PermissionDenied)?.clone();
        let dest = self.copy_device_view(request.arg0, request.arg3, page, 3, Some(token)).inspect_err(|e| {
            if option_env!("NANAMI_RENDER_DIAG") == Some("1") {
                let (pid, va) = (request.arg0, request.arg3);
                let owner = self.processes.memory_owner_pid(pid);
                if let Some(vm) = self.processes.vm_space(pid) {
                    crate::force_info!("[render.view] failed err={:?} pid={} va={:#x} frame={:?} uncertain={} device={} lazy={} physical={} shared={}",
                        e, pid, va, vm.find_frame(va), vm.mapping_is_uncertain(va), vm.device_page(va).is_some(),
                        self.processes.find_lazy_mapping(pid,va).is_some(),
                        self.processes.physical_ownership_overlaps(pid,va,va.saturating_add(PAGE_SIZE)),
                        self.processes.shared_memory_reservation(pid,va,1).is_some());
                }
                for p in self.processes.deferred_physical_allocations_for_pid(owner) {
                    if va >= p.base_va && (va - p.base_va) / PAGE_SIZE < p.page_count {
                        crate::force_info!("[render.view] deferred va={:#x} pages={} cap={}", p.base_va, p.page_count, p.owns_frame_cap);
                    }
                }
            }
        })?;
        Ok((va, dest))
    }

    fn copy_device_view(&mut self, target: usize, requested: usize,
        source: DevicePage, permissions: usize, token: Option<Rc<usize>>) -> Result<usize, CapabilityError> {
        if permissions & !source.maximum != 0 { return Err(CapabilityError::PermissionDenied); }
        if requested != 0 { self.validate_device_destination(target, requested, token.is_some())?; }
        let entry = self.processes.memory_entry(target).ok_or(CapabilityError::InvalidArgument)?;
        let reservation = self.processes.reserve_device_view_at(target, PROCESS_FRAME_TOTAL_PAGES, requested)?;
        let va = reservation.base_va;
        // Even an allocator hint cannot establish absence. A failed collision
        // leaves the reservation owned for reap, not recycled onto live RAM.
        self.validate_device_destination(target, va, false)?;
        self.ensure_process_frame_chunks(target, entry.root_node, reservation.start_slot, 1)?;
        let frame = process_frame_descriptor(entry.root_node, reservation.start_slot);
        let page = DevicePage { frame, view: true, ..source };
        let vm = self.processes.vm_space_mut(target).ok_or(CapabilityError::InvalidArgument)?;
        vm.record_device_page(va, page).map_err(|_| CapabilityError::IllegalOperation)?;
        if let Some(token) = token {
            vm.record_render_loan(va, token).map_err(|_| CapabilityError::IllegalOperation)?;
        }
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

    fn validate_device_destination(&mut self, target: usize, va: usize, render: bool) -> Result<(), CapabilityError> {
        let end = va.checked_add(PAGE_SIZE).ok_or(CapabilityError::InvalidArgument)?;
        if va == 0 || va & (PAGE_SIZE - 1) != 0 { return Err(CapabilityError::InvalidArgument); }
        let vm = self.processes.vm_space(target).ok_or(CapabilityError::InvalidArgument)?;
        if vm.has_backed_pages(va, end) || vm.has_uncertain_mappings(va, end)
            || vm.has_device_pages(va, end) || self.processes.has_lazy_mapping_at_pages(target, va, end)
        {
            return Err(CapabilityError::IllegalOperation);
        }
        if self.processes.physical_ownership_overlaps(target, va, end) {
            if !render || self.processes.shared_memory_overlapping_range(target, va, PAGE_SIZE).is_some() {
                return Err(CapabilityError::IllegalOperation);
            }
            // Repeated mmap/munmap at one VA may have left several pool
            // records. Each successful step unlinks exactly one acknowledged
            // unmap, even when another owner retains the backing. Any other
            // overlap (including failed publication) still denies the copy.
            let memory = &mut self.memory;
            loop {
                if !self.processes.retire_unmapped_pool_page(target, va, |frame|
                    memory.free_physical(frame * PAGE_SIZE, PAGE_SIZE))? {
                    return Err(CapabilityError::IllegalOperation);
                }
                if !self.processes.physical_ownership_overlaps(target, va, end) { break; }
            }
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

impl Alpha {
    /// Bound the work per IPC. Every individual grant or revoke retains the
    /// scalar capability, cache, mapping and alias checks. No caller gets
    /// to select the destination of a fresh grant.
    pub(super) fn handle_device_page_leases(&mut self, request: OsRequestEvent)
        -> Result<(usize, usize, Result<(), CapabilityError>), CapabilityError> {
        use nanami_uapi::os::*;
        if request.identifier == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        if request.arg0 == 0 && request.arg1 == 0 && request.arg2 == 0 && request.arg3 == 0 {
            return Ok((OS_DEVICE_PAGE_LEASES_MAGIC, OS_DEVICE_PAGE_LEASES_VERSION, Ok(())));
        }
        let pages = request.arg3 & !OS_DEVICE_PAGE_LEASES_SUPERVISED;
        if request.arg0 == 0 || request.arg0 == request.identifier || request.arg1 == 0
            || (request.arg1 | request.arg2) & (PAGE_SIZE - 1) != 0
            || pages == 0 || pages > OS_DEVICE_PAGE_LEASES_MAX
            || request.arg1.checked_add(pages * PAGE_SIZE).is_none()
            || request.arg2.checked_add(pages * PAGE_SIZE).is_none() {
            return Err(CapabilityError::InvalidArgument);
        }
        let kind = if request.arg3 & OS_DEVICE_PAGE_LEASES_SUPERVISED != 0 {
            OS_DEVICE_PAGE_LEASE_SUPERVISED
        } else {
            OS_DEVICE_PAGE_LEASE_VERSION
        };
        let grant = request.arg2 == 0;
        let mut first = request.arg2;
        for done in 0..pages {
            let offset = (if grant { done } else { pages - 1 - done }) * PAGE_SIZE;
            if grant && done != 0 {
                // A fragmented address space can return a shorter run.
                // Check before granting, never lose a noncontiguous VA.
                let next = self.processes.next_device_view_address(request.arg0);
                if next.is_none() || next != first.checked_add(offset) {
                    return Ok((first, done, Ok(())));
                }
            }
            let page = OsRequestEvent {
                code: OS_REQUEST_DEVICE_PAGE_LEASE,
                arg1: request.arg1 + offset,
                arg2: if grant { 0 } else { first + offset },
                arg3: kind,
                ..request
            };
            match self.handle_device_page_lease(page) {
                Ok((address, _)) if grant && done == 0 => first = address,
                Ok((address, _)) if first.checked_add(offset) == Some(address) => {}
                Ok(_) => return Ok((first, done, Err(CapabilityError::Fatal))),
                Err(error) => return Ok((first, done, Err(error))),
            }
        }
        Ok((first, pages, Ok(())))
    }

    /// Native device owners may lend a page they already control. Never
    /// accept a physical address, a client-selected destination, a device
    /// alias or a sealed guest as a source. Only the owner can revoke.
    pub(super) fn handle_device_page_lease(&mut self, request: OsRequestEvent)
        -> Result<(usize, usize), CapabilityError> {
        let owner = request.identifier;
        let peer = request.arg0;
        let source = request.arg1;
        let revoke = request.arg2;
        let check = request.arg3 == nanami_uapi::os::OS_DEVICE_PAGE_LEASE_ABSENT;
        let supervised = request.arg3 == nanami_uapi::os::OS_DEVICE_PAGE_LEASE_SUPERVISED;
        if (check && revoke != 0) || (!check && !supervised && request.arg3 != nanami_uapi::os::OS_DEVICE_PAGE_LEASE_VERSION)
            || owner == 0 || peer == 0 || peer == owner || source == 0
            || (source | revoke) & (PAGE_SIZE - 1) != 0
            || source.checked_add(PAGE_SIZE).is_none() || revoke.checked_add(PAGE_SIZE).is_none() {
            return Err(CapabilityError::InvalidArgument);
        }
        let native = |entry: &ProcessEntry| {
            !entry.exited && !entry.resource_quarantined && !entry.capabilities_sealed
        };
        let caller = self.processes.find_entry_by_pid(owner).filter(native)
            .ok_or(CapabilityError::PermissionDenied)?;
        let vm = self.processes.vm_space(caller.pid).ok_or(CapabilityError::InvalidArgument)?;
        let mut page = vm.device_page(source).filter(|p|
            !p.view && p.maximum & 3 == 3 && vm.find_frame(source) == Some(p.frame)
                && !vm.mapping_is_uncertain(source) && vm.permissions(source) & 3 == 3)
            .ok_or(CapabilityError::PermissionDenied)?;
        let root = vm.render_loan(source);
        let outstanding = root.is_some_and(|t| Rc::strong_count(t) > 1);
        if outstanding && (check || !supervised || revoke == 0 || !root.is_some_and(|t| **t == peer)) {
            return Err(CapabilityError::IllegalOperation);
        }
        // Exit alone is not a proof that the address space was destroyed.
        // An unreaped or quarantined peer retains all its reservations.
        let Some(entry) = self.processes.find_entry_by_pid(peer) else {
            return if outstanding { Err(CapabilityError::IllegalOperation) }
                else if check || revoke != 0 { Ok((revoke, PAGE_SIZE)) }
                else { Err(CapabilityError::InvalidArgument) };
        };
        if entry.memory_owner != peer || entry.resource_quarantined {
            return Err(CapabilityError::PermissionDenied);
        }
        if check {
            let target = self.processes.vm_space(peer).ok_or(CapabilityError::InvalidArgument)?;
            return if target.has_device_capability(page.canonical) {
                Err(CapabilityError::IllegalOperation)
            } else { Ok((0, PAGE_SIZE)) };
        }
        if !native(&entry) { return Err(CapabilityError::PermissionDenied); }
        if revoke == 0 {
            page.maximum = 3;
            let token = if supervised {
                let token = Rc::new(peer);
                self.processes.vm_space_mut(owner).ok_or(CapabilityError::InvalidArgument)?
                    .record_render_loan(source, token.clone()).map_err(|_| CapabilityError::IllegalOperation)?;
                Some(token)
            } else { None };
            let address = self.copy_device_view(peer, 0, page, 3, token)?;
            return Ok((address, PAGE_SIZE));
        }

        let target = self.processes.vm_space(peer).ok_or(CapabilityError::InvalidArgument)?;
        if target.mapping_is_uncertain(revoke) {
            return Err(CapabilityError::IllegalOperation);
        }
        if supervised {
            match target.render_loan(revoke) {
                Some(t) if root.is_some_and(|r| Rc::ptr_eq(r, t)) && Rc::strong_count(t) == 2 => {}
                None if !outstanding && target.device_page(revoke).is_none() => {}
                _ => return Err(CapabilityError::IllegalOperation),
            }
        } else if target.render_loan(revoke).is_some() {
            return Err(CapabilityError::PermissionDenied);
        }
        // A peer may already have released this alias. Never consume a
        // replacement RAM mapping, readonly view or unrelated device page.
        if let Some(alias) = target.device_page(revoke) {
            if !alias.view || alias.maximum != 3 || alias.canonical != page.canonical {
                return Err(CapabilityError::PermissionDenied);
            }
            let reservation = self.processes.shared_memory_reservation(peer, revoke, 1)
                .ok_or(CapabilityError::IllegalOperation)?;
            self.release_device_view(entry, reservation)?;
        }
        Ok((revoke, PAGE_SIZE))
    }
}
