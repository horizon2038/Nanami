//! Bounded supervised releases retain distinct one-page objects and scalar order.
use super::*;

impl Alpha {
    pub(super) fn handle_mapping_release_pages_request(
        &mut self, request: OsRequestEvent,
    ) -> Result<(Word, Word), CapabilityError> {
        use nanami_uapi::os::{OS_MAPPING_RELEASE_ALLOW_HOLES,
            OS_MAPPING_RELEASE_PAGES_MAGIC, OS_MAPPING_RELEASE_PAGES_MAX,
            OS_MAPPING_RELEASE_PAGES_VERSION};
        if request.identifier == 0 { return Err(CapabilityError::PermissionDenied); }
        if request.arg0 == 0 && request.arg1 == 0 && request.arg2 == 0 && request.arg3 == 0 {
            return Ok((OS_MAPPING_RELEASE_PAGES_MAGIC, OS_MAPPING_RELEASE_PAGES_VERSION));
        }
        if request.arg0 == 0 || request.arg0 == request.identifier
            || request.arg1 == 0 || request.arg1 & (PAGE_SIZE - 1) != 0
            || request.arg2 == 0 || request.arg2 > OS_MAPPING_RELEASE_PAGES_MAX
            || request.arg3 != 0 || request.arg1.checked_add(request.arg2 * PAGE_SIZE).is_none()
        {
            return Err(CapabilityError::InvalidArgument);
        }
        // Admission precedes the first effect. Each scalar call still performs
        // ordinary current ownership, UNMAP/TLB ACK and retained-backing checks.
        let target = self.processes.find_entry_by_pid(request.arg0)
            .ok_or(CapabilityError::InvalidArgument)?;
        if target.reaper_pid != request.identifier {
            return Err(CapabilityError::PermissionDenied);
        }
        for index in 0..request.arg2 {
            let single = OsRequestEvent { arg0: request.arg1 + index * PAGE_SIZE,
                arg1: PAGE_SIZE, arg2: request.arg0, arg3: OS_MAPPING_RELEASE_ALLOW_HOLES,
                ..request };
            if let Err(error) = self.handle_mapping_release_request(single) {
                return Ok((index, response_from_status_result(Err(error)).0));
            }
        }
        #[cfg(not(test))]
        if option_env!("NANAMI_MAPPING_RELEASE_PAGES_DIAG") == Some("1") {
            crate::force_info!("[mapping.release-pages] caller={} target={} pages={}",
                request.identifier, request.arg0, request.arg2);
        }
        Ok((request.arg2, 0))
    }
}
