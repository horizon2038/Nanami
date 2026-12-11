//! Batched independent RAM owners: a request quantum, not an ownership extent.
use super::*;
use nanami_uapi::os::{OS_MEMORY_PAGES_MAGIC, OS_MEMORY_PAGES_MAX, OS_MEMORY_PAGES_VERSION};

impl Alpha {
    pub(super) fn handle_memory_pages_request(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(Word, Word), CapabilityError> {
        let pid = request.identifier;
        let entry = self.processes.find_entry_by_pid(pid)
            .filter(|entry| !entry.exited && !entry.resource_quarantined && !entry.capabilities_sealed)
            .ok_or(CapabilityError::PermissionDenied)?;
        if pid == 0 {
            return Err(CapabilityError::PermissionDenied);
        }
        if request.arg0 == 0 && request.arg1 == 0 && request.arg2 == 0 && request.arg3 == 0 {
            return Ok((OS_MEMORY_PAGES_MAGIC, OS_MEMORY_PAGES_VERSION));
        }
        let output = request.arg0;
        let count = request.arg1;
        if output == 0 || output & (PAGE_SIZE - 1) != 0
            || output.checked_add(PAGE_SIZE).is_none()
            || count == 0 || count > OS_MEMORY_PAGES_MAX || request.arg2 == 0 || request.arg3 != 0
        {
            return Err(CapabilityError::InvalidArgument);
        }
        // A permanent native window, never a returning stack pointer, a device,
        // an immutable snapshot or part of a larger indivisible reservation.
        let reservation = self.processes.shared_memory_reservation(pid, output, 1)
            .filter(|reservation| !reservation.is_device())
            .ok_or(CapabilityError::InvalidArgument)?;
        if reservation.immutable_source()
            || self.processes.vm_space(pid).is_none_or(|vm| vm.permissions(output) & 2 == 0)
        {
            return Err(CapabilityError::PermissionDenied);
        }
        self.process_frame_for_write(pid, output)?;
        let mut pages = [0; OS_MEMORY_PAGES_MAX];
        let mut created = 0;
        let result = (|| {
            for page in &mut pages[..count] {
                let (local, peer) = self.handle_shared_memory_request(OsRequestEvent {
                    arg0: 0, arg1: PAGE_SIZE, arg2: 0, arg3: 0, ..request
                })?;
                debug_assert_eq!(peer, 0);
                *page = local;
                created += 1;
            }
            // Constructors can evict temporary aliases. Resolve output again
            // only after the final allocation, then publish descriptors once.
            self.publish_owned_page_descriptors(pid, output, &pages[..count])?;
            Ok((count, request.arg2))
        })();
        if result.is_err() {
            for &local in &pages[..created] {
                if let Some(reservation) = self.processes.shared_memory_reservation(pid, local, 1) {
                    // Existing rollback retains any uncertain Frame/reference;
                    // do not free/recycle physical RAM by hand on failure.
                    let _ = self.release_shared_memory(entry, reservation);
                }
            }
        }
        result
    }
}
