//! A reservation is only a placement hint. Alpha validates current ownership
//! and constructs fresh backing during one synchronous request.
use super::{guest_views, private_memory, Runtime, Word, EFAULT};

pub(super) const LARGE_PAGE: Word = 2 << 20;

pub(super) fn supported(runtime: &Runtime) -> bool {
    runtime.large_fault_support.get().unwrap_or_else(|| {
        let supported = nanami_runtime::request_process_large_fault_supported() == Ok(true);
        runtime.large_fault_support.set(Some(supported));
        supported
    })
}

// A read-first fault may acquire shared zero aliases. Enable checked
// write preparation for all VM peers before publishing the hint.
pub(super) fn remember(runtime: &mut Runtime, pid: Word, base: Word, end: Word) -> Result<(), i32> {
    private_memory::mark_shared(runtime, pid);
    runtime.managed_process(pid).ok_or(super::ESRCH)?.mappings.remember_first_touch(base, end);
    Ok(())
}

pub(super) fn fresh_page_supported(runtime: &Runtime) -> bool {
    runtime.fresh_page_support.get().unwrap_or_else(|| {
        let supported = nanami_runtime::request_process_fresh_anonymous_fault_supported() == Ok(true);
        runtime.fresh_page_support.set(Some(supported));
        supported
    })
}

// Try a single page at either edge. For interior faults, require
// a non-adjacent write by this thread within the same leaf so the
// existing directional batching can still handle contiguous writes.
fn isolated_write(runtime: &Runtime, pid: Word, group: Word, page: Word) -> bool {
    let offset = page & (LARGE_PAGE - 1);
    if offset == 0 || offset == LARGE_PAGE - 4096 { return true; }
    runtime.anonymous_writes.get(pid, group).is_some_and(|tip| {
        tip.page / LARGE_PAGE == page / LARGE_PAGE && tip.page.abs_diff(page) > 4096
            && !tip.declined_for(page)
    })
}

pub(crate) fn try_large_fault(
    runtime: &Runtime, pid: Word, address: Word, code: Word,
) -> Option<bool> {
    // Only ordinary not-present data faults. A stale fault may follow a
    // completed copyout, another thread's first touch, or a layout change.
    if !cfg!(target_arch = "x86_64") || code & !6 != 0 { return None; }
    let process = runtime.managed_process(pid)?;
    let table = process.mappings;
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
    } else if write && aligned != 0 && isolated_write(runtime, pid, process.vm_group, page)
        && private_memory::has_active_peer(runtime, pid, process.vm_group)
        && fresh_page_supported(runtime)
    {
        // Consume only this page. A later sparse fault can still use
        // the rest of the reservation if its hint survives.
        if !table.take_write_page(page, LARGE_PAGE) { return None; }
        page..page.checked_add(4096)?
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
    if single && !fresh_page_supported(runtime) { return None; }
    let prefix = read_hint && base < page;
    if prefix && !runtime.zero_prefix_support.get().unwrap_or_else(|| {
        let supported = nanami_runtime::request_process_zero_prefix_supported() == Ok(true);
        runtime.zero_prefix_support.set(Some(supported));
        supported
    }) { return None; }
    let publish = || {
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
    };
    // Only the single-page path here admits live VM peers. Alpha checks
    // that all users are sealed and the page is absent. It retains every
    // possible publication, including a peer's store after a map error.
    // Large first touches, zero prefixes and tails require the VM barrier.
    let result = if single {
        publish()
    } else {
        private_memory::with_vm_quiescence(runtime, pid, publish)
    }.unwrap_or(Some(false));
    if write && result == Some(true) {
        runtime.anonymous_writes.record(pid, runtime.vm_group(pid), page, false);
    }
    result
}
