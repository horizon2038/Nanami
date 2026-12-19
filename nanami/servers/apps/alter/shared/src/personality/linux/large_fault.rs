//! A reservation is only a placement hint. Alpha validates current ownership
//! and constructs fresh backing during one synchronous request.
use super::{guest_views, private_memory, Runtime, Word, EFAULT};

pub(super) const LARGE_PAGE: Word = 2 << 20;

pub(crate) fn try_large_fault(
    runtime: &Runtime, pid: Word, address: Word, code: Word,
) -> Option<bool> {
    // Only ordinary not-present data faults. A stale fault may follow a
    // completed copyout, another thread's first touch, or a layout change.
    if !cfg!(target_arch = "x86_64") || code & !6 != 0 { return None; }
    let base = address & !(LARGE_PAGE - 1);
    let table = runtime.managed_process(pid)?.mappings;
    if !table.take_first_touch(base, LARGE_PAGE) { return None; }
    let mapping = runtime.mapping_at(pid, base)?;
    let end = base.checked_add(LARGE_PAGE)?;
    if !mapping.anonymous || mapping.prot != 3
        || end > mapping.base.checked_add(mapping.size)?
        || !runtime.memory_access_allowed(pid, base, LARGE_PAGE, 3)
    { return None; }
    let write = code & 2 != 0;
    let page = address & !4095;
    let result = private_memory::with_vm_quiescence(runtime, pid, || {
        guest_views::invalidate_range(runtime, pid, base, LARGE_PAGE);
        table.invalidate_views();
        // Only an explicit pre-mutation decline permits the normal handler.
        // Never replay a possibly committed construction after a lost reply.
        nanami_runtime::request_process_large_fault(pid, page, write)
            .map(|accepted| accepted.then_some(true)).map_err(|_| EFAULT)
    }).unwrap_or(Some(false));
    if write && result == Some(true) {
        runtime.anonymous_write_tip.set(Some((runtime.vm_group(pid), page)));
    }
    result
}
