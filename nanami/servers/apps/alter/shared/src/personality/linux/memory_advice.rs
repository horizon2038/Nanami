//! Memory advice never silently substitutes a hint for a content-changing call.
use super::*;

/// A positive absence proof completes DONTNEED at the instant of the
/// supervisor's query. Nothing is unmapped or constructed afterwards.
/// A concurrent first write can therefore keep the page it materializes.
/// Never infer absence from mincore, which misses retained ownership.
fn already_empty(runtime: &Runtime, pid: Word, address: Word, mapped: Word) -> bool {
    let pages = mapped / LINUX_PAGE_SIZE;
    // Spend at most one range query, and only if it can save a VM stop.
    if pages > nanami_runtime::OS_MEMORY_RESIDENCY_PAGES || !private_memory::has_active_peer(runtime, pid) {
        return false;
    }
    let supported = runtime.fresh_range_support.get().unwrap_or_else(|| {
        let yes = nanami_runtime::request_process_memory_fresh_supported() == Ok(true);
        runtime.fresh_range_support.set(Some(yes));
        yes
    });
    supported && nanami_runtime::request_process_memory_fresh_range(pid, address, pages) == Ok(true)
}

pub(super) fn advise(runtime: &Runtime, pid: Word, address: Word, bytes: Word, advice: Word)
    -> Result<Word, i32>
{
    if address & (LINUX_PAGE_SIZE - 1) != 0 || !matches!(advice,
        LINUX_MADV_NORMAL | LINUX_MADV_RANDOM | LINUX_MADV_SEQUENTIAL | LINUX_MADV_WILLNEED
        | LINUX_MADV_DONTNEED | LINUX_MADV_FREE | LINUX_MADV_MERGEABLE | LINUX_MADV_UNMERGEABLE
        | LINUX_MADV_HUGEPAGE | LINUX_MADV_NOHUGEPAGE | LINUX_MADV_DONTDUMP | LINUX_MADV_DODUMP
        | LINUX_MADV_COLD | LINUX_MADV_PAGEOUT | LINUX_MADV_POPULATE_READ | LINUX_MADV_POPULATE_WRITE)
    {
        return Err(EINVAL);
    }
    let mapped = bytes.checked_add(LINUX_PAGE_SIZE - 1).ok_or(EINVAL)? & !(LINUX_PAGE_SIZE - 1);
    let end = address.checked_add(mapped).ok_or(EINVAL)?;
    if mapped == 0 {
        return Ok(0);
    }
    if !runtime.has_mapping(pid, address, mapped) {
        return Err(ENOMEM);
    }
    if matches!(advice, LINUX_MADV_POPULATE_READ | LINUX_MADV_POPULATE_WRITE | LINUX_MADV_PAGEOUT) {
        // No prefault-completion or eviction contract is implemented here.
        return Err(EOPNOTSUPP);
    }
    if matches!(advice, LINUX_MADV_DONTNEED | LINUX_MADV_FREE) {
        let mut cursor = address;
        while cursor < end {
            let mapping = runtime.mapping_at(pid, cursor).ok_or(ENOMEM)?;
            if !mapping.anonymous {
                // File reload and shared/device mappings must not be zeroed.
                return Err(EOPNOTSUPP);
            }
            cursor = end.min(mapping.base.checked_add(mapping.size).ok_or(ENOMEM)?);
        }
    }
    if advice != LINUX_MADV_DONTNEED {
        // FREE may retain bytes until pressure; the remaining operations are hints.
        return Ok(0);
    }
    if already_empty(runtime, pid, address, mapped) {
        return Ok(0);
    }
    // Keep logical VMAs/rights but retire this owner's resident backing. A
    // later CPU fault or checked copy obtains fresh zeroes. Sparse release
    // visits backed ownership entries, not every page of a huge reservation.
    private_memory::with_vm_quiescence(runtime, pid, || {
        super::guest_views::invalidate_range(runtime, pid, address, mapped);
        nanami_runtime::request_process_mapping_release_sparse(pid, address, mapped)
            .map_err(map_request_error)?;
        Ok(0)
    })
}

pub(super) fn mincore(runtime: &Runtime, pid: Word, address: Word, bytes: Word, output: Word)
    -> Result<Word, i32>
{
    if address & (LINUX_PAGE_SIZE - 1) != 0 {
        return Err(EINVAL);
    }
    let mapped = bytes.checked_add(LINUX_PAGE_SIZE - 1).ok_or(ENOMEM)? & !(LINUX_PAGE_SIZE - 1);
    let end = address.checked_add(mapped).ok_or(ENOMEM)?;
    if mapped == 0 {
        return Ok(0);
    }
    if !runtime.has_mapping(pid, address, mapped) {
        return Err(ENOMEM);
    }
    let mut cursor = address;
    let mut copied = 0;
    while cursor < end {
        let pages = ((end - cursor) / LINUX_PAGE_SIZE).min(nanami_runtime::OS_MEMORY_RESIDENCY_PAGES);
        let bitmap = nanami_runtime::request_process_memory_residency(pid, cursor, pages)
            .map_err(map_request_error)?;
        let mut resident = [0u8; nanami_runtime::OS_MEMORY_RESIDENCY_PAGES];
        for (index, byte) in resident[..pages].iter_mut().enumerate() {
            *byte = ((bitmap >> index) & 1) as u8;
        }
        copyout_owned(runtime, pid, output.checked_add(copied).ok_or(EFAULT)?, &resident[..pages])?;
        cursor += pages * LINUX_PAGE_SIZE;
        copied += pages;
    }
    Ok(0)
}
