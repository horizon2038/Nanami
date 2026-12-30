//! Reclaimable RAM files and real shared page aliases. No guest-data snapshots.
include!("mmap_scope_macros.rs");
include!("shared_scope_macros.rs");
use super::*;
use crate::state::poll_objects::{FilePageState, MemoryFile, MemoryMapping, Object};
use alloc::vec::Vec;
use nanami_uapi::os::OS_MEMORY_PAGES_MAX;

#[path = "file_pages.rs"]
mod file_pages;
#[cfg(test)]
pub(crate) use file_pages::materialize_file_fault;
pub(crate) use file_pages::try_materialize_file_fault;
pub(super) use file_pages::{prepare_read, prepare_write};

// Pin the first page before publishing a larger range. This establishes
// an inode-size fence without issuing hundreds of provider calls at mmap.
const EAGER_FILE_BYTES: Word = 64 * LINUX_PAGE_SIZE;
// The factory negotiates support once. Its descriptors still describe
// individually owned pages, so sparse holes and truncate work as before.
const BATCH_ANONYMOUS_PAGES: bool = match option_env!("NANAMI_MEMFD_PAGE_BATCH") {
    Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
    None => cfg!(target_arch = "x86_64"),
};

fn eager_file_pages(bytes: Word) -> bool {
    !cfg!(target_arch = "x86_64") || bytes <= EAGER_FILE_BYTES
}

const MFD_CLOEXEC: Word = 1;
const MFD_ALLOW_SEALING: Word = 2;
const SEAL_SEAL: Word = 1;
const SEAL_SHRINK: Word = 2;
const SEAL_GROW: Word = 4;
const SEAL_WRITE: Word = 8;
const SEALS: Word = SEAL_SEAL | SEAL_SHRINK | SEAL_GROW | SEAL_WRITE;

// Short metadata snapshots must remain stable across mutation/IPC, but need
// not allocate. The fifth entry spills in order to the usual growing Vec.
// Copy-only entries keep replacement/drop simple without uninitialized RAM.
enum Snapshot<T: Copy> {
    Empty,
    Inline { rows: [T; 4], len: usize },
    Heap(Vec<T>),
}

impl<T: Copy> Snapshot<T> {
    fn last_mut(&mut self) -> Option<&mut T> {
        match self {
            Self::Empty => None,
            Self::Inline { rows, len } => rows.get_mut(len.checked_sub(1)?),
            Self::Heap(rows) => rows.last_mut(),
        }
    }
    fn push(&mut self, value: T) {
        match self {
            Self::Empty => *self = Self::Inline { rows: [value; 4], len: 1 },
            Self::Inline { rows, len } if *len < rows.len() => {
                rows[*len] = value;
                *len += 1;
            }
            Self::Inline { rows, .. } => {
                let mut heap = Vec::with_capacity(8);
                heap.extend_from_slice(rows);
                heap.push(value);
                *self = Self::Heap(heap);
            }
            Self::Heap(rows) => rows.push(value),
        }
    }
}

impl<T: Copy> core::iter::FromIterator<T> for Snapshot<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut result = Self::Empty;
        for value in iter { result.push(value); }
        result
    }
}

impl<T: Copy> core::ops::Deref for Snapshot<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        match self {
            Self::Empty => &[],
            Self::Inline { rows, len } => &rows[..*len],
            Self::Heap(rows) => rows,
        }
    }
}

#[cfg(test)]
pub fn take_collect_ring_inspections() -> usize {
    crate::state::poll_objects::take_ring_inspections()
}

fn object(runtime: &Runtime, id: Word) -> Result<&MemoryFile, i32> {
    match runtime.poll_objects.get(id) {
        Some(Object::Memory(file)) => Ok(file),
        _ => Err(EBADF),
    }
}

fn object_mut(runtime: &mut Runtime, id: Word) -> Result<&mut MemoryFile, i32> {
    runtime.poll_objects.memory_mut(id).ok_or(EBADF)
}

pub(super) fn create(
    runtime: &mut Runtime,
    pid: Word,
    name: Word,
    flags: Word,
) -> Result<Word, i32> {
    if flags & !(MFD_CLOEXEC | MFD_ALLOW_SEALING) != 0 {
        return Err(EINVAL);
    }
    if read_c_string(runtime, pid, name)? > 249 {
        return Err(EINVAL);
    }
    eventfd::allocate(
        runtime,
        pid,
        LinuxFileKind::MemoryFile,
        Object::Memory(MemoryFile {
            sysv: None,
            anonymous: false,
            retirement_uncertain: false,
            backing: None,
            granted: None,
            pages: Default::default(),
            resident: Default::default(),
            size: 0,
            offset: 0,
            status_flags: 0,
            seals: if flags & MFD_ALLOW_SEALING == 0 {
                SEAL_SEAL
            } else {
                0
            },
            maps: Vec::new(),
        }),
        if flags & MFD_CLOEXEC != 0 {
            LINUX_O_CLOEXEC
        } else {
            0
        },
    )
}

pub(super) fn size(runtime: &Runtime, file: LinuxFile) -> Result<Word, i32> {
    Ok(object(runtime, file.resource)?.size)
}

// Only sparse RAM files can have holes. A missing provider page must
// never be satisfied by an unrelated zero page or newly allocated RAM.
fn known_page(memory: &MemoryFile, index: Word) -> Result<Option<Word>, i32> {
    match &memory.granted {
        Some(pages) => pages.get(index).copied().map(Some).ok_or(EFAULT),
        None => Ok(memory.pages.borrow().get(&index).copied()),
    }
}

pub(super) fn page(runtime: &Runtime, id: Word, index: Word) -> Result<Word, i32> {
    let memory = object(runtime, id)?;
    if let Some(address) = known_page(memory, index)? {
        return Ok(address);
    }
    let address = if let Some(fd) = memory.backing {
        let offset = index * LINUX_PAGE_SIZE;
        if memory.seals & SEAL_WRITE == 0 {
            posix::posix_map_write_page(runtime.posix_port, fd, offset, memory.size)
        } else {
            posix::posix_map_read_page(runtime.posix_port, fd, offset)
        }.map_err(map_request_error)?
    } else {
        nanami_runtime::request_memory_create(LINUX_PAGE_SIZE).map_err(map_request_error)?
    };
    memory.pages.borrow_mut().insert(index, address);
    Ok(address)
}

fn backing_pages(runtime: &Runtime, id: Word, first: Word, sources: &mut [Word]) -> Result<(), i32> {
    let memory = object(runtime, id)?;
    if let Some(pages) = &memory.granted {
        let span = pages.get(first..).and_then(|rest| rest.get(..sources.len())).ok_or(EFAULT)?;
        sources.copy_from_slice(span);
        return Ok(());
    }
    if sources.len() > 1 && sources.len() <= OS_MEMORY_PAGES_MAX && memory.backing.is_none()
        && (cfg!(test) || BATCH_ANONYMOUS_PAGES)
    {
        let mut missing = 0;
        {
            let pages = memory.pages.borrow();
            for (position, source) in sources.iter_mut().enumerate() {
                *source = pages.get(&(first + position)).copied().unwrap_or(0);
                missing += usize::from(*source == 0);
            }
        }
        if missing == 0 {
            return Ok(());
        }
        let mut allocated = [0; OS_MEMORY_PAGES_MAX];
        if missing > 1 && runtime.create_memfd_pages(&mut allocated[..missing]).map_err(map_request_error)? {
            let mut pages = memory.pages.borrow_mut();
            let mut allocated = allocated.into_iter();
            for (position, source) in sources.iter_mut().enumerate() {
                if *source == 0 {
                    *source = allocated.next().unwrap();
                    pages.insert(first + position, *source);
                }
            }
            return Ok(());
        }
        // The provider explicitly rejected the read-only support query, or
        // there is a single page to create. Failed batches return above.
    }
    for (position, source) in sources.iter_mut().enumerate() {
        *source = page(runtime, id, first + position)?;
    }
    Ok(())
}

