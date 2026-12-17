//! Demand publication of initialized owned backing uses common VMA rights.
use crate::state::{OsPersonality, Runtime};
use nanami_runtime::Word;

pub(super) fn materialize(
    runtime: &Runtime, pid: Word, _personality: OsPersonality, address: Word, code: Word,
) -> bool {
    if crate::linux::bus_fault(runtime, pid, address) {
        return false;
    }
    if let Some(repaired) = crate::linux::try_large_fault(runtime, pid, address, code) {
        return repaired;
    }
    if let Some(repaired) = crate::linux::materialize_private_write_fault(runtime, pid, address, code) {
        // Failed COW/backing work must not become a second initialization.
        return repaired;
    }
    // mmap and its tracked permissions are shared by both personalities.
    // Alpha still validates current initialized backing, ownership and rights.
    if let Some(repaired) = crate::linux::try_materialize_file_fault(runtime, pid, address, code) {
        // Failed/uncertain file backing must not become anonymous zero RAM.
        return repaired;
    }
    crate::linux::materialize_snapshot_fault(runtime, pid, address, code)
        || crate::linux::materialize_anonymous_fault(runtime, pid, address, code)
}
