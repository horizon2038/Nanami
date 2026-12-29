//! Untyped ranges retain large unused prefixes. RAM and MMIO use the same
//! demand-driven split; the buddy allocator independently tracks RAM ownership.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct PhysicalSource {
    pub(super) end: usize,
    pub(super) descriptor: CapabilityDescriptor,
}

impl MemoryManager {
    pub(super) fn initialize_physical_sources(&mut self) -> Result<(), CapabilityError> {
        for index in 0..self.initial_generic_count {
            let generic = self.initial_generics[index];
            if generic.size_radix < PAGE_BITS {
                continue;
            }
            let base = generic.address as usize;
            let end = base
                .checked_add(
                    checked_pow2(generic.size_radix as usize)
                        .ok_or(CapabilityError::InvalidArgument)?,
                )
                .ok_or(CapabilityError::InvalidArgument)?;
            let start = base
                .checked_add(self.initial_generic_delegated_bytes[index])
                .ok_or(CapabilityError::InvalidArgument)?;
            self.retain_source(
                index,
                start,
                PhysicalSource {
                    end,
                    descriptor: self.generic_descriptor_from_index(index),
                },
            );
        }
        Ok(())
    }

    fn retain_source(&mut self, index: usize, start: usize, source: PhysicalSource) {
        if start < source.end {
            self.physical_sources.insert((index, start), source);
        }
    }

    pub(super) fn source_range(&self, index: usize, address: usize) -> Option<(usize, usize)> {
        let (&(_, start), source) = self
            .physical_sources
            .range((index, 0)..=(index, address))
            .next_back()?;
        (address < source.end).then_some((start, source.end))
    }

    // The caller reserves metadata pool headroom before entering this method.
    // Advancing a source is committed after each successful conversion, so a
    // failed later allocation neither loses prefixes nor repeats conversions.
    pub(super) fn take_physical_source(
        &mut self,
        index: usize,
        address: usize,
        radix: usize,
    ) -> Result<CapabilityDescriptor, CapabilityError> {
        Ok(self
            .take_physical_source_slot(index, address, radix)?
            .descriptor())
    }

    pub(super) fn take_physical_source_slot(
        &mut self,
        index: usize,
        address: usize,
        radix: usize,
    ) -> Result<directory::Slot, CapabilityError> {
        let bytes = checked_pow2(radix).ok_or(CapabilityError::InvalidArgument)?;
        let (mut cursor, end) = self
            .source_range(index, address)
            .ok_or(CapabilityError::InvalidArgument)?;
        if address & (bytes - 1) != 0 || address.checked_add(bytes).is_none_or(|limit| limit > end)
        {
            return Err(CapabilityError::InvalidArgument);
        }
        while cursor < address {
            let prefix_radix =
                prefix_radix(cursor, address).ok_or(CapabilityError::InvalidArgument)?;
            let source = self.physical_sources[&(index, cursor)];
            let slot = self.capability_directory.allocate(&mut self.node_pool)?;
            arch::generic::convert(
                source.descriptor,
                CapabilityType::Generic,
                prefix_radix as Word,
                1,
                slot.node,
                slot.index as Word,
            )?;
            let next = cursor + (1usize << prefix_radix);
            self.physical_sources.remove(&(index, cursor));
            self.retain_source(
                index,
                cursor,
                PhysicalSource {
                    end: next,
                    descriptor: slot.descriptor(),
                },
            );
            self.retain_source(index, next, source);
            cursor = next;
        }
        let source = self.physical_sources[&(index, cursor)];
        let slot = self.capability_directory.allocate(&mut self.node_pool)?;
        arch::generic::convert(
            source.descriptor,
            CapabilityType::Generic,
            radix as Word,
            1,
            slot.node,
            slot.index as Word,
        )?;
        self.physical_sources.remove(&(index, cursor));
        self.retain_source(index, cursor + bytes, source);
        Ok(slot)
    }

    pub(super) fn ensure_metadata_capacity(&mut self) -> Result<(), CapabilityError> {
        if self.node_pool.remaining() >= directory::REFILL_RESERVE_BYTES {
            return Ok(());
        }
        self.node_pool = self.next_metadata_pool()?;
        Ok(())
    }

    pub(super) fn next_metadata_pool(&mut self) -> Result<NodePool, CapabilityError> {
        // Prefer 8 MiB to amortize directory work. Under fragmentation even
        // one process-sized extent can back the metadata for many MMIO maps.
        // Reserve whole, untyped RAM before converting it. Only after all
        // sizes fail do we consider revoking a completely idle Frame pool.
        for radix in (PROCESS_ARENA_RADIX..=FRAME_LEAF_POOL_RADIX).rev() {
            let bytes = 1usize << radix;
            let Some((index, base)) = self.reserve_metadata_extent(bytes)? else {
                continue;
            };
            let descriptor = match self.take_physical_source(index, base, radix) {
                Ok(descriptor) => descriptor,
                Err(error) => {
                    self.free_physical(base, bytes)?;
                    return Err(error);
                }
            };
            crate::info!(
                "memory: capability metadata pool expanded paddr={:#x} bytes={}",
                base, bytes
            );
            return Ok(NodePool::from_range(descriptor, bytes));
        }
        self.take_reclaimed_metadata_pool()
    }

    fn reserve_metadata_extent(
        &mut self,
        bytes: usize,
    ) -> Result<Option<(usize, usize)>, CapabilityError> {
        let allocator = self.physical_allocator.as_mut().ok_or(CapabilityError::InvalidArgument)?;
        for (&(index, start), source) in self.physical_sources.iter().rev() {
            if self.initial_generics[index].is_device() {
                continue;
            }
            let Some(last) = source.end.checked_sub(bytes).map(|base| base & !(bytes - 1)) else {
                continue;
            };
            if last < start {
                continue;
            }
            // Keep the low addresses available for ordinary allocations.
            if allocator.allocate_at(last, bytes, false).is_ok() {
                return Ok(Some((index, last)));
            }
            if start == last {
                continue;
            }
            // Search free buddy blocks instead of probing each busy address.
            match allocator.allocate_aligned_in_range(start, last, bytes) {
                Ok(block) => return Ok(Some((index, block.base_page * PAGE_SIZE))),
                Err(PhysicalAllocError::OutOfMemory) => {}
                Err(error) => return Err(map_physical_alloc_error(error)),
            }
        }
        Ok(None)
    }
}

fn prefix_radix(start: usize, end: usize) -> Option<usize> {
    let remaining = end.checked_sub(start)?;
    if remaining < PAGE_SIZE || start & (PAGE_SIZE - 1) != 0 || end & (PAGE_SIZE - 1) != 0 {
        return None;
    }
    Some((start.trailing_zeros() as usize).min(remaining.ilog2() as usize))
}

pub(super) fn containing_block(start: usize, end: usize, address: usize) -> Option<(usize, usize)> {
    containing_block_with_ceiling(start, end, address, PHYSICAL_CHUNK_RADIX)
}

pub(super) fn containing_block_with_ceiling(start: usize, end: usize, address: usize, maximum: usize) -> Option<(usize, usize)> {
    for radix in (PAGE_BITS..=maximum.min(PHYSICAL_CHUNK_RADIX)).rev() {
        let bytes = 1usize << radix;
        let base = address & !(bytes - 1);
        if base >= start && base.checked_add(bytes).is_some_and(|limit| limit <= end) {
            return Some((base, radix));
        }
    }
    None
}