pub(super) fn io(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    buffer: Word,
    bytes: Word,
    positioned: Option<Word>,
    write: bool,
) -> Result<Word, i32> {
    let memory = object(runtime, file.resource)?;
    let offset = if write && memory.status_flags & LINUX_O_APPEND != 0 {
        memory.size
    } else {
        positioned.unwrap_or(memory.offset)
    };
    if (offset as isize) < 0 {
        return Err(EINVAL);
    }
    let end = offset
        .checked_add(bytes)
        .filter(|end| *end <= isize::MAX as Word)
        .ok_or(EINVAL)?;
    if write && memory.seals & SEAL_WRITE != 0 {
        return Err(EPERM);
    }
    if write && end > memory.size && memory.seals & SEAL_GROW != 0 {
        return Err(EPERM);
    }
    let count = if write {
        bytes
    } else {
        bytes.min(memory.size.saturating_sub(offset))
    };
    let mut copied = 0;
    while copied < count {
        let current = offset + copied;
        let in_page = current & (LINUX_PAGE_SIZE - 1);
        let chunk = (count - copied).min(LINUX_PAGE_SIZE - in_page);
        let result = (|| {
            let target = buffer.checked_add(copied).ok_or(EFAULT)?;
            if write {
                read_target_memory(runtime, pid, target, chunk)?;
                let address = page(runtime, file.resource, current / LINUX_PAGE_SIZE)?;
                unsafe {
                    ::core::ptr::copy_nonoverlapping(
                        runtime.posix_shm as *const u8,
                        (address + in_page) as *mut u8,
                        chunk,
                    );
                }
            } else {
                let address = known_page(object(runtime, file.resource)?, current / LINUX_PAGE_SIZE)?;
                if let Some(address) = address {
                    super::copyout_from(runtime, pid, target, address + in_page, chunk)?;
                } else {
                    unsafe {
                        ::core::ptr::write_bytes(runtime.posix_shm as *mut u8, 0, chunk);
                    }
                    write_target_memory(runtime, pid, target, chunk)?;
                }
            }
            Ok::<(), i32>(())
        })();
        if let Err(errno) = result {
            if copied == 0 {
                return Err(errno);
            }
            break;
        }
        copied += chunk;
    }
    let memory = object_mut(runtime, file.resource)?;
    if positioned.is_none() {
        memory.offset = offset + copied;
    }
    if write && copied != 0 && offset + copied > memory.size {
        truncate(runtime, file, offset + copied)?;
    }
    Ok(copied)
}

pub(super) fn seek(
    runtime: &mut Runtime,
    file: LinuxFile,
    offset: Word,
    whence: Word,
) -> Result<Word, i32> {
    let memory = object_mut(runtime, file.resource)?;
    let base = match whence {
        0 => 0,
        1 => memory.offset,
        2 => memory.size,
        _ => return Err(EINVAL),
    };
    let next = (base as isize)
        .checked_add(offset as isize)
        .filter(|next| *next >= 0)
        .ok_or(EINVAL)? as Word;
    memory.offset = next;
    Ok(next)
}

pub(super) fn status_flags(
    runtime: &mut Runtime,
    file: LinuxFile,
    new: Option<Word>,
) -> Result<Word, i32> {
    let memory = object_mut(runtime, file.resource)?;
    if let Some(flags) = new {
        memory.status_flags = flags & (LINUX_O_APPEND | LINUX_O_NONBLOCK);
    }
    Ok(LINUX_O_RDWR | memory.status_flags)
}

fn exported(runtime: &Runtime, id: Word) -> bool {
    if runtime.readiness_waiters.gpu.values().any(|p| p.import.is_some_and(|v| v.memory == id)) {
        return true;
    }
    runtime.poll_objects.iter().any(|(_, object)| {
        matches!(object, Object::DmaBuf(view) if view.memory == id)
            || matches!(object, Object::Drm(device) if device.buffers.values().any(|buffer| buffer.view.memory == id))
    })
}

pub(super) fn export_size(runtime: &Runtime, file: LinuxFile) -> Result<Word, i32> {
    if file.kind != LinuxFileKind::MemoryFile { return Err(EBADF); }
    let memory = object(runtime, file.resource)?;
    if memory.sysv.is_some() || memory.anonymous || memory.backing.is_some()
        || memory.seals & (SEAL_SHRINK | SEAL_WRITE) != SEAL_SHRINK {
        return Err(EINVAL);
    }
    Ok(memory.size)
}

pub(super) fn seals(
    runtime: &mut Runtime,
    file: LinuxFile,
    add: Option<Word>,
) -> Result<Word, i32> {
    let has_exports = add.is_some_and(|bits| bits & SEAL_WRITE != 0) && exported(runtime, file.resource);
    let memory = object_mut(runtime, file.resource)?;
    let Some(add) = add else {
        return Ok(memory.seals);
    };
    if add & !SEALS != 0 {
        return Err(EINVAL);
    }
    if memory.seals & SEAL_SEAL != 0 {
        return Err(EPERM);
    }
    if add & SEAL_WRITE != 0
        && memory.seals & SEAL_WRITE == 0
        && (has_exports || memory
            .maps
            .iter()
            // Memfd descriptions are O_RDWR, so every unsealed shared VMA
            // may later become writable, even if initially mapped read-only.
            .any(|mapping| mapping.shared))
    {
        return Err(EBUSY);
    }
    memory.seals |= add;
    Ok(0)
}

fn alias_page(
    runtime: &Runtime,
    id: Word,
    mapping: MemoryMapping,
    page_offset: Word,
) -> Result<(), i32> {
    let index = (mapping.offset + page_offset) / LINUX_PAGE_SIZE;
    let source = page(runtime, id, index)?;
    let target = mapping.base + page_offset;
    let memory = object(runtime, id)?;
    let key = mapping.on_demand.then(|| (runtime.vm_group(mapping.pid), target));
    if let Some(key) = key { memory.resident.borrow_mut().insert(key, FilePageState::Pending); }
    if let Err(error) = nanami_runtime::request_mapping_share_at(mapping.pid, source, LINUX_PAGE_SIZE, target) {
        if option_env!("NANAMI_RENDER_DIAG") == Some("1") && runtime.poll_objects.render_leases.contains_key(&id) {
            nanami_runtime::println!("[alter.gpu] share pid={} va={:#x} failed {}", mapping.pid, target, error);
        }
        if let Some(key) = key.filter(|_| nanami_runtime::request_process_mapping_release_sparse(mapping.pid, target, LINUX_PAGE_SIZE).is_ok()) {
            memory.resident.borrow_mut().remove(&key);
        }
        return Err(map_request_error(error));
    }
    let prot = runtime
        .mapping_at(mapping.pid, target)
        .map_or(mapping.prot, |vma| vma.prot);
    if let Err(error) = nanami_runtime::request_process_mapping_protect(mapping.pid, target, LINUX_PAGE_SIZE, prot) {
        if option_env!("NANAMI_RENDER_DIAG") == Some("1") && runtime.poll_objects.render_leases.contains_key(&id) {
            nanami_runtime::println!("[alter.gpu] protect pid={} va={:#x} failed {}", mapping.pid, target, error);
        }
        if let Some(key) = key.filter(|_| nanami_runtime::request_process_mapping_release_sparse(mapping.pid, target, LINUX_PAGE_SIZE).is_ok()) {
            memory.resident.borrow_mut().remove(&key);
        }
        return Err(map_request_error(error));
    }
    if let Some(key) = key { memory.resident.borrow_mut().insert(key, FilePageState::Resident); }
    Ok(())
}

