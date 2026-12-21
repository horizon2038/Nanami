//! Checked sparse/extent mapping release with a single ownership snapshot.
use super::*;
use super::range_status::RangeFailure;
use crate::nanami_core::vm_space::{FRAME_WORD_BYTES, FRAME_WORD_PAGES};

/// Match the dense anonymous words published by try_fresh_zero_word. The
/// sampled allocations are current for the entirety of this Alpha dispatch.
fn contiguous_pool_word(
    pages: &[crate::nanami_core::process::ProcessPhysicalAllocation],
) -> bool {
    let Some(first) = pages.first() else { return false; };
    pages.len() >= FRAME_WORD_PAGES && pages[..FRAME_WORD_PAGES].iter().enumerate().all(|(i, p)| {
        !p.owns_frame_cap && p.page_count == 1
            && first.base_va.checked_add(i * PAGE_SIZE) == Some(p.base_va)
            && first.base_page.checked_add(i) == Some(p.base_page)
    })
}

impl Alpha {
    pub(super) fn handle_mapping_release_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(), CapabilityError> {
        let caller_pid = request.identifier;
        if caller_pid == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        let target_pid = if request.arg2 == 0 {
            caller_pid
        } else {
            request.arg2
        };
        let base_va = request.arg0;
        let size_bytes = request.arg1;
        let allow_holes = request.arg3 == nanami_uapi::os::OS_MAPPING_RELEASE_ALLOW_HOLES;
        if request.arg3 != 0 && !allow_holes {
            return Err(CapabilityError::InvalidArgument);
        }
        if size_bytes == 0 || (base_va & (PAGE_SIZE - 1)) != 0 {
            info!(
                "[map.err] release invalid args caller={:>3} target={:>3} va={:#018x} bytes={:#x}",
                caller_pid, target_pid, base_va, size_bytes
            );
            return Err(CapabilityError::InvalidArgument);
        }

        let mapped_size = size_bytes
            .checked_add(PAGE_SIZE - 1)
            .ok_or(CapabilityError::InvalidArgument)?
            & !(PAGE_SIZE - 1);
        let end_va = base_va
            .checked_add(mapped_size)
            .ok_or(CapabilityError::InvalidArgument)?;
        let page_count = mapped_size / PAGE_SIZE;
        let entry = self
            .processes
            .find_entry_by_pid(target_pid)
            .ok_or_else(|| {
                info!("[map.err] release unknown target={:>3}", target_pid);
                CapabilityError::InvalidArgument
            })?;
        if caller_pid != target_pid && entry.reaper_pid != caller_pid {
            info!(
                "[map.err] release denied caller={:>3} target={:>3} reaper={:>3}",
                caller_pid, target_pid, entry.reaper_pid
            );
            return Err(CapabilityError::PermissionDenied);
        }
        let entry = self
            .processes
            .memory_entry(target_pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        if let Some(reservation) = self
            .processes
            .shared_memory_reservation(target_pid, base_va, page_count)
        {
            return self.release_shared_memory(entry, reservation);
        }
        // A RAM reservation remains one releasable object after its backing
        // becomes page-counted. Partial/cross-object releases must not route
        // through private-page retirement and leave a broken live reservation.
        if self
            .processes
            .shared_memory_overlapping_range(target_pid, base_va, mapped_size)
            .is_some()
        {
            return Err(CapabilityError::InvalidArgument);
        }
        // Shared-object release never consumes this private-extent lookup.
        let exact_allocation = self
            .processes
            .find_active_physical_allocation_reference(target_pid, base_va, page_count);

        // Validate the complete range before changing any PTE or allocation reference.
        let mut allocations = Vec::new();
        if exact_allocation.is_none() {
            // The range snapshot collects only aligned single-page keys.
            // For a single page the exact lookup already ruled out its only
            // candidate. Still check all backing, including unaligned keys.
            if page_count > 1 {
                allocations = self
                    .processes
                    .physical_pages_in_range(target_pid, base_va, end_va);
            }
            if !allow_holes && allocations.len() != page_count {
                return Err(CapabilityError::InvalidArgument);
            }
            // Sparse holes need no per-page walk. Every backed leaf, including
            // retained PROT_NONE backing, must have a validated reference.
            if allow_holes
                && self.processes.vm_space_mut(target_pid).is_some_and(|vm| {
                    // With no matching references, any backing is an error.
                    // Check both dense and sparse keys (including unaligned
                    // ones) without building an ordered merge of the two.
                    if allocations.is_empty() {
                        return vm.has_backed_pages(base_va, end_va);
                    }
                    let mut index = 0;
                    !vm.all_backed_pages(base_va, end_va, |va| {
                        // Both sequences ascend by VA, including unaligned
                        // backing keys. Preserve exact membership, not coverage
                        // by a neighboring extent or an allocation's length.
                        while index < allocations.len() && allocations[index].base_va < va {
                            index += 1;
                        }
                        allocations.get(index).is_some_and(|allocation| allocation.base_va == va)
                    })
                })
            {
                return Err(CapabilityError::InvalidArgument);
            }
        }
        let spans = if let Some(ref allocation) = exact_allocation {
            core::slice::from_ref(allocation)
        } else {
            allocations.as_slice()
        };
        // A complete contiguous run of pool aliases has no child Frame caps
        // to retain. With a separate reference to every distinct RAM page,
        // retiring this run cannot free its backing or require a RAM release.
        let recycle_slots = allow_holes
            && exact_allocation.is_none()
            && spans.len() == page_count
            && spans.windows(2).all(|pair| {
                pair[0].base_va.checked_add(PAGE_SIZE) == Some(pair[1].base_va)
                    && pair[0].base_page.checked_add(1) == Some(pair[1].base_page)
                    && pair[0].start_slot.checked_add(1) == Some(pair[1].start_slot)
            })
            && spans.iter().all(|allocation| {
                allocation.page_count == 1
                    && !allocation.owns_frame_cap
                    && self.processes.physical_reference_count(*allocation) > 1
            });
        if !spans.is_empty() && !recycle_slots {
            // UNMAPs below cannot dispatch another process event or consume
            // this owner-index capacity. Commit must not allocate after them.
            self.processes.prepare_physical_deferral(target_pid)?;
        }
        // A whole large leaf may stay intact after its UNMAP. Finish all
        // fallible preparation before detaching it from the address space.
        self.invalidate_process_copy_mappings(target_pid)?;
        self.split_private_large_mappings(target_pid, base_va, end_va, true)?;
        // Synchronous UNMAP cannot dispatch a process event. Keep one borrow
        // of the current VM for presence checks, success and error metadata.
        // Empty sparse releases retain their no-update-lookup path.
        let mut vm = if spans.is_empty() {
            None
        } else {
            self.processes.vm_space_mut(target_pid)
        };
        let batch = allow_holes && !recycle_slots && exact_allocation.is_none()
            && page_count >= FRAME_WORD_PAGES && spans.len() == page_count;
        let mut remaining = spans.iter();
        while let Some(allocation) = remaining.next() {
            // A provably absent, aligned word of file aliases needs no
            // individual PTE operations. Its ownership stays live until the
            // entire request has completed the same UNMAP fence.
            if recycle_slots && allocation.base_va & (FRAME_WORD_BYTES - 1) == 0
                && end_va - allocation.base_va >= FRAME_WORD_BYTES
                && vm.as_mut().is_some_and(|vm| vm.try_forget_absent_frame_word(allocation.base_va))
            {
                let _ = remaining.nth(FRAME_WORD_PAGES - 2);
                continue;
            }
            let va = allocation.base_va;
            let word = if batch && va & (FRAME_WORD_BYTES - 1) == 0
                && end_va - va >= FRAME_WORD_BYTES
                && contiguous_pool_word(&spans[spans.len() - remaining.len() - 1..])
                && vm.as_ref().is_some_and(|vm| vm.present_private_frame_word(va))
            {
                self.memory.ready_ram_slots(allocation.base_page, FRAME_WORD_PAGES)
            } else { None };
            if let (Some((node, slot)), Some(vm)) = (word, vm.as_mut()) {
                let ack = arch::address_space::unmap_range(
                    entry.address_space, va, node, slot, FRAME_WORD_PAGES,
                );
                if let Err(failure) = RangeFailure::check(ack) {
                    // No retries. Keep every reference active until a later
                    // cleanup has fenced the whole request, including holes.
                    for i in 0..failure.confirmed { vm.forget_frame(va + i * PAGE_SIZE); }
                    for i in failure.confirmed..failure.attempted {
                        vm.mark_mapping_uncertain(va + i * PAGE_SIZE);
                    }
                    return Err(failure.error);
                }
                vm.forget_dense_frame_word(va);
                let _ = remaining.nth(FRAME_WORD_PAGES - 2);
                continue;
            }
            for page in 0..allocation.page_count {
                let va = allocation.base_va + page * PAGE_SIZE;
                let slot = allocation.start_slot + page;
                let present = vm.as_ref().is_some_and(|vm| vm.frame_may_be_present(va));
                // Construction may own RAM before its pool conversion succeeds.
                // A confirmed absent leaf needs no descriptor to retire safely.
                if !present {
                    if let Some(vm) = vm.as_mut() { vm.forget_frame(va); }
                    continue;
                }
                let frame = if allocation.owns_frame_cap {
                    process_frame_descriptor(entry.root_node, slot)
                } else {
                    self.memory.physical_frame_descriptor_from_index(allocation.base_page + page)
                        .ok_or(CapabilityError::Fatal)?
                };
                if let Err(e) = arch::address_space::unmap(entry.address_space, frame, va) {
                    if let Some(vm) = vm.as_mut() {
                        vm.mark_mapping_uncertain(va);
                    }
                    info!(
                        "[map.err] unmap target={:>3} va={:#018x} frame={:#018x} slot={} err={:?}",
                        target_pid, va, frame, slot, e
                    );
                    return Err(e);
                }
                if let Some(vm) = vm.as_mut() {
                    vm.forget_frame(va);
                }
            }
        }

        if recycle_slots {
            // The synchronous UNMAPs and copy-window invalidation have all
            // acknowledged. Drop the references before recycling their slots.
            let retained = |_: _, last: bool| {
                if last { Err(CapabilityError::Fatal) } else { Ok(()) }
            };
            if !self.processes.try_retire_physical_pages(target_pid, base_va, end_va, spans, retained)? {
                for page in spans.iter().rev() {
                    self.processes.retire_active_physical_allocation(target_pid, page.base_va, 1, retained)?;
                }
            }
            self.processes.recycle_private_frame_slots(target_pid, spans[0].start_slot, page_count);
        } else if exact_allocation.is_some() {
            self.processes
                .defer_active_physical_allocation(target_pid, base_va, page_count)?;
        } else if !self.processes.try_defer_physical_pages(target_pid, base_va, end_va, &allocations) {
            // Fresh page extents are registered in increasing VA order; release
            // their newest references first instead of repeatedly walking past
            // the rest of the same extent in the ownership list.
            for allocation in allocations.into_iter().rev() {
                self.processes.defer_active_physical_allocation(
                    target_pid,
                    allocation.base_va,
                    1,
                )?;
            }
        }
        info!(
            "[map] released caller={:>3} target={:>3} va=[{:#018x}..{:#018x}) pages={}",
            caller_pid,
            target_pid,
            base_va,
            base_va + mapped_size,
            page_count
        );
        Ok(())
    }
}
