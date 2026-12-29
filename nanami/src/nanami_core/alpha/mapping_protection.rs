use super::*;
use crate::nanami_core::vm_space::FRAME_WORD_BYTES;

/// Request-local rollback data, not a capability or persistent mapping key.
/// Page VAs have twelve zero low bits. Store only the two boolean flags there;
/// Frame descriptors and old rights retain their full, unchanged usize width.
#[derive(Clone, Copy)]
struct ProtectionPage {
    address_flags: Word,
    frame: CapabilityDescriptor,
    old: Word,
}

impl ProtectionPage {
    const EMPTY: Self = Self { address_flags: 0, frame: 0, old: 0 };

    fn new(va: Word, frame: Option<CapabilityDescriptor>, old: Word, deferred: bool) -> Self {
        assert_eq!(va & (PAGE_SIZE - 1), 0);
        Self { address_flags: va | Word::from(frame.is_some()) | (Word::from(deferred) << 1),
            frame: frame.unwrap_or(0), old }
    }

    fn fields(self) -> (Word, Option<CapabilityDescriptor>, Word, bool) {
        (self.address_flags & !3, (self.address_flags & 1 != 0).then_some(self.frame),
            self.old, self.address_flags & 2 != 0)
    }
}

pub(super) struct LargeProtection {
    pub(super) range: core::ops::Range<usize>,
    pub(super) first: usize,
    pub(super) permissions: usize,
}

const INLINE_PAGES: usize = 4;

/// Request-local rollback records. Small permission changes need no heap;
/// larger ranges keep the original Vec growth/reservation and visit order.
enum ProtectionSnapshot {
    Inline { rows: [ProtectionPage; INLINE_PAGES], len: usize },
    Heap(Vec<ProtectionPage>),
}

impl ProtectionSnapshot {
    fn new(pages: usize) -> Self {
        if pages <= INLINE_PAGES { Self::Inline { rows: [ProtectionPage::EMPTY; INLINE_PAGES], len: 0 } }
        else { Self::Heap(Vec::new()) }
    }

    fn push(&mut self, page: ProtectionPage) {
        match self {
            Self::Inline { rows, len } => { rows[*len] = page; *len += 1; }
            Self::Heap(rows) => rows.push(page),
        }
    }

    fn reserve_exact(&mut self, count: usize) -> Result<(), CapabilityError> {
        // Inline requests use point lookups and have room for every page.
        match self {
            Self::Inline { .. } => unreachable!(),
            Self::Heap(rows) => rows.try_reserve_exact(count).map_err(|_| CapabilityError::Fatal),
        }
    }
}

impl core::ops::Deref for ProtectionSnapshot {
    type Target = [ProtectionPage];
    fn deref(&self) -> &[ProtectionPage] {
        match self {
            Self::Inline { rows, len } => &rows[..*len],
            Self::Heap(rows) => rows,
        }
    }
}