/// Fresh shared RAM ranges have uniform rights. Keep VM peers stopped
/// until all aliases have their final rights or rollback is acknowledged.
/// Keep the one-page owners: partial unmap/truncate still retire exact objects.
fn alias_anonymous_range(
    runtime: &Runtime, id: Word, mapping: MemoryMapping, bytes: Word,
) -> Result<(), i32> {
    if bytes == 0 {
        return Ok(());
    }
    if bytes == LINUX_PAGE_SIZE {
        // There is no transaction to amortize. Keep the original one-page
        // protection/cleanup path without an additional peer barrier.
        return shared_stage!(runtime, SinglePage, alias_page(runtime, id, mapping, 0));
    }
    let tracked = if mapping.on_demand {
        Some((object(runtime, id)?, runtime.vm_group(mapping.pid)))
    } else { None };
    // Ordinary RAM can start non-executable. Device views keep their
    // separate authority checks and the existing protection transaction.
    let rw = mapping.prot == (LINUX_PROT_READ | LINUX_PROT_WRITE)
        && !runtime.poll_objects.render_leases.contains_key(&id);
    let mode = share_mode(runtime, rw)?;
    super::private_memory::with_vm_quiescence(runtime, mapping.pid, || {
        super::guest_views::invalidate_range(runtime, mapping.pid, mapping.base, bytes);
        let mut attempted = 0;
        let result = (|| {
            let mut offset = 0;
            let mut sources = [0; nanami_runtime::OS_MAPPING_SHARE_PAGES_MAX];
            while offset < bytes {
                let count = mode.count(bytes - offset);
                shared_stage!(runtime, BackingPages, backing_pages(
                    runtime, id, (mapping.offset + offset) / LINUX_PAGE_SIZE, &mut sources[..count],
                ))?;
                // Include every potentially installed target after a lost or
                // malformed batch reply. The untouched suffix is still an
                // empty fresh reservation, safe for existing sparse rollback.
                attempted = offset + count * LINUX_PAGE_SIZE;
                shared_stage!(runtime, AliasPages,
                    share_page_batch(mapping.pid, &sources[..count], mapping.base + offset, mode))?;
                offset += count * LINUX_PAGE_SIZE;
            }
            if mode != ShareMode::ReadWrite {
                shared_stage!(runtime, PublishRights, nanami_runtime::request_process_mapping_protect(
                    mapping.pid, mapping.base, bytes, mapping.prot,
                ).map_err(map_request_error))?;
            }
            if let Some((memory, group)) = tracked {
                let mut aliases = memory.resident.borrow_mut();
                for address in (mapping.base..mapping.base + bytes).step_by(LINUX_PAGE_SIZE) {
                    aliases.insert((group, address), FilePageState::Resident);
                }
            }
            Ok(())
        })();
        if result.is_err() {
            let mut uncertain = false;
            for offset in (0..attempted).step_by(LINUX_PAGE_SIZE) {
                let target = mapping.base + offset;
                if nanami_runtime::request_process_mapping_release_sparse(
                    mapping.pid, target, LINUX_PAGE_SIZE,
                ).is_err() {
                    uncertain = true;
                    if let Some((memory, group)) = tracked {
                        memory.resident.borrow_mut().insert((group, target), FilePageState::Pending);
                    }
                }
            }
            if uncertain {
                // Never resume a VM that might retain SHARE's temporary RWX
                // rights after both the constructor and rollback failed.
                let group = runtime.vm_group(mapping.pid);
                for process in &runtime.managed {
                    if process.pid != 0 && !process.exited && process.vm_group == group {
                        let _ = nanami_runtime::request_process_kill(process.pid, 11);
                    }
                }
            }
        }
        result
    })
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ShareMode { Scalar, Batch, ReadWrite }

impl ShareMode {
    fn count(self, remaining: Word) -> Word {
        if self == Self::Scalar { 1 }
        else { (remaining / LINUX_PAGE_SIZE).min(nanami_runtime::OS_MAPPING_SHARE_PAGES_MAX) }
    }
}

fn share_mode(runtime: &Runtime, rw: bool) -> Result<ShareMode, i32> {
    if !share_pages_supported(runtime)? { return Ok(ShareMode::Scalar); }
    if rw {
        let cache = &runtime.mapping_share_rw_pages_supported;
        let supported = match cache.get() {
            Some(supported) => supported,
            None => {
                let supported = nanami_runtime::request_mapping_share_rw_pages_supported()
                    .map_err(map_request_error)?;
                cache.set(Some(supported));
                supported
            }
        };
        if supported { return Ok(ShareMode::ReadWrite); }
    }
    Ok(ShareMode::Batch)
}

fn share_pages_supported(runtime: &Runtime) -> Result<bool, i32> {
    // Alpha stays fixed for this native server lifetime. Only the read-only
    // query chooses scalar fallback, never a failed mapping operation.
    if option_env!("NANAMI_BATCH_SHARED_RAM") == Some("0") { return Ok(false); }
    if let Some(supported) = runtime.mapping_share_pages_supported.get() { return Ok(supported); }
    let supported = nanami_runtime::request_mapping_share_pages_supported().map_err(map_request_error)?;
    runtime.mapping_share_pages_supported.set(Some(supported));
    #[cfg(target_os = "none")]
    if option_env!("NANAMI_BATCH_SHARED_RAM_DIAG") == Some("1") {
        nanami_runtime::println!("[linux.shm-batch] supported={}", supported);
    }
    Ok(supported)
}

fn share_page_batch(pid: Word, sources: &[Word], target: Word, mode: ShareMode) -> Result<(), i32> {
    let (completed, failure) = match mode {
        ShareMode::Scalar => {
            return nanami_runtime::request_mapping_share_at(pid, sources[0], LINUX_PAGE_SIZE, target)
                .map(|_| ()).map_err(map_request_error);
        }
        ShareMode::Batch => nanami_runtime::request_mapping_share_pages(pid, sources, target),
        ShareMode::ReadWrite => nanami_runtime::request_mapping_share_rw_pages(pid, sources, target),
    }.map_err(map_request_error)?;
    if failure != 0 {
        return Err(map_request_error(nanami_runtime::RequestError::Status(failure)));
    }
    if completed != sources.len() { return Err(EIO); }
    Ok(())
}

/// Fresh anonymous/shared RAM retains distinct native page objects. Batch the
/// IPC only: preserve increasing-VA release, stop on the first failure, and
/// leave the caller's mapping/source records intact until the whole span ACKs.
fn release_anonymous_range(runtime: &Runtime, pid: Word, start: Word, end: Word) -> Result<(), i32> {
    if start >= end { return Ok(()); }
    let bytes = end - start;
    let batch = if bytes > LINUX_PAGE_SIZE && (start | bytes) & (LINUX_PAGE_SIZE - 1) == 0
        && option_env!("NANAMI_BATCH_SHARED_RELEASE") != Some("0")
    {
        match runtime.mapping_release_pages_supported.get() {
            Some(supported) => supported,
            None => {
                let supported = nanami_runtime::request_process_mapping_release_pages_supported()
                    .map_err(map_request_error)?;
                runtime.mapping_release_pages_supported.set(Some(supported));
                supported
            }
        }
    } else { false };
    let mut next = start;
    loop {
        let count = if batch {
            ((end - next) / LINUX_PAGE_SIZE).min(nanami_runtime::OS_MAPPING_RELEASE_PAGES_MAX)
        } else { 1 };
        if batch {
            let (completed, failure) = nanami_runtime::request_process_mapping_release_pages(pid, next, count)
                .map_err(map_request_error)?;
            if failure != 0 {
                return Err(map_request_error(nanami_runtime::RequestError::Status(failure)));
            }
            if completed != count { return Err(EIO); }
        } else {
            nanami_runtime::request_process_mapping_release_sparse(pid, next, LINUX_PAGE_SIZE)
                .map_err(map_request_error)?;
        }
        let step = count * LINUX_PAGE_SIZE;
        if end - next <= step { return Ok(()); }
        next += step;
    }
}

/// The sole caller is constructing a suspended, unpublished fork child and
/// discards it on any error. No child or live VM peer may observe these
/// temporary aliases. Preserve one-page owners; never replay a failed SHARE.
fn inherit_shared_ram(runtime: &Runtime, id: Word, mapping: MemoryMapping, valid: Word) -> Result<(), i32> {
    let mode = share_mode(runtime, false)?;
    let mut sources = [0; nanami_runtime::OS_MAPPING_SHARE_PAGES_MAX];
    let mut first = 0;
    let mut protection: Option<(Word, Word)> = None;
    while first < valid {
        let count = mode.count(valid - first);
        // Release only this batch of private child pages. A failed or lost
        // reply must stop before any replacement aliases are installed.
        let target = mapping.base + first;
        release_anonymous_range(runtime, mapping.pid, target, target + count * LINUX_PAGE_SIZE)?;
        backing_pages(runtime, id, (mapping.offset + first) / LINUX_PAGE_SIZE, &mut sources[..count])?;
        share_page_batch(mapping.pid, &sources[..count], target, mode)?;
        for index in 0..count {
            let target = mapping.base + first + index * LINUX_PAGE_SIZE;
            // Sample exactly the same child page starts as alias_page. Do not
            // skip to a VMA end: overlapping/legacy tables retain first-match
            // semantics and may have an earlier-precedence entry inside it.
            let prot = runtime.mapping_at(mapping.pid, target).map_or(mapping.prot, |vma| vma.prot);
            if let Some((start, previous)) = protection {
                if previous == prot { continue; }
                nanami_runtime::request_process_mapping_protect(mapping.pid, start, target - start, previous)
                    .map_err(map_request_error)?;
            }
            protection = Some((target, prot));
        }
        first += count * LINUX_PAGE_SIZE;
    }
    if let Some((start, prot)) = protection {
        nanami_runtime::request_process_mapping_protect(mapping.pid, start,
            mapping.base + valid - start, prot).map_err(map_request_error)?;
    }
    release_anonymous_range(runtime, mapping.pid, mapping.base + valid, mapping.base + mapping.bytes)
}

pub(super) fn map(
    runtime: &mut Runtime,
    pid: Word,
    address: Word,
    bytes: Word,
    prot: Word,
    flags: Word,
    file: LinuxFile,
    offset: Word,
) -> Result<Word, i32> {
    if offset & (LINUX_PAGE_SIZE - 1) != 0
        || offset > isize::MAX as Word
        || offset.checked_add(bytes).is_none()
    {
        return Err(EINVAL);
    }
    if flags & 3 != 1 && flags & 3 != 2 {
        return Err(EINVAL);
    }
    let shared = flags & 3 == 1;
    if shared
        && prot & LINUX_PROT_WRITE != 0
        && object(runtime, file.resource)?.seals & SEAL_WRITE != 0
    {
        return Err(EPERM);
    }
    mmap_stage!(runtime, MemfdMetadata, object_mut(runtime, file.resource)?
        .maps.try_reserve(1).map_err(|_| ENOMEM))?;
    let bytes = bytes.checked_add(LINUX_PAGE_SIZE - 1).ok_or(ENOMEM)? & !(LINUX_PAGE_SIZE - 1);
    let base = if flags & LINUX_MAP_FIXED != 0 {
        sys_mmap(
            runtime,
            pid,
            address,
            bytes,
            LINUX_PROT_NONE,
            (flags & !3) | 2 | LINUX_MAP_ANONYMOUS,
            Word::MAX,
            0,
        )?
    } else {
        mmap_stage!(runtime, MemfdReserve, reserve_none_mapping(runtime, pid, bytes, shared))?.0
    };
    // A fixed memfd reservation was made through anonymous mmap, but remains
    // file/shared backing. Never admit it to anonymous MADV_DONTNEED.
    if flags & LINUX_MAP_FIXED != 0 && (!runtime.remove_mapping(pid, base, bytes)
        || !runtime.add_file_mapping(pid, base, bytes, LINUX_PROT_NONE, shared)) {
        return Err(ENOMEM);
    }
    if !mmap_stage!(runtime, MemfdMetadata, runtime.protect_mapping(pid, base, bytes, prot)) {
        let _ = sys_munmap(runtime, pid, base, bytes);
        return Err(ENOMEM);
    }
    let memory = object(runtime, file.resource)?;
    let file_backed = memory.backing.is_some();
    // Large fixed-size IPC buffers can be mapped in several processes but
    // only used at one end, or only for a short prefix. Never infer residency
    // from the current seals: they may have changed since an earlier mmap.
    let lazy_ram = cfg!(target_arch = "x86_64")
        && flags == 1 && prot == (LINUX_PROT_READ | LINUX_PROT_WRITE)
        && bytes >= 512 * 1024 && file.kind == LinuxFileKind::MemoryFile
        && !file_backed && memory.sysv.is_none() && !memory.anonymous
        && memory.seals == (SEAL_SEAL | SEAL_SHRINK | SEAL_GROW)
        && offset.checked_add(bytes).is_some_and(|end| end <= memory.size)
        && !runtime.poll_objects.render_leases.contains_key(&file.resource)
        && !exported(runtime, file.resource);
    let mapping = MemoryMapping {
        pid,
        base,
        bytes,
        offset,
        prot,
        shared,
        on_demand: shared && (file_backed || lazy_ram),
        attachment: memory.sysv.as_ref().map(|_| base),
        readonly_attachment: (file.kind == LinuxFileKind::DmaBuf || memory.sysv.is_some())
            && file.flags & LINUX_O_ACCMODE == LINUX_O_RDONLY,
    };
    object_mut(runtime, file.resource)?.maps.push(mapping);
    if mapping.on_demand {
        // Keep the existing eager policy for small writable VFS ranges.
        if file_backed && prot & LINUX_PROT_WRITE != 0 && eager_file_pages(bytes) {
            for delta in (0..bytes).step_by(LINUX_PAGE_SIZE) {
                if let Err(error) = file_pages::materialize(
                    runtime, file.resource, mapping, base + delta, LINUX_PROT_WRITE,
                ) {
                    let _ = sys_munmap(runtime, pid, base, bytes);
                    return Err(error);
                }
            }
        }
        return Ok(base);
    }
    let valid = bytes.min(align_up_word(
        object(runtime, file.resource)?.size.saturating_sub(offset),
        LINUX_PAGE_SIZE,
    ));
    let result = mmap_stage!(runtime, @phase if shared {
        crate::common::scope_mmap::MmapPhase::SharedConstruct
    } else {
        crate::common::scope_mmap::MmapPhase::MemfdPrivate
    }, (|| {
        if shared {
            return alias_anonymous_range(runtime, file.resource, mapping, valid);
        }
        for page_offset in (0..valid).step_by(LINUX_PAGE_SIZE) {
            let source = known_page(
                object(runtime, file.resource)?, (offset + page_offset) / LINUX_PAGE_SIZE,
            )?;
            // This destination is still an unbacked reservation. Copy
            // through Alpha's initializer and publish final rights once;
            // do not alias mutable memfd backing as an immutable snapshot.
            // Keep PROT_NONE/unsupported rights and invalid zero backing
            // on the original path. Constructor failure owns whole-range
            // cleanup below and must never retry through that path.
            if prot != 0 && prot & !7 == 0 && source != Some(0) {
                nanami_runtime::request_process_map_initialized_protected_at(
                    pid, base + page_offset, LINUX_PAGE_SIZE,
                    source.unwrap_or(0), if source.is_some() { LINUX_PAGE_SIZE } else { 0 }, prot,
                ).map_err(map_request_error)?;
                continue;
            }
            nanami_runtime::request_process_map_anonymous_at(
                pid,
                base + page_offset,
                LINUX_PAGE_SIZE,
            )
            .map_err(map_request_error)?;
            if let Some(source) = source {
                write_target_memory_from(
                    runtime,
                    pid,
                    base + page_offset,
                    source,
                    LINUX_PAGE_SIZE,
                )?;
            }
            nanami_runtime::request_process_mapping_protect(
                pid,
                base + page_offset,
                LINUX_PAGE_SIZE,
                prot,
            )
            .map_err(map_request_error)?;
        }
        Ok::<(), i32>(())
    })());
    if let Err(errno) = result {
        let _ = sys_munmap(runtime, pid, base, bytes);
        return Err(errno);
    }
    Ok(base)
}

/// Ordinary files use the same alias/fork/unmap machinery as memfd, but their
/// pages belong to VFS and remain coherent with native and Linux file writes.
pub(super) fn map_shared_file(
    runtime: &mut Runtime,
    pid: Word,
    address: Word,
    bytes: Word,
    prot: Word,
    flags: Word,
    file: LinuxFile,
    size: Word,
    offset: Word,
) -> Result<Word, i32> {
    let writable = prot & LINUX_PROT_WRITE != 0;
    if writable {
        if file.resource & LINUX_O_ACCMODE != LINUX_O_RDWR { return Err(EACCES); }
        // Never destroy a MAP_FIXED destination before admitting a
        // writable provider. Only x86_64 has the deferred file fault path.
        if flags & LINUX_MAP_FIXED != 0 {
            return Err(EOPNOTSUPP);
        }
    }
    if offset >= size || bytes > size - offset {
        return Err(EOPNOTSUPP);
    }
    let fd = super::descriptors::duplicate_posix_backend_fd(runtime, file.posix_fd)?;
    let Some(id) = runtime.poll_objects.insert(Object::Memory(MemoryFile {
        sysv: None,
        anonymous: false,
        retirement_uncertain: false,
        backing: Some(fd),
        granted: None,
        pages: Default::default(),
        resident: Default::default(),
        size,
        offset: 0,
        status_flags: 0,
        seals: if writable { SEALS & !SEAL_WRITE } else { SEALS },
        maps: Vec::new(),
    })) else {
        let _ = super::descriptors::close_posix_reference(runtime, fd);
        return Err(ENOMEM);
    };
    if writable {
        // No VM peer is suspended across provider I/O. The first lease
        // prevents shrink. Do not downgrade failed writes to snapshots.
        let initial = if eager_file_pages(bytes) { bytes } else { LINUX_PAGE_SIZE };
        for delta in (0..initial).step_by(LINUX_PAGE_SIZE) {
            if let Err(error) = page(runtime, id, (offset + delta) / LINUX_PAGE_SIZE) {
                collect(runtime, id);
                return Err(error);
            }
        }
    }
    let result = map(
        runtime,
        pid,
        address,
        bytes,
        prot,
        flags,
        LinuxFile {
            kind: LinuxFileKind::MemoryFile,
            resource: id,
            posix_fd: id,
            ..LinuxFile::EMPTY
        },
        offset,
    );
    if result.is_err() {
        collect(runtime, id);
    }
    result
}

pub(super) fn mappings(runtime: &Runtime, pid: Word) -> impl Iterator<Item = (Word, MemoryMapping)> + '_ {
    let mut group = None;
    runtime
        .poll_objects
        .iter()
        .flat_map(|(id, object)| {
            let maps = match object {
                Object::Memory(memory) => memory.maps.as_slice(),
                _ => &[],
            };
            maps.iter()
                .copied()
                .map(move |mapping| (id, mapping))
        })
        .filter(move |(_, mapping)| {
            mapping.pid == pid
                || runtime.vm_group(mapping.pid)
                    == *group.get_or_insert_with(|| runtime.vm_group(pid))
        })
        .map(move |(id, mut mapping)| {
            mapping.pid = pid;
            (id, mapping)
        })
}

