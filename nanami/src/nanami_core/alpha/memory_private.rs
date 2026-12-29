//! Opt-in private fork aliases. Writable leaves use COW; all detachments require
//! supervisor VM quiescence and revoked writable views.
use super::*;
use super::range_status::{map_prefix, RangeFailure};
use crate::nanami_core::vm_space::{FRAME_WORD_BYTES, FRAME_WORD_PAGES};
use crate::nanami_core::process::{PhysicalPageReference, ProcessMemoryContext, ProcessPhysicalAllocation};

const DEFER_FORK_READONLY: bool = match option_env!("NANAMI_DEFER_FORK_READONLY") {
    Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
    None => true,
};

const DEFER_FORK_WRITABLE: bool = match option_env!("NANAMI_DEFER_FORK_WRITABLE") {
    Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
    None => true,
};

#[cfg(test)]
static DETACH_CONTEXT_RESOLUTIONS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
pub(super) fn take_detach_context_resolutions() -> usize {
    DETACH_CONTEXT_RESOLUTIONS.swap(0, core::sync::atomic::Ordering::Relaxed)
}

impl Alpha {
    #[cfg(test)]
    pub(super) fn clone_process_vm_shared_readonly(
        &mut self,
        source: usize,
        target: usize,
    ) -> Result<(), CapabilityError> {
        self.clone_process_vm_private(source, target, false)
    }

    pub(super) fn clone_process_vm_private_cow(
        &mut self, source: usize, target: usize,
    ) -> Result<(), CapabilityError> {
        self.clone_process_vm_private(source, target, true)
    }

