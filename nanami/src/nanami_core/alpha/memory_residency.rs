//! Bounded residency inspection, without materialization or permission changes.
use super::*;

impl Alpha {
    pub(super) fn handle_memory_residency_request(&self, request: OsRequestEvent)
        -> Result<(Word, Word), CapabilityError>
    {
        let target = self.processes.find_entry_by_pid(request.arg0)
            .ok_or(CapabilityError::InvalidArgument)?;
        if request.identifier == 0
            || (request.identifier != request.arg0 && target.reaper_pid != request.identifier)
        {
            return Err(CapabilityError::PermissionDenied);
        }
        let base = request.arg1;
        let pages = request.arg2;
        if base == 0 || base & (PAGE_SIZE - 1) != 0 || pages == 0
            || pages > nanami_uapi::os::OS_MEMORY_RESIDENCY_PAGES || request.arg3 != 0
        {
            return Err(CapabilityError::InvalidArgument);
        }
        let end = base.checked_add(pages * PAGE_SIZE).ok_or(CapabilityError::InvalidArgument)?;
        let vm = self.processes.vm_space(request.arg0).ok_or(CapabilityError::InvalidArgument)?;
        if vm.has_uncertain_mappings(base, end) {
            return Err(CapabilityError::Fatal);
        }
        let mut bitmap = 0;
        for index in 0..pages {
            if vm.find_frame(base + index * PAGE_SIZE).is_some() {
                bitmap |= 1 << index;
            }
        }
        Ok((bitmap, pages))
    }
}