fn file_aliases(runtime: &Runtime, id: Word, pid: Word,
    start: Word, end: Word) -> Result<Snapshot<Word>, i32>
{
    let group = runtime.vm_group(pid);
    Ok(object(runtime, id)?.resident.borrow().range((group, start)..(group, end))
        .map(|(&(_, address), _)| address).collect())
}

pub(super) fn sync_files(runtime: &Runtime, pid: Word, base: Word, bytes: Word) -> Result<(), i32> {
    let end = base.checked_add(bytes).ok_or(EINVAL)?;
    for (id, mapping) in mappings(runtime, pid) {
        if mapping.shared && mapping.base < end && base < mapping.base + mapping.bytes {
            if let Some(fd) = object(runtime, id)?.backing {
                posix::posix_fsync(runtime.posix_port, fd).map_err(map_request_error)?;
            }
        }
    }
    Ok(())
}

pub(super) fn mapping_at(
    runtime: &Runtime,
    pid: Word,
    address: Word,
) -> Option<(Word, MemoryMapping)> {
    let mut group = None;
    runtime
        .poll_objects
        .iter()
        .find_map(|(id, object)| match object {
            Object::Memory(memory) => memory
                .maps
                .iter()
                .copied()
                .find(|mapping| {
                    address >= mapping.base
                        && address - mapping.base < mapping.bytes
                        && (mapping.pid == pid
                            || runtime.vm_group(mapping.pid)
                                == *group.get_or_insert_with(|| runtime.vm_group(pid)))
                })
                .map(|mut mapping| {
                    mapping.pid = pid;
                    (id, mapping)
                }),
            _ => None,
        })
}

