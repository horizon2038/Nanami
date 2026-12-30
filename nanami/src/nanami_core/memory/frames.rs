//! The heap bootstrap needs one range record and no allocator. After the heap
//! is online, frame ranges and their capability nodes are created on demand.
use super::*;

/// Request-local conversion ceiling for a known contiguous RAM allocation.
/// This is not ownership or mapping authority; existing Ready ranges prevail.
#[derive(Clone, Copy)]
pub(crate) struct AllocationFrameHint {
    first: usize,
    end: usize,
    max_bits: usize,
}

#[derive(Clone, Copy)]
pub(super) struct FrameRange {
    base_page: usize,
    page_count: usize,
    radix: usize,
    source: CapabilityDescriptor,
    node: Option<CapabilityDescriptor>,
    ready: bool,
    failed: bool,
    quarantined: bool,
    device: bool,
}

impl FrameRange {
    pub(super) fn node(self) -> Option<CapabilityDescriptor> { self.node }
    pub(super) fn base_page(self) -> usize { self.base_page }
    pub(super) fn logical_descriptor(self, page: usize) -> Option<CapabilityDescriptor> {
        (self.contains(page)).then(|| self.node
            .map(|node| make_child_slot_descriptor(node, self.radix, page - self.base_page))).flatten()
    }
    pub(super) fn physical_quarantined(self) -> bool {
        self.quarantined || (self.failed && self.source == 0)
    }
    pub(super) fn contains_descriptor(self, frame: CapabilityDescriptor) -> bool {
        self.node.is_some_and(|node| {
            crate::nanami_utils::descriptor::is_within_node_namespace(frame, node)
        })
    }

    fn contains(self, page: usize) -> bool {
        page.checked_sub(self.base_page)
            .is_some_and(|offset| offset < self.page_count)
    }

    pub(super) fn descriptor(self, page: usize) -> Option<CapabilityDescriptor> {
        (self.ready && self.contains(page)).then(|| {
            make_child_slot_descriptor(self.node.unwrap(), self.radix, page - self.base_page)
        })
    }
}

// A successful revoke leaves the Generic and its empty destination node,
// but none of the old Frame descriptors may be used again.
pub(super) struct RetiredFramePool {
    pub(super) owner: directory::Slot,
    pub(super) node: CapabilityDescriptor,
    first: usize,
    bytes: usize,
}

impl MemoryManager {
    // A Frame capability cache is not RAM ownership. Once the buddy allocator
    // can reserve the ENTIRE range, no live allocation/alias may retain it.
    // Revoke the owning Generic before retyping; never touch bootstrap pools,
    // private-huge records, a partly busy range, or a failed conversion.
    // A private allocation can use only its exact candidate. Refilling the
    // metadata pool can use any sufficiently large range.
    pub(super) fn take_free_frame_pool(&mut self, large_at: Option<usize>)
        -> Result<Option<RetiredFramePool>, CapabilityError>
    {
        let keys = match large_at {
            Some(first) => first..=first,
            None => 0..=usize::MAX,
        };
        let mut selected = None;
        for (&first, range) in self.physical_frames.range(keys) {
            let Some(node) = range.node else { continue; };
            if !range.ready || range.failed || range.quarantined || range.device || range.source == 0
                || self.private_large.contains_node(node) || self.pool_has_temporary_aliases(node)
            {
                continue;
            }
            if large_at.is_some() {
                // Retype only one complete, aligned 2 MiB owner. Its existing
                // node must also be usable for a later split into 4 KiB leaves.
                if range.page_count != private_large::PAGES || first & (private_large::PAGES - 1) != 0
                    || range.radix != private_large::BITS - PAGE_BITS
                {
                    continue;
                }
            } else if range.page_count < (1 << (PROCESS_ARENA_RADIX - PAGE_BITS)) {
                continue;
            }
            let owner = directory::Slot::from_descriptor(range.source)
                .ok_or(CapabilityError::InvalidArgument)?;
            let address = first.checked_mul(PAGE_SIZE).ok_or(CapabilityError::InvalidArgument)?;
            let bytes = range.page_count.checked_mul(PAGE_SIZE).ok_or(CapabilityError::InvalidArgument)?;
            let allocator = self.physical_allocator.as_mut().ok_or(CapabilityError::InvalidArgument)?;
            if allocator.allocate_at(address, bytes, false).is_ok() {
                selected = Some((*range, RetiredFramePool { owner, node, first, bytes }));
                break;
            }
        }
        let Some((mut range, pool)) = selected else { return Ok(None); };
        // Clear both identity hints even on an ambiguous/partial revoke error.
        self.ready_frame_range.set(None);
        self.ready_frame_range_other.set(None);
        if let Err(error) = arch::node::revoke(pool.owner.node, pool.owner.index as Word) {
            range.ready = false;
            range.failed = true;
            range.quarantined = true;
            self.physical_frames.insert(pool.first, range);
            // Keep the complete physical reservation quarantined: a failed
            // revoke must not expose stale Frame identities or recycled RAM.
            return Err(error);
        }
        self.physical_frames.remove(&pool.first);
        Ok(Some(pool))
    }

