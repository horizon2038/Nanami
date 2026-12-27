//! PCB numbers and VM membership use stable process-table indices. Reserve
//! the extended range once, but keep it out of ordinary scans until needed.
use crate::abi::ALTER_MANAGED_PROCESS_MAX;
use alloc::vec::Vec;

pub(super) fn pcb_slot(index: usize) -> Option<nanami_uapi::os::TaskPcbSlot> {
    use crate::abi::{ALTER_FLAT_PCB_COUNT, ALTER_MANAGED_PCB_SLOT_BASE};
    use nanami_uapi::os::TaskPcbSlot;
    if index < ALTER_FLAT_PCB_COUNT {
        Some(TaskPcbSlot::Root(ALTER_MANAGED_PCB_SLOT_BASE + index))
    } else if index < ALTER_MANAGED_PROCESS_MAX {
        Some(TaskPcbSlot::Directory(index - ALTER_FLAT_PCB_COUNT))
    } else {
        None
    }
}

pub(super) fn new<T>() -> Vec<T> {
    // Callers reserve a slot before installing any guest. An unused row
    // must not participate in signal, wait or descriptor scans.
    Vec::with_capacity(ALTER_MANAGED_PROCESS_MAX)
}

/// Run between dispatches. A traversal inside an exit handler may still
/// hold indices into rows it just cleared. Never move a live task, change
/// a PCB number or release the storage reserved for a later burst.
pub(super) fn trim<T>(slots: &mut Vec<T>, free: impl Fn(&T) -> bool) {
    let len = slots.iter().rposition(|row| !free(row)).map_or(0, |i| i + 1);
    slots.truncate(len);
}

pub(super) fn available<T: Copy>(
    slots: &mut Vec<T>, empty: T, free: impl Fn(&T) -> bool,
) -> Option<usize> {
    if let Some(index) = slots.iter().position(free) {
        return Some(index);
    }
    let index = slots.len();
    if index >= ALTER_MANAGED_PROCESS_MAX || index == slots.capacity() {
        return None;
    }
    // The PCB is still unclaimed. A failed create leaves an empty slot
    // that the next request can reuse without moving any existing row.
    slots.push(empty);
    Some(index)
}
