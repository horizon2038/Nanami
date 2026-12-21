//! Demand population of private anonymous VMAs and the initial stack.
use super::{Runtime, Word, LINUX_STACK_BYTES, LINUX_STACK_TOP};

const PAGE: Word = 4096;
const END: Word = LINUX_STACK_TOP;
const BASE: Word = END - LINUX_STACK_BYTES;

pub(crate) fn materialize_anonymous_fault(
    runtime: &Runtime, pid: Word, address: Word, architecture_code: Word,
) -> bool {
    if !can_materialize(runtime, pid, address, architecture_code) {
        return false;
    }
    let page = address & !(PAGE - 1);
    let Some(permissions) = runtime.mapping_prot(pid, page, PAGE) else { return false; };
    let required = if architecture_code & 16 != 0 { 4 }
        else if architecture_code & 2 != 0 { 2 } else { 1 };
    if permissions & !7 != 0 || permissions & required == 0
        || !runtime.memory_access_allowed(pid, page, PAGE, required)
    { return false; }
    super::private_memory::with_vm_quiescence(runtime, pid, || {
        materialize_stopped(runtime, pid, page, permissions)
    }).is_ok()
}

/// Logical kind/code admission only. The caller must additionally validate
/// current VMA rights and access before entering the acknowledged VM barrier.
fn can_materialize(
    runtime: &Runtime, pid: Word, address: Word, architecture_code: Word,
) -> bool {
    if !cfg!(target_arch = "x86_64")
        // Only ordinary not-present faults. Protection/reserved-bit/PK/etc.
        // faults must retain their existing signal behavior.
        || architecture_code & !0x16 != 0
    {
        return false;
    }
    let page = address & !(PAGE - 1);
    (BASE..END).contains(&address)
        || runtime.mapping_at(pid, page).is_some_and(|mapping| mapping.anonymous)
}

/// Requires current kind/rights/access validation and an already held VM
/// quiescence barrier. Never enter a nested barrier: its resume would expose
/// peers before the outer backing transaction has finished.
pub(super) fn materialize_stopped(
    runtime: &Runtime, pid: Word, page: Word, permissions: Word,
) -> Result<(), i32> {
    let process = runtime.managed_process(pid).ok_or(super::EFAULT)?;
    // All tasks sharing this table must discard any prior guest view. Alpha's
    // authorized protection handler materializes an absent zero page and then
    // installs the current permissions; an existing page is handled idempotently.
    // Initialization/protection can replace mappings. Use the same acknowledged
    // stop/resume barrier as private writes, including failed construction.
    process.mappings.invalidate_views();
    nanami_runtime::request_process_mapping_protect(pid, page, PAGE, permissions)
        .map_err(|_error| {
            #[cfg(target_os = "none")]
            nanami_runtime::println!("[alter/linux] anonymous fault failed pid={} page={:#x} prot={:#x} error={:?}",
                pid, page, permissions, _error);
            super::EIO
        })?;
    process.mappings.record_single_page_fault(page);
    Ok(())
}

/// Pure supervisor copies do not produce a guest CPU page fault. On a failed
/// checked copy, populate only missing anonymous pages after logical validation.
/// Call outside private-write barriers: nested stop/resume would resume peers
/// before the outer barrier's operation has completed.
pub(super) fn prepare(
    runtime: &Runtime, pid: Word, address: Word, bytes: Word, required: Word,
) -> Result<bool, i32> {
    if bytes == 0 || !runtime.memory_access_allowed(pid, address, bytes, required) {
        return Ok(false);
    }
    let end = address.checked_add(bytes).and_then(|end| end.checked_add(PAGE - 1))
        .ok_or(super::EFAULT)? & !(PAGE - 1);
    super::private_memory::with_vm_quiescence(runtime, pid, || {
        let mut changed = false;
        let mut cursor = address & !(PAGE - 1);
        while cursor < end {
            let mapping = runtime.mapping_at(pid, cursor).ok_or(super::EFAULT)?;
            let next = end.min(mapping.base.checked_add(mapping.size).ok_or(super::EFAULT)?);
            if !mapping.anonymous { cursor = next; continue; }
            let pages = ((next - cursor) / PAGE).min(nanami_runtime::OS_MEMORY_RESIDENCY_PAGES);
            if pages == 0 { return Err(super::EFAULT); }
            let resident = nanami_runtime::request_process_memory_residency(pid, cursor, pages)
                .map_err(|_| super::EFAULT)?;
            for index in 0..pages {
                if resident & (1 << index) != 0 { continue; }
                if !changed { super::guest_views::invalidate(runtime, pid); }
                nanami_runtime::request_process_mapping_protect(pid, cursor + index * PAGE, PAGE, mapping.prot)
                    .map_err(|_| super::EFAULT)?;
                changed = true;
            }
            cursor += pages * PAGE;
        }
        Ok(changed)
    })
}

pub(super) fn private_range(runtime: &Runtime, pid: Word, base: Word, end: Word) -> bool {
    let mut cursor = base;
    while cursor < end {
        let Some(mapping) = runtime.mapping_at(pid, cursor) else { return false; };
        if !mapping.anonymous { return false; }
        let Some(limit) = mapping.base.checked_add(mapping.size) else { return false; };
        cursor = end.min(limit);
    }
    base < end
}