    #[cfg(test)]
    pub(crate) fn reclaim_frame_pool_for_metadata(&mut self) -> Result<(), CapabilityError> {
        self.node_pool = self.take_reclaimed_metadata_pool()?;
        Ok(())
    }

    pub(super) fn take_reclaimed_metadata_pool(&mut self) -> Result<NodePool, CapabilityError> {
        let pool = self.take_free_frame_pool(None)?.ok_or(CapabilityError::InvalidArgument)?;
        crate::info!("memory: free Frame pool retyped for metadata paddr={:#x} bytes={}",
            pool.first * PAGE_SIZE, pool.bytes);
        Ok(NodePool::from_range(pool.owner.descriptor(), pool.bytes))
    }

    pub(super) fn record_private_large_range(&mut self, first: usize,
        source: CapabilityDescriptor, node: Option<CapabilityDescriptor>, ready: bool, failed: bool) {
        self.ready_frame_range.set(None);
        self.ready_frame_range_other.set(None);
        self.physical_frames.insert(first, FrameRange { base_page: first, page_count: 512,
            radix: 9, source, node, ready, failed, quarantined: false, device: false });
    }
    pub(super) fn record_bootstrap_prefix(&mut self, address: usize, pages: usize,
        source: CapabilityDescriptor, node: CapabilityDescriptor, radix: usize) {
        self.bootstrap_prefix_frames = Some(FrameRange { base_page: address >> PAGE_BITS,
            page_count: pages, radix, source, node: Some(node), ready: true, failed: false, quarantined: false, device: false });
    }
    pub(super) fn record_bootstrap_frame_range(
        &mut self, address: usize, pages: usize, source: CapabilityDescriptor,
        node: CapabilityDescriptor, radix: usize,
    ) {
        self.bootstrap_frames = Some(FrameRange { base_page: address >> PAGE_BITS,
            page_count: pages, radix, source, node: Some(node), ready: true, failed: false, quarantined: false, device: false });
    }

    pub(super) fn bootstrap_frame_node(&self, address: usize, pages: usize)
        -> Option<(CapabilityDescriptor, usize)>
    {
        let range = self.bootstrap_frames?;
        (range.ready && range.base_page == address >> PAGE_BITS && range.page_count == pages)
            .then(|| (range.node.unwrap(), range.radix))
    }

    pub(super) fn bootstrap_frame_extent(&self) -> Option<(usize, usize)> {
        let range = self.bootstrap_frames?;
        (range.ready && !range.failed).then_some((range.base_page * PAGE_SIZE, range.page_count))
    }

