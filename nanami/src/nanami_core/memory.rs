use alloc::{collections::BTreeMap, vec::Vec};

mod delegation;
mod directory;
pub use delegation::DelegationId;
#[cfg(test)]
pub use delegation::{DelegationInfo, DelegationState};
mod frames;
mod bootstrap_heap;
mod private_large;
pub(crate) use private_large::{PrivateLargeAllocation, PrivateLargeMapping};
mod page_tables;
mod sources;

use directory::{CapabilityDirectory, NodePool};
use frames::FrameRange;
use nanami_uapi::alpha::{AlphaEnvironment, MemoryResource, ALPHA_RESOURCE_CAPACITY};
use page_tables::PageTables;
use sources::PhysicalSource;

use crate::nanami_core::kernel_object::{self, KernelObjectKind};
use crate::nanami_core::physical_allocator::{
    PhysicalAllocError, PhysicalAllocator, PhysicalMemoryInfo, SourceRam,
};
use crate::nanami_core::vm_space::VmTracker;
use crate::nanami_utils::descriptor::{make_child_slot_descriptor, make_root_slot_descriptor};
use nun::{
    arch, capability_call::address_space::Attribute, CapabilityDescriptor, CapabilityError,
    CapabilityResult, CapabilityType, Word,
};

const PAGE_BITS: usize = 12;
const PAGE_SIZE: usize = 1 << PAGE_BITS;

// A materialized range contains at most 8 MiB. Neither the range index nor
// its capability directory has a fixed entry count tied to installed RAM.
const PHYSICAL_LEAF_RADIX: usize = 11;
const PHYSICAL_CHUNK_RADIX: usize = PAGE_BITS + PHYSICAL_LEAF_RADIX;
const PHYSICAL_CHUNK_SIZE: usize = 1 << PHYSICAL_CHUNK_RADIX;
pub(super) const FRAME_LEAF_POOL_RADIX: usize = PHYSICAL_CHUNK_RADIX;
pub(crate) const PHYSICAL_DIRECTORY_RADIX: usize = directory::DIRECTORY_RADIX;
const PAGE_TABLE_POOL_RADIX: usize = 10;
const PAGE_TABLE_POOL_SLOTS: usize = 1 << PAGE_TABLE_POOL_RADIX;
#[cfg(all(target_arch = "x86_64", feature = "alpha-entry"))]
pub(crate) const SUPERVISOR_POOLS: usize = 71;
const KERNEL_OBJECT_POOL_RADIX: usize = 27;
const PROCESS_ARENA_DIRECTORY_RADIX: usize = 12;
pub(super) const PROCESS_ARENA_DIRECTORY_SLOTS: usize = 1 << PROCESS_ARENA_DIRECTORY_RADIX;
const PROCESS_ARENA_RADIX: usize = 21;
// Sealed shared-VM threads need a management root and PCB and may have
// one isolated receiver. They have no private frame or page-table nodes.
const THREAD_ARENA_RADIX: usize = 18;

const PHYSICAL_GENERIC_DIRECTORY_SLOT_CANDIDATES: [usize; 4] = [1024, 1025, 1026, 1027];
const KERNEL_OBJECT_POOL_SLOT_CANDIDATES: [usize; 4] = [1028, 1029, 1030, 1031];
const INITIAL_FRAME_LEAF_POOL_SLOT_CANDIDATES: [usize; 4] = [1040, 1041, 1042, 1043];
const PHYSICAL_FRAME_DIRECTORY_SLOT_CANDIDATES: [usize; 4] = [1100, 1101, 1102, 1103];
const PAGE_TABLE_POOL_SLOT_CANDIDATES: [usize; 4] = [1200, 1201, 1202, 1203];
const PAGE_TABLE_GENERIC_SLOT_CANDIDATES: [usize; 4] = [1204, 1205, 1206, 1207];
const PROCESS_ARENA_DIRECTORY_SLOT_CANDIDATES: [usize; 4] = [1210, 1211, 1212, 1213];
const INITIAL_GENERIC_CAPACITY: usize = ALPHA_RESOURCE_CAPACITY;

struct ThreadArenas {
    shared: directory::Slot,
    // Exec can acquire a private VM while the root and PCB stay live.
    private: Option<directory::Slot>,
}

pub struct MemoryManager {
    pub root_descriptor: CapabilityDescriptor,
    pub root_radix: usize,
    kernel_object_generic: CapabilityDescriptor,
    capability_directory: CapabilityDirectory,
    node_pool: NodePool,
    bootstrap_frames: Option<FrameRange>,
    bootstrap_prefix_frames: Option<FrameRange>,
    bootstrap_large_heap: Option<bootstrap_heap::BootstrapHeapFrames>,
    physical_frames: BTreeMap<usize, FrameRange>,
    temporary_pool_aliases: Vec<(CapabilityDescriptor, usize)>,
    private_large: private_large::PrivateLarge,
    // Cache Frame identity, not contents, ownership or mapping authority.
    // Whole-range retirement for metadata invalidates both hints before revoke.
    ready_frame_range: core::cell::Cell<Option<FrameRange>>,
    ready_frame_range_other: core::cell::Cell<Option<FrameRange>>,
    #[cfg(test)]
    frame_range_index_lookups: core::cell::Cell<usize>,
    #[cfg(test)]
    frame_range_probes: core::cell::Cell<usize>,
    physical_sources: BTreeMap<(usize, usize), PhysicalSource>,
    page_tables: PageTables,
    process_arena_directory: CapabilityDescriptor,
    process_arenas_ready: [bool; PROCESS_ARENA_DIRECTORY_SLOTS],
    thread_arenas: BTreeMap<usize, ThreadArenas>,
    process_frame_arenas: BTreeMap<(usize, usize), directory::Slot>,
    // Additional frame nodes and private VMs acquired at exec use the same
    // size. Their Generic owners stay in Alpha's private directory.
    spare_frame_arenas: Vec<directory::Slot>,
    physical_allocator: Option<PhysicalAllocator>,
    initial_generics: [MemoryResource; INITIAL_GENERIC_CAPACITY],
    initial_generic_count: usize,
    initial_generic_consumed_bytes: [usize; INITIAL_GENERIC_CAPACITY],
    // Delegating a generic does not allocate its RAM. Keep the capability
    // watermark separate from the boot reservations used by the buddy allocator.
    initial_generic_delegated_bytes: [usize; INITIAL_GENERIC_CAPACITY],
    delegations: Vec<delegation::Delegation>,
}