#[cfg(test)]
static PROTECTION_PAGE_VISITS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
pub(super) fn take_protection_page_visits() -> usize {
    PROTECTION_PAGE_VISITS.swap(0, core::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
static PROTECTION_VM_RESOLUTIONS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
pub(super) fn take_protection_vm_resolutions() -> usize {
    PROTECTION_VM_RESOLUTIONS.swap(0, core::sync::atomic::Ordering::Relaxed)
}

impl Alpha {
    pub(super) fn handle_mapping_protect_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(), CapabilityError> {
        let pid = request.arg0;
        let base = request.arg1;
        let bytes = request.arg2;
        let sparse = request.arg3 & nanami_uapi::os::OS_MAPPING_PROTECT_BACKED_ONLY != 0;
        let permissions = request.arg3 & !nanami_uapi::os::OS_MAPPING_PROTECT_BACKED_ONLY;
        if request.identifier == 0
            || pid == 0
            || base & (PAGE_SIZE - 1) != 0
            || bytes == 0
            || permissions & !7 != 0
        {
            return Err(CapabilityError::InvalidArgument);
        }
        let entry = self
            .processes
            .find_entry_by_pid(pid)
            .filter(|entry| !entry.exited)
            .ok_or(CapabilityError::InvalidArgument)?;
        if request.identifier != pid && entry.reaper_pid != request.identifier {
            return Err(CapabilityError::PermissionDenied);
        }
        let supervised = entry.capabilities_sealed && request.identifier != pid;
        if sparse && !supervised { return Err(CapabilityError::PermissionDenied); }
        let entry = self
            .processes
            .memory_context(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        let end = base
            .checked_add(bytes)
            .and_then(|end| end.checked_add(PAGE_SIZE - 1))
            .ok_or(CapabilityError::InvalidArgument)?
            & !(PAGE_SIZE - 1);
        let source_backing = self.processes.immutable_source_overlapping_range(pid, base, end - base);
        if self.processes.vm_space(pid).is_some_and(|vm|
            !vm.device_permissions_allowed(base, end, permissions)) {
            return Err(CapabilityError::PermissionDenied);
        }
        if permissions & !3 != 0 && self.processes.dma_loan_overlaps(pid, base, end) {
            return Err(CapabilityError::PermissionDenied);
        }
        if source_backing && permissions & !1 != 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        // A sealed task's existing snapshot-fault path can populate confirmed
        // absent, initialized backing with its current logical rights. Keep
        // the first 256 KiB eager, but do not materialize the rest of a large
        // readonly edit just to change its metadata. Native immutable sources,
        // single-page demand requests and WRITE upgrades retain eager mapping.
        let keep_deferred = supervised && !source_backing && end - base >= 128 * PAGE_SIZE
            && option_env!("NANAMI_EAGER_SNAPSHOT_PROTECTION") != Some("1");
        let unchanged = self.processes.vm_space_mut(pid).is_some_and(|vm| {
            // A single uncertain PTE needs removal and shootdown acknowledgement
            // even when its current logical permissions already match.
            if end - base == PAGE_SIZE && vm.mapping_is_uncertain(base) { return false; }
            if permissions != 0 && vm.has_deferred_mappings(base, end) { return false; }
            if permissions == 0 {
                // A backed zero-rights range is a subset of this proof. On
                // failure it cannot succeed by checking backing as well.
                vm.confirmed_zero_permissions(base, end)
            } else {
                (permissions & 2 == 0 || !vm.private_range_shared(base, end))
                    && vm.backed_range_with_permissions(base, end, permissions)
            }
        });
        if unchanged {
            // Preserve copy-window cleanup and its failure even when no user
            // PTE changes. Unbacked zero-rights pages also need no transition.
            // Avoid the rollback Vec and repeated page lookups.
            self.invalidate_process_copy_mappings(pid)?;
            return Ok(());
        }
        let large = self.prepare_large_protection(pid, base, end, permissions)?;
        // A loader changes an initial R reservation to R/RX in segments.
        // Keep the eager prefix and partial words in the rollback log. Fully
        // deferred words need no PTE operation: their logical rights can be
        // committed together after the last fallible operation. No other
        // Alpha request can change this backing during the transaction.
        let mut bulk = end..end;
        let mut old_bulk_rights = 0;
        if keep_deferred && !sparse && large.is_empty() && matches!(permissions, 1 | 4 | 5) {
            let start = (base + FRAME_WORD_BYTES).next_multiple_of(FRAME_WORD_BYTES);
            let limit = end & !(FRAME_WORD_BYTES - 1);
            if let Some(old) = self.processes.vm_space(pid)
                .and_then(|vm| vm.deferred_snapshot_permissions(start, limit))
            {
                bulk = start..limit;
                old_bulk_rights = old;
            }
        }
        let ordinary = || {
            core::iter::once(base)
                .chain(large.iter().map(|leaf| leaf.range.end))
                .zip(large.iter().map(|leaf| leaf.range.start).chain(core::iter::once(bulk.start)))
                .filter_map(|(start, end)| (start < end).then_some(start..end))
                .chain((bulk.end < end).then_some(bulk.end..end))
        };
        let ordinary_pages = ordinary().map(|range| (range.end - range.start) / PAGE_SIZE).sum();
        let mut pages = ProtectionSnapshot::new(ordinary_pages);
        // Large fully backed ranges need no materialization. Keep one stable
        // metadata borrow for the ordered rollback snapshot, rather than
        // finding the VM, Frame and permissions again for every page.
        // A sparse edit can be entirely empty even in a short range.
        // Once it exceeds inline capacity, count the resident pages
        // in bulk instead of resolving the VM again for every hole.
        let snapshot = if ordinary_pages >= 16 || (sparse && ordinary_pages > INLINE_PAGES) {
            let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::InvalidArgument)?;
            if !sparse && ordinary().any(|range| !vm.fully_backed_aligned_range(range.start, range.end)) {
                false
            } else {
                // Reservations can span hundreds of GiB. Size rollback storage
                // by resident backing, never by the virtual length of holes.
                let mut count = ordinary_pages;
                if sparse {
                    count = 0;
                    for range in ordinary() {
                        count += vm.count_backed_aligned_pages(range.start, range.end);
                    }
                }
                pages.reserve_exact(count)?;
                for range in ordinary() {
                    vm.visit_backed_metadata(range.start, range.end, |va, frame, rights, uncertain| {
                        // Point-wise protection ignores non-page-aligned keys.
                        if va & (PAGE_SIZE - 1) == 0 {
                            pages.push(ProtectionPage::new(va, Some(frame),
                                if uncertain { 0 } else { rights }, vm.mapping_deferred(va)));
                        }
                    });
                }
                true
            }
        } else { false };
        if !snapshot {
            for va in ordinary().flat_map(|range| range.step_by(PAGE_SIZE)) {
                #[cfg(test)]
                PROTECTION_PAGE_VISITS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                let frame = self
                    .processes
                    .vm_space_mut(pid)
                    .and_then(|vm| vm.find_frame(va));
                let frame = if let Some(frame) = frame {
                    frame
                } else if permissions == 0 || sparse {
                    // A never-populated PROT_NONE reservation has no backing yet.
                    continue;
                } else if let Some((index, _, _)) = self.processes.find_lazy_mapping_plan(pid, va) {
                    if matches!(self.processes.lazy_mapping_kind(index),
                        Some(crate::nanami_core::process::ProcessLazyMappingKind::Zero))
                    {
                        if end - base > PAGE_SIZE && self.processes.vm_space_mut(pid).is_some_and(|vm|
                            !vm.mapping_is_uncertain(va) && !vm.private_page_shared(va))
                        {
                            // Range protection need not populate untouched zero
                            // reservations. Record their rights in the same rollback
                            // transaction as backed pages. Single-page demand-fault
                            // requests still run the initialized constructor below.
                            let old = self.processes.vm_space_mut(pid)
                                .ok_or(CapabilityError::InvalidArgument)?.permissions(va);
                            pages.push(ProtectionPage::new(va, None, old, false));
                            continue;
                        }
                        // Demand stack faults may have live VM peers. The private
                        // constructor fills zeroes before publishing final rights,
                        // and accounts for failed/uncertain construction itself.
                        // Do not publish an uninitialized lazy page, even briefly.
                        let reserved = self.processes.take_fresh_stack_frame_slot(pid, va, PROCESS_FRAME_TOTAL_PAGES);
                        self.map_process_initialized_pages_with_stack_slot(pid, Some(va), 1, None, permissions, reserved)?;
                        self.processes.vm_space_mut(pid)
                            .and_then(|vm| vm.find_frame(va)).ok_or(CapabilityError::Fatal)?
                    } else {
                        self.process_frame_for_page(pid, va)?
                    }
                } else {
                    self.map_process_heap_pages_at(pid, va, 1)?;
                    let frame = self
                        .processes
                        .vm_space_mut(pid)
                        .and_then(|vm| vm.find_frame(va))
                        .ok_or(CapabilityError::Fatal)?;
                    // Materializing a reservation must not grant access if a later
                    // allocation or protection update fails.
                    self.protect_process_page(pid, entry.address_space, va, frame, 0)?;
                    frame
                };
                let old = self
                    .processes
                    .vm_space_mut(pid)
                    .ok_or(CapabilityError::InvalidArgument)?
                    .permissions(va);
                let deferred = self.processes.vm_space(pid).is_some_and(|vm| vm.mapping_deferred(va));
                pages.push(ProtectionPage::new(va, Some(frame), old, deferred));
            }
        }
        self.invalidate_process_copy_mappings(pid)?;
        // The empty preflight previously completed without resolving a VM.
        if pages.is_empty() && large.is_empty() { return Ok(()); }
        #[cfg(test)]
        PROTECTION_VM_RESOLUTIONS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        // Kernel MAP/UNMAP calls cannot dispatch another Alpha process event.
        // Keep this current VM borrow for both forward updates and rollback.
        let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::InvalidArgument)?;
        #[cfg(not(test))]
        let mut confirmed_deferred_pages = 0usize;
        #[cfg(not(test))]
        let mut kept_deferred_pages = 0usize;
        let mut next = 0;
        for (index, &page) in pages.iter().enumerate() {
            if index < next { continue; }
            let (va, frame, old, deferred) = page.fields();
            let Some(frame) = frame else {
                vm.set_permissions(va, permissions);
                continue;
            };
            // Immutable sources were created without native PTEs or tables.
            // Only a later explicit R mapping pays for these native mappings.
            // This request's snapshot already proved an absent PTE and current
            // nonzero logical rights (uncertain mappings were recorded as0).
            // No Alpha event can intervene. Table creation leaves those facts
            // unchanged; map directly without repeating the point queries.
            let confirmed_deferred = deferred && old != 0 && permissions != 0 && permissions & 2 == 0;
            if confirmed_deferred && keep_deferred && va - base >= FRAME_WORD_BYTES {
                vm.set_permissions(va, permissions);
                #[cfg(not(test))]
                { kept_deferred_pages += 1; }
                continue;
            }
            // The rollback snapshot contains the exact live descriptors.
            // Avoid any owner-list scan or temporary frame allocation.
            if permissions != 0 && pages.len() - index >= 3 && (old != permissions || deferred) {
                if let Some((node, slot, stride, left)) = self.memory.pool_slot_sequence(frame) {
                    let present = !deferred && old != 0;
                    let cow = vm.private_page_cow_write(va);
                    let limit = left.min((FRAME_WORD_BYTES - va % FRAME_WORD_BYTES) / PAGE_SIZE);
                    let count = pages[index..].iter().take(limit).enumerate().take_while(|&(i, p)| {
                        let (addr, candidate, previous, pending) = p.fields();
                        addr == va + i * PAGE_SIZE && candidate == Some(frame + i * stride)
                            && pending == deferred && previous == old
                            && !(confirmed_deferred && keep_deferred && addr - base >= FRAME_WORD_BYTES)
                            && !vm.mapping_is_uncertain(addr) && vm.device_page(addr).is_none()
                            && vm.private_page_cow_write(addr) == cow
                            && (permissions & 2 == 0 || !vm.private_page_shared(addr)
                                || (cow && permissions & 1 != 0))
                    }).count();
                    if count >= 3 {
                        let result = (|| {
                            if !present && !vm.page_tables_ready(va) {
                                self.memory.ensure_page_tables(entry.address_space, va, vm)?;
                            }
                            let hardware = if cow { permissions & !2 } else { permissions };
                            let attr = nun::capability_call::address_space::Attribute::from_bits(hardware)
                                .ok_or(CapabilityError::InvalidArgument)?;
                            if present {
                                let ack = arch::address_space::unmap_range(entry.address_space, va, node, slot, count);
                                super::range_status::commit_existing(vm, va, count, 0, ack)?;
                            }
                            let ack = arch::address_space::map_range(entry.address_space, va, attr, node, slot, count);
                            super::range_status::commit_existing(vm, va, count, permissions, ack)
                        })();
                        if let Err(error) = result {
                            Self::restore_protection_pages(vm, entry.address_space, &pages[..index + count])?;
                            return Err(error);
                        }
                        #[cfg(not(test))]
                        if confirmed_deferred { confirmed_deferred_pages += count; }
                        next = index + count;
                        continue;
                    }
                }
            }
            let changed = (|| {
                if (confirmed_deferred || source_backing || vm.snapshot_page_managed(va) || vm.hardware_permissions(va) == 0)
                    && permissions != 0 && !vm.page_tables_ready(va) {
                    self.memory.ensure_page_tables(entry.address_space, va, vm)?;
                    vm.record_frame(va, frame).map_err(|_| CapabilityError::Fatal)?;
                }
                if confirmed_deferred {
                    #[cfg(not(test))]
                    { confirmed_deferred_pages += 1; }
                    Self::map_vm_page(vm, entry.address_space, va, frame, permissions)
                } else {
                    Self::protect_vm_page(vm, entry.address_space, va, frame, permissions)
                }
            })();
            if let Err(error) = changed {
                Self::restore_protection_pages(vm, entry.address_space, &pages[..=index])?;
                return Err(error);
            }
        }
        if !bulk.is_empty() {
            if permissions != old_bulk_rights {
                vm.set_permission_words(bulk.start, bulk.end, permissions);
            }
            #[cfg(not(test))]
            { kept_deferred_pages += (bulk.end - bulk.start) / PAGE_SIZE; }
        } else if !large.is_empty() {
            if let Err(error) = self.apply_large_protection(pid, entry.address_space, &large, base..end, permissions) {
                let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::Fatal)?;
                Self::restore_protection_pages(vm, entry.address_space, &pages)?;
                return Err(error);
            }
        }
        #[cfg(not(test))]
        if (confirmed_deferred_pages != 0 || kept_deferred_pages != 0)
            && option_env!("NANAMI_PROTECTION_DEFERRED_DIAG") == Some("1") {
            crate::force_info!("[protection.deferred] pid={} base={:#x} pages={} kept={}",
                pid, base, confirmed_deferred_pages, kept_deferred_pages);
        }
        Ok(())
    }

    fn restore_protection_pages(vm: &mut crate::nanami_core::vm_space::VmSpace,
        space: usize, pages: &[ProtectionPage]) -> Result<(), CapabilityError> {
        for &page in pages.iter().rev() {
            let (va, frame, old, deferred) = page.fields();
            let Some(frame) = frame else {
                vm.set_permissions(va, old);
                continue;
            };
            let restored = if deferred { Self::restore_deferred_protection(vm, space, va, frame, old) }
                else { Self::protect_vm_page(vm, space, va, frame, old) };
            restored.map_err(|_| CapabilityError::Fatal)?;
        }
        Ok(())
    }

    pub(super) fn protect_process_page(
        &mut self,
        pid: Word,
        address_space: CapabilityDescriptor,
        va: Word,
        frame: CapabilityDescriptor,
        permissions: Word,
    ) -> Result<(), CapabilityError> {
        if self.processes.vm_space(pid).is_some_and(|vm|
            !vm.device_permissions_allowed(va, va.saturating_add(PAGE_SIZE), permissions)) {
            return Err(CapabilityError::PermissionDenied);
        }
        let frame = if frame & (1 << (usize::BITS - 1)) != 0
            && self.processes.vm_space(pid).is_some_and(|vm|
                vm.mapping_is_uncertain(va) || vm.permissions(va) != permissions) {
            self.split_private_large_mappings(pid, va, va + PAGE_SIZE, false)?;
            self.processes.vm_space(pid).and_then(|vm| vm.find_frame(va)).ok_or(CapabilityError::Fatal)?
        } else { frame };
        #[cfg(test)]
        PROTECTION_VM_RESOLUTIONS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        let vm = self
            .processes
            .vm_space_mut(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        if permissions != 0 && (vm.snapshot_page_managed(va) || vm.hardware_permissions(va) == 0)
            && !vm.page_tables_ready(va) {
            self.memory.ensure_page_tables(address_space, va, vm)?;
            vm.record_frame(va, frame).map_err(|_| CapabilityError::Fatal)?;
        }
        Self::protect_vm_page(vm, address_space, va, frame, permissions)
    }

    fn protect_vm_page(
        vm: &mut crate::nanami_core::vm_space::VmSpace,
        address_space: CapabilityDescriptor,
        va: Word,
        frame: CapabilityDescriptor,
        permissions: Word,
    ) -> Result<(), CapabilityError> {
        vm.device_mapping_attributes(va, frame, permissions)
            .ok_or(CapabilityError::PermissionDenied)?;
        if permissions & 2 != 0 && vm.private_page_shared(va)
            && (!vm.private_page_cow_write(va) || permissions & 1 == 0)
        {
            return Err(CapabilityError::IllegalOperation);
        }
        // Do not accept an equal-permission no-op until both leaf removal and
        // its shootdown are confirmed. Failed cleanup leaves ownership pinned.
        if vm.mapping_is_uncertain(va) {
            arch::address_space::unmap(address_space, frame, va)?;
            vm.confirm_unmapped(va);
        }
        let old = vm.permissions(va);
        if old == permissions && !vm.mapping_deferred(va) {
            return Ok(());
        }
        if vm.hardware_permissions(va) != 0 {
            if let Err(error) = arch::address_space::unmap(address_space, frame, va) {
                vm.mark_mapping_uncertain(va);
                return Err(error);
            }
            vm.set_permissions(va, 0);
        }
        Self::map_vm_page(vm, address_space, va, frame, permissions)
    }

    /// Commit a known absent leaf. Callers own preflight, UNMAP/ACK and rollback.
    fn map_vm_page(
        vm: &mut crate::nanami_core::vm_space::VmSpace,
        address_space: CapabilityDescriptor,
        va: Word, frame: CapabilityDescriptor, permissions: Word,
    ) -> Result<(), CapabilityError> {
        let full = vm.device_mapping_attributes(va, frame, permissions)
            .ok_or(CapabilityError::PermissionDenied)?;
        if permissions != 0 {
            let hardware = if permissions & 2 != 0 && vm.private_page_cow_write(va) { permissions & !2 } else { permissions };
            let attributes = nun::capability_call::address_space::Attribute::from_bits((full & !7) | hardware)
                .ok_or(CapabilityError::InvalidArgument)?;
            if let Err(error) = arch::address_space::map(address_space, frame, va, attributes) {
                vm.mark_mapping_uncertain(va);
                return Err(error);
            }
            vm.complete_deferred_mapping(va);
            vm.set_permissions(va, permissions);
        } else { vm.confirm_unmapped(va); }
        Ok(())
    }

    fn restore_deferred_protection(vm: &mut crate::nanami_core::vm_space::VmSpace,
        space: usize, va: usize, frame: usize, permissions: usize) -> Result<(), CapabilityError> {
        if vm.frame_may_be_present(va) {
            if let Err(error) = arch::address_space::unmap(space, frame, va) {
                vm.mark_mapping_uncertain(va);
                return Err(error);
            }
        }
        vm.confirm_unmapped(va);
        vm.set_permissions(va, permissions);
        if permissions != 0 { vm.mark_mapping_deferred(va); }
        Ok(())
    }
}

#[cfg(test)]
mod rollback_record_tests {
    use super::*;

    #[test]
    fn compact_record_preserves_full_width_frames_rights_and_each_flag() {
        assert_eq!(core::mem::size_of::<ProtectionPage>(), 3 * core::mem::size_of::<Word>());
        assert_eq!(ProtectionPage::EMPTY.fields(), (0, None, 0, false));
        for va in [0, PAGE_SIZE, 0x800000, usize::MAX & !(PAGE_SIZE - 1)] {
            for frame in [None, Some(0), Some(7), Some(usize::MAX)] {
                for old in [0, 1, 2, 3, 4, 5, 6, 7, 8, usize::MAX] {
                    for deferred in [false, true] {
                        let row = ProtectionPage::new(va, frame, old, deferred);
                        assert_eq!(row.fields(), (va, frame, old, deferred));
                    }
                }
            }
        }
    }
}
