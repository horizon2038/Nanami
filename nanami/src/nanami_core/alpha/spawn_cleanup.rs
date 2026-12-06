//! Roll back unpublished tasks through their actual Generic owner.
use super::*;

impl Alpha {
    pub(super) fn cleanup_failed_spawn(&mut self, pid: usize, root_slot: usize) {
        if let Err(error) = self.invalidate_process_copy_mappings(pid) {
            error!("[proc.err] copy window cleanup failed pid={} err={:?}", pid, error);
            return;
        }
        // The Generic owns every partially constructed object, including the
        // root itself. It also handles failure before that root existed.
        if let Err(error) = self.memory.reset_process_arena(root_slot) {
            error!("[proc.err] failed spawn arena retained pid={} err={:?}", pid, error);
            return;
        }
        let root = make_root_slot_descriptor(self.root.root_radix, root_slot);
        let address_space =
            make_child_slot_descriptor(root, PROCESS_ROOT_RADIX, PROCESS_SLOT_ADDRESS_SPACE);
        if let Err(error) = self.memory.release_page_tables(address_space) {
            error!("[proc.err] failed spawn page tables retained pid={} err={:?}", pid, error);
            return;
        }
        let memory = &mut self.memory;
        let released = self.processes.retire_active_physical_allocations(pid, |allocation, last| {
            if last {
                memory.free_physical(
                    allocation.base_page * PAGE_SIZE, allocation.page_count * PAGE_SIZE,
                )?;
            }
            Ok(())
        });
        if let Err(error) = released {
            error!("[proc.err] failed spawn RAM retained pid={} err={:?}", pid, error);
            return;
        }
        if let Err(error) = self.free_deferred_process_allocations(pid, None) {
            error!("[proc.err] failed spawn deferred RAM retained pid={} err={:?}", pid, error);
            return;
        }
        if self.processes.find_entry_by_pid(pid).is_some() {
            let _ = self.processes.mark_exited(pid, 0, 1);
            let _ = self.processes.reap_process(pid, true);
        } else {
            self.processes.discard_process_artifacts(pid, root_slot);
        }
    }
}