    pub(super) fn clone_process_vm_private(
        &mut self, source: usize, target: usize, writable_cow: bool,
    ) -> Result<(), CapabilityError> {
        #[cfg(not(test))]
        let mut profile = super::exec_profile::Fork::start();
        // Host tests exercise ownership with modeled page tables. Other
        // production backends retain eager copying until their TLB contract is verified.
        if !cfg!(any(target_arch = "x86_64", test)) {
            return self.clone_process_vm(source, target);
        }
        let parent = self
            .processes
            .find_entry_by_pid(source)
            .ok_or(CapabilityError::InvalidArgument)?;
        let child = self
            .processes
            .find_entry_by_pid(target)
            .ok_or(CapabilityError::InvalidArgument)?;
        if !parent.capabilities_sealed
            || !child.capabilities_sealed
            || parent.resource_quarantined
            || child.memory_owner != target
            || parent.reaper_pid != child.reaper_pid
        {
            return Err(CapabilityError::PermissionDenied);
        }
        if self
            .processes
            .vm_space_mut(target)
            .is_none_or(|vm| vm.has_backed_pages(0, usize::MAX) || vm.has_device_pages(0, usize::MAX))
        {
            return Err(CapabilityError::IllegalOperation);
        }
        let source_memory = self
            .processes
            .memory_context(source)
            .ok_or(CapabilityError::InvalidArgument)?;
        self.processes
            .memory_entry(target)
            .ok_or(CapabilityError::InvalidArgument)?;
        self.split_private_large_mappings_for_fork(source, writable_cow)?;
        let vm = self
            .processes
            .vm_space_mut(source)
            .ok_or(CapabilityError::InvalidArgument)?;
        if vm.has_uncertain_mappings(0, usize::MAX) {
            return Err(CapabilityError::Fatal);
        }
        let pages = vm.fork_backed_pages();
        let devices = vm.device_page_snapshot(0, usize::MAX);
        if devices.iter().any(|(va, page)| vm.find_frame(*va) != Some(page.frame)
            || vm.mapping_deferred(*va)) { return Err(CapabilityError::Fatal); }
        // One request-local ownership snapshot, never a list search per page.
        // Write-only and PROT_NONE pages retain eager copies. COW writable
        // pages must also be readable so removing WRITE leaves a real leaf.
        // Skip ownership collection when no permissions admit sharing.
        // Copy the fixed, immediately-written stack and small writable runs
        // eagerly; COW still needs a contiguous run of at least128KiB. Keep
        // the first128KiB of the anonymous arena writable for hot allocator
        // state. Beyond it, copy only pages actually written after fork.
        // Page-fault diagnostics now default OFF, so their old serial cost
        // no longer requires copying the larger512KiB arena prefix.
        // The rest retains COW. This is a request-local admission plan, not a
        // persistent ownership proof.
        let writable = |&(va, permissions): &(usize, usize)| matches!(permissions, 3 | 7)
            && !(USER_STACK_BASE..USER_STACK_BASE + USER_STACK_PAGES * PAGE_SIZE).contains(&va)
            && !(USER_ANONYMOUS_MAP_BASE..USER_ANONYMOUS_MAP_BASE + 128 * 1024).contains(&va);
        let mut cow_runs = Vec::new();
        if writable_cow {
            for run in pages.chunk_by(|a, b| writable(a) && writable(b)
                && a.0.checked_add(PAGE_SIZE) == Some(b.0))
            {
                if run.len() >= 32 && writable(&run[0]) {
                    cow_runs.push((run[0].0, run[run.len() - 1].0));
                }
            }
        }
        let can_share = |va: usize, permissions: usize| permissions != 0 && permissions & !5 == 0
            || cow_runs.get(cow_runs.partition_point(|&(_, end)| end < va))
                .is_some_and(|&(start, _)| start <= va);
        let share_start = pages.iter().position(|&(va, permissions)| can_share(va, permissions))
            .unwrap_or(pages.len());
        let share_end = if share_start < pages.len() {
            pages.iter().rposition(|&(va, permissions)| can_share(va, permissions)).unwrap() + 1
        } else { share_start };
        let candidates = &pages[share_start..share_end];
        let has_candidates = !candidates.is_empty();
        #[cfg(not(test))]
        profile.planned();
        let mut references = if has_candidates {
            // Only exact ownership records at candidate VAs can be shared.
            // Keep the original stable/newest selection inside this span,
            // without collecting writable heap/stack tails outside it.
            self.processes.private_page_references(
                source, candidates[0].0, candidates[candidates.len() - 1].0.saturating_add(1),
            )
        } else { Vec::new() };
        #[cfg(not(test))]
        profile.collected();
        // Eligibility only reads metadata. Keep the current owner VM borrowed
        // for this pass; publication below still obtains mutable VMs per use.
        let mut source_pages = if has_candidates {
            self.processes.vm_space(source).map(|vm| vm.snapshot_page_cursor())
        } else { None };
        let mut reference_index = 0;
        let mut shared_count = 0;
        for &(va, permissions) in candidates {
            if !can_share(va, permissions) {
                continue;
            }
            // Both snapshots are in ascending VA order. Consume ownership
            // gaps once rather than restarting a search at every backed page.
            while reference_index < references.len()
                && references[reference_index].allocation.base_va < va
            {
                reference_index += 1;
            }
            let candidate = references.get(reference_index)
                .filter(|r| r.allocation.base_va == va).map(|_| reference_index);
            let eligible = if let Some(index) = candidate {
                let allocation = references[index].allocation;
                let count = self.processes.physical_reference_count(allocation);
                let cursor = source_pages.as_mut().ok_or(CapabilityError::InvalidArgument)?;
                let expected = if allocation.owns_frame_cap {
                    Some(process_frame_descriptor(source_memory.root_node, allocation.start_slot))
                } else { self.memory.physical_frame_descriptor_from_index(allocation.base_page) };
                // Fork accepts only the descriptor selected by ownership,
                // even if there is also a pool alias for the same page.
                expected.is_some_and(|frame| cursor.page_matches(va, frame, frame, count))
                    && self
                        .processes
                        .shared_memory_reservation(source, va, 1)
                        .is_none()
            } else {
                false
            };
            if eligible {
                // Only overwrite an already-consumed prefix: shared_count is
                // never greater than reference_index. Keep exact ownership
                // handles in VA order without a second per-page allocation.
                references[shared_count] = references[candidate.unwrap()];
                shared_count += 1;
            }
        }
        references.truncate(shared_count);
        #[cfg(not(test))]
        profile.checked();
        // Both lists are VA ordered. The cursor stays on the next unconsumed
        // shared page through eager runs and advances only after a shared run.
        let mut shared_cursor = 0;
        let mut begin = 0;
        #[cfg(not(test))]
        let mut deferred_pages = 0usize;
        #[cfg(not(test))]
        let mut deferred_writable_pages = 0usize;
        let mut device_cursor = 0;
        while begin < pages.len() {
            if let Some(&(va, page)) = devices.get(device_cursor).filter(|(va, _)| *va == pages[begin].0) {
                self.clone_device_view(source, va, target, va, page, pages[begin].1)?;
                device_cursor += 1;
                begin += 1;
                continue;
            }
            let share = references.get(shared_cursor)
                .is_some_and(|reference| reference.allocation.base_va == pages[begin].0);
            let mut end = begin + 1;
            while end < pages.len()
                && devices.get(device_cursor).is_none_or(|(va, _)| *va != pages[end].0)
                && pages[end - 1].0.checked_add(PAGE_SIZE) == Some(pages[end].0)
                && references.get(shared_cursor + if share { end - begin } else { 0 })
                    .is_some_and(|reference| reference.allocation.base_va == pages[end].0) == share
                && (share || pages[end].1 == pages[begin].1)
            {
                end += 1;
            }
            let run = &pages[begin..end];
            let base = run[0].0;
            #[cfg(not(test))]
            let start = super::exec_profile::stamp();
            if share {
                let (root, space, first) = self.reserve_private_range(target, base, run.len(), PROCESS_FRAME_TOTAL_PAGES)?;
                self.process_root_slot(root)?;
                // Complete every source WRITE revocation before acquiring the
                // child's batch of references, not just before its first MAP.
                // A failed downgrade restores that leaf through the old path;
                // already-downgraded sole-owner pages remain safe COW pages.
                let mut next = 0;
                for (index, &(va, permissions)) in run.iter().enumerate() {
                    if index < next { continue; }
                    if permissions & 2 != 0 && !self.processes.vm_space(source)
                        .is_some_and(|vm| vm.private_page_cow_write(va))
                    {
                        let deferred = self.processes.vm_space(source)
                            .ok_or(CapabilityError::Fatal)?.mapping_deferred(va);
                        if !deferred {
                            if run.len() - index >= 3 {
                                let length = self.downgrade_fork_prefix(source, &source_memory, &run[index..],
                                    &references[shared_cursor + index..shared_cursor + run.len()])?;
                                if length != 0 {
                                    next = index + length;
                                    continue;
                                }
                            }
                            let frame = self.process_frame_for_page(source, va)?;
                            let old_attributes = nun::capability_call::address_space::Attribute::from_bits(permissions)
                                .ok_or(CapabilityError::Fatal)?;
                            let readonly = nun::capability_call::address_space::Attribute::from_bits(permissions & !2)
                                .ok_or(CapabilityError::Fatal)?;
                            let downgraded = arch::address_space::unmap(source_memory.address_space, frame, va)
                                .and_then(|()| arch::address_space::map(source_memory.address_space, frame, va, readonly));
                            if let Err(error) = downgraded {
                                return self.restore_private_page(source, source_memory.address_space,
                                    va, frame, frame, old_attributes, error);
                            }
                        }
                        let vm = self.processes.vm_space_mut(source).ok_or(CapabilityError::Fatal)?;
                        vm.mark_private_page_cow_write(va, true);
                    }
                }
                self.processes.vm_space_mut(source).ok_or(CapabilityError::Fatal)?
                    .mark_private_range_shared(base, base + run.len() * PAGE_SIZE);
                // Retain every alias before publishing any child leaf. Failed
                // construction leaves this reserved run owned by spawn rollback.
                // Per-page references remain independent; only the owner-head
                // lookup/update is shared by the whole contiguous VA run.
                self.processes.register_pool_aliases(
                    target,
                    base,
                    first,
                    references[shared_cursor..shared_cursor + run.len()]
                        .iter()
                        .map(|reference| reference.allocation.base_page),
                )?;
                let deferred_kind = |permissions| match permissions {
                    1 | 4 | 5 if DEFER_FORK_READONLY => 1,
                    3 | 7 if DEFER_FORK_WRITABLE => 2,
                    _ => 0,
                };
                // Preserve the eager prefix across R/RX boundaries. Only
                // split by exact rights and frame word after selecting it.
                let mut offset = 0;
                for group in run.chunk_by(|a, b| deferred_kind(a.1) == deferred_kind(b.1)) {
                    let eager = if writable_cow && group.len() >= 128 && deferred_kind(group[0].1) != 0 {
                        16
                    } else { group.len() };
                    let (head, tail) = group.split_at(eager);
                    for (part, deferred) in [(head, false), (tail, true)] {
                        for block in part.chunk_by(|a, b| a.1 == b.1 && a.0 / FRAME_WORD_BYTES == b.0 / FRAME_WORD_BYTES) {
                            let first = shared_cursor + offset;
                            self.publish_fork_aliases(target, space, block[0].0, block[0].1,
                                &references[first..first + block.len()], deferred)?;
                            offset += block.len();
                        }
                    }
                    #[cfg(not(test))]
                    {
                        deferred_pages += tail.len();
                        if group[0].1 & 2 != 0 { deferred_writable_pages += tail.len(); }
                    }
                }
            } else {
                let permissions = run[0].1;
                let initializer = PageSource { pid: source, address: base, bytes: run.len() * PAGE_SIZE };
                if permissions == 0 {
                    self.map_process_cloned_unmapped_pages(target, base, run.len(), initializer)?;
                } else {
                    self.map_process_initialized_pages_protected(
                        target, Some(base), run.len(), Some(initializer), permissions,
                    )?;
                }
            }
            #[cfg(not(test))]
            profile.account(start, share);
            if share { shared_cursor += run.len(); }
            begin = end;
        }
        #[cfg(not(test))]
        profile.report(target, pages.len(), shared_count, devices.len(), deferred_pages);
        #[cfg(not(test))]
        if option_env!("NANAMI_FORK_READONLY_DIAG") == Some("1") {
            crate::force_info!("[fork.readonly] source={} target={} pages={} shared={} deferred={} copied={}",
                source, target, pages.len(), shared_count, deferred_pages, pages.len() - shared_count);
            crate::force_info!("[fork.writable] source={} target={} deferred={}",
                source, target, deferred_writable_pages);
        }
        Ok(())
    }

