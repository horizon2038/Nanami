//! Reusable shared mappings. Reservations own VA and capability slots; physical
//! ownership is still counted by ProcessManager's allocation references.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedMemoryReservation {
    pub base_va: usize,
    pub start_slot: usize,
    pub page_count: usize,
    references: ReferenceUnit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReferenceUnit {
    Extent,
    Page,
    PoolExtent,
    DmaLoan,
    DmaPages,
    RenderPages,
    PoolPage,
    SourceExtent,
    SourcePage,
    Device,
}

impl SharedMemoryReservation {
    /// Metadata view only, not a new reservation or ownership reference.
    pub fn page_subrange(self, offset: usize, pages: usize) -> Option<Self> {
        if pages == 0 || offset.checked_add(pages)? > self.page_count { return None; }
        Some(Self {
            base_va: self.base_va.checked_add(offset.checked_mul(USER_PAGE_SIZE)?)?,
            start_slot: self.start_slot.checked_add(offset)?,
            page_count: pages,
            ..self
        })
    }
    pub fn has_page_references(self) -> bool {
        matches!(self.references, ReferenceUnit::Page | ReferenceUnit::PoolPage
            | ReferenceUnit::SourcePage | ReferenceUnit::DmaPages | ReferenceUnit::RenderPages)
    }

    pub fn owns_frame_caps(self) -> bool {
        matches!(self.references, ReferenceUnit::Extent | ReferenceUnit::Page | ReferenceUnit::Device)
    }
    pub fn is_dma_loan(self) -> bool {
        matches!(self.references, ReferenceUnit::DmaLoan | ReferenceUnit::DmaPages | ReferenceUnit::RenderPages)
    }
    pub fn allows_supervised_views(self) -> bool { self.references == ReferenceUnit::RenderPages }
    pub fn is_device(self) -> bool { self.references == ReferenceUnit::Device }

    pub fn immutable_source(self) -> bool {
        matches!(self.references, ReferenceUnit::SourceExtent | ReferenceUnit::SourcePage)
    }
}

#[derive(Default)]
pub(super) struct SharedMemorySpace {
    slots: FreeRanges,
    pages: FreeRanges,
    active: BTreeMap<usize, SharedMemoryReservation>,
    initializing: BTreeMap<usize, SourceInitialization>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceInitialization {
    pub bytes: usize,
    // None is a failed/in-flight append, never permission to retry a write.
    pub copied: Option<usize>,
}

// Address order supports coalescing; size order supports logarithmic best-fit.
// Metadata scales with holes, not with every page or the number of allocations.
#[derive(Default)]
struct FreeRanges {
    by_address: BTreeMap<usize, usize>,
    by_size: alloc::collections::BTreeSet<(usize, usize)>,
}

impl FreeRanges {
    fn find(&self, count: usize) -> Option<usize> {
        self.by_size
            .range((count, 0)..)
            .next()
            .map(|&(_, start)| start)
    }

    fn remove(&mut self, start: usize) -> usize {
        let count = self.by_address.remove(&start).unwrap();
        self.by_size.remove(&(count, start));
        count
    }

    fn insert(&mut self, mut start: usize, mut count: usize) {
        if let Some((&previous, &length)) = self.by_address.range(..start).next_back() {
            debug_assert!(previous + length <= start);
            if previous + length == start {
                self.remove(previous);
                start = previous;
                count += length;
            }
        }
        if let Some((&next, &length)) = self.by_address.range(start..).next() {
            debug_assert!(start + count <= next);
            if start + count == next {
                self.remove(next);
                count += length;
            }
        }
        self.by_address.insert(start, count);
        self.by_size.insert((count, start));
    }

    fn take(&mut self, start: usize, count: usize) {
        let length = self.remove(start);
        if length > count {
            self.insert(start + count, length - count);
        }
    }

    fn exclude(&mut self, start: usize, count: usize) {
        let end = start + count;
        while let Some((&base, &length)) = self.by_address.range(..end).next_back() {
            let range_end = base + length;
            if range_end <= start {
                break;
            }
            self.remove(base);
            if range_end > end {
                self.insert(end, range_end - end);
            }
            if base < start {
                self.insert(base, start - base);
            }
        }
    }
}

impl ProcessManager {
    /// Reserve one replacement capability without reserving another VA.
    pub fn reserve_private_replacement_slot(
        &mut self,
        pid: usize,
        max_frame_slots: usize,
    ) -> Result<(CapabilityDescriptor, CapabilityDescriptor, usize), CapabilityError> {
        self.reserve_private_replacement_slots(pid, 1, max_frame_slots)
    }

