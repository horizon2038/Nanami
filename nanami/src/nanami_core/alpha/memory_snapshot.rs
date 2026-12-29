//! Immutable owned RAM snapshots mapped privately into supervised sealed tasks.
use super::*;
use super::range_status::{map_prefix, RangeFailure};
use crate::nanami_core::vm_space::{FRAME_WORD_BYTES, FRAME_WORD_PAGES};

pub(super) const SNAPSHOT_POPULATE_PAGES: usize = match option_env!("NANAMI_SNAPSHOT_POPULATE_WIDE") {
    Some(value) if value.len() == 1 && value.as_bytes()[0] == b'1' => 512,
    _ => 64,
};

pub(super) const EAGER_SNAPSHOT_WORDS: bool = match option_env!("NANAMI_EAGER_SNAPSHOT_WORDS") {
    Some(value) => value.len() != 1 || value.as_bytes()[0] != b'0',
    None => true,
};

// Request-local admission only. Construct once, consume before aliasing; no
// source mutation or reentrant dispatch occurs during target conflict checks.
struct SnapshotSourceAdmission {
    caller: usize,
    source: usize,
    end: usize,
    root: CapabilityDescriptor,
    reservation: crate::nanami_core::process::SharedMemoryReservation,
}

// Both variants describe fully checked backing for this synchronous request.
// Opaque immutable sources normally have consecutive physical pages; retain
// the original collected/newest-record path for every other ownership shape.
enum SnapshotBacking {
    Contiguous { first: usize, pages: usize },
    Pages(Vec<crate::nanami_core::process::PhysicalPageReference>),
}

impl SnapshotBacking {
    fn len(&self) -> usize {
        match self {
            Self::Contiguous { pages, .. } => *pages,
            Self::Pages(rows) => rows.len(),
        }
    }

    fn physical_page(&self, offset: usize) -> usize {
        match self {
            Self::Contiguous { first, .. } => first + offset,
            Self::Pages(rows) => rows[offset].allocation.base_page,
        }
    }
}

#[cfg(test)]
std::thread_local! {
    static BACKING_PLANS: core::cell::Cell<(usize, usize)> = const { core::cell::Cell::new((0, 0)) };
}

#[cfg(test)]
pub(super) fn take_backing_plans() -> (usize, usize) {
    BACKING_PLANS.with(|plans| plans.replace((0, 0)))
}

