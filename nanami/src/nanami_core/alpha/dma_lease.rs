//! The driver pins the original DMA grant until the last alias disappears.
//! Only a supervised grant may back page-sized views in sealed children.
use super::*;
use crate::nanami_core::process::ProcessPhysicalAllocation;

impl Alpha {
    pub(super) fn handle_dma_lease(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(Word, Word), CapabilityError> {
        self.lend_dma(request, false)
    }

    pub(super) fn handle_render_lease(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(Word, Word), CapabilityError> {
        self.lend_dma(request, true)
    }

    // A pooled BO can be used by either kind of client after a successful
    // revoke. A previous supervised loan may have split the ownership
    // records. In that case validate every VA, slot and physical index.
    fn owned_dma_run(
        &self,
        owner: usize,
        source: usize,
        pages: usize,
        exclusive: bool,
    ) -> Result<ProcessPhysicalAllocation, CapabilityError> {
        let find = |va, count| {
            self.processes
                .find_active_physical_allocation_reference(owner, va, count)
                .filter(|p| p.owns_frame_cap)
        };
        let first = find(source, pages)
            .or_else(|| find(source, 1))
            .ok_or(CapabilityError::PermissionDenied)?;
        if exclusive && self.processes.physical_reference_count(first) != 1 {
            return Err(CapabilityError::IllegalOperation);
        }
        if first.page_count != pages {
            for i in 1..pages {
                let page =
                    find(source + i * PAGE_SIZE, 1).ok_or(CapabilityError::PermissionDenied)?;
                if first.start_slot.checked_add(i) != Some(page.start_slot)
                    || first.base_page.checked_add(i) != Some(page.base_page)
                    || (exclusive && self.processes.physical_reference_count(page) != 1)
                {
                    return Err(CapabilityError::IllegalOperation);
                }
            }
        }
        Ok(first)
    }

    fn lend_dma(
        &mut self,
        request: OsRequestEvent,
        supervised: bool,
    ) -> Result<(Word, Word), CapabilityError> {
        let owner = request.identifier;
        let peer = request.arg0;
        let source = request.arg1;
        let bytes = request.arg2;
        let revoke = request.arg3;
        if owner == 0
            || peer == owner
            || (peer == 0 && revoke != 0)
            || source == 0
            || bytes == 0
            || (source | bytes | revoke) & (PAGE_SIZE - 1) != 0
            || source.checked_add(bytes).is_none()
            || revoke.checked_add(bytes).is_none()
        {
            return Err(CapabilityError::InvalidArgument);
        }
        let pages = bytes / PAGE_SIZE;
        let caller = self
            .processes
            .find_entry_by_pid(owner)
            .filter(|p| {
                !p.exited
                    && !p.capabilities_sealed
                    && !p.resource_quarantined
                    && p.memory_owner == owner
            })
            .ok_or(CapabilityError::PermissionDenied)?;
        let mut allocation = self.owned_dma_run(owner, source, pages, peer == 0)?;
        if self
            .processes
            .shared_memory_containing_range(owner, source, bytes)
            .is_some()
        {
            return Err(CapabilityError::PermissionDenied);
        }
        if peer != 0 {
            let Some(target) = self.processes.find_entry_by_pid(peer) else {
                return if revoke != 0 {
                    Ok((revoke, bytes))
                } else {
                    Err(CapabilityError::InvalidArgument)
                };
            };
            if target.memory_owner != peer
                || target.resource_quarantined
                || target.capabilities_sealed
                || target.exited
            {
                return Err(CapabilityError::PermissionDenied);
            }
        } else if !supervised {
            return Ok((0, bytes));
        }
        if revoke == 0 {
            let vm = self
                .processes
                .vm_space(owner)
                .ok_or(CapabilityError::InvalidArgument)?;
            for i in 0..pages {
                let va = source + i * PAGE_SIZE;
                let frame = process_frame_descriptor(caller.root_node, allocation.start_slot + i);
                if vm.find_frame(va) != Some(frame)
                    || vm.permissions(va) & 3 != 3
                    || vm.mapping_is_uncertain(va)
                    || vm.mapping_deferred(va)
                    || vm.device_page(va).is_some()
                {
                    return Err(CapabilityError::PermissionDenied);
                }
            }
            if supervised && allocation.page_count > 1 {
                self.processes.split_dma_references(owner, allocation)?;
                allocation = self.owned_dma_run(owner, source, pages, true)?;
            }
            if peer == 0 {
                // The render allocator can now split this idle grant.
                // It retains every frame cap. No alias or VMA is created.
                return Ok((0, bytes));
            }
            let (_, remote) = self.share_ram_extent(request, Some(allocation), supervised)?;
            return Ok((remote, bytes));
        }
        // A peer that already released the mapping may have reused the
        // same VA. Never unmap another reservation, even of equal size.
        if let Some(loan) = self
            .processes
            .shared_memory_reservation(peer, revoke, pages)
        {
            if !loan.is_dma_loan() || loan.allows_supervised_views() != supervised {
                return Err(CapabilityError::PermissionDenied);
            }
            let count = if loan.has_page_references() { 1 } else { pages };
            if count != allocation.page_count {
                return Err(CapabilityError::IllegalOperation);
            }
            for i in (0..pages).step_by(count) {
                self.processes
                    .find_active_physical_allocation_reference(peer, revoke + i * PAGE_SIZE, count)
                    .filter(|p| {
                        !p.owns_frame_cap
                            && p.start_slot == loan.start_slot + i
                            && p.base_page == allocation.base_page + i
                    })
                    .ok_or(CapabilityError::PermissionDenied)?;
            }
            let entry = self
                .processes
                .memory_entry(peer)
                .ok_or(CapabilityError::InvalidArgument)?;
            self.release_shared_memory(entry, loan)?;
        }
        Ok((revoke, bytes))
    }
}