    /// The snapshot cursor already matched each parent descriptor to its
    /// owner. Revoke WRITE on an intact present prefix before retaining any
    /// child references. Keep process cap nodes distinct from pool nodes.
    fn downgrade_fork_prefix(
        &mut self, pid: usize, context: &ProcessMemoryContext, pages: &[(usize, usize)],
        aliases: &[PhysicalPageReference],
    ) -> Result<usize, CapabilityError> {
        let (base, rights) = pages[0];
        let first = aliases[0].allocation;
        let vm = self.processes.vm_space(pid).ok_or(CapabilityError::Fatal)?;
        let limit = (FRAME_WORD_BYTES - base % FRAME_WORD_BYTES) / PAGE_SIZE;
        let len = pages.iter().zip(aliases).take(limit).enumerate().take_while(|&(i, (&(va, p), r))| {
            let a = r.allocation;
            p == rights && a.owns_frame_cap == first.owns_frame_cap
                && (if a.owns_frame_cap { a.start_slot == first.start_slot + i }
                    else { a.base_page == first.base_page + i })
                && !vm.mapping_deferred(va) && !vm.private_page_cow_write(va)
                && !vm.mapping_is_uncertain(va)
        }).count();
        let Some((node, slot, count)) = map_prefix(base, len, |n| {
            if first.owns_frame_cap {
                let slot = first.start_slot % PROCESS_FRAME_CHUNK_PAGES;
                (slot + n <= PROCESS_FRAME_CHUNK_PAGES).then(|| (process_frame_chunk_descriptor(
                    context.root_node, first.start_slot / PROCESS_FRAME_CHUNK_PAGES), slot))
            } else { self.memory.ready_ram_slots(first.base_page, n) }
        }) else { return Ok(0); };
        let space = context.address_space;
        let attr = nun::capability_call::address_space::Attribute::from_bits(rights & !2)
            .ok_or(CapabilityError::Fatal)?;
        let old = nun::capability_call::address_space::Attribute::from_bits(rights)
            .ok_or(CapabilityError::Fatal)?;
        let changed = RangeFailure::check_count(arch::address_space::unmap_range(
            space, base, node, slot, count), count).map_err(|f| (f.error, f.attempted))
            .and_then(|_| RangeFailure::check_count(arch::address_space::map_range(
                space, base, attr, node, slot, count), count).map_err(|f| (f.error, count)));
        if let Err((mut error, affected)) = changed {
            // Once UNMAP succeeded, even the unattempted MAP suffix needs its
            // original PTE restored. Try every leaf, retaining uncertain RAM.
            for i in 0..affected {
                let va = base + i * PAGE_SIZE;
                let frame = self.processes.vm_space(pid).and_then(|vm| vm.find_frame(va))
                    .ok_or(CapabilityError::Fatal)?;
                if self.restore_private_leaf(pid, space, va, frame, frame, old).is_err() {
                    error = CapabilityError::Fatal;
                }
            }
            return Err(error);
        }
        let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::Fatal)?;
        for i in 0..count { vm.mark_private_page_cow_write(base + i * PAGE_SIZE, true); }
        Ok(count)
    }

    /// The child is still suspended. The caller has downgraded the source
    /// and retained this entire VA-contiguous block of RAM aliases. A block
    /// has one set of logical rights and fits in a single leaf table.
    fn publish_fork_aliases(
        &mut self, target: usize, space: CapabilityDescriptor, base: usize, permissions: usize,
        aliases: &[PhysicalPageReference], deferred: bool,
    ) -> Result<(), CapabilityError> {
        let mut storage = [0; FRAME_WORD_PAGES];
        let frames = &mut storage[..aliases.len()];
        let first = aliases[0].allocation.base_page;
        let contiguous = aliases.iter().enumerate()
            .all(|(i, row)| row.allocation.base_page == first + i);
        if !contiguous || self.memory.read_ready_pool_frames(first, frames).is_err() {
            for (frame, row) in frames.iter_mut().zip(aliases) {
                *frame = self.memory.physical_frame_descriptor_from_index(row.allocation.base_page)
                    .ok_or(CapabilityError::Fatal)?;
            }
        }
        let vm = self.processes.vm_space_mut(target).ok_or(CapabilityError::Fatal)?;
        if deferred {
            return vm.record_deferred_fork_run(base, frames, permissions).map_err(|_| CapabilityError::Fatal);
        }
        if !vm.page_tables_ready(base) {
            self.memory.ensure_page_tables(space, base, vm)?;
        }
        let attr = nun::capability_call::address_space::Attribute::from_bits(permissions & !2)
            .ok_or(CapabilityError::InvalidArgument)?;
        vm.prepare_frame_word(base, frames.len());
        let mut record = |i: usize, frame| {
            let va = base + i * PAGE_SIZE;
            if permissions & 2 != 0 {
                vm.mark_private_page_cow_write(va, true);
            } else {
                vm.mark_private_page_shared(va, true);
            }
            vm.set_permissions(va, permissions);
            vm.record_frame(va, frame).map_err(|_| CapabilityError::Fatal)
        };
        let mut offset = 0;
        while offset < frames.len() {
            let va = base + offset * PAGE_SIZE;
            let start = aliases[offset].allocation.base_page;
            let mut len = 1;
            while offset + len < frames.len() && aliases[offset + len].allocation.base_page == start + len {
                len += 1;
            }
            if let Some((node, slot, count)) = map_prefix(va, len, |n| self.memory.ready_ram_slots(start, n)) {
                let ack = arch::address_space::map_range(space, va, attr, node, slot, count);
                let result = RangeFailure::check_count(ack, count);
                let attempted = result.as_ref().err().map_or(count, |failure| failure.attempted);
                for i in offset..offset + attempted { record(i, frames[i])?; }
                if let Err(failure) = result {
                    // Never retry a partial MAP. Rollback retains every reference.
                    for i in failure.confirmed..failure.attempted {
                        vm.mark_mapping_uncertain(va + i * PAGE_SIZE);
                    }
                    return Err(failure.error);
                }
                offset += count;
            } else {
                let mapped = arch::address_space::map(space, frames[offset], va, attr);
                record(offset, frames[offset])?;
                if let Err(error) = mapped {
                    vm.mark_mapping_uncertain(va);
                    return Err(error);
                }
                offset += 1;
            }
        }
        Ok(())
    }

    pub(super) fn handle_process_private_write(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<usize, CapabilityError> {
        use nanami_uapi::os;
        let version = match request.arg3 {
            os::OS_PRIVATE_WRITE_LARGE_FAULT => Some(os::OS_PRIVATE_WRITE_LARGE_FAULT_MAGIC),
            os::OS_PRIVATE_WRITE_ZERO_TAIL => Some(os::OS_PRIVATE_WRITE_ZERO_TAIL_MAGIC),
            os::OS_PRIVATE_WRITE_ZERO_PREFIX => Some(os::OS_PRIVATE_WRITE_ZERO_PREFIX_MAGIC),
            _ => None,
        };
        if let Some(version) = version {
            if request.arg0 == 0 && request.arg1 == 0 && request.arg2 == 0 {
                self.authorize_private_fault_support_query(request.identifier)?;
                return Ok(version);
            }
            return self.try_large_anonymous_fault(request).map(usize::from);
        }
        if request.arg3 == os::OS_PRIVATE_WRITE_FRESH_CLUSTER {
            const SIZE: usize = os::OS_PRIVATE_WRITE_POPULATE_WINDOW;
            if request.arg0 == 0 && request.arg1 == 0 && request.arg2 == 0 {
                self.authorize_private_fault_support_query(request.identifier)?;
                return Ok(os::OS_PRIVATE_WRITE_FRESH_CLUSTER_MAGIC);
            }
            if request.arg0 == 0 || request.arg1 == 0 || request.arg1 % SIZE != 0
                || request.arg2 != SIZE || request.arg1.checked_add(SIZE).is_none()
            {
                return Err(CapabilityError::InvalidArgument);
            }
            return self.try_fresh_run(request.identifier, request.arg0, request.arg1, SIZE / PAGE_SIZE)
                .map(usize::from);
        }
        if request.arg3 == os::OS_PRIVATE_WRITE_FRESH_RUN {
            if request.arg0 == 0 && request.arg1 == 0 && request.arg2 == 0 {
                self.authorize_private_fault_support_query(request.identifier)?;
                return Ok(os::OS_PRIVATE_WRITE_FRESH_RUN_MAGIC);
            }
            let (base, pages) = os::fresh_fault_run(request.arg1, request.arg2)
                .ok_or(CapabilityError::InvalidArgument)?;
            if request.arg0 == 0 { return Err(CapabilityError::InvalidArgument); }
            return self.try_fresh_run(request.identifier, request.arg0, base, pages)
                .map(usize::from);
        }
        if request.arg3 == nanami_uapi::os::OS_PRIVATE_WRITE_ANONYMOUS_RUN {
            if request.arg0 == 0 && request.arg1 == 0 && request.arg2 == 0 {
                self.authorize_private_fault_support_query(request.identifier)?;
                return Ok(nanami_uapi::os::OS_PRIVATE_WRITE_ANONYMOUS_RUN_MAGIC);
            }
            let (base, pages) = nanami_uapi::os::anonymous_fault_run(request.arg1, request.arg2)
                .ok_or(CapabilityError::InvalidArgument)?;
            if self.try_anonymous_run(request.identifier, request.arg0, base, pages)? {
                return Ok(pages);
            }
            // The hint installed no guest mapping. Only the original fault
            // needs repair and it may still be a deferred fork alias.
            return self.handle_anonymous_private_fault(OsRequestEvent {
                arg2: PAGE_SIZE, arg3: nanami_uapi::os::OS_PRIVATE_WRITE_ANONYMOUS_POPULATE, ..request
            });
        }
        if request.arg3 == nanami_uapi::os::OS_PRIVATE_WRITE_FRESH_ANONYMOUS {
            if request.arg0 == 0 && request.arg1 == 0 && request.arg2 == 0 {
                self.authorize_private_fault_support_query(request.identifier)?;
                return Ok(nanami_uapi::os::OS_PRIVATE_WRITE_FRESH_ANONYMOUS_MAGIC);
            }
            if request.arg0 == 0 || request.arg1 == 0 || request.arg1 & (PAGE_SIZE - 1) != 0
                || request.arg2 != PAGE_SIZE || request.arg1.checked_add(PAGE_SIZE).is_none()
            {
                return Err(CapabilityError::InvalidArgument);
            }
            return self.try_populate_fresh_anonymous_page(request.identifier, request.arg0, request.arg1)
                .map(usize::from);
        }
        if request.arg3 == nanami_uapi::os::OS_PRIVATE_WRITE_ANONYMOUS_POPULATE {
            return self.handle_anonymous_private_fault(request);
        }
        use nanami_uapi::os::{OS_PRIVATE_WRITE_DETACH, OS_PRIVATE_WRITE_QUERY, OS_PRIVATE_WRITE_DETACH_DEFERRED, OS_PRIVATE_WRITE_DETACH_POPULATE};
        let pid = request.arg0;
        let target = self
            .processes
            .find_entry_by_pid(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        // Like authorized memory copies, cleanup may target a stopped/exited
        // task until reap. Robust futex and clear_tid updates still affect live
        // CLONE_VM peers. Reaper authorization and the VM barrier remain
        // mandatory; physical ownership is retained throughout this interval.
        if request.identifier == 0
            || request.identifier == pid
            || target.reaper_pid != request.identifier
        {
            return Err(CapabilityError::PermissionDenied);
        }
        if request.arg2 == 0
            || !matches!(request.arg3, OS_PRIVATE_WRITE_QUERY | OS_PRIVATE_WRITE_DETACH | OS_PRIVATE_WRITE_DETACH_DEFERRED | OS_PRIVATE_WRITE_DETACH_POPULATE)
        {
            return Err(CapabilityError::InvalidArgument);
        }
        let defer_replacement = request.arg3 == OS_PRIVATE_WRITE_DETACH_DEFERRED;
        let populate_replacement = request.arg3 == OS_PRIVATE_WRITE_DETACH_POPULATE;
        if (defer_replacement || populate_replacement) && !target.capabilities_sealed {
            return Err(CapabilityError::PermissionDenied);
        }
        let end = request
            .arg1
            .checked_add(request.arg2)
            .ok_or(CapabilityError::InvalidArgument)?;
        let start = align_down(request.arg1, PAGE_SIZE);
        let cluster_allowed = target.capabilities_sealed && populate_replacement
            && request.arg1 == start && request.arg2 == PAGE_SIZE;
        let vm = self
            .processes
            .vm_space_mut(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        if request.arg3 == OS_PRIVATE_WRITE_QUERY {
            return Ok(usize::from(vm.private_range_shared(start, end)));
        }
        // Repeated writable aliases of one initialized pool Frame are cold
        // zero backing. Copy a bounded word on first write, under the same VM
        // barrier. Ordinary fork Frames differ per VA and keep point detach.
        // Current rights, COW markers, uncertainty and exact Frame identity
        // filter every neighbor; this never grants new logical permissions.
        let cluster_frame = cluster_allowed.then(|| vm.find_frame(start)).flatten()
            .filter(|&frame| vm.private_page_cow_write(start) && !vm.mapping_is_uncertain(start)
                && vm.permissions(start) & 3 == 3 && self.memory.is_pool_frame_descriptor(frame)
                && (start.checked_add(PAGE_SIZE).is_some_and(|va| vm.find_frame(va) == Some(frame))
                    || start.checked_sub(PAGE_SIZE).is_some_and(|va| vm.find_frame(va) == Some(frame))));
        let (start, end, pages) = if let Some(frame) = cluster_frame {
            let bytes = nanami_uapi::os::OS_PRIVATE_WRITE_CLUSTER_PAGES * PAGE_SIZE;
            let base = start & !(bytes - 1);
            let end = base.checked_add(bytes).ok_or(CapabilityError::InvalidArgument)?;
            let mut selected = vm.shared_private_pages(base, end);
            selected.retain(|&va| vm.find_frame(va) == Some(frame) && vm.private_page_cow_write(va)
                && vm.permissions(va) & 3 == 3 && !vm.mapping_is_uncertain(va));
            (base, end, selected)
        } else { (start, end, vm.shared_private_pages(start, end)) };
        if pages.is_empty() {
            return Ok(0);
        }
        #[cfg(not(test))]
        let repaired = pages.len();
        #[cfg(not(test))]
        let absent = if option_env!("NANAMI_WRITABLE_ZERO_DIAG") == Some("1") {
            pages.iter().filter(|&&va| vm.mapping_deferred(va)).count()
        } else { 0 };
        // DETACH is a trusted supervisor contract: all users of this VM are
        // already trapped, parked, prepared, stopped, or synchronously suspended.
        let mut references = self.processes.private_page_references(pid, start, end);
        let mut index = 0;
        references.retain(|reference| {
            while index < pages.len() && pages[index] < reference.allocation.base_va { index += 1; }
            pages.get(index) == Some(&reference.allocation.base_va)
        });
        if references.len() != pages.len() { return Err(CapabilityError::Fatal); }
        self.invalidate_process_copy_mappings(pid)?;
        // Reclaim before counting aliases or preparing replacements. Dropping
        // an unmapped alias can make the current backing exclusive again.
        let needed = if cluster_frame.is_some() { references.len() } else { 1 };
        self.reclaim_private_slots(pid, needed, PROCESS_FRAME_TOTAL_PAGES)?;
        let replacements = if cluster_frame.is_some() {
            self.prepare_private_replacement_batch(pid, &references)?
        } else { Vec::new() };
        // A fork child that has exec'd can leave thousands of private
        // parent pages read-only. Only consider neighbors when the original
        // fault itself can be repaired without replacing its backing.
        let restore_neighbors = cluster_allowed && cluster_frame.is_none()
            && self.exclusive_cow_leaf(pid, references[0].allocation);
        // Only this request's owner/root/space identity is reused. Kernel
        // capability calls do not dispatch another Alpha process event.
        let mut memory_context = None;
        for (index, reference) in references.into_iter().enumerate() {
            // The selected references are sorted and keep
            // their stable ownership handles across earlier detach commits.
            self.detach_private_page(pid, reference, &mut memory_context, defer_replacement,
                populate_replacement, replacements.get(index).copied())?;
        }
        if restore_neighbors {
            self.restore_exclusive_neighbors(pid, start, &mut memory_context)?;
        }
        // Report a completed nonempty detach, not merely an admitted request.
        // Fault repair can use this commit result instead of a prior QUERY.
        #[cfg(not(test))]
        if populate_replacement && repaired > 1 && option_env!("NANAMI_WRITABLE_ZERO_DIAG") == Some("1") {
            crate::force_info!("[anon.zero-write] pid={} requested={:#x} repaired={} absent-before={}",
                pid, request.arg1, repaired, absent);
        }
        Ok(1)
    }

    fn exclusive_cow_leaf(&self, pid: usize, page: ProcessPhysicalAllocation) -> bool {
        let va = page.base_va;
        if page.owns_frame_cap || page.page_count != 1 { return false; }
        let Some(vm) = self.processes.vm_space(pid) else { return false; };
        vm.private_page_shared(va) && vm.private_page_cow_write(va)
            && !vm.mapping_is_uncertain(va) && !vm.mapping_deferred(va)
            && vm.permissions(va) == 3 && vm.hardware_permissions(va) == 1
            && self.processes.physical_reference_count(page) == 1
            && vm.find_frame(va).is_some_and(|frame|
                self.memory.is_pool_frame_descriptor(frame)
                    && self.memory.physical_frame_descriptor_from_index(page.base_page) == Some(frame))
    }

    /// Use the fault's existing barrier and invalidated views. This only
    /// restores logical RW access to present, singly owned pool leaves.
    /// No memory is allocated or copied and no new mapping is populated.
    fn restore_exclusive_neighbors(
        &mut self, pid: usize, fault: usize, context: &mut Option<ProcessMemoryContext>,
    ) -> Result<(), CapabilityError> {
        const PAGES: usize = 16;
        const _: () = assert!(nanami_uapi::os::OS_PRIVATE_WRITE_CLUSTER_PAGES % PAGES == 0);
        let bytes = PAGES * PAGE_SIZE;
        let base = align_down(fault, bytes);
        let Some(end) = base.checked_add(bytes) else { return Ok(()); };
        let candidates: [_; PAGES] = {
            let mut pages = self.processes.private_page_reference_walk(pid, base, end);
            core::array::from_fn(|_| pages.next())
        };
        for reference in candidates.into_iter().flatten() {
            let page = reference.allocation;
            if page.base_va == fault || !self.exclusive_cow_leaf(pid, page) { continue; }
            // The sole-owner detach path validates the descriptor again
            // and retains ownership on any uncertain MAP or UNMAP.
            self.detach_private_page(pid, reference, context, false, true, None)?;
        }
        Ok(())
    }

    /// Fuse the existing ordered operations, not their memory semantics. The
    /// native supervisor holds its ordinary acknowledged VM barrier throughout.
    /// In particular do not PROTECT first: deferred fork COW would then need an
    /// extra guest protection fault before its first store could complete.
    fn handle_anonymous_private_fault(&mut self, request: OsRequestEvent)
        -> Result<usize, CapabilityError>
    {
        use nanami_uapi::os::{OS_PRIVATE_WRITE_ANONYMOUS_MAGIC,
            OS_PRIVATE_WRITE_DETACH_POPULATE, OS_REQUEST_PROCESS_MAPPING_PROTECT};
        if request.arg0 == 0 && request.arg1 == 0 && request.arg2 == 0 {
            self.authorize_private_fault_support_query(request.identifier)?;
            return Ok(OS_PRIVATE_WRITE_ANONYMOUS_MAGIC);
        }
        if request.arg0 == 0 || request.arg1 == 0 || request.arg1 & (PAGE_SIZE - 1) != 0
            || request.arg2 != PAGE_SIZE || request.arg1.checked_add(PAGE_SIZE).is_none()
        {
            return Err(CapabilityError::InvalidArgument);
        }
        self.processes.authorize_memory_inspection(request.identifier, request.arg0, true)?;
        let detached = self.handle_process_private_write(OsRequestEvent {
            identifier: request.identifier, code: request.code, arg0: request.arg0,
            arg1: request.arg1, arg2: PAGE_SIZE, arg3: OS_PRIVATE_WRITE_DETACH_POPULATE,
        })?;
        if detached != 0 {
            return Ok(1);
        }
        self.handle_mapping_protect_request(OsRequestEvent {
            identifier: request.identifier, code: OS_REQUEST_PROCESS_MAPPING_PROTECT,
            arg0: request.arg0, arg1: request.arg1, arg2: PAGE_SIZE, arg3: 3,
        })?;
        Ok(1)
    }

    fn authorize_private_fault_support_query(&self, caller: Word) -> Result<(), CapabilityError> {
        self.processes.authorize_memory_inspection(caller, caller, false)?;
        let caller = self.processes.find_entry_by_pid(caller)
            .ok_or(CapabilityError::PermissionDenied)?;
        if caller.capabilities_sealed || caller.exited || caller.resource_quarantined {
            return Err(CapabilityError::PermissionDenied);
        }
        Ok(())
    }

    /// Only the bounded, same-pool-Frame population path uses this plan. Claim
    /// every new page before conversion/copy/MAP; a partial failure must retain
    /// both the current replacement and its untouched suffix until retirement.
    fn prepare_private_replacement_batch(
        &mut self, pid: usize, references: &[PhysicalPageReference],
    ) -> Result<Vec<ProcessPhysicalAllocation>, CapabilityError> {
        if option_env!("NANAMI_PRIVATE_BATCH_BACKING") == Some("0") || references.len() < 2 {
            return Ok(Vec::new());
        }
        if !self.processes.find_entry_by_pid(self.processes.memory_owner_pid(pid))
            .is_some_and(|entry| entry.capabilities_sealed)
        { return Ok(Vec::new()); }
        let old = references[0].allocation;
        if old.owns_frame_cap || old.page_count != 1
            || references.iter().any(|r| r.allocation.owns_frame_cap
                || r.allocation.page_count != 1 || r.allocation.base_page != old.base_page)
        { return Err(CapabilityError::Fatal); }
        let count = self.processes.physical_reference_count(old);
        if count < references.len() { return Err(CapabilityError::Fatal); }
        // The last local alias can keep the original RAM only if no active or
        // deferred peer owns it. Per-page detach still rechecks the live count.
        let pages = references.len() - usize::from(count == references.len());
        let mut replacements = Vec::new();
        if replacements.try_reserve_exact(pages).is_err() { return Ok(replacements); }
        let (root, _, slot) = match self.processes.reserve_private_replacement_slots(
            pid, pages, PROCESS_FRAME_TOTAL_PAGES,
        ) {
            Ok(reservation) => reservation,
            Err(CapabilityError::InvalidArgument) => return Ok(replacements),
            Err(error) => return Err(error),
        };
        let allocation = self.process_root_slot(root)
            .and_then(|_| self.memory.allocate_physical_any(pages * PAGE_SIZE));
        let physical = match allocation {
            Ok(physical) => physical,
            Err(error) => {
                // Nothing was published or allocated on a failed reservation.
                self.processes.recycle_private_frame_slots(pid, slot, pages);
                return match error {
                    CapabilityError::InvalidArgument => Ok(replacements),
                    error => Err(error),
                };
            }
        };
        for (offset, reference) in references[..pages].iter().enumerate() {
            replacements.push(ProcessPhysicalAllocation {
                base_va: reference.allocation.base_va, start_slot: slot + offset,
                base_page: physical + offset, page_count: 1, owns_frame_cap: false,
            });
        }
        // replace_private_backing consumes the deferred head. Reverse insertion
        // makes ascending-VA publication consume that head without list scans.
        self.processes.defer_physical_allocations_for_pid(pid, replacements.iter().rev().copied());
        #[cfg(not(test))]
        if option_env!("NANAMI_WRITABLE_ZERO_DIAG") == Some("1") {
            crate::force_info!("[private.batch] pid={} pages={} replacements={} physical-requests=1 slot-requests=1",
                pid, references.len(), pages);
        }
        Ok(replacements)
    }

    fn detach_private_page(
        &mut self,
        pid: usize,
        reference: PhysicalPageReference,
        context: &mut Option<ProcessMemoryContext>,
        defer_replacement: bool,
        populate_replacement: bool,
        prepared: Option<ProcessPhysicalAllocation>,
    ) -> Result<(), CapabilityError> {
        let old = reference.allocation;
        let count = self.processes.physical_reference_count(old);
        if count == 0 {
            return Err(CapabilityError::Fatal);
        }
        let memory = match *context {
            Some(memory) => memory,
            None => {
                #[cfg(test)]
                DETACH_CONTEXT_RESOLUTIONS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                let memory = self.processes.memory_context(pid)
                    .ok_or(CapabilityError::InvalidArgument)?;
                *context = Some(memory);
                memory
            }
        };
        let old_frame = if old.owns_frame_cap {
            process_frame_descriptor(memory.root_node, old.start_slot)
        } else {
            self.memory.physical_frame_descriptor_from_index(old.base_page)
                .ok_or(CapabilityError::Fatal)?
        };
        let vm = self
            .processes
            .vm_space_mut(pid)
            .ok_or(CapabilityError::Fatal)?;
        if vm.mapping_is_uncertain(old.base_va)
            || vm.find_frame(old.base_va) != Some(old_frame)
            || (vm.permissions(old.base_va) & 2 != 0 && !vm.private_page_cow_write(old.base_va))
        {
            return Err(CapabilityError::Fatal);
        }
        let permissions = vm.permissions(old.base_va);
        let hardware = vm.hardware_permissions(old.base_va);
        // Child-cap removal retains the existing strict restoration path.
        // Pool aliases need no cap removal after an acknowledged UNMAP, so
        // their initialized replacement can remain absent for final PROTECT.
        let defer_replacement = defer_replacement && !old.owns_frame_cap;
        let publish_absent = populate_replacement && !old.owns_frame_cap && hardware == 0
            && permissions != 0 && vm.mapping_deferred(old.base_va);
        let old_attributes = nun::capability_call::address_space::Attribute::from_bits(hardware)
            .ok_or(CapabilityError::Fatal)?;
        if count == 1 {
            if prepared.is_some() { return Err(CapabilityError::Fatal); }
            if vm.mapping_deferred(old.base_va) {
                if publish_absent {
                    if !vm.page_tables_ready(old.base_va) {
                        self.memory.ensure_page_tables(memory.address_space, old.base_va, vm)?;
                    }
                    let attributes = nun::capability_call::address_space::Attribute::from_bits(permissions)
                        .ok_or(CapabilityError::Fatal)?;
                    if let Err(error) = arch::address_space::map(memory.address_space, old_frame, old.base_va, attributes) {
                        vm.mark_mapping_uncertain(old.base_va);
                        return Err(error);
                    }
                    vm.complete_deferred_mapping(old.base_va);
                }
                // Deferred-mode callers still follow with their own PROTECT.
                vm.mark_private_page_shared(old.base_va, false);
                return Ok(());
            }
            if hardware != permissions {
                if let Err(error) = arch::address_space::unmap(memory.address_space, old_frame, old.base_va) {
                    vm.mark_mapping_uncertain(old.base_va);
                    return Err(error);
                }
                let attributes = nun::capability_call::address_space::Attribute::from_bits(permissions)
                    .ok_or(CapabilityError::Fatal)?;
                if let Err(error) = arch::address_space::map(memory.address_space, old_frame, old.base_va, attributes) {
                    return self.restore_private_page(pid, memory.address_space, old.base_va,
                        old_frame, old_frame, old_attributes, error);
                }
            }
            vm.mark_private_page_shared(old.base_va, false);
            return Ok(());
        }
        let (root, space, slot) = if let Some(replacement) = prepared {
            if replacement.base_va != old.base_va || replacement.page_count != 1 || replacement.owns_frame_cap {
                return Err(CapabilityError::Fatal);
            }
            (memory.root_node, memory.address_space, replacement.start_slot)
        } else { self
            .processes
            .reserve_private_replacement_slot(pid, PROCESS_FRAME_TOTAL_PAGES)? };
        let owner = self.processes.memory_owner_pid(pid);
        let pool_backing = self.processes.find_entry_by_pid(owner)
            .is_some_and(|entry| entry.capabilities_sealed);
        let physical = if let Some(replacement) = prepared {
            if !pool_backing { return Err(CapabilityError::Fatal); }
            replacement.base_page
        } else if pool_backing {
            self.process_root_slot(root)?;
            self.memory.allocate_physical_any(PAGE_SIZE)?
        } else {
            self.ensure_process_frame_chunks(pid, root, slot, 1)?;
            self.memory.allocate_process_frame(
                process_frame_chunk_descriptor(root, slot / PROCESS_FRAME_CHUNK_PAGES),
                PROCESS_FRAME_NODE_RADIX,
                slot % PROCESS_FRAME_CHUNK_PAGES,
            )?
        };
        let replacement = ProcessPhysicalAllocation {
            base_va: old.base_va,
            start_slot: slot,
            base_page: physical,
            page_count: 1,
            owns_frame_cap: !pool_backing,
        };
        // An unpublished replacement is still owned, including on any error.
        if prepared.is_none() {
            self.processes.defer_physical_allocation_for_pid(pid, replacement);
        }
        if physical == old.base_page {
            return Err(CapabilityError::Fatal);
        }
        // Track even a failed/partial conversion before any fallible pool work.
        let new_frame = if pool_backing {
            self.memory.ensure_alpha_frame_at_physical_index(physical)?;
            self.memory.physical_frame_descriptor_from_index(physical)
                .ok_or(CapabilityError::Fatal)?
        } else { process_frame_descriptor(root, slot) };
        // Cache the permanent physical-pool capability, not the child slot
        // which is removed below. Otherwise a later slot reuse could hit a
        // stale copy-window alias after the initial PID invalidation.
        let source_frame = self
            .memory
            .physical_frame_descriptor_from_index(old.base_page)
            .ok_or(CapabilityError::Fatal)?;
        let source = self.map_process_transfer_frame(pid, source_frame, None)?;
        // A ready initializer alias is already a current permanent pool Frame.
        // Keep it pinned: a direct-slot collision puts the destination in the
        // separate copy window instead of evicting the source before copying.
        let collision = source == self.initialization_alias_address(physical);
        let destination = if collision {
            let pool_frame = self.memory.physical_frame_descriptor_from_index(physical)
                .ok_or(CapabilityError::Fatal)?;
            self.map_process_copy_frame(0, pool_frame, Some(source))?
        } else {
            self.map_initialization_page(physical)?
        };
        #[cfg(not(test))]
        if option_env!("NANAMI_INIT_SOURCE_REUSE_DIAG") == Some("1")
            && self.cached_initialization_frame(source_frame) == Some(source)
        {
            use core::sync::atomic::{AtomicU64, Ordering};
            static DIRECT: AtomicU64 = AtomicU64::new(0);
            static COLLIDING: AtomicU64 = AtomicU64::new(0);
            let reports = if collision { &COLLIDING } else { &DIRECT };
            let bit = 1u64 << (pid & 63);
            if reports.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                crate::force_info!("[private.copy] reused-ready-initializer pid={} collision={}", pid, collision);
            }
        }
        unsafe {
            ptr::copy_nonoverlapping(source as *const u8, destination as *mut u8, PAGE_SIZE);
        }
        let attributes = nun::capability_call::address_space::Attribute::from_bits(permissions)
            .ok_or(CapabilityError::Fatal)?;
        if hardware != 0 {
            if let Err(error) = arch::address_space::unmap(space, old_frame, old.base_va) {
                self.processes.vm_space_mut(pid).ok_or(CapabilityError::Fatal)?
                    .mark_mapping_uncertain(old.base_va);
                return Err(error);
            }
            if defer_replacement {
                // Only after the old leaf's removal and shootdown ACK. Keep
                // even a later bookkeeping failure faultable and referenced;
                // until ownership swaps, this still resolves the old RAM.
                self.processes.vm_space_mut(pid).ok_or(CapabilityError::Fatal)?
                    .mark_mapping_deferred(old.base_va);
            } else {
                if let Err(error) = arch::address_space::map(space, new_frame, old.base_va, attributes) {
                    return self.restore_private_page(pid, space, old.base_va,
                        old_frame, new_frame, old_attributes, error);
                }
            }
        }
        if publish_absent {
            let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::Fatal)?;
            if !vm.page_tables_ready(old.base_va) { self.memory.ensure_page_tables(space, old.base_va, vm)?; }
            if let Err(error) = arch::address_space::map(space, new_frame, old.base_va, attributes) {
                vm.mark_mapping_uncertain(old.base_va);
                // Only an acknowledged removal proves the old absent state.
                // Failed cleanup retains both old and copied ownership.
                if arch::address_space::unmap(space, new_frame, old.base_va).is_ok() {
                    vm.confirm_unmapped(old.base_va);
                    vm.set_permissions(old.base_va, permissions);
                    vm.mark_mapping_deferred(old.base_va);
                }
                return Err(error);
            }
        }
        if let Err(error) = if old.owns_frame_cap { arch::node::remove(
            process_frame_chunk_descriptor(root, old.start_slot / PROCESS_FRAME_CHUNK_PAGES),
            old.start_slot % PROCESS_FRAME_CHUNK_PAGES,
        ) } else { Ok(()) } {
            if permissions != 0 {
                return self.restore_private_page(
                    pid,
                    space,
                    old.base_va,
                    old_frame,
                    new_frame,
                    old_attributes,
                    error,
                );
            }
            return Err(error);
        }
        let last = match self.processes.replace_private_backing(reference, replacement) {
            Ok(last) => last,
            Err(error) => {
                if publish_absent { self.processes.vm_space_mut(pid).ok_or(CapabilityError::Fatal)?
                    .mark_mapping_uncertain(old.base_va); }
                return Err(error);
            }
        };
        let vm = self
            .processes
            .vm_space_mut(pid)
            .ok_or(CapabilityError::Fatal)?;
        if vm.record_frame(old.base_va, new_frame).is_err() {
            vm.mark_mapping_uncertain(old.base_va);
            return Err(CapabilityError::Fatal);
        }
        if publish_absent { vm.complete_deferred_mapping(old.base_va); }
        vm.mark_private_page_shared(old.base_va, false);
        #[cfg(not(test))]
        if defer_replacement && hardware != 0 && option_env!("NANAMI_DETACH_DEFERRED_DIAG") == Some("1") {
            use core::sync::atomic::{AtomicUsize, Ordering};
            static REPORTS: AtomicUsize = AtomicUsize::new(0);
            let count = REPORTS.fetch_add(1, Ordering::Relaxed) + 1;
            if count <= 8 || count.is_power_of_two() {
                crate::force_info!("[private.deferred] count={} pid={} va={:#x} old-rights={} intermediate-maps=0", count, pid, old.base_va, permissions);
            }
        }
        self.processes
            .recycle_private_frame_slot(pid, old.start_slot);
        if last {
            self.memory
                .free_physical(old.base_page * PAGE_SIZE, PAGE_SIZE)?;
        }
        Ok(())
    }

    fn restore_private_page(
        &mut self,
        pid: usize,
        space: CapabilityDescriptor,
        va: usize,
        old: CapabilityDescriptor,
        new: CapabilityDescriptor,
        attributes: nun::capability_call::address_space::Attribute,
        error: CapabilityError,
    ) -> Result<(), CapabilityError> {
        self.restore_private_leaf(pid, space, va, old, new, attributes)?;
        Err(error)
    }

    fn restore_private_leaf(
        &mut self, pid: usize, space: CapabilityDescriptor, va: usize,
        old: CapabilityDescriptor, new: CapabilityDescriptor,
        attributes: nun::capability_call::address_space::Attribute,
    ) -> Result<(), CapabilityError> {
        // UNMAP may fail because MAP installed nothing. Only a successful strict
        // restoration proves recovery. Never free either backing on failure.
        let _ = arch::address_space::unmap(space, new, va);
        if arch::address_space::map(space, old, va, attributes).is_err() {
            let vm = self.processes
                .vm_space_mut(pid)
                .ok_or(CapabilityError::Fatal)?;
            vm.mark_mapping_uncertain(va);
            vm.record_frame(va, new)
                .map_err(|_| CapabilityError::Fatal)?;
            return Err(CapabilityError::Fatal);
        }
        Ok(())
    }
}