    pub(super) fn frame_range(&self, page: usize) -> Option<FrameRange> {
        #[cfg(test)]
        self.frame_range_probes.set(self.frame_range_probes.get() + 1);
        if let Some(range) = self.bootstrap_prefix_frames.filter(|range| range.contains(page)) {
            return Some(range);
        }
        if let Some(range) = self.bootstrap_frames.filter(|range| range.contains(page)) {
            return Some(range);
        }
        let recent = self.ready_frame_range.get();
        if let Some(range) = recent.filter(|range| range.contains(page)) {
            return Some(range);
        }
        // A copy can alternate source and destination pool ranges. Keep both
        // completed identities; neither entry contains page contents or rights.
        if let Some(range) = self.ready_frame_range_other.get().filter(|range| range.contains(page)) {
            return Some(range);
        }
        #[cfg(test)]
        self.frame_range_index_lookups.set(self.frame_range_index_lookups.get() + 1);
        let range = self.physical_frames
            .range(..=page)
            .next_back()
            .map(|(_, range)| *range)
            .filter(|range| range.contains(page));
        // Pending/failed conversions can change or remain quarantined. Only
        // Ready records have stable node/Frame identity until whole-range
        // retirement invalidates both hints. Misses do not evict a useful range.
        if let Some(range) = range.filter(|range| range.ready && !range.failed) {
            self.ready_frame_range_other.set(recent);
            self.ready_frame_range.set(Some(range));
        }
        range
    }

    #[cfg(test)]
    pub fn frame_range_lookup_diagnostics(&self) -> (usize, usize) {
        (self.frame_range_index_lookups.get(), core::mem::size_of_val(&self.ready_frame_range)
            + core::mem::size_of_val(&self.ready_frame_range_other))
    }

    #[cfg(test)]
    pub fn frame_range_probe_count(&self) -> usize {
        self.frame_range_probes.get()
    }

    pub fn prepare_bootstrap_frames(
        &mut self,
        index: usize,
        address: usize,
        pages: usize,
    ) -> Result<(), CapabilityError> {
        if self.bootstrap_frames.is_some() || self.bootstrap_large_heap.is_some() || self.bootstrap_prefix_frames.is_some()
            || pages == 0 || index >= self.initial_generic_count {
            return Err(CapabilityError::InvalidArgument);
        }
        let generic = self.initial_generics[index];
        let base = generic.address as usize;
        let bytes = pages
            .checked_mul(PAGE_SIZE)
            .ok_or(CapabilityError::InvalidArgument)?;
        let end = address
            .checked_add(bytes)
            .ok_or(CapabilityError::InvalidArgument)?;
        let source_end = base
            .checked_add(
                checked_pow2(generic.size_radix as usize)
                    .ok_or(CapabilityError::InvalidArgument)?,
            )
            .ok_or(CapabilityError::InvalidArgument)?;
        if generic.is_device()
            || address & (PAGE_SIZE - 1) != 0
            || address != base + self.initial_generic_delegated_bytes[index]
            || end > source_end
        {
            return Err(CapabilityError::InvalidArgument);
        }
        let radix = pages
            .checked_next_power_of_two()
            .ok_or(CapabilityError::InvalidArgument)?
            .ilog2() as usize;
        let node = create_root_node(
            self.root_descriptor,
            self.root_radix,
            self.kernel_object_generic,
            radix,
            &PHYSICAL_FRAME_DIRECTORY_SLOT_CANDIDATES,
        )?;
        let source = self.generic_descriptor_from_index(index);
        arch::generic::convert(
            source,
            CapabilityType::Frame,
            PAGE_BITS as Word,
            pages as Word,
            node,
            0,
        )?;
        self.initial_generic_delegated_bytes[index] = end - base;
        self.bootstrap_frames = Some(FrameRange {
            base_page: address >> PAGE_BITS,
            page_count: pages,
            radix,
            source,
            node: Some(node),
            ready: true,
            failed: false,
            quarantined: false,
            device: false,
        });
        Ok(())
    }

    pub fn ensure_alpha_frame_at_physical_index(
        &mut self,
        page: usize,
    ) -> Result<(), CapabilityError> {
        self.ensure_alpha_frame_for_allocation(page, None)
    }

