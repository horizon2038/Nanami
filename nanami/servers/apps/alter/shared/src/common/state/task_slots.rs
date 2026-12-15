//! PCB numbers and VM membership use stable process-table indices. Reserve
//! the extended range once, but keep it out of ordinary scans until needed.
use crate::abi::ALTER_MANAGED_PROCESS_MAX;
use alloc::vec::Vec;

const INITIAL: usize = 128;

pub(super) fn new<T: Copy>(empty: T) -> Vec<T> {
    let mut slots = Vec::with_capacity(ALTER_MANAGED_PROCESS_MAX);
    slots.resize(INITIAL, empty);
    slots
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