pub(super) fn remap(
    runtime: &mut Runtime,
    pid: Word,
    old: Word,
    old_size: Word,
    new_size: Word,
    flags: Word,
    new_address: Word,
    prot: Word,
) -> Result<Option<Word>, i32> {
    let Some((id, mapping)) = mapping_at(runtime, pid, old) else {
        return Ok(None);
    };
    if mapping.attachment.is_some() {
        return Err(EOPNOTSUPP);
    }
    if old
        .checked_add(old_size)
        .is_none_or(|end| end > mapping.base + mapping.bytes)
    {
        return Err(EINVAL);
    }
    if flags & LINUX_MREMAP_MAYMOVE == 0 {
        return Err(ENOMEM);
    }
    let offset = mapping.offset + old - mapping.base;
    if flags & LINUX_MREMAP_FIXED != 0 {
        let end = new_address.checked_add(new_size).ok_or(EINVAL)?;
        if new_address < old + old_size && old < end {
            return Err(EINVAL);
        }
    }
    let file = LinuxFile {
        kind: LinuxFileKind::MemoryFile,
        posix_fd: id,
        resource: id,
        ..LinuxFile::EMPTY
    };
    // A MAP_SHARED view can grow with the file, including after its first
    // page lease. Check the retained FD before replacing either mapping.
    // Keep the actual EOF for SIGBUS, even if the new VMA extends past it.
    if new_size > old_size {
        if let Some(fd) = object(runtime, id)?.backing {
            let (_, size, _, _, _) = posix::posix_fstat(runtime.posix_port, fd)
                .map_err(map_request_error)?;
            object_mut(runtime, id)?.size = size;
        }
    }
    if object(runtime, id)?.anonymous && offset + new_size > object(runtime, id)?.size {
        truncate(runtime, file, offset + new_size)?;
    }
    let mmap_flags = if mapping.shared { 1 } else { 2 }
        | if flags & LINUX_MREMAP_FIXED != 0 {
            LINUX_MAP_FIXED
        } else {
            0
        };
    let target = map(
        runtime,
        pid,
        new_address,
        new_size,
        prot,
        mmap_flags,
        file,
        offset,
    )?;
    if !mapping.shared {
        let bytes = old_size.min(new_size).min(align_up_word(
            object(runtime, id)?.size.saturating_sub(offset),
            LINUX_PAGE_SIZE,
        ));
        if let Err(errno) = copy_same_process_range(runtime, pid, old, target, bytes) {
            let _ = sys_munmap(runtime, pid, target, new_size);
            return Err(errno);
        }
    }
    sys_munmap(runtime, pid, old, old_size)?;
    Ok(Some(target))
}

pub(crate) fn bus_fault(runtime: &Runtime, pid: Word, address: Word) -> bool {
    mapping_at(runtime, pid, address).is_some_and(|(id, mapping)| {
        object(runtime, id).is_ok_and(|file| {
            mapping.offset.saturating_add(address - mapping.base)
                >= align_up_word(file.size, LINUX_PAGE_SIZE)
        })
    })
}

// Only the suspended fork child is being changed. A hole has no
// native leaf in either process. Never release it or fault it in here.
fn inherit_resident_pages(
    runtime: &Runtime, id: Word, parent: Word, mapping: MemoryMapping, valid: Word,
) -> Result<(), i32> {
    let pages = file_aliases(runtime, id, parent, mapping.base, mapping.base + valid)?;
    if pages.is_empty() { return Ok(()); }
    let memory = object(runtime, id)?;
    let group = runtime.vm_group(parent);
    let child = runtime.vm_group(mapping.pid);
    let batch = option_env!("NANAMI_BATCH_SHARED_INHERIT") != Some("0")
        && option_env!("NANAMI_BATCH_SHARED_RAM") != Some("0");
    for run in pages.chunk_by(|&a, &b| batch && a + LINUX_PAGE_SIZE == b) {
        let base = run[0];
        let count = run.len();
        {
            let aliases = memory.resident.borrow();
            if run.iter().any(|&va| aliases.get(&(group, va)) != Some(&FilePageState::Resident)) {
                return Err(EIO);
            }
        }
        if count == 1 {
            nanami_runtime::request_process_mapping_release_sparse(mapping.pid, base, LINUX_PAGE_SIZE)
                .map_err(map_request_error)?;
            alias_page(runtime, id, mapping, base - mapping.base)?;
            continue;
        }
        let bytes = count * LINUX_PAGE_SIZE;
        let span = MemoryMapping {
            base, bytes, offset: mapping.offset + (base - mapping.base), ..mapping
        };
        // A failed SHARE can leave a mapped prefix without final rights.
        // Keep it pending until fork cleanup discards this VM. Never retry
        // the batch or expose any of it as a completed fault on failure.
        let mark = |state| {
            let mut aliases = memory.resident.borrow_mut();
            for &va in run { aliases.insert((child, va), state); }
        };
        mark(FilePageState::Pending);
        inherit_shared_ram(runtime, id, span, bytes)?;
        mark(FilePageState::Resident);
    }
    Ok(())
}