    pub(crate) fn allocation_frame_hint(&self, first: usize, pages: usize) -> Option<AllocationFrameHint> {
        // Tiny requests retain the old amortized pool conversion. Large,
        // independently reserved batches bound cap creation without making
        // one capability node for every individual 4K allocation.
        if option_env!("NANAMI_ALLOCATION_FRAME_CEILING") == Some("0") || pages < 256 { return None; }
        let end = first.checked_add(pages)?;
        first.checked_mul(PAGE_SIZE)?;
        (end - 1).checked_mul(PAGE_SIZE)?;
        let max_bits = (PAGE_BITS + (usize::BITS - (first ^ (end - 1)).leading_zeros()) as usize)
            .min(PHYSICAL_CHUNK_RADIX);
        (max_bits < PHYSICAL_CHUNK_RADIX).then_some(AllocationFrameHint { first, end, max_bits })
    }

    /// A large virtual zero tail can now need only one physical page. Bound
    /// its cold conversion (and small payload prefix) to the real allocation,
    /// rather than materializing the ordinary amortized8MiB Frame range.
    /// Existing Ready identities still prevail; this hint grants no authority.
    pub(crate) fn small_allocation_frame_hint(&self, first: usize, pages: usize) -> Option<AllocationFrameHint> {
        if pages == 0 || option_env!("NANAMI_ALLOCATION_FRAME_CEILING") == Some("0") { return None; }
        let end = first.checked_add(pages)?;
        (end - 1).checked_mul(PAGE_SIZE)?;
        let max_bits = (PAGE_BITS + (usize::BITS - (pages - 1).leading_zeros()) as usize)
            .min(PHYSICAL_CHUNK_RADIX);
        (max_bits < PHYSICAL_CHUNK_RADIX).then_some(AllocationFrameHint { first, end, max_bits })
    }

    /// Check the permanent 4K pool backing a DMA grant, without converting
    /// RAM or building any new capabilities. Verify every intersecting node.
    pub(crate) fn dma_frames_ready(&self, first: usize, pages: usize) -> bool {
        let Some(end) = first.checked_add(pages) else { return false };
        let mut page = first;
        while page < end {
            let Some(range) = self.frame_range(page) else { return false };
            let count = (range.page_count - (page - range.base_page)).min(end - page);
            if self.checked_ram_slots(range, page, count).is_none() { return false; }
            page += count;
        }
        pages != 0
    }

    /// Walk an owned, contiguous DMA allocation in source capability order.
    /// Each node may have a different radix. Resolve it once, and stop at
    /// the first failed conversion or copy before touching the next node.
    pub(crate) fn visit_dma_frames(
        &mut self, first: usize, pages: usize,
        mut copy: impl FnMut(usize, CapabilityDescriptor) -> Result<(), CapabilityError>,
    ) -> Result<(), CapabilityError> {
        let address = first.checked_mul(PAGE_SIZE).ok_or(CapabilityError::InvalidArgument)?;
        let bytes = pages.checked_mul(PAGE_SIZE).ok_or(CapabilityError::InvalidArgument)?;
        address.checked_add(bytes).ok_or(CapabilityError::InvalidArgument)?;
        if pages == 0 || self.bootstrap_large_heap.is_some_and(|heap| heap.overlaps(address, bytes)) {
            return Err(CapabilityError::InvalidArgument);
        }
        let hint = self.allocation_frame_hint(first, pages);
        let mut offset = 0;
        while offset < pages {
            let page = first + offset;
            self.ensure_alpha_frame_for_allocation(page, hint)?;
            let range = self.frame_range(page)
                .filter(|r| r.ready && !r.failed && !r.quarantined && !r.device)
                .ok_or(CapabilityError::InvalidArgument)?;
            let node = range.node.ok_or(CapabilityError::InvalidArgument)?;
            let slot = page - range.base_page;
            let count = (range.page_count - slot).min(pages - offset);
            for i in 0..count {
                copy(offset + i, make_child_slot_descriptor(node, range.radix, slot + i))?;
            }
            offset += count;
        }
        Ok(())
    }

