use super::*;
use nun::capability_call::address_space::Attribute;

impl Alpha {
    pub(super) fn handle_mmio_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(usize, usize), CapabilityError> {
        let physical_address = request.arg0;
        let size_bytes = request.arg1;
        let mut stage = "validate";
        let mut page = 0usize;
        let result = (|| {
            let mapping = Attribute::from_bits(request.arg2)
                .filter(|attr| {
                    *attr == Attribute::NORMAL
                        || *attr == Attribute::BUFFERED
                        || *attr == Attribute::UNCACHED
                })
                .ok_or(CapabilityError::InvalidArgument)?;
            let pid = request.identifier;
            if pid == 0 {
                return Err(CapabilityError::PermissionDenied);
            }
            if size_bytes == 0 || (physical_address & (PAGE_SIZE - 1)) != 0 {
                return Err(CapabilityError::InvalidArgument);
            }

            let mapped_size = size_bytes
                .checked_add(PAGE_SIZE - 1)
                .map(|size| size & !(PAGE_SIZE - 1))
                .ok_or(CapabilityError::InvalidArgument)?;
            physical_address
                .checked_add(mapped_size)
                .ok_or(CapabilityError::InvalidArgument)?;
            let framebuffer = self.initial_framebuffer;
            if physical_address < framebuffer.address.saturating_add(framebuffer.size_bytes)
                && framebuffer.address < physical_address + mapped_size
            {
                self.release_boot_display()?;
            }
            let page_count = mapped_size / PAGE_SIZE;
            stage = "reserve-virtual";
            let (root_node, address_space, base_va, start_slot) = self
                .processes
                .reserve_process_heap(pid, page_count, PAGE_SIZE, PROCESS_FRAME_TOTAL_PAGES)?;
            stage = "frame-slots";
            self.ensure_process_frame_chunks(pid, root_node, start_slot, page_count)?;
            stage = "copy-frames";
            let mut i = 0usize;
            while i < page_count {
                page = i;
                // Firmware tables may span distinct initial generics. Resolve
                // each physical page, retaining one contiguous virtual mapping.
                let physical_page = physical_address + i * PAGE_SIZE;
                stage = "allocate-physical";
                let base_page = self
                    .memory
                    .allocate_physical_at(physical_page, PAGE_SIZE, true)?;
                if base_page * PAGE_SIZE != physical_page {
                    return Err(CapabilityError::InvalidArgument);
                }
                stage = "convert-frames";
                let (converted_base_index, skip_pages, _) = self
                    .memory
                    .ensure_alpha_frames_for_range_from_initial_generic(
                        physical_page,
                        PAGE_SIZE,
                        true,
                    )?;
                stage = "copy-frames";
                let source_frame = self
                    .memory
                    .physical_frame_descriptor_from_index(converted_base_index + skip_pages)
                    .ok_or(CapabilityError::InvalidArgument)?;
                let va = base_va + i * PAGE_SIZE;
                let frame = process_frame_descriptor(root_node, start_slot + i);
                let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::InvalidArgument)?;
                vm.record_device_page(va, crate::nanami_core::vm_space::DevicePage {
                    frame, canonical: source_frame, cache: mapping.bits(), maximum: 7, view: false,
                }).map_err(|_| CapabilityError::IllegalOperation)?;
                vm.confirm_unmapped(va);
                arch::node::copy(
                    process_frame_chunk_descriptor(
                        root_node,
                        (start_slot + i) / PROCESS_FRAME_CHUNK_PAGES,
                    ),
                    ((start_slot + i) % PROCESS_FRAME_CHUNK_PAGES) as Word,
                    source_frame,
                )?;
                i += 1;
            }

            stage = "map-frames";
            let mut j = 0usize;
            while j < page_count {
                page = j;
                let va = base_va + j * PAGE_SIZE;
                self.map_device_page(pid, address_space, va, 7)?;
                j += 1;
            }

            info!(
                "[mmio] granted pid={:>3} size={:#x} paddr={:#018x} vaddr={:#018x}",
                pid, mapped_size, physical_address, base_va
            );
            Ok((physical_address, base_va))
        })();
        if let Err(error) = &result {
            error!(
                "[mmio.err] pid={} paddr={:#x} bytes={:#x} stage={} page={} err={:?}",
                request.identifier, physical_address, size_bytes, stage, page, error
            );
        }
        result
    }
}