pub(super) fn inherit(runtime: &mut Runtime, parent: Word, child: Word) -> Result<(), i32> {
    let maps: Snapshot<_> = mappings(runtime, parent).collect();
    for &(id, mapping) in maps.iter() {
        object_mut(runtime, id)?
            .maps
            .try_reserve(1)
            .map_err(|_| ENOMEM)?;
        let child_mapping = MemoryMapping {
            pid: child,
            ..mapping
        };
        object_mut(runtime, id)?.maps.push(child_mapping);
        let valid = mapping.bytes.min(align_up_word(
            object(runtime, id)?.size.saturating_sub(mapping.offset),
            LINUX_PAGE_SIZE,
        ));
        if mapping.on_demand {
            inherit_resident_pages(runtime, id, parent, child_mapping, valid)?;
            continue;
        }
        if mapping.shared && valid > LINUX_PAGE_SIZE
            && option_env!("NANAMI_BATCH_SHARED_INHERIT") != Some("0") {
            inherit_shared_ram(runtime, id, child_mapping, valid)?;
            continue;
        }
        // The only caller constructs a suspended, unpublished fork child and
        // discards it on any failure. Equal desired rights can therefore use
        // one Alpha transaction without exposing a different failure prefix.
        // Parent metadata is stable throughout this synchronous constructor.
        let mut first = 0;
        if !mapping.shared {
            while first < valid {
                let target = mapping.base + first;
                let prot = runtime.mapping_at(parent, target).map_or(mapping.prot, |vma| vma.prot);
                let mut bytes = LINUX_PAGE_SIZE;
                while first + bytes < valid
                    && runtime.mapping_at(parent, target + bytes).map_or(mapping.prot, |vma| vma.prot) == prot
                {
                    bytes += LINUX_PAGE_SIZE;
                }
                nanami_runtime::request_process_mapping_protect(child, target, bytes, prot)
                    .map_err(map_request_error)?;
                first += bytes;
            }
        }
        for offset in (first..mapping.bytes).step_by(LINUX_PAGE_SIZE) {
            let target = mapping.base + offset;
            if mapping.shared || offset >= valid {
                nanami_runtime::request_process_mapping_release_sparse(
                    child,
                    target,
                    LINUX_PAGE_SIZE,
                )
                .map_err(map_request_error)?;
            }
            if offset >= valid {
                continue;
            }
            if mapping.shared {
                alias_page(runtime, id, child_mapping, offset)?;
            }
        }
    }
    Ok(())
}

pub(super) fn protect(
    runtime: &Runtime,
    pid: Word,
    base: Word,
    bytes: Word,
    prot: Word,
) -> Result<(), i32> {
    let end = base.checked_add(bytes).ok_or(ENOMEM)?;
    // Out-of-range mappings cannot contain cursor or shorten a chunk ending
    // at/before end. Preserve relative order among every relevant mapping.
    let maps: Snapshot<_> = mappings(runtime, pid).filter(|(_, mapping)| {
        mapping.base < end && mapping.base + mapping.bytes > base
    }).collect();
    let protect_backing = |address, bytes, rights| {
        let protect = if super::anonymous_fault::private_range(runtime, pid, address, address + bytes) {
            nanami_runtime::request_process_mapping_protect_sparse
        } else {
            nanami_runtime::request_process_mapping_protect
        };
        protect(pid, address, bytes, rights)
    };
    // Ordinary private VMAs have no memfd EOF holes or seals to preserve.
    // Alpha already snapshots per-page rights and rolls back a failed range
    // transition. Do not split that transaction at each logical VMA boundary.
    if bytes != 0 && (base | bytes) & (LINUX_PAGE_SIZE - 1) == 0
        && maps.is_empty()
    {
        if !runtime.has_mapping(pid, base, bytes) {
            return Err(ENOMEM);
        }
        let mut cursor = base;
        let mut origin = None;
        let mut mixed = false;
        while cursor < end {
            let vma = runtime.mapping_at(pid, cursor).ok_or(ENOMEM)?;
            if origin.is_some_and(|anonymous| anonymous != vma.anonymous) { mixed = true; break; }
            origin = Some(vma.anonymous);
            cursor = end.min(vma.base + vma.size);
        }
        if !mixed { return protect_backing(base, bytes, prot).map_err(map_request_error); }
    }
    // Reject a sealed shared mapping before touching any permission.
    for (id, mapping) in maps.iter() {
        if mapping.base < end
            && mapping.base + mapping.bytes > base
            && mapping.readonly_attachment
            && prot & LINUX_PROT_WRITE != 0
        {
            return Err(EACCES);
        }
        if mapping.base < end
            && mapping.base + mapping.bytes > base
            && mapping.shared
            && prot & LINUX_PROT_WRITE != 0
            && object(runtime, *id)?.seals & SEAL_WRITE != 0
        {
            return Err(EACCES);
        }
    }
    let mut updates: Snapshot<(Word, Word, Word)> = Snapshot::Empty;
    let mut cursor = base;
    while cursor < end {
        let vma = runtime.mapping_at(pid, cursor).ok_or(ENOMEM)?;
        let vma_end = end.min(vma.base + vma.size);
        if let Some((id, mapping)) = maps
            .iter()
            .find(|(_, mapping)| cursor >= mapping.base && cursor < mapping.base + mapping.bytes)
        {
            let next = vma_end.min(mapping.base + mapping.bytes);
            let file_end = mapping.base.saturating_add(align_up_word(
                object(runtime, *id)?.size.saturating_sub(mapping.offset),
                LINUX_PAGE_SIZE,
            ));
            if cursor < file_end {
                let stop = next.min(file_end);
                if mapping.on_demand {
                    let first_update = updates.len();
                    let memory = object(runtime, *id)?;
                    let group = runtime.vm_group(pid);
                    // Planning performs no mapping mutation. Walk the existing
                    // range index directly, carrying each page's state instead
                    // of copying addresses and looking every key up again.
                    for (&(_, address), &state) in memory.resident.borrow()
                        .range((group, cursor)..(group, stop)) {
                        if state != FilePageState::Resident { return Err(EIO); }
                        let extend = updates.len() > first_update;
                        if let Some(last) = updates.last_mut().filter(|last|
                            extend && last.0 + last.1 == address && last.2 == vma.prot) {
                            last.1 += LINUX_PAGE_SIZE;
                        } else { updates.push((address, LINUX_PAGE_SIZE, vma.prot)); }
                    }
                } else {
                    updates.push((cursor, stop - cursor, vma.prot));
                }
            }
            cursor = next;
        } else {
            let next = maps
                .iter()
                .filter(|(_, mapping)| mapping.base > cursor)
                .map(|(_, mapping)| mapping.base)
                .min()
                .unwrap_or(vma_end)
                .min(vma_end);
            updates.push((cursor, next - cursor, vma.prot));
            cursor = next;
        }
    }
    for (index, &(address, bytes, _)) in updates.iter().enumerate() {
        if let Err(error) = protect_backing(address, bytes, prot)
        {
            for &(address, bytes, previous) in updates[..index].iter().rev() {
                protect_backing(address, bytes, previous)
                    .map_err(map_request_error)?;
            }
            return Err(map_request_error(error));
        }
    }
    Ok(())
}