impl MemoryManager {
    pub fn bootstrap(environment: &AlphaEnvironment) -> Result<Self, CapabilityError> {
        let root_descriptor = environment.capabilities.capability_space;
        let root_radix = environment.capabilities.root_radix;
        let bootstrap_generic_index = environment.bootstrap_resource;
        let resources = environment
            .memory_resources()
            .map_err(|_| CapabilityError::InvalidArgument)?;
        let mut initial_generic_consumed_bytes = [0usize; INITIAL_GENERIC_CAPACITY];
        if bootstrap_generic_index >= resources.len() {
            return Err(CapabilityError::InvalidArgument);
        }
        for (index, &resource) in resources.iter().enumerate() {
            resource
                .validate()
                .map_err(|_| CapabilityError::InvalidArgument)?;
            // A launcher may finish with a sub-page Node/Generic conversion.
            // Its partially occupied page cannot enter the page allocator or
            // the still-untyped frame source, even if the exact ABI watermark
            // is not page aligned. Future page-sized conversions skip this pad.
            initial_generic_consumed_bytes[index] = if resource.size_radix >= PAGE_BITS {
                resource
                    .consumed_bytes
                    .checked_add(PAGE_SIZE - 1)
                    .map(|value| value & !(PAGE_SIZE - 1))
                    .ok_or(CapabilityError::InvalidArgument)?
            } else {
                resource.consumed_bytes
            };
        }

        crate::info!("memory: create kernel object generic pool");
        let kernel_object_generic = create_generic_from_initial_generic(
            resources,
            root_descriptor,
            root_radix,
            bootstrap_generic_index,
            KERNEL_OBJECT_POOL_RADIX,
            &KERNEL_OBJECT_POOL_SLOT_CANDIDATES,
            &mut initial_generic_consumed_bytes,
        )?;
        crate::info!("kernel object generic={:#018x}", kernel_object_generic);
        crate::info!("memory: create initial frame leaf pool");
        let initial_frame_leaf_pool = create_generic_from_initial_generic(
            resources,
            root_descriptor,
            root_radix,
            bootstrap_generic_index,
            FRAME_LEAF_POOL_RADIX,
            &INITIAL_FRAME_LEAF_POOL_SLOT_CANDIDATES,
            &mut initial_generic_consumed_bytes,
        )?;
        crate::info!("initial frame leaf pool={:#018x}", initial_frame_leaf_pool);
        crate::info!("memory: create physical generic directory");
        let physical_generic_directory = create_root_node_from_initial_generic(
            resources,
            root_descriptor,
            root_radix,
            bootstrap_generic_index,
            PHYSICAL_DIRECTORY_RADIX,
            &PHYSICAL_GENERIC_DIRECTORY_SLOT_CANDIDATES,
            &mut initial_generic_consumed_bytes,
        )?;
        crate::info!(
            "physical generic directory={:#018x}",
            physical_generic_directory.descriptor
        );
        // Keep a single watermark for each Generic. Separate supervisor
        // CSpaces alias this node, never a COPY of either Generic slot.
        #[cfg(all(target_arch = "x86_64", feature = "alpha-entry"))]
        let (kernel_object_generic, initial_frame_leaf_pool) = if environment.platform.core_count > 1 {
            // The physical allocator registers the remaining extent in pages.
            // Leave its first byte page-aligned, even with only two Generics.
            const BITS: usize = 6;
            const _: () = assert!(kernel_object::node_memory_size_bits(BITS) >= PAGE_BITS);
            let node = create_root_node_from_initial_generic(
                resources, root_descriptor, root_radix, bootstrap_generic_index, BITS,
                &[SUPERVISOR_POOLS], &mut initial_generic_consumed_bytes,
            )?.descriptor;
            arch::node::movec(node, 0, kernel_object_generic)?;
            arch::node::movec(node, 1, initial_frame_leaf_pool)?;
            (make_child_slot_descriptor(node, BITS, 0), make_child_slot_descriptor(node, BITS, 1))
        } else { (kernel_object_generic, initial_frame_leaf_pool) };
        crate::info!("memory: create page-table pool node");
        let page_table_pool_node = create_root_node(
            root_descriptor,
            root_radix,
            kernel_object_generic,
            PAGE_TABLE_POOL_RADIX,
            &PAGE_TABLE_POOL_SLOT_CANDIDATES,
        )?;
        crate::info!("page-table pool node={:#018x}", page_table_pool_node);
        let page_table_generics = create_root_node(
            root_descriptor,
            root_radix,
            kernel_object_generic,
            PAGE_TABLE_POOL_RADIX,
            &PAGE_TABLE_GENERIC_SLOT_CANDIDATES,
        )?;
        crate::info!("memory: create process arena directory");
        let process_arena_directory = create_root_node(
            root_descriptor,
            root_radix,
            kernel_object_generic,
            PROCESS_ARENA_DIRECTORY_RADIX,
            &PROCESS_ARENA_DIRECTORY_SLOT_CANDIDATES,
        )?;
        crate::info!("process arena directory={:#018x}", process_arena_directory);

        Ok(Self {
            root_descriptor,
            root_radix,
            kernel_object_generic,
            capability_directory: CapabilityDirectory::new(physical_generic_directory.descriptor),
            node_pool: NodePool::new(initial_frame_leaf_pool),
            bootstrap_frames: None,
            bootstrap_prefix_frames: None,
            bootstrap_large_heap: None,
            physical_frames: BTreeMap::new(),
            temporary_pool_aliases: Vec::new(),
            private_large: private_large::PrivateLarge::new(environment.capabilities.address_space),
            ready_frame_range: core::cell::Cell::new(None),
            ready_frame_range_other: core::cell::Cell::new(None),
            #[cfg(test)]
            frame_range_index_lookups: core::cell::Cell::new(0),
            #[cfg(test)]
            frame_range_probes: core::cell::Cell::new(0),
            physical_sources: BTreeMap::new(),
            page_tables: PageTables::new(page_table_pool_node, page_table_generics),
            process_arena_directory,
            process_arenas_ready: [false; PROCESS_ARENA_DIRECTORY_SLOTS],
            thread_arenas: BTreeMap::new(),
            process_frame_arenas: BTreeMap::new(),
            spare_frame_arenas: Vec::new(),
            physical_allocator: None,
            initial_generics: environment.resources,
            initial_generic_count: resources.len(),
            initial_generic_consumed_bytes,
            initial_generic_delegated_bytes: initial_generic_consumed_bytes,
            delegations: Vec::new(),
        })
    }

