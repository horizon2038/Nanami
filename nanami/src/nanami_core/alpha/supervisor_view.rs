//! A supervisor may execute with the same user page tables as one of its
//! sealed tasks. The inverse mapping is never installed. No VM policy lives
//! here: this only confirms residency, RAM type and actual leaf permissions.
use super::*;

impl Alpha {
    pub(super) fn handle_supervisor_view(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(Word, Word), CapabilityError> {
        let pid = request.arg0;
        let (start, pages, rights) = (request.arg1, request.arg2, request.arg3);
        if !nanami_uapi::os::valid_supervisor_range(start, pages, rights) {
            return Err(CapabilityError::InvalidArgument);
        }
        self.processes.authorize_memory_inspection(request.identifier, pid, true)?;
        let space = self.processes.memory_context(pid).ok_or(CapabilityError::InvalidArgument)?;
        let caller = self.processes.memory_context(request.identifier)
            .ok_or(CapabilityError::PermissionDenied)?;
        if pages != 0 {
            let vm = self.processes.vm_space(pid).ok_or(CapabilityError::InvalidArgument)?;
            let end = start + pages * PAGE_SIZE;
            if vm.has_device_pages(start, end)
                || self.processes.shared_memory_overlapping_range(pid, start, end - start).is_some()
                || (start..end).step_by(PAGE_SIZE).any(|page| {
                    vm.find_frame(page).is_none() || vm.hardware_permissions(page) & rights != rights
                        || (rights & 2 != 0 && vm.private_page_shared(page))
                })
            {
                return Err(CapabilityError::PermissionDenied);
            }
        }
        let base = self.memory.supervisor_view(space.address_space, caller.address_space)?;
        Ok((base, pages))
    }
}