impl Alpha {
    pub(super) fn handle_process_private_snapshot(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(), CapabilityError> {
        // The primary ELF staging area is deliberately absent from worker
        // VMs. A snapshot carries only two words and an optional prefix.
        const WORD: usize = core::mem::size_of::<Word>();
        let mut descriptor = [0u8; 3 * WORD];
        self.copy_process_memory_into(request.identifier, request.arg3, &mut descriptor[..2 * WORD])?;
        let [source, permissions] =
            unsafe { ptr::read_unaligned(descriptor.as_ptr() as *const [Word; 2]) };
        let eager = if permissions & nanami_uapi::os::OS_PRIVATE_SNAPSHOT_DEFER != 0 {
            if !matches!(permissions & !nanami_uapi::os::OS_PRIVATE_SNAPSHOT_DEFER, 1 | 5) {
                return Err(CapabilityError::InvalidArgument);
            }
            let extra = request.arg3.checked_add(2 * WORD).ok_or(CapabilityError::InvalidArgument)?;
            self.copy_process_memory_into(request.identifier, extra, &mut descriptor[2 * WORD..])?;
            Some(unsafe { ptr::read_unaligned(descriptor.as_ptr().add(2 * WORD) as *const Word) })
        } else { None };
        self.map_private_snapshot_with_prefix(
            request.identifier,
            request.arg0,
            source,
            request.arg1,
            request.arg2,
            permissions & !nanami_uapi::os::OS_PRIVATE_SNAPSHOT_DEFER,
            None,
            eager,
        )
    }

    pub(super) fn map_process_private_snapshot(
        &mut self,
        caller: usize,
        target: usize,
        source: usize,
        base: usize,
        bytes: usize,
        permissions: usize,
    ) -> Result<(), CapabilityError> {
        self.map_process_private_snapshot_in_slots(caller, target, source, base, bytes, permissions, None)
    }

    pub(super) fn map_process_private_snapshot_in_slots(
        &mut self, caller: usize, target: usize, source: usize, base: usize, bytes: usize,
        permissions: usize, reserved_first: Option<usize>,
    ) -> Result<(), CapabilityError> {
        self.map_private_snapshot_with_prefix(caller, target, source, base, bytes, permissions,
            reserved_first, None)
    }

    pub(super) fn map_private_snapshot_with_prefix(
        &mut self, caller: usize, target: usize, source: usize, base: usize, bytes: usize,
        permissions: usize, reserved_first: Option<usize>, eager: Option<usize>,
    ) -> Result<(), CapabilityError> {
        if !cfg!(any(target_arch = "x86_64", test)) {
            return Err(CapabilityError::IllegalOperation);
        }
        if caller == 0
            || caller == target
            || source == 0
            || base == 0
            || bytes == 0
            || (source | base | bytes) & (PAGE_SIZE - 1) != 0
            || (permissions != 1 && permissions != 5)
        {
            return Err(CapabilityError::InvalidArgument);
        }
        if eager.is_some_and(|prefix| prefix == 0
            || prefix > bytes || prefix & (PAGE_SIZE - 1) != 0) {
            return Err(CapabilityError::InvalidArgument);
        }
        source
            .checked_add(bytes)
            .ok_or(CapabilityError::InvalidArgument)?;
        let end = base
            .checked_add(bytes)
            .ok_or(CapabilityError::InvalidArgument)?;
        self
            .processes
            .find_entry_by_pid(caller)
            .filter(|entry| {
                !entry.exited && !entry.resource_quarantined && !entry.capabilities_sealed
            })
            .ok_or(CapabilityError::PermissionDenied)?;
        self.processes
            .find_entry_by_pid(target)
            .filter(|entry| {
                !entry.exited
                    && !entry.resource_quarantined
                    && entry.capabilities_sealed
                    && entry.reaper_pid == caller
            })
            .ok_or(CapabilityError::PermissionDenied)?;
        // Keep source admission before target conflicts, but carry its result
        // through those read-only checks rather than scanning the source twice.
        let admitted = self.admit_private_snapshot_source(caller, source, bytes)?;
        let target_vm = self
            .processes
            .vm_space_mut(target)
            .ok_or(CapabilityError::InvalidArgument)?;
        if target_vm.has_backed_pages(base, end)
            || !self
                .processes
                .physical_pages_in_range(target, base, end)
                .is_empty()
            || self.processes.has_lazy_mapping_at_pages(target, base, end)
        {
            return Err(CapabilityError::IllegalOperation);
        }
        let backing = self.snapshot_source_backing(admitted)?;
        #[cfg(test)]
        BACKING_PLANS.with(|plans| {
            let (spans, vectors) = plans.get();
            plans.set(match &backing {
                SnapshotBacking::Contiguous { .. } => (spans + 1, vectors),
                SnapshotBacking::Pages(_) => (spans, vectors + 1),
            });
        });
        #[cfg(not(test))]
        if matches!(&backing, SnapshotBacking::Contiguous { .. })
            && option_env!("NANAMI_SNAPSHOT_SPAN_DIAG") == Some("1") {
            crate::force_info!("[snapshot.source-span] pid={} source-pid={} pages={} reference-vector=0",
                target, caller, backing.len());
        }
        let (root, space, first) = if let Some(first) = reserved_first {
            let (root, space) = self.processes.preallocated_process_frame_slots(
                target, first, backing.len(), PROCESS_FRAME_TOTAL_PAGES,
            ).ok_or(CapabilityError::IllegalOperation)?;
            (root, space, first)
        } else {
            self.reserve_private_range(target, base, backing.len(), PROCESS_FRAME_TOTAL_PAGES)?
        };
        // Pool aliases own RAM references and reserved slots, but no child
        // Frame caps. Preserve root validation without creating empty nodes.
        // A later private replacement/fork still ensures its own cap nodes.
        self.process_root_slot(root)?;
        // Do not fallback-copy after this point. Ownership/caps/PTEs may have
        // committed a prefix; ordinary private mapping release/root reap owns it.
        self.invalidate_process_copy_mappings(target)?;
        let page_count = backing.len();
        let attributes = nun::capability_call::address_space::Attribute::from_bits(permissions)
            .ok_or(CapabilityError::InvalidArgument)?;
        // Source admission already validated this complete, ordered reference
        // set. No process event can intervene in this synchronous constructor.
        // Publish conservative source sharing and independently releasable
        // target references once, before any target MAP can fail. Unmapped
        // tail ownership remains visible to ordinary range/root cleanup.
        self.processes.vm_space_mut(caller).ok_or(CapabilityError::Fatal)?
            .mark_private_range_shared(source, source + bytes);
        self.processes.register_pool_aliases(target, base, first,
            (0..page_count).map(|page| backing.physical_page(page)))?;
        let mut offset = 0;
        let mut eager_words = 0usize;
        while offset < page_count {
            let va = base + offset * PAGE_SIZE;
            let run = (page_count - offset).min(FRAME_WORD_PAGES - (va % FRAME_WORD_BYTES) / PAGE_SIZE);
            let in_tail = eager.is_some_and(|prefix| offset * PAGE_SIZE >= prefix);
            // Reuse fault locality only for complete executable words of
            // verified contiguous RAM. The next process may use a different
            // VA. Remap from the live backing with this request's rights.
            let warm = in_tail && permissions == 5 && run == FRAME_WORD_PAGES
                && EAGER_SNAPSHOT_WORDS && matches!(&backing,
                    SnapshotBacking::Contiguous { first, .. }
                        if self.processes.snapshot_word_touched(first + offset));
            let deferred = in_tail && !warm;
            let eager_word = warm || (EAGER_SNAPSHOT_WORDS && eager.is_none_or(|prefix|
                (offset + FRAME_WORD_PAGES) <= prefix / PAGE_SIZE));
            // A clipped eager prefix can end inside a word. A newly
            // retained alias must never make its deferred neighbours live.
            let eager_pages = if warm { run } else {
                run.min(eager.map_or(page_count, |prefix| prefix / PAGE_SIZE).saturating_sub(offset))
            };
            let slots = if eager_pages >= 3 {
                let start = backing.physical_page(offset);
                let mut len = 1;
                while len < eager_pages && backing.physical_page(offset + len) == start + len { len += 1; }
                map_prefix(va, len, |n| self.memory.ready_ram_slots(start, n))
            } else { None };
            if let Some((node, slot, count)) = slots {
                let mut storage = [0; FRAME_WORD_PAGES];
                let frames = &mut storage[..count];
                let start = backing.physical_page(offset);
                if self.memory.read_ready_pool_frames(start, frames).is_err() {
                    for (i, frame) in frames.iter_mut().enumerate() {
                        *frame = self.memory.physical_frame_descriptor_from_index(start + i)
                            .ok_or(CapabilityError::PermissionDenied)?;
                    }
                }
                let vm = self.processes.vm_space_mut(target).ok_or(CapabilityError::Fatal)?;
                if !vm.page_tables_ready(va) { self.memory.ensure_page_tables(space, va, vm)?; }
                let dense = eager_word && count == FRAME_WORD_PAGES;
                if dense {
                    vm.record_pending_small_frame_run(va, &storage).map_err(|_| CapabilityError::Fatal)?;
                    vm.record_frame(va, storage[0]).map_err(|_| CapabilityError::Fatal)?;
                }
                let ack = arch::address_space::map_range(space, va, attributes, node, slot, count);
                let result = RangeFailure::check_count(ack, count);
                let attempted = result.as_ref().err().map_or(count, |failure| failure.attempted);
                if dense {
                    for i in attempted..count { vm.forget_frame(va + i * PAGE_SIZE); }
                    eager_words += 1;
                } else {
                    for (i, &frame) in storage[..attempted].iter().enumerate() {
                        vm.record_frame(va + i * PAGE_SIZE, frame).map_err(|_| CapabilityError::Fatal)?;
                    }
                }
                vm.mark_private_range_shared(va, va + attempted * PAGE_SIZE);
                if attempted == FRAME_WORD_PAGES {
                    vm.set_permission_words(va, va + FRAME_WORD_BYTES, permissions);
                } else {
                    for i in 0..attempted { vm.set_permissions(va + i * PAGE_SIZE, permissions); }
                }
                if let Err(failure) = result {
                    for i in failure.confirmed..attempted { vm.mark_mapping_uncertain(va + i * PAGE_SIZE); }
                    return Err(failure.error);
                }
                offset += count;
                continue;
            }
            if deferred && run >= 16 {
                let mut storage = [0; FRAME_WORD_PAGES];
                let frames = &mut storage[..run];
                // The contiguous plan already checked every source reference.
                // Resolve Ready conversion ranges once per word, retaining the
                // scalar path for fragmented backing or an unavailable range.
                // Nothing is published until the complete word is collected.
                let collected = match &backing {
                    SnapshotBacking::Contiguous { first, .. } => self.memory
                        .read_ready_pool_frames(first + offset, frames).is_ok(),
                    SnapshotBacking::Pages(_) => false,
                };
                if !collected {
                    for (index, frame) in frames.iter_mut().enumerate() {
                        *frame = self.memory.physical_frame_descriptor_from_index(backing.physical_page(offset + index))
                            .ok_or(CapabilityError::PermissionDenied)?;
                    }
                }
                let vm = self.processes.vm_space_mut(target).ok_or(CapabilityError::Fatal)?;
                vm.record_deferred_frame_run(va, frames, true, permissions)
                    .map_err(|_| CapabilityError::Fatal)?;
                offset += run;
                continue;
            }
            let frame = self.memory.physical_frame_descriptor_from_index(backing.physical_page(offset))
                .ok_or(CapabilityError::PermissionDenied)?;
            let vm = self
                .processes
                .vm_space_mut(target)
                .ok_or(CapabilityError::Fatal)?;
            vm.mark_private_page_shared(va, true);
            if deferred { vm.mark_mapping_deferred(va); }
            if !deferred && !vm.page_tables_ready(va) {
                self.memory.ensure_page_tables(space, va, vm)?;
            }
            if offset == 0 || (va >> 12) & 63 == 0 { vm.prepare_frame_word(va, page_count - offset); }
            // Record before MAP, including a possible post-install failure.
            vm.record_frame(va, frame)
                .map_err(|_| CapabilityError::Fatal)?;
            vm.set_permissions(va, permissions);
            offset += 1;
            if deferred { continue; }
            if let Err(error) = arch::address_space::map(space, frame, va, attributes) {
                vm.mark_mapping_uncertain(va);
                return Err(error);
            }
        }
        #[cfg(not(test))]
        if eager_words != 0 && option_env!("NANAMI_EAGER_SNAPSHOT_DIAG") == Some("1") {
            crate::force_info!("[snapshot.eager-words] pid={} pages={} words={} rights={}",
                target, page_count, eager_words, permissions);
        }
        let _ = eager_words;
        Ok(())
    }

    /// Preflight the common intact R/RX alias without a heap allocation.
    /// No owner or mapping can change during this Alpha dispatch. Decline
    /// before any kernel call on holes, fragmented backing or duplicates.
    fn snapshot_word_slots(&self, pid: usize, base: usize, first: usize, count: usize)
        -> Option<(Word, CapabilityDescriptor, usize)>
    {
        if !(3..=FRAME_WORD_PAGES).contains(&count) { return None; }
        let end = base.checked_add(count * PAGE_SIZE)?;
        if base / FRAME_WORD_BYTES != (end - 1) / FRAME_WORD_BYTES { return None; }
        let vm = self.processes.vm_space(pid)?;
        let rights = vm.deferred_snapshot_permissions(base, end)?;
        let (node, slot) = self.memory.ready_ram_slots(first, count)?;
        let mut seen = 0u64;
        for reference in self.processes.private_page_reference_walk(pid, base, end) {
            let page = reference.allocation;
            let offset = page.base_va.checked_sub(base)?;
            if offset >= FRAME_WORD_BYTES || offset % PAGE_SIZE != 0 { return None; }
            let index = offset / PAGE_SIZE;
            let bit = 1u64 << index;
            if seen & bit != 0 || page.page_count != 1 || page.owns_frame_cap
                || page.base_page != first + index
                || self.processes.physical_reference_count(page) == 0
            {
                return None;
            }
            seen |= bit;
        }
        if seen.count_ones() as usize != count { return None; }
        let mut storage = [0; FRAME_WORD_PAGES];
        let frames = &mut storage[..count];
        self.memory.read_ready_pool_frames(first, frames).ok()?;
        let mut expected = frames.iter();
        let mut matched = true;
        if !vm.visit_aligned_frame_run(base, end, |frame| {
            matched &= expected.next() == Some(&frame);
        }) || !matched || expected.next().is_some() { return None; }
        Some((rights, node, slot))
    }

    /// The fork path has retained every alias, verified that the PFNs
    /// are consecutive, and recorded a full deferred word at this VA.
    /// Require a repeated fault on the same live PFN to limit the work
    /// charged to forks that won't read the parent's cold mappings.
    pub(super) fn prefetch_fork_word(
        &mut self, pid: usize, space: CapabilityDescriptor, base: usize, rights: Word, first: usize,
    ) -> Result<bool, CapabilityError> {
        if !EAGER_SNAPSHOT_WORDS || !matches!(rights, 1 | 5)
            || !self.processes.snapshot_word_repeated(first)
        {
            return Ok(false);
        }
        let Some((node, slot)) = self.memory.ready_ram_slots(first, FRAME_WORD_PAGES) else {
            return Ok(false);
        };
        self.populate_snapshot_word(pid, space, base, FRAME_WORD_PAGES, (rights, node, slot))?;
        Ok(true)
    }

    fn populate_snapshot_word(&mut self, pid: usize, space: CapabilityDescriptor,
        base: usize, count: usize, (rights, node, slot): (Word, CapabilityDescriptor, usize),
    ) -> Result<(), CapabilityError> {
        let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::Fatal)?;
        // A 64-page aligned word is contained in one leaf table.
        if !vm.page_tables_ready(base) { self.memory.ensure_page_tables(space, base, vm)?; }
        let attr = nun::capability_call::address_space::Attribute::from_bits(rights)
            .ok_or(CapabilityError::Fatal)?;
        let Err(RangeFailure { error, confirmed, attempted }) =
            RangeFailure::check_count(arch::address_space::map_range(
                space, base, attr, node, slot, count), count) else {
            if count == FRAME_WORD_PAGES {
                vm.complete_deferred_word(base);
            } else {
                for i in 0..count { vm.complete_deferred_mapping(base + i * PAGE_SIZE); }
            }
            return Ok(());
        };
        for index in 0..attempted {
            let va = base + index * PAGE_SIZE;
            if index < confirmed { vm.complete_deferred_mapping(va); }
            else { vm.mark_mapping_uncertain(va); }
        }
        Err(error)
    }

