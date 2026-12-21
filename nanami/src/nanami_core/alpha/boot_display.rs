use super::*;
use crate::boot_display::{self, ADDRESS, PAGE_BITS, PAGE_SIZE};
use nun::capability_call::address_space::Attribute;

impl Alpha {
    pub fn configure_boot_display(
        &mut self,
        environment: &AlphaEnvironment,
    ) -> Result<(), CapabilityError> {
        if !boot_display::enabled() || environment.retired_launcher.process == 0 {
            return Ok(());
        }
        boot_display::write(format_args!(
            "Alpha heap ready; transferring boot display ownership"
        ));
        boot_display::bootstrap::release_borrow(environment)?;
        let framebuffer = environment.framebuffer;
        let pages = boot_display::pages(framebuffer).ok_or(CapabilityError::InvalidArgument)?;
        let physical = framebuffer.address & !(PAGE_SIZE - 1);
        // Canonical frames preserve unused Device prefixes for future MMIO requests.
        for page in 0..pages {
            self.memory
                .ensure_alpha_frames_for_range_from_initial_generic(
                    physical + page * PAGE_SIZE,
                    PAGE_SIZE,
                    true,
                )?;
        }
        let space = environment.capabilities.address_space;
        let attr = Attribute::READ | Attribute::WRITE | Attribute::UNCACHED;
        let vm = self.processes.alpha_vm_space_mut();
        let mut page = 0;
        while page < pages {
            let va = ADDRESS + page * PAGE_SIZE;
            let frame = self
                .memory
                .physical_frame_descriptor_from_index((physical >> PAGE_BITS) + page)
                .ok_or(CapabilityError::InvalidDescriptor)?;
            if let Some((node, slot, stride, left)) = self.memory.pool_slot_sequence(frame) {
                let limit = left.min(pages - page).min(64 - (va / PAGE_SIZE) % 64);
                let count = (0..limit).take_while(|&i| self.memory
                    .physical_frame_descriptor_from_index((physical >> PAGE_BITS) + page + i)
                    == Some(frame + i * stride)).count();
                if count >= 3 {
                    self.memory.ensure_page_tables(space, va, vm)?;
                    for i in 0..count {
                        vm.record_frame(va + i * PAGE_SIZE, frame + i * stride)
                            .map_err(|_| CapabilityError::Fatal)?;
                    }
                    let (status, done) = arch::address_space::map_range(space, va, attr, node, slot, count);
                    status?;
                    if done != count { return Err(CapabilityError::Fatal); }
                    page += count;
                    continue;
                }
            }
            self.memory.map_frame_with_attribute(space, frame, va, attr, vm)?;
            page += 1;
        }
        boot_display::attach(framebuffer);
        crate::force_info!("[boot] Alpha boot display ready; starting core services");
        Ok(())
    }

    pub(super) fn release_boot_display(&mut self) -> Result<(), CapabilityError> {
        if !boot_display::detach() {
            return Ok(());
        }
        let pages = boot_display::pages(self.initial_framebuffer)
            .ok_or(CapabilityError::InvalidArgument)?;
        let physical = self.initial_framebuffer.address & !(PAGE_SIZE - 1);
        for page in 0..pages {
            let frame = self
                .memory
                .physical_frame_descriptor_from_index((physical >> PAGE_BITS) + page)
                .ok_or(CapabilityError::InvalidDescriptor)?;
            let address = ADDRESS + page * PAGE_SIZE;
            arch::address_space::unmap(self.processes.alpha_entry().address_space, frame, address)?;
            self.processes.alpha_vm_space_mut().forget_frame(address);
        }
        Ok(())
    }
}
