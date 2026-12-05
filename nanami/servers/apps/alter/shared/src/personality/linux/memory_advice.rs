//! Memory advice never silently substitutes a hint for a content-changing call.
use super::*;

const ZERO_BUFFER_BYTES: usize = 64 * 1024;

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
    // Keep VMAs, rights and backing valid even when a write fails partway.
    // Retained RAM is cleared eagerly; this does not claim physical eviction.
    private_memory::with_private_write(runtime, pid, address, mapped, || {
        let chunk_bytes = runtime.posix_shm_size.min(ZERO_BUFFER_BYTES) & !(LINUX_PAGE_SIZE - 1);
        if runtime.posix_shm == 0 || chunk_bytes == 0 {
            return Err(ENOMEM);
        }
        unsafe {
            core::ptr::write_bytes(runtime.posix_shm as *mut u8, 0, chunk_bytes);
        }
        let mut cursor = address;
        while cursor < end {
            let pages = ((end - cursor) / LINUX_PAGE_SIZE).min(nanami_runtime::OS_MEMORY_RESIDENCY_PAGES);
            let bitmap = nanami_runtime::request_process_memory_residency(pid, cursor, pages)
                .map_err(map_request_error)?;
            let mut index = 0;
            while index < pages {
                if bitmap & (1 << index) == 0 {
                    index += 1;
                    continue;
                }
                let first = index;
                while index < pages && bitmap & (1 << index) != 0
                    && (index - first) * LINUX_PAGE_SIZE < chunk_bytes
                {
                    index += 1;
                }
                nanami_runtime::request_process_memory_write(pid, cursor + first * LINUX_PAGE_SIZE,
                    runtime.posix_shm, (index - first) * LINUX_PAGE_SIZE).map_err(map_request_error)?;
            }
            cursor += pages * LINUX_PAGE_SIZE;
        }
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