    pub fn physical_page_index_from_address(&self, physical_address: usize) -> Option<usize> {
        Some(physical_address >> PAGE_BITS)
    }

    pub fn physical_frame_descriptor_from_index(
        &self,
        frame_index: usize,
    ) -> Option<CapabilityDescriptor> {
        let address = frame_index.checked_mul(PAGE_SIZE)?;
        if self.bootstrap_large_heap.is_some_and(|heap| heap.overlaps(address, PAGE_SIZE)) { return None; }
        let range = self.frame_range(frame_index)?;
        if let Some(key) = self.private_large_frame_key(range, frame_index) { return Some(key); }
        range.descriptor(frame_index)
    }

    pub fn frame_descriptor_from_physical(
        &mut self,
        physical_address: usize,
    ) -> Option<CapabilityDescriptor> {
        let frame_index = self.physical_page_index_from_address(physical_address)?;
        if self
            .ensure_alpha_frame_at_physical_index(frame_index)
            .is_err()
        {
            return None;
        }
        self.physical_frame_descriptor_from_index(frame_index)
    }

    pub fn map_frame(
        &mut self,
        address_space: CapabilityDescriptor,
        frame_descriptor: CapabilityDescriptor,
        virtual_address: usize,
        vm_space: &mut impl VmTracker,
    ) -> CapabilityResult {
        self.map_frame_with_attribute(
            address_space,
            frame_descriptor,
            virtual_address,
            Attribute::ALL,
            vm_space,
        )
    }