    /// Reserve a contiguous replacement run without reserving another VA.
    /// Failure leaves recycled ranges and the allocation cursor unchanged.
    pub fn reserve_private_replacement_slots(
        &mut self,
        pid: usize,
        pages: usize,
        max_frame_slots: usize,
    ) -> Result<(CapabilityDescriptor, CapabilityDescriptor, usize), CapabilityError> {
        if pages == 0 { return Err(CapabilityError::InvalidArgument); }
        let pid = self.memory_owner_pid(pid);
        let entry = self
            .memory_entry(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        if let Some(space) = self.shared_memory.get_mut(&pid) {
            if let Some(slot) = space.slots.find(pages)
                .filter(|&slot| slot.checked_add(pages).is_some_and(|end| end <= max_frame_slots))
            {
                space.slots.take(slot, pages);
                return Ok((entry.root_node, entry.address_space, slot));
            }
        }
        let end = entry.next_frame_slot.checked_add(pages)
            .filter(|&end| end <= max_frame_slots)
            .ok_or(CapabilityError::InvalidArgument)?;
        self.entry_mut_by_pid(pid)
            .ok_or(CapabilityError::InvalidArgument)?
            .next_frame_slot = end;
        Ok((entry.root_node, entry.address_space, entry.next_frame_slot))
    }

    pub(crate) fn retire_unmapped_pool_page(
        &mut self, pid: usize, base: usize, free: impl FnMut(usize) -> Result<(), CapabilityError>,
    ) -> Result<bool, CapabilityError> {
        self.retire_unmapped_pool_pages(pid, core::iter::once(base), free)
    }

    /// Check the VM once for this synchronous walk. Each address can retire
    /// one acknowledged unmap. A successful retirement says nothing about
    /// other references at the same VA or the rest of the range.
    pub(crate) fn retire_unmapped_pool_pages(
        &mut self, pid: usize, addresses: impl Iterator<Item = usize>,
        mut free: impl FnMut(usize) -> Result<(), CapabilityError>,
    ) -> Result<bool, CapabilityError> {
        let owner = self.memory_owner_pid(pid);
        if !self.vm_users_sealed(pid) || self.entries.iter().any(|entry|
            entry.used && entry.memory_owner == owner && entry.resource_quarantined)
        {
            return Ok(false);
        }
        let mut retired = false;
        for va in addresses {
            if let Some(slot) = self.physical_allocations.retire_unmapped_page(owner, va, &mut free)? {
                self.recycle_private_frame_slot(pid, slot);
                retired = true;
            }
        }
        Ok(retired)
    }

    /// Avoid walking the deferred list while the cursor or an existing
    /// hole can satisfy the request. Only sealed owners can reclaim RAM.
    pub(crate) fn reclaim_private_slots(
        &mut self, pid: usize, pages: usize, limit: usize,
        mut free: impl FnMut(ProcessPhysicalAllocation) -> Result<(), CapabilityError>,
    ) -> Result<(), CapabilityError> {
        let entry = self.memory_entry_ref(pid).ok_or(CapabilityError::InvalidArgument)?;
        if !entry.capabilities_sealed || pages == 0 || pages > limit
            || entry.next_frame_slot.checked_add(pages).is_some_and(|end| end <= limit)
        {
            return Ok(());
        }
        let pid = entry.pid;
        if self.shared_memory.get(&pid).is_some_and(|space| space.slots.find(pages).is_some()) {
            return Ok(());
        }
        if !self.vm_users_sealed(pid) || self.entries.iter().any(|entry|
            entry.used && entry.memory_owner == pid && entry.resource_quarantined)
        {
            return Ok(());
        }
        let slots = &mut self.shared_memory.entry(pid).or_default().slots;
        self.physical_allocations.reclaim_unmapped_pool(pid, |allocation, last| {
            if last { free(allocation)?; }
            slots.insert(allocation.start_slot, allocation.page_count);
            Ok(slots.find(pages).is_some())
        })
    }

    /// Only after the old leaf, temporary aliases, capability and physical
    /// ownership record have been removed. This does not free virtual space.
    pub fn recycle_private_frame_slot(&mut self, pid: usize, slot: usize) {
        self.recycle_private_frame_slots(pid, slot, 1);
    }

    pub fn recycle_private_frame_slots(&mut self, pid: usize, slot: usize, pages: usize) {
        if pages == 0 { return; }
        let pid = self.memory_owner_pid(pid);
        self.shared_memory
            .entry(pid)
            .or_default()
            .slots
            .insert(slot, pages);
    }

    pub fn reserve_shared_memory(
        &mut self,
        pid: usize,
        page_count: usize,
        max_frame_slots: usize,
    ) -> Result<SharedMemoryReservation, CapabilityError> {
        self.reserve_shared_memory_at(pid, page_count, max_frame_slots, 0)
    }

    /// Predict the next automatic one-page reservation without consuming
    /// a slot. Only valid until the next mutation of the address space.
    pub fn next_device_view_address(&self, pid: usize) -> Option<usize> {
        let owner = self.memory_owner_pid(pid);
        let entry = self.find_entry_by_pid(owner)?;
        let page = self.shared_memory.get(&owner).and_then(|space| space.pages.find(1));
        match page {
            Some(page) => page.checked_mul(USER_PAGE_SIZE),
            None => Some(entry.user_heap_next_va),
        }
    }

    pub fn reserve_device_view_at(&mut self, pid: usize, max_slots: usize, address: usize)
        -> Result<SharedMemoryReservation, CapabilityError> {
        let reservation = self.reserve_shared_memory_at(pid, 1, max_slots, address)?;
        let owner = self.memory_owner_pid(pid);
        let stored = self.shared_memory.get_mut(&owner).unwrap().active
            .get_mut(&reservation.base_va).unwrap();
        stored.references = ReferenceUnit::Device;
        Ok(*stored)
    }

    pub fn reserve_owned_pool_memory(
        &mut self, pid: usize, pages: usize, max_slots: usize,
    ) -> Result<SharedMemoryReservation, CapabilityError> {
        self.reserve_owned_pool_memory_at(pid, pages, max_slots, 0)
    }

    pub fn reserve_owned_pool_memory_at(
        &mut self, pid: usize, pages: usize, max_slots: usize, address: usize,
    ) -> Result<SharedMemoryReservation, CapabilityError> {
        let reservation = self.reserve_shared_memory_at(pid, pages, max_slots, address)?;
        let owner = self.memory_owner_pid(pid);
        let stored = self.shared_memory.get_mut(&owner).unwrap().active
            .get_mut(&reservation.base_va).unwrap();
        stored.references = ReferenceUnit::PoolExtent;
        Ok(*stored)
    }

    pub fn mark_dma_loan(&mut self, pid: usize, reservation: SharedMemoryReservation,
        page_refs: bool, supervised: bool)
        -> Result<SharedMemoryReservation, CapabilityError> {
        let owner = self.memory_owner_pid(pid);
        let stored = self.shared_memory.get_mut(&owner)
            .and_then(|space| space.active.get_mut(&reservation.base_va))
            .filter(|stored| **stored == reservation && stored.references == ReferenceUnit::PoolExtent)
            .ok_or(CapabilityError::IllegalOperation)?;
        stored.references = match (page_refs, supervised) {
            (true, true) => ReferenceUnit::RenderPages,
            (true, false) => ReferenceUnit::DmaPages,
            (false, false) => ReferenceUnit::DmaLoan,
            (false, true) => return Err(CapabilityError::IllegalOperation),
        };
        Ok(*stored)
    }

    pub fn dma_loan_overlaps(&self, pid: usize, base: usize, end: usize) -> bool {
        if end <= base { return false; }
        let Some(space) = self.shared_memory.get(&self.memory_owner_pid(pid)) else { return false; };
        space.active.range(..end).rev()
            .take_while(|(_, r)| r.base_va + r.page_count * USER_PAGE_SIZE > base)
            .any(|(_, r)| r.is_dma_loan())
    }

    pub fn mark_immutable_memory_source(&mut self, pid: usize,
        reservation: SharedMemoryReservation) -> Result<SharedMemoryReservation, CapabilityError> {
        let owner = self.memory_owner_pid(pid);
        let stored = self.shared_memory.get_mut(&owner)
            .and_then(|space| space.active.get_mut(&reservation.base_va))
            .filter(|stored| **stored == reservation && stored.references == ReferenceUnit::PoolExtent)
            .ok_or(CapabilityError::IllegalOperation)?;
        stored.references = ReferenceUnit::SourceExtent;
        Ok(*stored)
    }

    pub fn immutable_source_overlapping_range(&self, pid: usize, base: usize, bytes: usize) -> bool {
        let Some(end) = base.checked_add(bytes) else { return false; };
        if bytes == 0 { return false; }
        let Some(space) = self.shared_memory.get(&self.memory_owner_pid(pid)) else { return false; };
        space.active.range(..end).rev()
            .take_while(|(_, r)| r.base_va + r.page_count * USER_PAGE_SIZE > base)
            .any(|(_, r)| r.immutable_source())
    }

    pub fn reserve_shared_memory_at(
        &mut self,
        pid: usize,
        page_count: usize,
        max_frame_slots: usize,
        requested_va: usize,
    ) -> Result<SharedMemoryReservation, CapabilityError> {
        let pid = self.memory_owner_pid(pid);
        let entry = self
            .find_entry_by_pid(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        if pid == 0 || page_count == 0 || requested_va & (USER_PAGE_SIZE - 1) != 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        let space = self.shared_memory.entry(pid).or_default();
        let free_slot = space.slots.find(page_count);
        let free_page = if requested_va == 0 {
            space.pages.find(page_count)
        } else {
            None
        };
        let start_slot = free_slot.unwrap_or(entry.next_frame_slot);
        let slot_end = start_slot
            .checked_add(page_count)
            .filter(|end| *end <= max_frame_slots)
            .ok_or(CapabilityError::InvalidArgument)?;
        let base_va = if requested_va != 0 {
            requested_va
        } else {
            free_page
                .map(|page| page * USER_PAGE_SIZE)
                .unwrap_or(entry.user_heap_next_va)
        };
        let bytes = page_count
            .checked_mul(USER_PAGE_SIZE)
            .ok_or(CapabilityError::InvalidArgument)?;
        let end_va = base_va
            .checked_add(bytes)
            .filter(|end| base_va != 0 && (requested_va != 0 || *end <= entry.user_heap_limit_va))
            .ok_or(CapabilityError::InvalidArgument)?;
        if space
            .active
            .range(..end_va)
            .next_back()
            .is_some_and(|(_, reservation)| {
                reservation.base_va + reservation.page_count * USER_PAGE_SIZE > base_va
            })
        {
            return Err(CapabilityError::IllegalOperation);
        }

        // Validate both resources before consuming either one.
        if let Some(slot) = free_slot {
            space.slots.take(slot, page_count);
        }
        if let Some(page) = free_page {
            space.pages.take(page, page_count);
        } else if requested_va != 0 {
            space.pages.exclude(base_va / USER_PAGE_SIZE, page_count);
        }
        let reservation = SharedMemoryReservation {
            base_va,
            start_slot,
            page_count,
            references: ReferenceUnit::Extent,
        };
        space.active.insert(base_va, reservation);
        let entry = self.entry_mut_by_pid(pid).unwrap();
        if free_slot.is_none() {
            entry.next_frame_slot = slot_end;
        }
        if free_page.is_none() && requested_va == 0 {
            entry.user_heap_next_va = end_va;
        }
        Ok(reservation)
    }

    /// Resolve the VM owner once for the immutable fork eligibility pass.
    /// As in shared_memory_reservation(pid, va, 1), both keys must match.
    pub(crate) fn single_page_reservations(&self, pid: usize) -> impl Fn(usize) -> bool + Copy + '_ {
        let space = self.shared_memory.get(&self.memory_owner_pid(pid));
        move |va| space.and_then(|s| s.active.get(&va)).is_some_and(|r| r.page_count == 1)
    }

    pub fn shared_memory_reservation(
        &self,
        pid: usize,
        base_va: usize,
        page_count: usize,
    ) -> Option<SharedMemoryReservation> {
        let pid = self.memory_owner_pid(pid);
        self.shared_memory
            .get(&pid)?
            .active
            .get(&base_va)
            .filter(|reservation| reservation.page_count == page_count)
            .copied()
    }

    /// Find one reservation containing the complete nonempty byte range.
    pub fn shared_memory_containing_range(
        &self,
        pid: usize,
        base_va: usize,
        bytes: usize,
    ) -> Option<SharedMemoryReservation> {
        let end = base_va.checked_add(bytes)?;
        if bytes == 0 {
            return None;
        }
        let pid = self.memory_owner_pid(pid);
        let space = self.shared_memory.get(&pid)?;
        let (_, reservation) = space.active
            .range(..=base_va)
            .next_back()?;
        // Exact release still works, but incomplete bytes grant no aliases.
        if space.initializing.contains_key(&reservation.base_va) { return None; }
        let limit = reservation
            .page_count
            .checked_mul(USER_PAGE_SIZE)
            .and_then(|bytes| reservation.base_va.checked_add(bytes))?;
        (end <= limit).then_some(*reservation)
    }

    pub fn begin_source_initialization(&mut self, pid: usize, reservation: SharedMemoryReservation,
        bytes: usize) -> Result<(), CapabilityError> {
        let pid = self.memory_owner_pid(pid);
        if bytes == 0 || bytes.checked_add(USER_PAGE_SIZE - 1).is_none()
            || bytes.div_ceil(USER_PAGE_SIZE) != reservation.page_count
            || !reservation.immutable_source() || reservation.has_page_references()
            || self.shared_memory_reservation(pid, reservation.base_va, reservation.page_count) != Some(reservation)
        { return Err(CapabilityError::InvalidArgument); }
        let space = self.shared_memory.get_mut(&pid).ok_or(CapabilityError::InvalidArgument)?;
        if space.initializing.contains_key(&reservation.base_va) { return Err(CapabilityError::IllegalOperation); }
        space.initializing.insert(reservation.base_va, SourceInitialization { bytes, copied: Some(0) });
        Ok(())
    }

    /// Install the full set before the first write. No stream with a copied
    /// prefix or an uncertain write may replace its backing.
    pub(crate) fn register_source_pages(&mut self, pid: usize, reservation: SharedMemoryReservation,
        pages: &[usize]) -> Result<SharedMemoryReservation, CapabilityError> {
        let pid = self.memory_owner_pid(pid);
        if pages.len() != reservation.page_count || reservation.references != ReferenceUnit::SourceExtent
            || self.source_initialization(pid, reservation.base_va).and_then(|p| p.copied) != Some(0)
            || self.shared_memory_reservation(pid, reservation.base_va, pages.len()) != Some(reservation)
        {
            return Err(CapabilityError::IllegalOperation);
        }
        self.register_pool_aliases(pid, reservation.base_va, reservation.start_slot, pages.iter().copied())?;
        // Registration only changes the physical ledger.
        let stored = self.shared_memory.get_mut(&pid).unwrap().active.get_mut(&reservation.base_va).unwrap();
        stored.references = ReferenceUnit::SourcePage;
        Ok(*stored)
    }

    pub fn source_initialization(&self, pid: usize, base: usize) -> Option<SourceInitialization> {
        let pid = self.memory_owner_pid(pid);
        self.shared_memory.get(&pid)?.initializing.get(&base).copied()
    }

    /// Mark uncertain before touching backing. Failed appends stay closed.
    pub fn fail_source_initialization(&mut self, pid: usize, base: usize) -> Result<(), CapabilityError> {
        let pid = self.memory_owner_pid(pid);
        self.shared_memory.get_mut(&pid).and_then(|space| space.initializing.get_mut(&base))
            .ok_or(CapabilityError::InvalidArgument)?.copied = None;
        Ok(())
    }

    /// Only after chunk initialization and Frame metadata publication succeed.
    pub fn commit_source_initialization(&mut self, pid: usize, base: usize, copied: usize)
        -> Result<(), CapabilityError> {
        let pid = self.memory_owner_pid(pid);
        let space = self.shared_memory.get_mut(&pid).ok_or(CapabilityError::InvalidArgument)?;
        let progress = space.initializing.get_mut(&base).ok_or(CapabilityError::InvalidArgument)?;
        if copied == 0 || copied > progress.bytes || (copied != progress.bytes && copied % USER_PAGE_SIZE != 0) {
            return Err(CapabilityError::InvalidArgument);
        }
        if copied == progress.bytes { space.initializing.remove(&base); }
        else { progress.copied = Some(copied); }
        Ok(())
    }

    /// Find any reservation overlapping a complete nonempty byte range.
    pub fn shared_memory_overlapping_range(
        &self,
        pid: usize,
        base_va: usize,
        bytes: usize,
    ) -> Option<SharedMemoryReservation> {
        let end = base_va.checked_add(bytes)?;
        if bytes == 0 {
            return None;
        }
        let pid = self.memory_owner_pid(pid);
        let (_, reservation) = self
            .shared_memory
            .get(&pid)?
            .active
            .range(..end)
            .next_back()?;
        let limit = reservation
            .page_count
            .checked_mul(USER_PAGE_SIZE)
            .and_then(|bytes| reservation.base_va.checked_add(bytes))?;
        (limit > base_va).then_some(*reservation)
    }

    /// Change a RAM reservation's accounting exactly once, without releasing
    /// backing. The explicit unit survives partial UNMAP/capability cleanup,
    /// so ordinary extent release never has to search for the allocation twice.
    pub fn canonicalize_shared_memory(
        &mut self,
        pid: usize,
        reservation: SharedMemoryReservation,
    ) -> Result<(), CapabilityError> {
        let pid = self.memory_owner_pid(pid);
        if self.shared_memory_reservation(pid, reservation.base_va, reservation.page_count)
            != Some(reservation)
        {
            return Err(CapabilityError::InvalidArgument);
        }
        if reservation.is_device() || reservation.is_dma_loan() { return Err(CapabilityError::PermissionDenied); }
        if reservation.has_page_references() || reservation.page_count == 1 {
            return Ok(());
        }
        let allocation = self
            .physical_allocations
            .find(
                AllocationState::Active,
                pid,
                reservation.base_va,
                reservation.page_count,
            )
            .filter(|allocation| allocation.start_slot == reservation.start_slot
                && allocation.owns_frame_cap == reservation.owns_frame_caps())
            .ok_or(CapabilityError::IllegalOperation)?;
        self.physical_allocations
            .split_unique_extent(pid, allocation)
            .map_err(|_| CapabilityError::IllegalOperation)?;
        self.shared_memory
            .get_mut(&pid)
            .unwrap()
            .active
            .get_mut(&reservation.base_va)
            .unwrap()
            .references = if reservation.immutable_source() { ReferenceUnit::SourcePage }
                else if reservation.owns_frame_caps() { ReferenceUnit::Page } else { ReferenceUnit::PoolPage };
        Ok(())
    }

    // Call only after every mapping and capability in the reservation has been
    // removed (or before any was installed when rolling back a reservation).
    pub fn recycle_shared_memory(&mut self, pid: usize, reservation: SharedMemoryReservation) {
        let pid = self.memory_owner_pid(pid);
        let heap_limit = self.find_entry_by_pid(pid).unwrap().user_heap_limit_va / USER_PAGE_SIZE;
        let space = self.shared_memory.get_mut(&pid).unwrap();
        assert_eq!(space.active.remove(&reservation.base_va), Some(reservation));
        space.initializing.remove(&reservation.base_va);
        space
            .slots
            .insert(reservation.start_slot, reservation.page_count);
        // Fixed mappings may live beyond the default allocation arena. Their
        // capability slots are reusable, but offering their VA to a default
        // allocation would make an otherwise valid request fail its heap limit.
        let first = reservation.base_va / USER_PAGE_SIZE;
        let end = (first + reservation.page_count).min(heap_limit);
        if first < end {
            space.pages.insert(first, end - first);
        }
    }

    pub(super) fn exclude_shared_virtual_range(
        &mut self,
        pid: usize,
        base_va: usize,
        page_count: usize,
    ) {
        let pid = self.memory_owner_pid(pid);
        if let Some(space) = self.shared_memory.get_mut(&pid) {
            space.pages.exclude(base_va / USER_PAGE_SIZE, page_count);
        }
    }
}
