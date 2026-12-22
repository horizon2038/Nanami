//! Page-table backing pages have individual Generic owners. Revoking one owner
//! removes and resets its table without consuming another page of the bootstrap
//! pool. Only an unreachable address space may return its tables to this pool.
use super::*;

pub(super) struct PageTables {
    node: CapabilityDescriptor,
    generics: CapabilityDescriptor,
    initialized: usize,
    table_nodes: usize,
    generic_nodes: usize,
    free: Vec<usize>,
    by_address_space: BTreeMap<CapabilityDescriptor, Vec<usize>>,
}

impl PageTables {
    fn location(node: CapabilityDescriptor, slot: usize) -> (CapabilityDescriptor, usize) {
        (make_child_slot_descriptor(node, PAGE_TABLE_POOL_RADIX, slot / PAGE_TABLE_POOL_SLOTS),
         slot % PAGE_TABLE_POOL_SLOTS)
    }

    #[cfg(all(target_arch = "x86_64", feature = "alpha-entry"))]
    pub(super) fn roots(&self) -> [usize; 2] { [self.node, self.generics] }

    pub(super) fn table_descriptor(&self, slot: usize) -> CapabilityDescriptor {
        let (node, index) = Self::location(self.node, slot);
        make_child_slot_descriptor(node, PAGE_TABLE_POOL_RADIX, index)
    }
    pub(super) fn new(node: CapabilityDescriptor, generics: CapabilityDescriptor) -> Self {
        Self {
            node,
            generics,
            initialized: 0,
            table_nodes: 0,
            generic_nodes: 0,
            free: Vec::new(),
            by_address_space: BTreeMap::new(),
        }
    }

    pub(super) fn allocate(
        &mut self,
        source: CapabilityDescriptor,
        address_space: CapabilityDescriptor,
        depth: usize,
        reclaimable: bool,
    ) -> Result<(CapabilityDescriptor, usize), CapabilityError> {
        let slot = if let Some(slot) = self.free.pop() {
            slot
        } else {
            if self.initialized == PAGE_TABLE_POOL_SLOTS * PAGE_TABLE_POOL_SLOTS {
                return Err(CapabilityError::InvalidArgument);
            }
            let slot = self.initialized;
            let chunk = slot / PAGE_TABLE_POOL_SLOTS;
            // Both roots grow one leaf at a time, including before the heap
            // exists. Separate cursors retain a partially created pair.
            if chunk == self.table_nodes {
                arch::generic::convert(source, CapabilityType::Node, PAGE_TABLE_POOL_RADIX,
                    1, self.node, chunk)?;
                self.table_nodes += 1;
            }
            if chunk == self.generic_nodes {
                arch::generic::convert(source, CapabilityType::Node, PAGE_TABLE_POOL_RADIX,
                    1, self.generics, chunk)?;
                self.generic_nodes += 1;
                #[cfg(not(test))]
                if chunk != 0 {
                    crate::force_info!("[memory.page-tables] leaves={} live={} owners={}",
                        chunk + 1, self.initialized - self.free.len(), self.by_address_space.len());
                }
            }
            let (generics, index) = Self::location(self.generics, slot);
            arch::generic::convert(
                source,
                CapabilityType::Generic,
                PAGE_BITS as Word,
                1,
                generics,
                index as Word,
            )?;
            self.initialized += 1;
            slot
        };
        // Retain ownership even if conversion/mapping fails. Teardown can
        // safely revoke partially completed work; no live table is recycled.
        if reclaimable {
            self.by_address_space
                .entry(address_space)
                .or_default()
                .push(slot);
        }
        let (generics, index) = Self::location(self.generics, slot);
        let generic = make_child_slot_descriptor(generics, PAGE_TABLE_POOL_RADIX, index);
        let (node, _) = Self::location(self.node, slot);
        arch::generic::convert(
            generic,
            CapabilityType::PageTable,
            depth as Word,
            1,
            node,
            index as Word,
        )?;
        Ok((
            self.table_descriptor(slot),
            slot,
        ))
    }

    pub(super) fn release(&mut self, address_space: CapabilityDescriptor) -> CapabilityResult {
        let Some(slots) = self.by_address_space.get_mut(&address_space) else {
            return Ok(());
        };
        while let Some(&slot) = slots.last() {
            // Keep failed revocations owned and unavailable for reuse.
            let (generics, index) = Self::location(self.generics, slot);
            arch::node::revoke(generics, index as Word)?;
            slots.pop();
            self.free.push(slot);
        }
        self.by_address_space.remove(&address_space);
        Ok(())
    }
}