    pub fn map_frame_with_attribute(
        &mut self,
        address_space: CapabilityDescriptor,
        frame_descriptor: CapabilityDescriptor,
        virtual_address: usize,
        attribute: Attribute,
        vm_space: &mut impl VmTracker,
    ) -> CapabilityResult {
        if !vm_space.frame_mapping_allowed(virtual_address, frame_descriptor, attribute.bits()) {
            return Err(CapabilityError::PermissionDenied);
        }
        if private_large::is_slice_key(frame_descriptor) { return Err(CapabilityError::InvalidArgument); }
        if !vm_space.page_tables_ready(virtual_address) {
            self.ensure_page_tables(address_space, virtual_address, vm_space)?;
        }

        match arch::address_space::map(address_space, frame_descriptor, virtual_address, attribute)
        {
            Ok(()) | Err(CapabilityError::IllegalOperation) => {
                vm_space
                    .record_frame(virtual_address, frame_descriptor)
                    .map_err(|_| CapabilityError::InvalidArgument)?;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    pub fn map_frame_strict(
        &mut self,
        address_space: CapabilityDescriptor,
        frame_descriptor: CapabilityDescriptor,
        virtual_address: usize,
        vm_space: &mut impl VmTracker,
    ) -> CapabilityResult {
        self.map_frame_strict_with_attribute(address_space, frame_descriptor, virtual_address, Attribute::ALL, vm_space)
    }

    /// The owner has initialized a contiguous RAM run and reserved all VM
    /// records. Report partial progress to its publication transaction.
    pub(crate) fn map_initialized_frames(
        &mut self, space: CapabilityDescriptor, base: usize, attr: Attribute,
        node: CapabilityDescriptor, slot: usize, count: usize,
    ) -> (CapabilityResult, usize) {
        arch::address_space::map_range(space, base, attr, node, slot, count)
    }

    pub fn map_frame_strict_with_attribute(
        &mut self,
        address_space: CapabilityDescriptor,
        frame_descriptor: CapabilityDescriptor,
        virtual_address: usize,
        attribute: Attribute,
        vm_space: &mut impl VmTracker,
    ) -> CapabilityResult {
        if !vm_space.frame_mapping_allowed(virtual_address, frame_descriptor, attribute.bits()) {
            return Err(CapabilityError::PermissionDenied);
        }
        if private_large::is_slice_key(frame_descriptor) { return Err(CapabilityError::InvalidArgument); }
        if !vm_space.page_tables_ready(virtual_address) {
            self.ensure_page_tables(address_space, virtual_address, vm_space)?;
        }

        match arch::address_space::map(address_space, frame_descriptor, virtual_address, attribute) {
            Ok(()) => {
                vm_space
                    .record_frame(virtual_address, frame_descriptor)
                    .map_err(|_| CapabilityError::InvalidArgument)?;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    pub fn root_radix(&self) -> usize {
        self.root_radix
    }

    pub fn page_size(&self) -> usize {
        PAGE_SIZE
    }

    pub fn physical_memory_info(&self) -> Result<PhysicalMemoryInfo, CapabilityError> {
        self.physical_allocator
            .as_ref()
            .map(PhysicalAllocator::memory_info)
            .ok_or(CapabilityError::InvalidArgument)
    }

    pub fn kernel_object_generic(&self) -> CapabilityDescriptor {
        self.kernel_object_generic
    }

    /// Decode the slot sequence of an already owned pool Frame. The caller
    /// must compare *every* descriptor with live VM records and exclude device
    /// and large leaves. Namespace membership alone does not prove ownership.
    pub(crate) fn pool_slot_sequence(&self, frame: CapabilityDescriptor)
        -> Option<(usize, usize, usize, usize)>
    {
        use crate::nanami_utils::descriptor::descriptor_depth;
        if private_large::is_slice_key(frame) { return None; }
        let node = self.capability_directory.containing_leaf(frame)
            .or_else(|| self.bootstrap_frames.filter(|r| r.contains_descriptor(frame))?.node())
            .or_else(|| self.bootstrap_prefix_frames.filter(|r| r.contains_descriptor(frame))?.node())?;
        let depth = descriptor_depth(frame);
        let radix = depth.checked_sub(descriptor_depth(node))?;
        if radix == 0 || depth > nun::WORD_BITS { return None; }
        let shift = nun::WORD_BITS - depth;
        let slots = 1usize << radix;
        let slot = (frame >> shift) & (slots - 1);
        (make_child_slot_descriptor(node, radix, slot) == frame)
            .then_some((node, slot, 1 << shift, slots - slot))
    }

    /// Recognize permanent Alpha pool caps in already-resolved Frame metadata.
    /// This checks namespace/lifetime, not validity, rights or memory attributes.
    pub(super) fn is_pool_frame_descriptor(&self, frame: CapabilityDescriptor) -> bool {
        self.capability_directory.contains_descriptor(frame)
            || self
                .bootstrap_frames
                .is_some_and(|range| range.contains_descriptor(frame))
            || self.bootstrap_prefix_frames.is_some_and(|range| range.contains_descriptor(frame))
    }

    // A9N does not remove PTEs when a Frame cap is revoked. Pin cache aliases
    // independently of data ownership, including uncertain MAP/UNMAP attempts.
    pub(crate) fn retain_temporary_pool_alias(&mut self, frame: CapabilityDescriptor) -> CapabilityResult {
        let Some(node) = self.capability_directory.containing_leaf(frame) else { return Ok(()); };
        match self.temporary_pool_aliases.binary_search_by_key(&node, |entry| entry.0) {
            Ok(index) => {
                let count = &mut self.temporary_pool_aliases[index].1;
                *count = count.checked_add(1).ok_or(CapabilityError::InvalidArgument)?;
            }
            Err(index) => {
                self.temporary_pool_aliases.try_reserve(1).map_err(|_| CapabilityError::InvalidArgument)?;
                self.temporary_pool_aliases.insert(index, (node, 1));
            }
        }
        Ok(())
    }

    pub(crate) fn release_temporary_pool_alias(&mut self, frame: CapabilityDescriptor) {
        let Some(node) = self.capability_directory.containing_leaf(frame) else { return; };
        if let Ok(index) = self.temporary_pool_aliases.binary_search_by_key(&node, |entry| entry.0) {
            self.temporary_pool_aliases[index].1 = self.temporary_pool_aliases[index].1.saturating_sub(1);
        }
    }

    fn pool_has_temporary_aliases(&self, node: CapabilityDescriptor) -> bool {
        self.temporary_pool_aliases.binary_search_by_key(&node, |entry| entry.0)
            .is_ok_and(|index| self.temporary_pool_aliases[index].1 != 0)
    }

    fn create_arena(&mut self, radix: usize, slot: directory::Slot) -> Result<(), CapabilityError> {
        let bytes = 1usize << radix;
        self.ensure_metadata_capacity()?;
        if !self.node_pool.can_allocate(bytes, directory::REFILL_RESERVE_BYTES) {
            let mut next = self.next_metadata_pool()?;
            if next.remaining() == bytes {
                // A dedicated 2 MiB arena would empty the new pool. Keep
                // the current directory reserve for the next refill.
                return next.create_generic(radix, slot);
            }
            self.node_pool = next;
        }
        self.node_pool.create_generic(radix, slot)
    }

    fn allocate_directory_arena(&mut self, radix: usize) -> Result<directory::Slot, CapabilityError> {
        // Growing a directory branch can move the aligned arena start by
        // an entire arena. Check the fit after reserving the slot.
        self.ensure_metadata_capacity()?;
        let slot = self.capability_directory.allocate(&mut self.node_pool)?;
        self.create_arena(radix, slot)?;
        Ok(slot)
    }

    fn acquire_frame_arena(&mut self) -> Result<directory::Slot, CapabilityError> {
        match self.spare_frame_arenas.pop() {
            Some(slot) => Ok(slot),
            None => self.allocate_directory_arena(PROCESS_ARENA_RADIX),
        }
    }

    pub fn ensure_thread_arena(
        &mut self,
        root_slot: usize,
    ) -> Result<CapabilityDescriptor, CapabilityError> {
        if root_slot >= PROCESS_ARENA_DIRECTORY_SLOTS {
            return Err(CapabilityError::InvalidArgument);
        }
        // A fixed process arena also has room for the smaller thread root.
        if self.process_arenas_ready[root_slot] || self.thread_arenas.contains_key(&root_slot) {
            return self.process_arena_descriptor(root_slot);
        }
        let slot = self.allocate_directory_arena(THREAD_ARENA_RADIX)?;
        self.thread_arenas.insert(root_slot, ThreadArenas { shared: slot, private: None });
        Ok(slot.descriptor())
    }

    pub fn ensure_process_arena(
        &mut self,
        process_root_slot: usize,
    ) -> Result<CapabilityDescriptor, CapabilityError> {
        if process_root_slot >= PROCESS_ARENA_DIRECTORY_SLOTS {
            return Err(CapabilityError::InvalidArgument);
        }
        if !self.process_arenas_ready[process_root_slot] {
            if let Some(thread) = self.thread_arenas.get(&process_root_slot) {
                if let Some(slot) = thread.private {
                    return Ok(slot.descriptor());
                }
                // A vfork child may exec at a different thread slot on each
                // launch. Borrow a full arena only until this child is reaped.
                let slot = self.acquire_frame_arena()?;
                self.thread_arenas.get_mut(&process_root_slot).unwrap().private = Some(slot);
                return Ok(slot.descriptor());
            }
            // Arenas are long-lived but reusable by root slot. Do not consume
            // the fixed bootstrap pool for every concurrent process: refill
            // from buddy-reserved, still-untyped RAM using the existing pool.
            self.create_arena(
                PROCESS_ARENA_RADIX,
                directory::Slot {
                    node: self.process_arena_directory,
                    index: process_root_slot,
                },
            )?;
            self.process_arenas_ready[process_root_slot] = true;
        }
        self.process_arena_descriptor(process_root_slot)
    }

    pub fn process_arena_descriptor(
        &self,
        process_root_slot: usize,
    ) -> Result<CapabilityDescriptor, CapabilityError> {
        if self.process_arenas_ready.get(process_root_slot) != Some(&true) {
            return self.thread_arenas.get(&process_root_slot)
                .map(|a| a.private.unwrap_or(a.shared).descriptor())
                .ok_or(CapabilityError::InvalidArgument);
        }
        Ok(make_child_slot_descriptor(
            self.process_arena_directory,
            PROCESS_ARENA_DIRECTORY_RADIX,
            process_root_slot,
        ))
    }

    pub fn reset_process_arena(&mut self, process_root_slot: usize) -> Result<(), CapabilityError> {
        // After a shared task execs, its original root and PCB still
        // belong to the small arena. Reset both owners before slot reuse.
        let private = if let Some(thread) = self.thread_arenas.get(&process_root_slot) {
            arch::node::revoke(thread.shared.node, thread.shared.index as Word)?;
            let Some(slot) = thread.private else { return Ok(()); };
            arch::node::revoke(slot.node, slot.index as Word)?;
            Some(slot)
        } else {
            if self.process_arenas_ready.get(process_root_slot) != Some(&true) {
                return Ok(());
            }
            arch::node::revoke(self.process_arena_directory, process_root_slot as Word)?;
            None
        };
        let groups = (process_root_slot, 0)..=(process_root_slot, usize::MAX);
        let mut count = usize::from(private.is_some());
        for (_, slot) in self.process_frame_arenas.range(groups.clone()) {
            // Leave the whole set assigned on a partial or uncertain
            // revoke. A retry must never touch another process's nodes.
            arch::node::revoke(slot.node, slot.index as Word)?;
            count += 1;
        }
        // Every Generic is empty again. If the spare list cannot grow,
        // keep the old root's entries for its own next use.
        if count != 0 && self.spare_frame_arenas.try_reserve(count).is_ok() {
            let first = self.spare_frame_arenas.len();
            for (_, slot) in self.process_frame_arenas.extract_if(groups, |_, _| true) {
                self.spare_frame_arenas.push(slot);
            }
            // The next VM normally constructs frame groups in ascending order.
            self.spare_frame_arenas[first..].reverse();
            if let Some(slot) = private {
                self.thread_arenas.get_mut(&process_root_slot).unwrap().private = None;
                self.spare_frame_arenas.push(slot);
            }
        }
        Ok(())
    }

    pub fn process_frame_arena(
        &mut self,
        root_slot: usize,
        chunk: usize,
        node_radix: usize,
    ) -> Result<CapabilityDescriptor, CapabilityError> {
        let primary = if self.process_arenas_ready.get(root_slot) == Some(&true) {
            self.process_arena_descriptor(root_slot)?
        } else {
            self.thread_arenas.get(&root_slot).and_then(|a| a.private)
                .ok_or(CapabilityError::InvalidArgument)?.descriptor()
        };
        if node_radix >= PROCESS_ARENA_RADIX {
            return Err(CapabilityError::InvalidArgument);
        }
        let node_bits = kernel_object::node_memory_size_bits(node_radix);
        if node_bits >= PROCESS_ARENA_RADIX {
            return Err(CapabilityError::InvalidArgument);
        }
        // Keep half the primary arena for PCB/root/exec objects. Larger VMs
        // acquire frame-node metadata lazily, without enlarging every process.
        let inline_chunks = (1 << (PROCESS_ARENA_RADIX - 1)) >> node_bits;
        if chunk < inline_chunks {
            return Ok(primary);
        }
        let group = (chunk - inline_chunks) >> (PROCESS_ARENA_RADIX - node_bits);
        if let Some(slot) = self.process_frame_arenas.get(&(root_slot, group)) {
            return Ok(slot.descriptor());
        }
        let slot = self.acquire_frame_arena()?;
        let source = slot.descriptor();
        self.process_frame_arenas.insert((root_slot, group), slot);
        Ok(source)
    }

    pub fn initialize_physical_allocator(&mut self) -> Result<(), CapabilityError> {
        let mut allocator = PhysicalAllocator::new();
        let count = self.initial_generic_count;

        for i in 0..count {
            let g = self.initial_generics[i];
            if g.size_radix < PAGE_BITS {
                continue;
            }
            if g.is_device() {
                continue;
            }
            let size_bytes = 1usize << g.size_radix;
            if size_bytes < PAGE_SIZE {
                continue;
            }

            let consumed = self
                .initial_generic_consumed_bytes_for_index(i)
                .min(size_bytes);
            if consumed != 0 {
                allocator
                    .add_region(g.address as usize, consumed, g.is_device(), true)
                    .map_err(map_physical_alloc_error)?;
            }
            if consumed < size_bytes {
                let mut free_start = (g.address as usize).saturating_add(consumed);
                let mut free_size = size_bytes - consumed;
                if free_start == 0 {
                    let reserved = PAGE_SIZE.min(free_size);
                    allocator
                        .add_region(0, reserved, g.is_device(), true)
                        .map_err(map_physical_alloc_error)?;
                    free_start = free_start.saturating_add(reserved);
                    free_size -= reserved;
                }
                if free_size == 0 {
                    continue;
                }
                allocator
                    .add_region(free_start, free_size, g.is_device(), false)
                    .map_err(map_physical_alloc_error)?;
            }
        }

        self.initialize_physical_sources()?;
        self.physical_allocator = Some(allocator);
        Ok(())
    }

    pub fn allocate_physical_at(
        &mut self,
        physical_address: usize,
        size_bytes: usize,
        allow_device: bool,
    ) -> Result<usize, CapabilityError> {
        let allocation_result = {
            let allocator = self
                .physical_allocator
                .as_mut()
                .ok_or(CapabilityError::InvalidArgument)?;
            allocator.allocate_at(physical_address, size_bytes, allow_device)
        };
        match allocation_result {
            Ok(allocation) => Ok(allocation.base_page),
            Err(PhysicalAllocError::OutOfMemory) if allow_device => {
                if self.initial_range_is_device(physical_address, size_bytes) {
                    return self
                        .physical_page_index_from_address(physical_address)
                        .ok_or(CapabilityError::InvalidArgument);
                }
                Err(CapabilityError::InvalidArgument)
            }
            Err(e) => Err(map_physical_alloc_error(e)),
        }
    }

    pub fn allocate_page_aligned_ram(&mut self, size_bytes: usize) -> Result<usize, CapabilityError> {
        self.physical_allocator.as_mut()
            .ok_or(CapabilityError::InvalidArgument)?
            .allocate_page_aligned_ram(size_bytes)
            .map(|allocation| allocation.base_page)
            .map_err(map_physical_alloc_error)
    }

    pub(crate) fn allocate_source_ram(&mut self, bytes: usize) -> Result<SourceRam, CapabilityError> {
        self.physical_allocator.as_mut()
            .ok_or(CapabilityError::InvalidArgument)?
            .allocate_source_ram(bytes)
            .map_err(map_physical_alloc_error)
    }

    pub fn allocate_physical_any(&mut self, size_bytes: usize) -> Result<usize, CapabilityError> {
        let allocator = self
            .physical_allocator
            .as_mut()
            .ok_or(CapabilityError::InvalidArgument)?;
        let allocation = allocator
            .allocate_any(size_bytes)
            .map_err(map_physical_alloc_error)?;
        Ok(allocation.base_page)
    }

    pub fn free_physical(
        &mut self,
        physical_address: usize,
        size_bytes: usize,
    ) -> Result<(), CapabilityError> {
        self.prepare_private_large_free(physical_address, size_bytes)?;
        if self.bootstrap_large_heap.is_some_and(|heap| heap.overlaps(physical_address, size_bytes)) {
            return Err(CapabilityError::PermissionDenied);
        }
        if self
            .delegations
            .iter()
            .any(|delegation| delegation.overlaps(physical_address, size_bytes))
        {
            return Err(CapabilityError::PermissionDenied);
        }
        let allocator = self
            .physical_allocator
            .as_mut()
            .ok_or(CapabilityError::InvalidArgument)?;
        allocator
            .free(physical_address, size_bytes)
            .map_err(map_physical_alloc_error)
    }

    pub fn allocate_process_frames(
        &mut self,
        destination_frame_node: CapabilityDescriptor,
        destination_frame_node_radix: usize,
        destination_base_slot: usize,
        count: usize,
    ) -> Result<Vec<usize>, CapabilityError> {
        let max_slots = 1usize << destination_frame_node_radix;
        if destination_base_slot + count > max_slots {
            return Err(CapabilityError::InvalidArgument);
        }

        if self.physical_allocator.is_none() {
            return Err(CapabilityError::InvalidArgument);
        }

        let mut allocated = Vec::with_capacity(count);
        let mut copied = 0usize;
        while copied < count {
            let dst_slot = destination_base_slot + copied;
            let frame_index = self.allocate_process_frame(
                destination_frame_node,
                destination_frame_node_radix,
                dst_slot,
            )?;
            allocated.push(frame_index);
            copied += 1;
        }
        Ok(allocated)
    }

    /// Demand faults and ELF construction need one page, not a temporary Vec.
    pub fn allocate_process_frame(
        &mut self,
        destination_frame_node: CapabilityDescriptor,
        destination_frame_node_radix: usize,
        destination_slot: usize,
    ) -> Result<usize, CapabilityError> {
        if destination_slot >= (1usize << destination_frame_node_radix) {
            return Err(CapabilityError::InvalidArgument);
        }
        let frame_index = self.allocate_physical_any(PAGE_SIZE)?;
        if let Err(error) = self.copy_alpha_frame_to_process_node(
            frame_index,
            destination_frame_node,
            destination_frame_node_radix,
            destination_slot,
        ) {
            crate::info!(
                "[frame.copy.err] pfn={:#x} dst_node={:#018x} dst_slot={:>6} err={:?}",
                frame_index,
                destination_frame_node,
                destination_slot,
                error
            );
            let _ = self.free_physical(frame_index * PAGE_SIZE, PAGE_SIZE);
            return Err(error);
        }
        Ok(frame_index)
    }

    pub fn copy_alpha_frame_to_process_node(
        &mut self,
        physical_frame_index: usize,
        destination_frame_node: CapabilityDescriptor,
        destination_frame_node_radix: usize,
        destination_slot: usize,
    ) -> Result<CapabilityDescriptor, CapabilityError> {
        if destination_slot >= (1usize << destination_frame_node_radix) {
            return Err(CapabilityError::InvalidArgument);
        }

        self.ensure_alpha_frame_at_physical_index(physical_frame_index)?;
        let source_frame = self
            .physical_frame_descriptor_from_index(physical_frame_index)
            .ok_or(CapabilityError::InvalidArgument)?;

        arch::node::copy(
            destination_frame_node,
            destination_slot as Word,
            source_frame,
        )?;

        Ok(make_child_slot_descriptor(
            destination_frame_node,
            destination_frame_node_radix,
            destination_slot,
        ))
    }

    pub fn ensure_alpha_frames_for_range_from_initial_generic(
        &mut self,
        physical_address: usize,
        size_bytes: usize,
        prefer_device: bool,
    ) -> Result<(usize, usize, usize), CapabilityError> {
        if size_bytes == 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        if self.bootstrap_large_heap.is_some_and(|heap| heap.overlaps(physical_address, size_bytes)) {
            return Err(CapabilityError::PermissionDenied);
        }

        let page_base = physical_address & !(PAGE_SIZE - 1);
        let offset = physical_address - page_base;
        let total_span = offset
            .checked_add(size_bytes)
            .ok_or(CapabilityError::InvalidArgument)?;
        let page_count = total_span
            .checked_add(PAGE_SIZE - 1)
            .ok_or(CapabilityError::InvalidArgument)?
            / PAGE_SIZE;
        let requested_end = page_base
            .checked_add(page_count * PAGE_SIZE)
            .ok_or(CapabilityError::InvalidArgument)?;
        if self.delegated_range(page_base, requested_end - page_base) {
            return Err(CapabilityError::PermissionDenied);
        }

        let mut selected: Option<(usize, usize)> = None;
        for pass_device_only in [prefer_device, false] {
            let mut i = 0usize;
            while i < self.initial_generic_count {
                let g = self.initial_generics[i];
                if pass_device_only && !g.is_device() {
                    i += 1;
                    continue;
                }
                let start = g.address as usize;
                let size = 1usize << g.size_radix;
                let end = start.saturating_add(size);
                if physical_address >= start && requested_end <= end {
                    match selected {
                        None => selected = Some((i, size)),
                        Some((_, best_size)) if size < best_size => selected = Some((i, size)),
                        _ => {}
                    }
                }
                i += 1;
            }
            if selected.is_some() {
                break;
            }
        }

        let (generic_idx, _) = selected.ok_or(CapabilityError::InvalidArgument)?;
        let requested_base_page = page_base >> PAGE_BITS;
        for offset in 0..page_count {
            if self.frame_range(requested_base_page + offset).is_none() {
                self.materialize_frame_range(
                    generic_idx,
                    (requested_base_page + offset) << PAGE_BITS,
                )?;
            }
            self.ensure_alpha_frame_at_physical_index(requested_base_page + offset)?;
        }
        Ok((requested_base_page, 0, page_count))
    }

    pub(crate) fn ensure_page_tables(
        &mut self,
        address_space: CapabilityDescriptor,
        virtual_address: usize,
        vm_space: &mut impl VmTracker,
    ) -> CapabilityResult {
        // This hint proves an existing 4K leaf table, independently of which
        // Frames currently occupy it. Leaf UNMAP preserves the table; huge
        // transitions explicitly invalidate the hint. Reuse the same proof
        // as map_frame even for callers that prepare their own MAP.
        if vm_space.page_tables_ready(virtual_address) {
            return Ok(());
        }
        self.ensure_page_tables_for_leaf(address_space, virtual_address, PAGE_BITS, vm_space)
    }

    pub(crate) fn ensure_page_tables_for_leaf(
        &mut self, address_space: CapabilityDescriptor, virtual_address: usize,
        leaf_bits: usize, vm_space: &mut impl VmTracker,
    ) -> CapabilityResult {
        loop {
            let depth =
                arch::address_space::get_unset_depth(address_space, virtual_address, leaf_bits)?;
            if depth == 0 {
                return Ok(());
            }
            if depth > 3 {
                return Err(CapabilityError::InvalidDepth);
            }

            let (page_table, slot) = self.page_tables.allocate(
                self.kernel_object_generic,
                address_space,
                depth,
                // Bootstrap tables are permanent: ownership metadata must
                // not use the Alpha heap before it exists.
                self.physical_allocator.is_some(),
            )?;
            let attr = Attribute::ALL;
            match arch::address_space::map(address_space, page_table, virtual_address, attr) {
                Ok(()) => {
                    vm_space
                        .record_page_table(virtual_address, slot)
                        .map_err(|_| CapabilityError::InvalidArgument)?;
                }
                Err(CapabilityError::IllegalOperation) => continue,
                Err(e) => {
                    crate::info!(
                        "[pt.map.err] addr={:#018x} depth={:>2} pt={:#018x} err={:?}",
                        virtual_address,
                        depth,
                        page_table,
                        e
                    );
                    return Err(e);
                }
            }
        }
    }

    /// The caller must first destroy the address space, after stopping every
    /// task using it. Reclaiming a live table could corrupt another process.
    pub fn release_page_tables(&mut self, address_space: CapabilityDescriptor) -> CapabilityResult {
        self.page_tables.release(address_space)?;
        self.private_large.retire_space(address_space);
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct RootNodeAllocation {
    descriptor: CapabilityDescriptor,
}

fn create_root_node_from_initial_generic(
    resources: &[MemoryResource],
    root_descriptor: CapabilityDescriptor,
    root_radix: usize,
    generic_index: usize,
    node_radix: usize,
    slot_candidates: &[usize],
    initial_generic_consumed_bytes: &mut [usize; INITIAL_GENERIC_CAPACITY],
) -> Result<RootNodeAllocation, CapabilityError> {
    let required_size_bits = kernel_object::memory_size_bits(KernelObjectKind::Node, node_radix)
        .ok_or(CapabilityError::InvalidArgument)?;
    let g = *resources
        .get(generic_index)
        .ok_or(CapabilityError::InvalidArgument)?;
    if g.is_device() || g.size_radix < required_size_bits {
        return Err(CapabilityError::InvalidArgument);
    }
    let consumed_bytes = initial_generic_consumed_bytes[generic_index];
    let (_, new_consumed_bytes) =
        next_initial_generic_allocation(g, consumed_bytes, required_size_bits)
            .ok_or(CapabilityError::InvalidArgument)?;
    let generic = g.capability;
    crate::info!(
        "root-node source generic idx={:>3} addr={:#018x} size_radix={:>2} node_radix={:>2} required_radix={:>2}",
        generic_index,
        g.address as usize,
        g.size_radix,
        node_radix,
        required_size_bits
    );
    let descriptor = create_root_node(
        root_descriptor,
        root_radix,
        generic,
        node_radix,
        slot_candidates,
    )?;
    initial_generic_consumed_bytes[generic_index] = new_consumed_bytes;
    Ok(RootNodeAllocation { descriptor })
}

fn create_generic_from_initial_generic(
    resources: &[MemoryResource],
    root_descriptor: CapabilityDescriptor,
    root_radix: usize,
    generic_index: usize,
    generic_radix: usize,
    slot_candidates: &[usize],
    initial_generic_consumed_bytes: &mut [usize; INITIAL_GENERIC_CAPACITY],
) -> Result<CapabilityDescriptor, CapabilityError> {
    let g = *resources
        .get(generic_index)
        .ok_or(CapabilityError::InvalidArgument)?;
    if g.is_device() || g.size_radix < generic_radix {
        return Err(CapabilityError::InvalidArgument);
    }
    let consumed_bytes = initial_generic_consumed_bytes[generic_index];
    let (_, new_consumed_bytes) = next_initial_generic_allocation(g, consumed_bytes, generic_radix)
        .ok_or(CapabilityError::InvalidArgument)?;
    let source = g.capability;
    for slot in slot_candidates {
        match arch::generic::convert(
            source,
            CapabilityType::Generic,
            generic_radix as Word,
            1,
            root_descriptor,
            *slot as Word,
        ) {
            Ok(()) => {
                initial_generic_consumed_bytes[generic_index] = new_consumed_bytes;
                return Ok(make_root_slot_descriptor(root_radix, *slot));
            }
            Err(CapabilityError::InvalidArgument) => continue,
            Err(error) => return Err(error),
        }
    }
    Err(CapabilityError::InvalidArgument)
}

impl MemoryManager {
    #[inline(always)]
    fn generic_descriptor_from_index(&self, index: usize) -> CapabilityDescriptor {
        self.initial_generics[index].capability
    }

    fn initial_generic_consumed_bytes_for_index(&self, index: usize) -> usize {
        self.initial_generic_consumed_bytes
            .get(index)
            .copied()
            .unwrap_or(0)
    }

    pub fn initial_generic_consumed_bytes_for_public(&self, index: usize) -> usize {
        self.initial_generic_consumed_bytes_for_index(index)
    }

    fn initial_range_is_device(&self, physical_address: usize, size_bytes: usize) -> bool {
        if size_bytes == 0 {
            return false;
        }
        let requested_end = physical_address.saturating_add(size_bytes);
        let mut i = 0usize;
        while i < self.initial_generic_count {
            let g = self.initial_generics[i];
            let start = g.address as usize;
            let end = start.saturating_add(1usize << g.size_radix);
            if physical_address >= start && requested_end <= end {
                return g.is_device();
            }
            i += 1;
        }
        false
    }
}

fn create_root_node(
    root_descriptor: CapabilityDescriptor,
    root_radix: usize,
    generic: CapabilityDescriptor,
    node_radix: usize,
    slot_candidates: &[usize],
) -> Result<CapabilityDescriptor, CapabilityError> {
    for slot in slot_candidates {
        crate::info!("radix={:>2} slot={:>5}", node_radix, slot);
        match arch::generic::convert(
            generic,
            CapabilityType::Node,
            node_radix as Word,
            1,
            root_descriptor,
            *slot as Word,
        ) {
            Ok(()) => {
                crate::info!("radix={:>2} slot={:>5}", node_radix, slot);
                return Ok(make_root_slot_descriptor(root_radix, *slot));
            }
            Err(CapabilityError::InvalidArgument) => continue,
            Err(e) => return Err(e),
        }
    }

    Err(CapabilityError::InvalidArgument)
}

fn map_physical_alloc_error(error: PhysicalAllocError) -> CapabilityError {
    match error {
        PhysicalAllocError::InvalidArgument => CapabilityError::InvalidArgument,
        PhysicalAllocError::PermissionDenied => CapabilityError::PermissionDenied,
        PhysicalAllocError::OutOfMemory => CapabilityError::InvalidArgument,
    }
}

fn checked_align_up(value: usize, align: usize) -> Option<usize> {
    debug_assert!(align.is_power_of_two());
    value.checked_add(align - 1).map(|v| v & !(align - 1))
}

fn checked_pow2(bits: usize) -> Option<usize> {
    1usize.checked_shl(bits as u32)
}

fn next_initial_generic_allocation(
    generic: MemoryResource,
    consumed_bytes: usize,
    required_size_bits: usize,
) -> Option<(usize, usize)> {
    let base = generic.address as usize;
    let size = checked_pow2(generic.size_radix as usize)?;
    let end = base.checked_add(size)?;
    let unit = checked_pow2(required_size_bits)?;
    let current = base.checked_add(consumed_bytes.min(size))?;
    let allocation_base = checked_align_up(current, unit)?;
    let allocation_end = allocation_base.checked_add(unit)?;
    if allocation_end > end {
        return None;
    }
    Some((allocation_base, allocation_end - base))
}