pub(super) fn unmap(runtime: &mut Runtime, pid: Word, base: Word, bytes: Word) -> Result<(), i32> {
    let end = base.checked_add(bytes).ok_or(EINVAL)?;
    // Keep the original snapshot/order across splits and collection, but do
    // not allocate/copy records that the unmap loop would skip unchanged.
    let maps: Snapshot<_> = mappings(runtime, pid).filter(|(_, mapping)| {
        base.max(mapping.base) < end.min(mapping.base + mapping.bytes)
    }).collect();
    for &(id, mapping) in maps.iter() {
        let start = base.max(mapping.base);
        let stop = end.min(mapping.base + mapping.bytes);
        if start >= stop {
            continue;
        }
        object_mut(runtime, id)?
            .maps
            .try_reserve(1)
            .map_err(|_| ENOMEM)?;
        if mapping.on_demand {
            let aliases = file_aliases(runtime, id, pid, start, stop)?;
            let group = runtime.vm_group(pid);
            let memory = object(runtime, id)?;
            let mut pages = &aliases[..];
            while let Some(&first) = pages.first() {
                // Keep VFS leases separate. Batch adjacent RAM aliases only.
                // A lost reply leaves the whole attempted run unavailable
                // until a subsequent sparse release is acknowledged.
                let mut count = 1;
                if memory.backing.is_none() {
                    while count < pages.len() && pages[count] == pages[count - 1] + LINUX_PAGE_SIZE {
                        count += 1;
                    }
                }
                let (run, rest) = pages.split_at(count);
                for &va in run {
                    memory.resident.borrow_mut().insert((group, va), FilePageState::Pending);
                }
                release_anonymous_range(runtime, pid, first, first + count * LINUX_PAGE_SIZE)?;
                for &va in run {
                    memory.resident.borrow_mut().remove(&(group, va));
                }
                pages = rest;
            }
        } else if mapping.shared {
            release_anonymous_range(runtime, pid, start, stop)?;
        } else {
            for va in (start..stop).step_by(LINUX_PAGE_SIZE) {
                nanami_runtime::request_process_mapping_release_sparse(pid, va, LINUX_PAGE_SIZE)
                    .map_err(map_request_error)?;
            }
        }
        let owner = object(runtime, id)?
            .maps
            .iter()
            .find(|other| {
                other.base == mapping.base && runtime.vm_group(other.pid) == runtime.vm_group(pid)
            })
            .map(|other| other.pid)
            .ok_or(EINVAL)?;
        let memory = object_mut(runtime, id)?;
        memory
            .maps
            .retain(|other| other.pid != owner || other.base != mapping.base);
        if mapping.base < start {
            memory.maps.push(MemoryMapping {
                bytes: start - mapping.base,
                ..mapping
            });
        }
        if stop < mapping.base + mapping.bytes {
            memory.maps.push(MemoryMapping {
                base: stop,
                bytes: mapping.base + mapping.bytes - stop,
                offset: mapping.offset + stop - mapping.base,
                ..mapping
            });
        }
        collect(runtime, id);
    }
    Ok(())
}

pub(super) fn allocate(runtime: &mut Runtime, file: LinuxFile, offset: Word, end: Word, keep_size: bool) -> Result<Word, i32> {
    let memory = object(runtime, file.resource)?;
    if memory.backing.is_some() || memory.granted.is_some() {
        return Err(EBADF);
    }
    // Reservation does not change existing bytes. WRITE seals forbid writes,
    // whereas GROW seals also forbid reservations past EOF with KEEP_SIZE.
    if end > memory.size && memory.seals & SEAL_GROW != 0 {
        return Err(EPERM);
    }
    let old = memory.size;
    let mut first = offset / LINUX_PAGE_SIZE;
    let stop = end.div_ceil(LINUX_PAGE_SIZE);
    let mut pages = [0; OS_MEMORY_PAGES_MAX];
    while first < stop {
        let count = (stop - first).min(pages.len());
        backing_pages(runtime, file.resource, first, &mut pages[..count])?;
        first += count;
    }
    if !keep_size && end > old {
        truncate(runtime, file, end)?;
    }
    Ok(0)
}

pub(super) fn truncate(runtime: &mut Runtime, file: LinuxFile, length: Word) -> Result<Word, i32> {
    if length > isize::MAX as Word {
        return Err(EINVAL);
    }
    let memory = object(runtime, file.resource)?;
    if memory.granted.is_some() { return Err(EBADF); }
    let old = memory.size;
    if (length < old && memory.seals & SEAL_SHRINK != 0)
        || (length > old && memory.seals & SEAL_GROW != 0)
    {
        return Err(EPERM);
    }
    let mapping_count = memory.maps.len();
    let old_pages = align_up_word(old, LINUX_PAGE_SIZE);
    let new_pages = align_up_word(length, LINUX_PAGE_SIZE);
    for index in 0..mapping_count {
        // Invalidation and page changes leave this mapping list unchanged.
        let mapping = object(runtime, file.resource)?.maps[index];
        super::guest_views::invalidate(runtime, mapping.pid);
        let first = old_pages
            .min(new_pages)
            .saturating_sub(mapping.offset)
            .min(mapping.bytes);
        let last = old_pages
            .max(new_pages)
            .saturating_sub(mapping.offset)
            .min(mapping.bytes);
        for offset in (first..last).step_by(LINUX_PAGE_SIZE) {
            if length < old {
                nanami_runtime::request_process_mapping_release_sparse(
                    mapping.pid,
                    mapping.base + offset,
                    LINUX_PAGE_SIZE,
                )
                .map_err(map_request_error)?;
            } else if mapping.shared {
                alias_page(runtime, file.resource, mapping, offset)?;
            } else {
                nanami_runtime::request_process_map_anonymous_at(
                    mapping.pid,
                    mapping.base + offset,
                    LINUX_PAGE_SIZE,
                )
                .map_err(map_request_error)?;
                let prot = runtime
                    .mapping_at(mapping.pid, mapping.base + offset)
                    .map_or(mapping.prot, |vma| vma.prot);
                nanami_runtime::request_process_mapping_protect(
                    mapping.pid,
                    mapping.base + offset,
                    LINUX_PAGE_SIZE,
                    prot,
                )
                .map_err(map_request_error)?;
            }
        }
    }
    if length < old {
        // Clear truncated bytes, including the partial final page, so regrowth cannot expose them.
        for (&index, &address) in object(runtime, file.resource)?
            .pages
            .borrow()
            .range(length / LINUX_PAGE_SIZE..)
        {
            let page_start = index * LINUX_PAGE_SIZE;
            if page_start + LINUX_PAGE_SIZE > length {
                let start = length.saturating_sub(page_start).min(LINUX_PAGE_SIZE);
                unsafe {
                    ::core::ptr::write_bytes(
                        (address + start) as *mut u8,
                        0,
                        LINUX_PAGE_SIZE - start,
                    );
                }
            }
        }
    }
    object_mut(runtime, file.resource)?.size = length;
    Ok(0)
}

/// Reclaim unreachable native one-page owners with bounded stack metadata.
/// The existing vector protocol acknowledges each page independently; failed
/// pages retain their reservation. An unacknowledged reply is quarantined:
/// Alpha can recycle a released VA before this server's next allocation.
fn retire_owned_pages(runtime: &mut Runtime, id: Word) -> bool {
    const MAX: usize = nanami_runtime::OS_PAGE_VIEW_VECTOR_MAX;
    const _: () = assert!(MAX < Word::BITS as usize);
    loop {
        let mut indices = [0; MAX];
        let mut addresses = [0; MAX];
        let mut count = 0;
        let mut requests = 0;
        let mut zeros = 0;
        let Ok(memory) = object(runtime, id) else { return false; };
        if memory.retirement_uncertain { return false; }
        for (&index, &address) in memory.pages.borrow().iter().take(MAX) {
            indices[count] = index;
            if address == 0 {
                zeros |= 1 << count;
            } else {
                addresses[requests] = address;
                requests += 1;
            }
            count += 1;
        }
        if count == 0 { return true; }
        let complete = (1 << requests) - 1;
        let acknowledged = if requests == 0 { 0 }
        else if option_env!("NANAMI_MEMFD_PAGE_RETIRE") == Some("0") {
            // Explicit comparison mode retains the old scalar prefix behavior.
            let mut acknowledged = 0;
            for (index, &address) in addresses[..requests].iter().enumerate() {
                if nanami_runtime::request_mapping_release(address, LINUX_PAGE_SIZE).is_err() {
                    break;
                }
                acknowledged |= 1 << index;
            }
            acknowledged
        } else {
            match nanami_runtime::request_mapping_release_views(&addresses[..requests]) {
                Ok(acknowledged) => acknowledged,
                Err(_) => {
                    quarantine_retirement(runtime, id);
                    return false;
                }
            }
        };
        if acknowledged & !complete != 0 {
            quarantine_retirement(runtime, id);
            return false;
        }
        let Ok(memory) = object_mut(runtime, id) else { return false; };
        let mut request = 0;
        for (index, &key) in indices[..count].iter().enumerate() {
            let retired = if zeros & (1 << index) != 0 { true }
            else {
                let retired = acknowledged & (1 << request) != 0;
                request += 1;
                retired
            };
            if retired {
                memory.pages.get_mut().remove(&key);
            }
        }
        if acknowledged != complete {
            // A well-formed ACK records independent successes. The ordinary
            // release handler retains a failed reservation, so later retries
            // may attempt those exact keys, never any already-ACKed address.
            return false;
        }
    }
}