    /// Prepare the permanent 4K Frames for an already reserved allocation.
    /// Conversion and quarantine still run at the first page of each new
    /// range. A Ready range needs no more work before its end.
    pub(crate) fn ensure_alpha_frames_for_allocation(
        &mut self, first: usize, pages: usize,
    ) -> Result<(), CapabilityError> {
        if pages == 0 {
            return Ok(());
        }
        let end = first.checked_add(pages).ok_or(CapabilityError::InvalidArgument)?;
        (end - 1).checked_mul(PAGE_SIZE).ok_or(CapabilityError::InvalidArgument)?;
        let hint = self.allocation_frame_hint(first, pages);
        let ready = |range: &FrameRange| range.ready && !range.failed;
        let mut page = first;
        while page < end {
            let range = match self.frame_range(page).filter(ready) {
                Some(range) => range,
                None => {
                    self.ensure_alpha_frame_for_allocation(page, hint)?;
                    self.frame_range(page).filter(ready).ok_or(CapabilityError::Fatal)?
                }
            };
            page = end.min(range.base_page + range.page_count);
        }
        Ok(())
    }

    pub(crate) fn ready_ram_prefix(&self, first: usize, limit: usize)
        -> Option<(CapabilityDescriptor, usize, usize)> {
        let range = self.frame_range(first)?;
        let count = limit.min(range.page_count - (first - range.base_page));
        if count < 3 { return None; }
        self.checked_ram_slots(range, first, count).map(|(node, slot)| (node, slot, count))
    }

    /// A range call needs ordinary adjacent slots in the *same* live Node.
    /// Physical adjacency alone is insufficient, especially after demotion.
    pub(crate) fn ready_ram_slots(&self, first: usize, count: usize)
        -> Option<(CapabilityDescriptor, usize)>
    {
        self.checked_ram_slots(self.frame_range(first)?, first, count)
    }

    fn checked_ram_slots(&self, range: FrameRange, first: usize, count: usize)
        -> Option<(CapabilityDescriptor, usize)>
    {
        if !range.ready || range.failed || range.quarantined || range.device
            || !range.contains(first.checked_add(count.checked_sub(1)?)?)
            || self.private_large_frame_key(range, first).is_some()
        {
            return None;
        }
        let start = first.checked_mul(PAGE_SIZE)?;
        let bytes = count.checked_mul(PAGE_SIZE)?;
        start.checked_add(bytes)?;
        if self.bootstrap_large_heap.is_some_and(|heap| heap.overlaps(start, bytes)) {
            return None;
        }
        Some((range.node?, first - range.base_page))
    }

    /// Fill a destination word from already prepared pool Frames. Each
    /// conversion range has its own node and radix, including at a boundary.
    pub(crate) fn read_ready_pool_frames(
        &self, first: usize, frames: &mut [CapabilityDescriptor],
    ) -> Result<(), CapabilityError> {
        let address = first.checked_mul(PAGE_SIZE).ok_or(CapabilityError::InvalidArgument)?;
        let bytes = frames.len().checked_mul(PAGE_SIZE).ok_or(CapabilityError::InvalidArgument)?;
        address.checked_add(bytes).ok_or(CapabilityError::InvalidArgument)?;
        if self.bootstrap_large_heap.is_some_and(|heap| heap.overlaps(address, bytes)) {
            return Err(CapabilityError::InvalidArgument);
        }
        let mut offset = 0;
        while offset < frames.len() {
            let page = first + offset;
            let range = self.frame_range(page).filter(|range| range.ready && !range.failed)
                .ok_or(CapabilityError::InvalidArgument)?;
            let node = range.node.ok_or(CapabilityError::InvalidArgument)?;
            let slot = page - range.base_page;
            let count = (range.page_count - slot).min(frames.len() - offset);
            for (index, frame) in frames[offset..offset + count].iter_mut().enumerate() {
                *frame = make_child_slot_descriptor(node, range.radix, slot + index);
            }
            offset += count;
        }
        Ok(())
    }

