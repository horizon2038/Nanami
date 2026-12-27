//! Memory advice never silently substitutes a hint for a content-changing call.
use super::*;

/// The guest has a single memory node, independent of the number of CPUs.
/// No task or VMA has an explicit binding, so MPOL_DEFAULT has an empty
/// mask. Only MPOL_F_MEMS_ALLOWED returns the set of usable nodes.
pub(super) fn get_mempolicy(
    runtime: &Runtime,
    pid: Word,
    [mode, mask, maxnode, address, flags, _]: [Word; 6],
) -> Result<Word, i32> {
    const NODE: Word = 1;
    const ADDR: Word = 2;
    const MEMS_ALLOWED: Word = 4;
    const ADDR_NODE: Word = ADDR | NODE;
    if mask != 0 && maxnode == 0 {
        return Err(EINVAL);
    }
    match flags {
        0 if address == 0 => {}
        MEMS_ALLOWED => {}
        ADDR | ADDR_NODE => {
            let mapping = runtime.mapping_at(pid, address).ok_or(EFAULT)?;
            if flags == ADDR_NODE && mapping.prot & LINUX_PROT_READ == 0 {
                return Err(EFAULT);
            }
        }
        // NODE alone requires an interleave policy.
        _ => return Err(EINVAL),
    }
    if mode != 0 {
        // Both MPOL_DEFAULT and the only node number are zero.
        copyout_owned(runtime, pid, mode, &0i32.to_ne_bytes())?;
    }
    if mask != 0 {
        // Linux rounds maxnode - 1 bits up to native words and limits
        // copyout to one page. Never size an allocation from guest input.
        let bytes = (maxnode - 1).div_ceil(Word::BITS as usize) * size_of::<Word>();
        if bytes > LINUX_PAGE_SIZE {
            return Err(EINVAL);
        }
        if bytes != 0 {
            static NODES: [u8; LINUX_PAGE_SIZE + 1] = {
                let mut nodes = [0; LINUX_PAGE_SIZE + 1];
                nodes[0] = 1;
                nodes
            };
            let offset = usize::from(flags != MEMS_ALLOWED);
            copyout_owned(runtime, pid, mask, &NODES[offset..offset + bytes])?;
        }
    }
    Ok(0)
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
