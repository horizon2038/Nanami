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
    let table = runtime.managed_process(pid)?.mappings;
    let write = code & 2 != 0;
    let page = address & !4095;
    let read_hint = !write && runtime.zero_tail_support.get().unwrap_or_else(|| {
        let supported = nanami_runtime::request_process_zero_tail_supported() == Ok(true);
        runtime.zero_tail_support.set(Some(supported));
        supported
    });
    let aligned = page & !(LARGE_PAGE - 1);
    let range = if read_hint {
        if aligned == 0 { return None; }
        table.take_read_extent(page, LARGE_PAGE)?
    } else {
        if !table.take_first_touch(aligned, LARGE_PAGE) { return None; }
        aligned..aligned.checked_add(LARGE_PAGE)?
    };
    let base = range.start;
    let bytes = range.len();
    let mapping = runtime.mapping_at(pid, base)?;
    if !mapping.anonymous || mapping.prot != 3
        || range.end > mapping.base.checked_add(mapping.size)?
        || !runtime.memory_access_allowed(pid, base, bytes, 3)
    { return None; }
    // A fresh RW page has the same final rights on a read as on a write.
    // Alpha proves absence even for a queued fault racing a peer or copyout.
    let single = bytes == 4096;
    if single && !runtime.fresh_page_support.get().unwrap_or_else(|| {
        let supported = nanami_runtime::request_process_fresh_anonymous_fault_supported() == Ok(true);
        runtime.fresh_page_support.set(Some(supported));
        supported
    }) { return None; }
    let prefix = read_hint && base < page;
    if prefix && !runtime.zero_prefix_support.get().unwrap_or_else(|| {
        let supported = nanami_runtime::request_process_zero_prefix_supported() == Ok(true);
        runtime.zero_prefix_support.set(Some(supported));
        supported
    }) { return None; }
    let result = private_memory::with_vm_quiescence(runtime, pid, || {
        guest_views::invalidate_range(runtime, pid, base, bytes);
        table.invalidate_views();
        // Only an explicit pre-mutation decline permits the normal handler.
        // Never replay a possibly committed construction after a lost reply.
        let reply = if single {
            nanami_runtime::request_process_try_fresh_anonymous_fault(pid, page)
        } else if prefix {
            nanami_runtime::request_process_zero_prefix(pid, page)
        } else if read_hint {
            nanami_runtime::request_process_zero_tail(pid, page)
        } else {
            nanami_runtime::request_process_large_fault(pid, page, write)
        };
        reply.map(|accepted| accepted.then_some(true)).map_err(|_| EFAULT)
    }).unwrap_or(Some(false));
    if write && result == Some(true) {
        runtime.anonymous_writes.record(pid, runtime.vm_group(pid), page, false);
    }
    result
}
