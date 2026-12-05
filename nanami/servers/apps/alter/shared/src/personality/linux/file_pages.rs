//! Fault only the coherent VFS pages a read-only MAP_SHARED actually accesses.
use super::*;

fn materialize(runtime: &Runtime, id: Word, mapping: MemoryMapping,
    address: Word, required: Word) -> Result<bool, i32>
{
    let page = address & !(LINUX_PAGE_SIZE - 1);
    let memory = object(runtime, id)?;
    let offset = mapping.offset.checked_add(page - mapping.base).ok_or(EFAULT)?;
    if !mapping.shared || memory.backing.is_none()
        || offset >= align_up_word(memory.size, LINUX_PAGE_SIZE)
        || !runtime.memory_access_allowed(mapping.pid, page, LINUX_PAGE_SIZE, required)
    {
        return Err(EFAULT);
    }
    let key = (runtime.vm_group(mapping.pid), page);
    if memory.resident.borrow().contains(&key) {
        return Ok(false);
    }
    super::super::private_memory::with_vm_quiescence(runtime, mapping.pid, || {
        super::super::guest_views::invalidate_range(runtime, mapping.pid, page, LINUX_PAGE_SIZE);
        if let Err(error) = alias_page(runtime, id, mapping, page - mapping.base) {
            // SHARE temporarily installs writable RAM. If both protection and
            // rollback failed, no VM peer may resume with that writable alias.
            if memory.resident.borrow().contains(&key) {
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

pub(crate) fn materialize_file_fault(runtime: &Runtime, pid: Word,
    address: Word, code: Word) -> bool
{
    if !cfg!(target_arch = "x86_64") || code & !0x14 != 0 {
        return false;
    }
    let Some((id, mapping)) = mapping_at(runtime, pid, address) else {
        return false;
    };
    let required = if code & 16 != 0 { 4 } else { 1 };
    materialize(runtime, id, mapping, address, required).is_ok()
}

/// Checked copy-in can encounter a page before any guest CPU touches it.
/// This runs only after a checked read failed; ordinary warm copies are unchanged.
pub(crate) fn prepare_read(runtime: &Runtime, pid: Word,
    address: Word, bytes: Word) -> Result<bool, i32>
{
    let end = address.checked_add(bytes).ok_or(EFAULT)?;
    let mut changed = false;
    for (id, mapping) in mappings(runtime, pid) {
        if !mapping.shared || object(runtime, id)?.backing.is_none() {
            continue;
        }
        let start = address.max(mapping.base);
        let stop = end.min(mapping.base + mapping.bytes);
        if start >= stop {
            continue;
        }
        for page in ((start & !(LINUX_PAGE_SIZE - 1))..stop).step_by(LINUX_PAGE_SIZE) {
            changed |= materialize(runtime, id, mapping, page, LINUX_PROT_READ)?;
        }
    }
    Ok(changed)
}
