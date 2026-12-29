//! Populate coherent MAP_SHARED aliases on demand from VFS or fixed-size RAM.
use super::*;

pub(super) fn materialize(runtime: &Runtime, id: Word, mapping: MemoryMapping,
    address: Word, required: Word) -> Result<bool, i32>
{
    let page = address & !(LINUX_PAGE_SIZE - 1);
    let memory = object(runtime, id)?;
    let offset = mapping.offset.checked_add(page - mapping.base).ok_or(EFAULT)?;
    if !mapping.on_demand
        || (required == LINUX_PROT_WRITE && memory.seals & SEAL_WRITE != 0)
        || offset >= align_up_word(memory.size, LINUX_PAGE_SIZE)
        || !runtime.memory_access_allowed(mapping.pid, page, LINUX_PAGE_SIZE, required)
    {
        return Err(EFAULT);
    }
    let key = (runtime.vm_group(mapping.pid), page);
    match memory.resident.borrow().get(&key) {
        Some(FilePageState::Resident) => return Ok(false),
        Some(FilePageState::Pending) => return Err(EIO),
        None => {}
    }
    if memory.backing.is_none() {
        // Restrict read-ahead to a single current VMA. Neither mprotect
        // boundaries nor existing (including Pending) aliases may be crossed.
        let vma = runtime.mapping_at(mapping.pid, page).ok_or(EFAULT)?;
        // A header touch on a large shared buffer often remains the only
        // access. Share one batch there and keep the larger window for data.
        let pages = if page == mapping.base { nanami_runtime::OS_MAPPING_SHARE_PAGES_MAX } else { 128 };
        let limit = (mapping.base + mapping.bytes).min(vma.base + vma.size)
            .min(page.saturating_add(pages * LINUX_PAGE_SIZE));
        let end = memory.resident.borrow().range(key..(key.0, limit))
            .next().map_or(limit, |(&(_, address), _)| address);
        let bytes = end - page;
        if bytes < LINUX_PAGE_SIZE || bytes % LINUX_PAGE_SIZE != 0 {
            return Err(EFAULT);
        }
        if bytes > LINUX_PAGE_SIZE {
            let range = MemoryMapping { base: page, bytes, offset, prot: vma.prot, ..mapping };
            alias_anonymous_range(runtime, id, range, bytes)?;
            return Ok(true);
        }
    }
    // Resolve the provider lease before stopping peers. No guest PTE
    // exists yet, and the controller owns this object for the whole call.
    super::page(runtime, id, offset / LINUX_PAGE_SIZE)?;
    super::super::private_memory::with_vm_quiescence(runtime, mapping.pid, || {
        super::super::guest_views::invalidate_range(runtime, mapping.pid, page, LINUX_PAGE_SIZE);
        if let Err(error) = alias_page(runtime, id, mapping, page - mapping.base) {
            // SHARE temporarily installs writable RAM. If both protection and
            // rollback failed, no VM peer may resume with that writable alias.
            if memory.resident.borrow().contains_key(&key) {
                for process in &runtime.managed {
                    if process.pid != 0 && !process.exited && process.vm_group == key.0 {
                        let _ = nanami_runtime::request_process_kill(process.pid, 11);
                    }
                }
            }
            return Err(error);
        }
        Ok(true)
    })
}

pub(crate) fn try_materialize_file_fault(runtime: &Runtime, pid: Word,
    address: Word, code: Word) -> Option<bool>
{
    let (id, mapping) = mapping_at(runtime, pid, address)?;
    if !mapping.on_demand { return None; }
    // Only non-present faults. Never repair a protection violation by
    // making the mapping writable or accept write + instruction fetch.
    if !cfg!(target_arch = "x86_64") || code & !0x16 != 0 || code & 0x12 == 0x12 {
        return Some(false);
    }
    let required = if code & 16 != 0 { 4 } else if code & 2 != 0 { 2 } else { 1 };
    // Another VM peer (or adjacent read-ahead) may already have handled
    // this queued RAM fault. Recheck permissions above even on that path.
    Some(match materialize(runtime, id, mapping, address, required) {
        Ok(true) => true,
        Ok(false) => object(runtime, id).is_ok_and(|memory| memory.backing.is_none()),
        Err(_) => false,
    })
}

#[cfg(test)]
pub(crate) fn materialize_file_fault(runtime: &Runtime, pid: Word, address: Word, code: Word) -> bool {
    try_materialize_file_fault(runtime, pid, address, code).unwrap_or(false)
}

/// Checked copy-in can encounter a page before any guest CPU touches it.
/// This runs only after a checked read failed; ordinary warm copies are unchanged.
pub(crate) fn prepare_read(runtime: &Runtime, pid: Word,
    address: Word, bytes: Word) -> Result<bool, i32>
{
    prepare(runtime, pid, address, bytes, LINUX_PROT_READ)
}

pub(crate) fn prepare_write(runtime: &Runtime, pid: Word,
    address: Word, bytes: Word) -> Result<bool, i32>
{
    prepare(runtime, pid, address, bytes, LINUX_PROT_WRITE)
}

fn prepare(runtime: &Runtime, pid: Word, address: Word, bytes: Word, required: Word)
    -> Result<bool, i32>
{
    let end = address.checked_add(bytes).ok_or(EFAULT)?;
    let mut changed = false;
    for (id, mapping) in mappings(runtime, pid) {
        if !mapping.on_demand {
            continue;
        }
        let start = address.max(mapping.base);
        let stop = end.min(mapping.base + mapping.bytes);
        if start >= stop {
            continue;
        }
        for page in ((start & !(LINUX_PAGE_SIZE - 1))..stop).step_by(LINUX_PAGE_SIZE) {
            changed |= materialize(runtime, id, mapping, page, required)?;
        }
    }
    Ok(changed)
}