    pub(crate) fn ensure_alpha_frame_for_allocation(
        &mut self, page: usize, hint: Option<AllocationFrameHint>,
    ) -> Result<(), CapabilityError> {
        if hint.is_some_and(|hint| page < hint.first || page >= hint.end) {
            return Err(CapabilityError::InvalidArgument);
        }
        if let Some(range) = self.frame_range(page) {
            return self.complete_frame_range(range);
        }
        let address = page
            .checked_mul(PAGE_SIZE)
            .ok_or(CapabilityError::InvalidArgument)?;
        if self.bootstrap_large_heap.is_some_and(|heap| heap.overlaps(address, PAGE_SIZE)) {
            return Err(CapabilityError::PermissionDenied);
        }
        if self.delegated_range(address, PAGE_SIZE) {
            return Err(CapabilityError::PermissionDenied);
        }
        // Ordinary allocations must not select an overlapping device generic.
        let index = (0..self.initial_generic_count)
            .filter(|&index| {
                !self.initial_generics[index].is_device()
                    && self.source_range(index, address).is_some()
            })
            .min_by_key(|&index| self.initial_generics[index].size_radix)
            .ok_or(CapabilityError::InvalidArgument)?;
        self.materialize_frame_range_with_ceiling(index, address, hint)
    }

    pub(super) fn materialize_frame_range(
        &mut self,
        index: usize,
        address: usize,
    ) -> Result<(), CapabilityError> {
        self.materialize_frame_range_with_ceiling(index, address, None)
    }

    fn materialize_frame_range_with_ceiling(
        &mut self, index: usize, address: usize, hint: Option<AllocationFrameHint>,
    ) -> Result<(), CapabilityError> {
        if let Some(range) = self.frame_range(address >> PAGE_BITS) {
            return self.complete_frame_range(range);
        }
        self.ensure_metadata_capacity()?;
        let (start, end) = self
            .source_range(index, address)
            .ok_or(CapabilityError::InvalidArgument)?;
        let (base, radix) = sources::containing_block_with_ceiling(start, end, address,
            hint.map_or(PHYSICAL_CHUNK_RADIX, |hint| hint.max_bits))
            .ok_or(CapabilityError::InvalidArgument)?;
        let source = self.take_physical_source(index, base, radix)?;
        let range = FrameRange {
            base_page: base >> PAGE_BITS,
            page_count: 1 << (radix - PAGE_BITS),
            radix: (radix - PAGE_BITS).max(1),
            source,
            node: None,
            ready: false,
            failed: false,
            quarantined: false,
            device: self.initial_generics[index].is_device(),
        };
        self.physical_frames.insert(range.base_page, range);
        self.complete_frame_range(range)?;
        #[cfg(not(test))]
        if option_env!("NANAMI_ALLOCATION_FRAME_DIAG") == Some("1") {
            if let Some(hint) = hint {
                let legacy = sources::containing_block(start, end, address).unwrap().1;
                if radix < legacy {
                    use core::sync::atomic::{AtomicUsize, Ordering};
                    static REPORTS: AtomicUsize = AtomicUsize::new(0);
                    if REPORTS.fetch_add(1, Ordering::Relaxed) < 32 {
                        crate::force_info!("[memory.frames] bounded created={} previous-span={} allocation-pages={}",
                            range.page_count, 1usize << (legacy - PAGE_BITS), hint.end - hint.first);
                    }
                }
            }
        }
        Ok(())
    }

    fn complete_frame_range(&mut self, mut range: FrameRange) -> Result<(), CapabilityError> {
        if range.ready {
            return Ok(());
        }
        if range.node.is_some_and(|node| self.private_large.contains_node(node)) {
            self.complete_unmapped_private_large(range.node.unwrap())?;
            return Ok(());
        }
        if range.failed {
            return Err(CapabilityError::InvalidArgument);
        }
        if range.node.is_none() {
            self.ensure_metadata_capacity()?;
            let slot = self.capability_directory.allocate(&mut self.node_pool)?;
            self.node_pool.create_node(range.radix, slot)?;
            range.node = Some(slot.descriptor());
            self.physical_frames.insert(range.base_page, range);
        }
        // A failed batch may have installed some frames. Quarantine that range
        // instead of retrying the same conversion against occupied slots.
        let result = arch::generic::convert(
            range.source,
            CapabilityType::Frame,
            PAGE_BITS as Word,
            range.page_count as Word,
            range.node.unwrap(),
            0,
        );
        range.ready = result.is_ok();
        range.failed = result.is_err();
        self.physical_frames.insert(range.base_page, range);
        result
    }
}
