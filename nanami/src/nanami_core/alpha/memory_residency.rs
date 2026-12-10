//! Bounded residency inspection, without materialization or permission changes.
use super::*;

impl Alpha {
    pub(super) fn handle_memory_residency_request(&self, request: OsRequestEvent)
        -> Result<(Word, Word), CapabilityError>
    {
        let fresh = request.arg3 == nanami_uapi::os::OS_MEMORY_RESIDENCY_FRESH_RANGE;
        if fresh && request.arg0 == 0 && request.arg1 == 0 && request.arg2 == 0 {
            self.processes.authorize_memory_inspection(request.identifier, request.identifier, false)?;
            return Ok((nanami_uapi::os::OS_MEMORY_FRESH_RANGE_MAGIC,
                nanami_uapi::os::OS_MEMORY_FRESH_RANGE_VERSION));
        }
        self.processes.authorize_memory_inspection(request.identifier, request.arg0, fresh)?;
        let base = request.arg1;
        let pages = request.arg2;
        if base == 0 || base & (PAGE_SIZE - 1) != 0 || pages == 0
            || pages > nanami_uapi::os::OS_MEMORY_RESIDENCY_PAGES || (request.arg3 != 0 && !fresh)
        {
            return Err(CapabilityError::InvalidArgument);
        }
        let end = base.checked_add(pages * PAGE_SIZE).ok_or(CapabilityError::InvalidArgument)?;
        let vm = self.processes.vm_space(request.arg0).ok_or(CapabilityError::InvalidArgument)?;
        if vm.has_uncertain_mappings(base, end) {
            return Err(CapabilityError::Fatal);
        }
        if fresh {
            // Ordinary residency intentionally ignores retained ownership that
            // has no recorded Frame. A fresh constructor cannot: failed UNMAP
            // or initialization can retain such active/deferred references.
            // Only the current trusted reaper can depend on this absence proof.
            let occupied = vm.has_backed_pages(base, end) || vm.has_device_pages(base, end)
                || self.processes.shared_memory_overlapping_range(request.arg0, base, end - base).is_some()
                || self.processes.lazy_mapping_overlaps(request.arg0, base, end)
                || self.processes.physical_ownership_overlaps(request.arg0, base, end);
            return Ok((Word::from(occupied), nanami_uapi::os::OS_MEMORY_FRESH_RANGE_REPLY_TAG | pages));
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
