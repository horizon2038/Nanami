//! Alpha retains initialized backing in RAM. A successful lock must also
//! cover sparse pages and prevent Alter from discarding them via madvise.
use super::*;

pub(super) fn change(runtime: &mut Runtime, pid: Word, address: Word, bytes: Word, lock: bool)
    -> Result<Word, i32>
{
    let mask = LINUX_PAGE_SIZE - 1;
    let base = address & !mask;
    let end = address.checked_add(bytes).and_then(|end| end.checked_add(mask))
        .ok_or(EINVAL)? & !mask;
    if base == end { return Ok(0); }
    if !runtime.has_mapping(pid, base, end - base) { return Err(ENOMEM); }
    if lock {
        populate(runtime, pid, base, end)?;
    }
    // Publish only after successful population. A failed attempt may have
    // faulted in RAM but cannot grant a partial lock or remove an old one.
    let process = runtime.managed_process_mut(pid).ok_or(ESRCH)?;
    process.mappings.set_page_lock(base, end, lock).then_some(0).ok_or(ENOMEM)
}

fn populate(runtime: &Runtime, pid: Word, mut base: Word, end: Word) -> Result<(), i32> {
    while base < end {
        let count = ((end - base) / LINUX_PAGE_SIZE).min(nanami_runtime::OS_MEMORY_RESIDENCY_PAGES);
        let resident = nanami_runtime::request_process_memory_residency(pid, base, count)
            .map_err(map_request_error)?;
        for i in 0..count {
            if resident & (1 << i) != 0 { continue; }
            let page = base + i * LINUX_PAGE_SIZE;
            let mapping = runtime.mapping_at(pid, page).ok_or(ENOMEM)?;
            // A file fault must never fall through to anonymous zero fill.
            let code = if mapping.prot & 1 != 0 { 0 } else if mapping.prot & 2 != 0 { 2 }
                else if mapping.prot & 4 != 0 { 16 } else { return Err(EAGAIN); };
            let ready = match try_materialize_file_fault(runtime, pid, page, code) {
                Some(result) => result,
                None if mapping.anonymous => materialize_anonymous_fault(runtime, pid, page, code),
                None => materialize_snapshot_fault(runtime, pid, page, code),
            };
            if !ready { return Err(EAGAIN); }
        }
        base += count * LINUX_PAGE_SIZE;
    }
    Ok(())
}
