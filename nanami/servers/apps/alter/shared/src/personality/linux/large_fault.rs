//! Preserve huge-page placement when an anonymous reservation is first used.
use super::{guest_views, private_memory, Runtime, Word, EFAULT};

pub(super) const LARGE_PAGE: Word = 2 << 20;

pub(crate) fn try_large_fault(
    runtime: &Runtime, pid: Word, address: Word, code: Word,
) -> Option<bool> {
    if !cfg!(target_arch = "x86_64") || code & !6 != 0 { return None; }
    let base = address & !(LARGE_PAGE - 1);
    let table = runtime.managed_process(pid)?.mappings;
    if !table.take_first_touch(base, LARGE_PAGE) { return None; }
    let mapping = runtime.mapping_at(pid, base)?;
    if !mapping.anonymous || mapping.prot != 3
        || base.checked_add(LARGE_PAGE)? > mapping.base.checked_add(mapping.size)?
        || !runtime.memory_access_allowed(pid, base, LARGE_PAGE, 3)
    { return None; }
    let supported = runtime.fresh_range_supported.get().unwrap_or_else(|| {
        let ok = nanami_runtime::request_process_memory_fresh_supported() == Ok(true);
        runtime.fresh_range_supported.set(Some(ok));
        ok
    });
    if !supported { return None; }
    // A prior syscall may have copied into any part of the reservation.
    // Check every window with peers stopped, including deferred ownership.
    // Only a failed read-only proof may return to ordinary fault handling.
    private_memory::with_vm_quiescence(runtime, pid, || {
        const PAGES: usize = nanami_runtime::OS_MEMORY_RESIDENCY_PAGES;
        for offset in (0..LARGE_PAGE).step_by(PAGES * 4096) {
            if nanami_runtime::request_process_memory_fresh_range(pid, base + offset, PAGES) != Ok(true) {
                return Ok(None);
            }
        }
        table.invalidate_views();
        guest_views::invalidate(runtime, pid);
        nanami_runtime::request_process_map_initialized_protected_at(pid, base, LARGE_PAGE, 0, 0, 3)
            .map_err(|_| EFAULT)?;
        Ok(Some(true))
    }).unwrap_or(Some(false))
}