fn quarantine_retirement(runtime: &mut Runtime, id: Word) {
    if let Ok(memory) = object_mut(runtime, id) {
        memory.retirement_uncertain = true;
    }
    #[cfg(target_os = "none")]
    nanami_runtime::println!("[alter/linux] memfd release unacknowledged id={}; metadata quarantined until server restart", id);
}

pub(super) fn collect(runtime: &mut Runtime, id: Word) {
    let Ok(memory) = object(runtime, id) else {
        return;
    };
    if memory.sysv.as_ref().is_some_and(|segment| !segment.removed) {
        return;
    }
    if !memory.maps.is_empty() {
        return;
    }
    if exported(runtime, id) {
        return;
    }
    // These local retention gates cannot reclaim anything. Search all ring
    // pins only once the memory is otherwise eligible for collection.
    if super::alsa::references_memory(runtime, id) || runtime.poll_objects.ring_references_memory(id) {
        return;
    }
    let file = LinuxFile {
        kind: LinuxFileKind::MemoryFile,
        posix_fd: id,
        resource: id,
        ..LinuxFile::EMPTY
    };
    if runtime.unix_sockets.references(file)
        || runtime.managed.iter().any(|process| {
            process.pid != 0
                && process
                    .files
                    .iter()
                    .any(|other| eventfd::same_file(*other, file))
        })
    {
        return;
    }
    if runtime.poll_objects.render_leases.contains_key(&id) {
        // The server owns all of these pages as one resource. Never
        // release them through the ordinary memfd RAM reclamation path.
        runtime.poll_objects.remove(id);
        return;
    }
    if object(runtime, id).is_ok_and(|memory| memory.backing.is_none()) {
        if retire_owned_pages(runtime, id) {
            runtime.poll_objects.remove(id);
        }
        return;
    }
    loop {
        let Some((index, address, backing)) = object(runtime, id).ok().and_then(|memory| {
            memory.pages.borrow().first_key_value().map(|(&index, &address)| {
                (index, address, memory.backing)
            })
        }) else {
            break;
        };
        if address != 0
            && nanami_runtime::request_mapping_release(address, LINUX_PAGE_SIZE).is_err()
        {
            return;
        }
        if let Some(fd) = backing {
            // Record local release before IPC so a failed lease release can
            // be retried without attempting to release the same alias twice.
            if let Ok(memory) = object_mut(runtime, id) {
                memory.pages.get_mut().insert(index, 0);
            }
            if posix::posix_unmap_read_page(runtime.posix_port, fd, index * LINUX_PAGE_SIZE)
                .is_err()
            {
                return;
            }
        }
        if let Ok(memory) = object_mut(runtime, id) {
            memory.pages.get_mut().remove(&index);
        }
    }
    if let Some(fd) = object(runtime, id).ok().and_then(|memory| memory.backing) {
        if super::descriptors::close_posix_reference(runtime, fd).is_err() {
            return;
        }
    }
    runtime.poll_objects.remove(id);
}

pub(super) fn forget_process(runtime: &mut Runtime, pid: Word) {
    forget_vm(runtime, pid, false);
}

pub(super) fn forget_replaced_vm(runtime: &mut Runtime, pid: Word) {
    // Alpha has already switched address spaces. Old VAs must never be
    // unmapped from a newly installed executable.
    forget_vm(runtime, pid, true);
}

fn forget_vm(runtime: &mut Runtime, pid: Word, replaced: bool) {
    let ids: Snapshot<_> = runtime
        .poll_objects
        .iter()
        .filter_map(|(id, object)| {
            if matches!(object, Object::Memory(_)) {
                Some(id)
            } else {
                None
            }
        })
        .collect();
    if ids.is_empty() {
        return;
    }
    // Without memory objects there is no mapping ownership to transfer. When
    // needed, query the departing task's stable group once, at the first peer.
    let mut group = None;
    let replacement = runtime
        .managed
        .iter()
        .find(|process| {
            process.pid != pid
                && process.pid != 0
                && !process.exited
                && process.vm_group == *group.get_or_insert_with(|| runtime.vm_group(pid))
        })
        .map(|process| process.pid);
    let departing_group = group.unwrap_or_else(|| runtime.vm_group(pid));
    for id in ids.iter().copied() {
        if !replaced && replacement.is_none() && runtime.poll_objects.render_leases.contains_key(&id) {
            // exit closes descriptors before wait4 necessarily reaps the
            // address space. Release the last VM user's renderer aliases
            // before UNREF, or the driver cannot prove sole ownership. A
            // prior reap may already have removed them. The driver still
            // independently verifies exclusivity and retains uncertain RAM.
            if let Ok(memory) = object(runtime, id) {
                for map in memory.maps.iter().filter(|map| map.pid == pid && map.shared) {
                    let _ = release_anonymous_range(runtime, pid, map.base, map.base + map.bytes);
                }
            }
        }
        if let Ok(memory) = object_mut(runtime, id) {
            if replacement.is_none() {
                memory.resident.get_mut().retain(|&(group, _), _| group != departing_group);
            }
            if let Some(replacement) = replacement {
                for mapping in &mut memory.maps {
                    if mapping.pid == pid {
                        mapping.pid = replacement;
                    }
                }
            } else {
                memory.maps.retain(|mapping| mapping.pid != pid);
            }
        }
        collect(runtime, id);
    }
}

// Anonymous pages for kernel-style shared rings. The owner pins the
// memory ID until teardown. VM aliases can outlive the owner.
pub(super) fn allocate_ring(runtime: &mut Runtime, bytes: Word) -> Result<Word, i32> {
    let id = runtime
        .poll_objects
        .insert(Object::Memory(MemoryFile {
            sysv: None,
            backing: None,
            anonymous: true,
            retirement_uncertain: false,
            granted: None,
            pages: Default::default(),
            resident: Default::default(),
            size: bytes,
            offset: 0,
            status_flags: 0,
            seals: 0,
            maps: Vec::new(),
        }))
        .ok_or(ENOMEM)?;
    for index in 0..bytes.div_ceil(LINUX_PAGE_SIZE) {
        match page(runtime, id, index) {
            Ok(address) => unsafe {
                core::ptr::write_bytes(address as *mut u8, 0, LINUX_PAGE_SIZE);
            },
            Err(errno) => {
                collect(runtime, id);
                return Err(errno);
            }
        }
    }
    Ok(id)
}

pub(super) fn map_ring(
    runtime: &mut Runtime,
    pid: Word,
    address: Word,
    bytes: Word,
    prot: Word,
    flags: Word,
    id: Word,
) -> Result<Word, i32> {
    map(
        runtime,
        pid,
        address,
        bytes,
        prot,
        flags,
        LinuxFile {
            kind: LinuxFileKind::MemoryFile,
            posix_fd: id,
            resource: id,
            ..LinuxFile::EMPTY
        },
        0,
    )
}

pub(super) fn map_anonymous(
    runtime: &mut Runtime,
    pid: Word,
    address: Word,
    bytes: Word,
    prot: Word,
    flags: Word,
) -> Result<Word, i32> {
    let id = runtime
        .poll_objects
        .insert(Object::Memory(MemoryFile {
            sysv: None,
            anonymous: true,
            retirement_uncertain: false,
            backing: None,
            granted: None,
            pages: Default::default(),
            resident: Default::default(),
            size: bytes,
            offset: 0,
            status_flags: 0,
            seals: SEAL_SEAL,
            maps: Vec::new(),
        }))
        .ok_or(ENOMEM)?;
    let file = LinuxFile {
        kind: LinuxFileKind::MemoryFile,
        posix_fd: id,
        resource: id,
        ..LinuxFile::EMPTY
    };
    let result = map(runtime, pid, address, bytes, prot, flags, file, 0);
    if result.is_err() {
        collect(runtime, id);
    }
    result
}