    /// No backing or logical rights change. Cluster only initialized snapshot
    /// pages already owned by this current VM; never map PROT_NONE or uncertain
    /// leaves, and make a possibly published MAP visible to ordinary cleanup.
    pub(super) fn handle_populate_snapshot(&mut self, request: OsRequestEvent)
        -> Result<usize, CapabilityError> {
        let pid = request.arg0;
        let page = request.arg1;
        let required = request.arg2;
        if pid == 0 && page == 0 && required == 0 && request.arg3 == nanami_uapi::os::OS_SNAPSHOT_WINDOW {
            self.processes.authorize_memory_inspection(request.identifier, request.identifier, false)?;
            return Ok(nanami_uapi::os::OS_SNAPSHOT_WINDOW);
        }
        if page == 0 || page & (PAGE_SIZE - 1) != 0 || !matches!(required, 1 | 2 | 4)
        { return Err(CapabilityError::InvalidArgument); }
        let bounds = if request.arg3 == 0 { None } else {
            Some(nanami_uapi::os::snapshot_window_bounds(page, request.arg3)
                .ok_or(CapabilityError::InvalidArgument)?)
        };
        self.processes.find_entry_by_pid(pid).filter(|entry| entry.capabilities_sealed
            && entry.reaper_pid == request.identifier && request.identifier != 0
            && request.identifier != pid && !entry.exited && !entry.resource_quarantined)
            .ok_or(CapabilityError::PermissionDenied)?;
        let context = self.processes.memory_context(pid).ok_or(CapabilityError::InvalidArgument)?;
        let vm = self.processes.vm_space(pid).ok_or(CapabilityError::InvalidArgument)?;
        if !vm.snapshot_page_managed(page) || vm.mapping_is_uncertain(page)
            || vm.permissions(page) & required == 0 { return Ok(0); }
        let frame = vm.find_frame(page).ok_or(CapabilityError::PermissionDenied)?;
        let allocation = self.processes.find_active_physical_allocation_reference(pid, page, 1)
            .ok_or(CapabilityError::PermissionDenied)?;
        let expected = if allocation.owns_frame_cap {
            Some(process_frame_descriptor(context.root_node, allocation.start_slot))
        } else { self.memory.physical_frame_descriptor_from_index(allocation.base_page) };
        if self.processes.physical_reference_count(allocation) == 0 || expected != Some(frame) {
            return Err(CapabilityError::PermissionDenied);
        }
        if !vm.mapping_deferred(page) {
            return Ok(usize::from(vm.frame_may_be_present(page)
                && vm.hardware_permissions(page) & required != 0));
        }
        // Populate one 256 KiB word-aligned window. Large DSO reservations
        // contain metadata and data the current execution may never touch.
        // Fault dumps now default OFF; avoid registering an entire 2 MiB on
        // each first access. The wide opt-out retains the previous window.
        const CLUSTER: usize = SNAPSHOT_POPULATE_PAGES * PAGE_SIZE;
        let (base, end) = if let Some(bounds) = bounds { bounds } else {
            let base = page & !(CLUSTER - 1);
            (base, base.checked_add(CLUSTER).ok_or(CapabilityError::InvalidArgument)?)
        };
        let count = (end - base) / PAGE_SIZE;
        if count <= FRAME_WORD_PAGES && !allocation.owns_frame_cap
            && required != 2 && vm.private_page_shared(page)
        {
            let first = allocation.base_page.checked_sub((page - base) / PAGE_SIZE);
            if let Some(slots) = first.and_then(|first| self.snapshot_word_slots(pid, base, first, count)) {
                self.populate_snapshot_word(pid, context.address_space, base, count, slots)?;
                self.processes.note_snapshot_fault(allocation.base_page);
                #[cfg(not(test))]
                if option_env!("NANAMI_SNAPSHOT_POPULATE_DIAG") == Some("1") {
                    crate::force_info!("[snapshot.populate] pid={} page={:#x} mapped={} range=1",
                        pid, page, count);
                }
                return Ok(1);
            }
        }
        // No Alpha event can mutate ownership during this synchronous walk.
        // Collect bounded one-page records once instead of restarting the
        // owner's chain for every leaf. Allocation failure or duplicate VAs
        // retain point lookup's original newest-record semantics below.
        // Refcounts, pool Frames and VM rights are still checked at each MAP.
        let allocations = self.processes.try_physical_pages_in_range(pid, base, end, SNAPSHOT_POPULATE_PAGES);
        let mut allocation_index = 0;
        #[cfg(not(test))]
        let mut populated = 0;
        let mut next = base;
        for va in (base..end).step_by(PAGE_SIZE) {
            if va < next { continue; }
            let vm = self.processes.vm_space(pid).ok_or(CapabilityError::InvalidArgument)?;
            if !vm.mapping_deferred(va) || vm.mapping_is_uncertain(va) || vm.permissions(va) == 0 {
                continue;
            }
            let frame = vm.find_frame(va).ok_or(CapabilityError::Fatal)?;
            let permissions = vm.permissions(va);
            let allocation = if let Some(rows) = &allocations {
                while allocation_index < rows.len() && rows[allocation_index].base_va < va {
                    allocation_index += 1;
                }
                rows.get(allocation_index).filter(|row| row.base_va == va).copied()
            } else {
                self.processes.find_active_physical_allocation_reference(pid, va, 1)
            }
                .filter(|allocation| !allocation.owns_frame_cap)
                .ok_or(CapabilityError::PermissionDenied)?;
            if self.processes.physical_reference_count(allocation) == 0
                || self.memory.physical_frame_descriptor_from_index(allocation.base_page) != Some(frame) {
                return Err(CapabilityError::PermissionDenied);
            }
            let hardware = if vm.private_page_cow_write(va) { permissions & !2 } else { permissions };
            if let Some(rows) = &allocations {
                // A hole, a COW boundary or a permission change splits only
                // this run. Revalidate all neighbouring references and PTEs.
                let first = allocation.base_page;
                let mut len = 1;
                for &row in rows[allocation_index + 1..].iter().take(FRAME_WORD_PAGES - 1) {
                    let addr = va + len * PAGE_SIZE;
                    if addr / FRAME_WORD_BYTES != va / FRAME_WORD_BYTES
                        || row.base_va != addr || row.owns_frame_cap || row.base_page != first + len
                        || !vm.mapping_deferred(addr) || vm.mapping_is_uncertain(addr)
                        || vm.permissions(addr) != permissions
                        || vm.private_page_cow_write(addr) != vm.private_page_cow_write(va)
                        || self.processes.physical_reference_count(row) == 0
                        || vm.find_frame(addr).is_none()
                        || vm.find_frame(addr) != self.memory.physical_frame_descriptor_from_index(row.base_page)
                    { break; }
                    len += 1;
                }
                if let Some((node, slot, count)) = map_prefix(va, len, |n| self.memory.ready_ram_slots(first, n)) {
                    self.populate_snapshot_word(pid, context.address_space, va, count, (hardware, node, slot))?;
                    next = va + count * PAGE_SIZE;
                    #[cfg(not(test))]
                    { populated += count; }
                    continue;
                }
            }
            let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::Fatal)?;
            if !vm.page_tables_ready(va) { self.memory.ensure_page_tables(context.address_space, va, vm)?; }
            let attributes = nun::capability_call::address_space::Attribute::from_bits(hardware)
                .ok_or(CapabilityError::Fatal)?;
            if let Err(error) = arch::address_space::map(context.address_space, frame, va, attributes) {
                vm.mark_mapping_uncertain(va);
                return Err(error);
            }
            vm.complete_deferred_mapping(va);
            #[cfg(not(test))]
            { populated += 1; }
        }
        // Record only the triggering page, after successful population.
        // Neighbouring pages may never be accessed.
        if !allocation.owns_frame_cap && required != 2 {
            self.processes.note_snapshot_fault(allocation.base_page);
        }
        #[cfg(not(test))]
        if option_env!("NANAMI_SNAPSHOT_POPULATE_DIAG") == Some("1") {
            crate::force_info!("[snapshot.populate] pid={} page={:#x} mapped={} indexed={} cluster={}",
                pid, page, populated, usize::from(allocations.is_some()), SNAPSHOT_POPULATE_PAGES);
        }
        Ok(1)
    }

    /// Source-only preflight may canonicalize ownership records, but creates
    /// no aliases. Exec may choose its copy path if this rejects the buffer,
    /// before any target snapshot mapping starts. Revalidate at each commit.
    pub(super) fn prepare_private_snapshot_source(
        &mut self, caller: usize, source: usize, bytes: usize,
    ) -> Result<(CapabilityDescriptor, Vec<crate::nanami_core::process::PhysicalPageReference>), CapabilityError> {
        let admitted = self.admit_private_snapshot_source(caller, source, bytes)?;
        self.canonical_private_snapshot_source(admitted)
    }

    /// Admission-only entrypoints discard ownership handles. Canonicalization
    /// normally inserts pages in ascending VA order, yielding a dense reverse
    /// walk. Validate that shape and every page without allocating a snapshot.
    /// Any other shape retains the stable-sort/newest-duplicate semantics below.
    pub(super) fn check_private_snapshot_source(
        &mut self, caller: usize, source: usize, bytes: usize,
    ) -> Result<(), CapabilityError> {
        let admitted = self.admit_private_snapshot_source(caller, source, bytes)?;
        self.processes.canonicalize_shared_memory(caller, admitted.reservation)?;
        let mut next = admitted.end;
        let mut valid = true;
        let mut dense = true;
        // Metadata stays immutably borrowed throughout this walk. Resolve the
        // current owner VM once, but validate each page's live Frame/sharing.
        let mut frames = self.processes.vm_space(caller).map(|vm| vm.snapshot_page_cursor());
        for reference in self.processes.private_page_reference_walk(caller, source, admitted.end) {
            let Some(expected) = next.checked_sub(PAGE_SIZE).filter(|va| *va >= source) else {
                dense = false;
                break;
            };
            if reference.allocation.base_va != expected {
                dense = false;
                break;
            }
            next = expected;
            valid &= self.snapshot_page_valid(&admitted, reference.allocation, frames.as_mut());
        }
        if dense && next == source {
            return if valid { Ok(()) } else { Err(CapabilityError::PermissionDenied) };
        }
        self.validated_snapshot_references(admitted).map(|_| ())
    }

    fn admit_private_snapshot_source(
        &mut self, caller: usize, source: usize, bytes: usize,
    ) -> Result<SnapshotSourceAdmission, CapabilityError> {
        if caller == 0 || source == 0 || bytes == 0 || (source | bytes) & (PAGE_SIZE - 1) != 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        let source_end = source.checked_add(bytes).ok_or(CapabilityError::InvalidArgument)?;
        let owner = self.processes.find_entry_by_pid(caller)
            .filter(|entry| !entry.exited && !entry.resource_quarantined && !entry.capabilities_sealed)
            .ok_or(CapabilityError::PermissionDenied)?;
        let source_root = self.processes.memory_entry(owner.pid)
            .ok_or(CapabilityError::InvalidArgument)?.root_node;
        let reservation = self.processes.shared_memory_containing_range(caller, source, bytes)
            .ok_or(CapabilityError::PermissionDenied)?;
        let reservation_end = reservation.base_va + reservation.page_count * PAGE_SIZE;
        // Whole-reservation immutability and exact canonical RAM ownership are
        // the same requirements used by the public private-snapshot operation.
        let vm = self.processes.vm_space_mut(caller).ok_or(CapabilityError::InvalidArgument)?;
        let readonly = if reservation.immutable_source() {
            // Source objects cannot gain WRITE or writable aliases. A native
            // R view is optional; absent leaves are valid initialized backing.
            vm.immutable_source_backed_range(reservation.base_va, reservation_end)
        } else { vm.readonly_backed_range(reservation.base_va, reservation_end) };
        if !readonly { return Err(CapabilityError::PermissionDenied); }
        Ok(SnapshotSourceAdmission { caller, source, end: source_end, root: source_root, reservation })
    }

    fn canonical_private_snapshot_source(
        &mut self, admitted: SnapshotSourceAdmission,
    ) -> Result<(CapabilityDescriptor, Vec<crate::nanami_core::process::PhysicalPageReference>), CapabilityError> {
        self.processes.canonicalize_shared_memory(admitted.caller, admitted.reservation)?;
        self.validated_snapshot_references(admitted)
    }

    fn snapshot_source_backing(
        &mut self, admitted: SnapshotSourceAdmission,
    ) -> Result<SnapshotBacking, CapabilityError> {
        self.processes.canonicalize_shared_memory(admitted.caller, admitted.reservation)?;
        if admitted.reservation.immutable_source() {
            if let Some(first) = self.contiguous_snapshot_source(&admitted)? {
                return Ok(SnapshotBacking::Contiguous {
                    first, pages: (admitted.end - admitted.source) / PAGE_SIZE,
                });
            }
        }
        self.validated_snapshot_references(admitted)
            .map(|(_, references)| SnapshotBacking::Pages(references))
    }

    fn contiguous_snapshot_source(
        &self, admitted: &SnapshotSourceAdmission,
    ) -> Result<Option<usize>, CapabilityError> {
        let mut next = admitted.end;
        let mut first = None;
        let mut valid = true;
        let mut frames = self.processes.vm_space(admitted.caller).map(|vm| vm.snapshot_page_cursor());
        for reference in self.processes.private_page_reference_walk(admitted.caller, admitted.source, admitted.end) {
            let Some(va) = next.checked_sub(PAGE_SIZE).filter(|va| *va >= admitted.source) else {
                return Ok(None);
            };
            let page = reference.allocation;
            if page.base_va != va || page.owns_frame_cap { return Ok(None); }
            let offset = (va - admitted.source) / PAGE_SIZE;
            let Some(base) = page.base_page.checked_sub(offset) else { return Ok(None); };
            if first.is_some_and(|first| first != base) { return Ok(None); }
            first = Some(base);
            next = va;
            // Preserve every live Frame/slot/refcount check. Do not reject an
            // invalid older duplicate before the complete dense-shape proof:
            // the fallback's stable newest-record selection must still apply.
            valid &= self.snapshot_page_valid(admitted, page, frames.as_mut());
        }
        if next != admitted.source { return Ok(None); }
        if !valid { return Err(CapabilityError::PermissionDenied); }
        #[cfg(not(test))]
        if option_env!("NANAMI_SNAPSHOT_SPAN_DIAG") == Some("1") {
            if let Some(frames) = frames {
                let (words, dense, sparse) = frames.diagnostics();
                crate::force_info!("[snapshot.vm-source] source-pid={} pages={} words={} dense={} sparse-pages={}",
                    admitted.caller, (admitted.end - admitted.source) / PAGE_SIZE, words, dense, sparse);
            }
        }
        Ok(first)
    }

    #[cfg(test)]
    pub(super) fn test_snapshot_backing(
        &mut self, caller: usize, source: usize, bytes: usize,
    ) -> Result<(bool, usize), CapabilityError> {
        let admitted = self.admit_private_snapshot_source(caller, source, bytes)?;
        let backing = self.snapshot_source_backing(admitted)?;
        Ok((matches!(&backing, SnapshotBacking::Contiguous { .. }), backing.len()))
    }

    fn validated_snapshot_references(
        &self, admitted: SnapshotSourceAdmission,
    ) -> Result<(CapabilityDescriptor, Vec<crate::nanami_core::process::PhysicalPageReference>), CapabilityError> {
        let SnapshotSourceAdmission { caller, source, end: source_end, root: source_root, .. } = admitted;
        let references = self.processes.private_page_references_reserved(caller, source, source_end);
        if references.len() != (source_end - source) / PAGE_SIZE { return Err(CapabilityError::PermissionDenied); }
        let mut frames = self.processes.vm_space(caller).map(|vm| vm.snapshot_page_cursor());
        for (offset, reference) in references.iter().enumerate() {
            let page = reference.allocation;
            let va = source + offset * PAGE_SIZE;
            if page.base_va != va || !self.snapshot_page_valid(&admitted, page, frames.as_mut()) {
                return Err(CapabilityError::PermissionDenied);
            }
        }
        Ok((source_root, references))
    }

    fn snapshot_page_valid(
        &self, admitted: &SnapshotSourceAdmission,
        page: crate::nanami_core::process::ProcessPhysicalAllocation,
        frames: Option<&mut crate::nanami_core::vm_space::SnapshotPageCursor<'_>>,
    ) -> bool {
        let slot = admitted.reservation.start_slot + (page.base_va - admitted.reservation.base_va) / PAGE_SIZE;
        let count = self.processes.physical_reference_count(page);
        let Some(pool) = self.memory.physical_frame_descriptor_from_index(page.base_page) else { return false; };
        let child = process_frame_descriptor(admitted.root, slot);
        let Some(frames) = frames else { return false; };
        page.start_slot == slot && frames.page_matches(page.base_va, pool, child, count)
    }
}
