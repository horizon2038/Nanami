use super::{
    align_up_word, copy_same_process_range, honoka, map_request_error, posix,
    present_graphics_session, sys_framebuffer_mmap, LinuxFile, LinuxFileKind, Runtime, Word,
    LINUX_MADV_DONTNEED, LINUX_MADV_FREE, EAGAIN, EACCES, EBADF, EINVAL, ENODEV, ENOMEM, EOPNOTSUPP, ESRCH, LINUX_MAP_ANONYMOUS, LINUX_MAP_FIXED,
    LINUX_MREMAP_FIXED, LINUX_MREMAP_MAYMOVE, LINUX_MREMAP_SUPPORTED_FLAGS, LINUX_O_ACCMODE,
    LINUX_O_WRONLY, LINUX_PAGE_SIZE, LINUX_PROT_ALL, LINUX_PROT_EXEC, LINUX_PROT_NONE, LINUX_PROT_READ,
    LINUX_PROT_WRITE, LINUX_STACK_BYTES, LINUX_STACK_GUARD_BYTES, LINUX_STACK_TOP,
    LINUX_VIRTUAL_RESERVATION_BASE, LINUX_VIRTUAL_RESERVATION_LIMIT,
};
include!("mmap_scope_macros.rs");

pub(super) fn sys_mmap(
    runtime: &mut Runtime,
    pid: Word,
    requested_addr: Word,
    len: Word,
    prot: Word,
    flags: Word,
    fd: Word,
    offset: Word,
) -> Result<Word, i32> {
    if flags & 3 == 2 && prot & LINUX_PROT_WRITE != 0 && prot & !LINUX_PROT_ALL == 0 {
        let task = runtime.managed_process(pid).ok_or(ESRCH)?;
        if task.data_limit[0] != Word::MAX {
            let size = len.checked_add(LINUX_PAGE_SIZE - 1).ok_or(ENOMEM)? & !(LINUX_PAGE_SIZE - 1);
            let allowed = if flags & LINUX_MAP_FIXED != 0 {
                task.mappings.permits_data_range(task.data_limit, requested_addr, size, true)
            } else {
                task.mappings.permits_data_growth(task.data_limit, size)
            };
            if !allowed { return Err(ENOMEM); }
        }
    }
    // FreeBSD MAP_ALIGNED(n) is a placement requirement. Do not pass
    // those high bits to the Linux huge-page or prefault policies.
    if flags >> 24 != 0 && runtime.managed_process(pid).ok_or(ESRCH)?.personality
        == crate::state::OsPersonality::FreeBsd
    {
        let shift = (flags >> 24) & 255;
        let flags = flags & 0x00ff_ffff;
        if shift == 1 {
            // MAP_ALIGNED_SUPER is a hint. Use the normal large-page policy.
            return map_with_views(runtime, pid, requested_addr, len, prot, flags, fd, offset);
        }
        if !(12..47).contains(&shift) || len == 0 || prot & !LINUX_PROT_ALL != 0 {
            return Err(EINVAL);
        }
        let alignment = 1usize << shift;
        if flags & LINUX_MAP_FIXED != 0 {
            if requested_addr & (alignment - 1) != 0 { return Err(EINVAL); }
            return map_with_views(runtime, pid, requested_addr, len, prot, flags, fd, offset);
        }
        if flags & (LINUX_MAP_ANONYMOUS | 3) != (LINUX_MAP_ANONYMOUS | 2) {
            return Err(EOPNOTSUPP);
        }
        let mapped = len.checked_add(LINUX_PAGE_SIZE - 1).ok_or(ENOMEM)? & !(LINUX_PAGE_SIZE - 1);
        let task = runtime.managed_process(pid).ok_or(ESRCH)?;
        let base = super::address_gap::aligned_fit(
            task.mappings.iter().map(|m| (m.base, m.size)), LINUX_VIRTUAL_RESERVATION_BASE,
            mapped, LINUX_VIRTUAL_RESERVATION_LIMIT, alignment,
        ).ok_or(ENOMEM)?;
        if !runtime.add_anonymous_mapping(pid, base, mapped, prot) { return Err(ENOMEM); }
        return Ok(base);
    }
    map_with_views(runtime, pid, requested_addr, len, prot, flags, fd, offset)
}

// The caller has already checked the net growth. A moving mremap keeps
// the source alive until the destination has been populated successfully.
fn map_with_views(
    runtime: &mut Runtime, pid: Word, requested_addr: Word, len: Word,
    prot: Word, flags: Word, fd: Word, offset: Word,
) -> Result<Word, i32> {
    // Only private anonymous/ordinary-file mmap confines all target backing
    // changes to its returned extent. Shared/device mappings retain global
    // invalidation. A failed request may have changed a prefix: never rebase.
    let private = flags & 3 == 2 && (flags & LINUX_MAP_ANONYMOUS != 0
        || runtime.linux_file(pid, fd).is_some_and(|file| file.kind == LinuxFileKind::Posix));
    let before = private.then(|| mmap_stage!(runtime, ViewMaintenance,
        super::guest_views::BeforeMmap::capture(runtime, pid))).flatten();
    let result = mmap_inner(runtime, pid, requested_addr, len, prot, flags, fd, offset);
    if flags & LINUX_MAP_ANONYMOUS == 0 {
        if let Err(errno) = result {
            if errno == ENODEV && super::alsa::metadata_offset(offset)
                && runtime.linux_file(pid, fd).is_some_and(|file| file.kind == LinuxFileKind::Audio)
            {
                return result;
            }
            let mappings = runtime.managed_process(pid).map_or(0, |process| process.mappings.len());
            nanami_runtime::println!(
                "[alter/linux] mmap file failed pid={} addr={:#x} len={:#x} prot={:#x} flags={:#x} fd={} off={:#x} vmas={} errno={}",
                pid, requested_addr, len, prot, flags, fd, offset, mappings, errno
            );
        }
    }
    if let (Some(before), Ok(base)) = (before, result) {
        if let Some(mapped) = len.checked_add(LINUX_PAGE_SIZE - 1).map(|bytes| bytes & !(LINUX_PAGE_SIZE - 1)) {
            mmap_stage!(runtime, ViewMaintenance, before.completed(runtime, pid, base, mapped));
        }
    }
    result
}

fn mmap_inner(
    runtime: &mut Runtime,
    pid: Word,
    requested_addr: Word,
    len: Word,
    _prot: Word,
    flags: Word,
    fd: Word,
    offset: Word,
) -> Result<Word, i32> {
    if len == 0 {
        return Err(EINVAL);
    }
    if (_prot & !LINUX_PROT_ALL) != 0 {
        return Err(EINVAL);
    }
    if (flags & LINUX_MAP_FIXED) != 0 && (requested_addr & (LINUX_PAGE_SIZE - 1)) != 0 {
        return Err(EINVAL);
    }
    if (flags & LINUX_MAP_ANONYMOUS) == 0 {
        let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
        return match file.kind {
            LinuxFileKind::IoUring => super::io_uring::map(
                runtime,
                pid,
                requested_addr,
                len,
                _prot,
                flags,
                file,
                offset,
            ),
            LinuxFileKind::MemoryFile => super::memfd::map(
                runtime,
                pid,
                requested_addr,
                len,
                _prot,
                flags,
                file,
                offset,
            ),
            LinuxFileKind::Audio => super::alsa::map(runtime, pid, requested_addr, len, _prot, flags, file, offset),
            LinuxFileKind::DmaBuf => super::dma_buf::map(runtime, pid, requested_addr, len, _prot, flags, file, offset),
            LinuxFileKind::Drm => super::drm::map(runtime, pid, requested_addr, len, _prot, flags, file, offset),
            LinuxFileKind::Framebuffer => {
                if requested_addr != 0 && (flags & LINUX_MAP_FIXED) != 0 {
                    return Err(EINVAL);
                }
                sys_framebuffer_mmap(runtime, pid, file, len, _prot, offset)
            }
            LinuxFileKind::Posix => sys_file_mmap(
                runtime,
                pid,
                requested_addr,
                len,
                _prot,
                flags,
                file,
                offset,
            ),
            _ => Err(ENODEV),
        };
    }
    if flags & 3 == 1 {
        return super::memfd::map_anonymous(runtime, pid, requested_addr, len, _prot, flags);
    }
    if flags & 3 != 2 { return Err(EINVAL); }
    let demand = cfg!(target_arch = "x86_64") && flags & super::LINUX_MAP_NORESERVE != 0
        && flags & super::LINUX_MAP_POPULATE == 0;
    if flags & LINUX_MAP_FIXED != 0 && requested_addr == 0 { return Err(ENOMEM); }
    if requested_addr != 0 && (flags & LINUX_MAP_FIXED) != 0 {
        let fixed_base = requested_addr & !(LINUX_PAGE_SIZE - 1);
        let fixed_offset = requested_addr - fixed_base;
        let mapped = len.checked_add(fixed_offset).and_then(|bytes| bytes.checked_add(LINUX_PAGE_SIZE - 1))
            .ok_or(ENOMEM)? & !(LINUX_PAGE_SIZE - 1);
        if fixed_base.checked_add(mapped).is_none_or(|end| end > (1usize << 47)) {
            return Err(ENOMEM);
        }
        // MAP_FIXED replaces every overlap, including partially mapped ranges.
        mmap_stage!(runtime, AnonymousReserve, sys_munmap(runtime, pid, fixed_base, mapped))?;
        if _prot == LINUX_PROT_NONE || demand {
            if !mmap_stage!(runtime, AnonymousReserve, runtime.add_anonymous_mapping(pid, fixed_base, mapped, _prot)) {
                return Err(ENOMEM);
            }
            return Ok(requested_addr);
        }
        mmap_stage!(runtime, AnonymousConstruct, map_anonymous_at_tracked(runtime, pid, fixed_base, mapped, _prot))
            .map_err(|err| {
                let errno = err;
                nanami_runtime::println!(
                    "[alter/linux] mmap fixed failed pid={} addr={:#x} base={:#x} len={:#x} mapped={:#x} prot={:#x} flags={:#x} fd={:#x} off={:#x} errno={}",
                    pid,
                    requested_addr,
                    fixed_base,
                    len,
                    mapped,
                    _prot,
                    flags,
                    fd,
                    offset,
                    errno
                );
                errno
            })?;
        return Ok(requested_addr);
    }
    let deferred = super::anonymous_mapping::reserve_on_fault(len, _prot, flags)
        && if len <= LINUX_PAGE_SIZE {
            !runtime.managed_process(pid).ok_or(ESRCH)?.mappings.take_single_page_prefault()
        } else {
            runtime.large_fault_support.get().unwrap_or_else(|| {
                let supported = nanami_runtime::request_process_large_fault_supported() == Ok(true);
                runtime.large_fault_support.set(Some(supported));
                supported
            })
        };
    if _prot == LINUX_PROT_NONE || demand || deferred {
        #[cfg(target_arch = "x86_64")]
        let before = if deferred { reservation_generation(runtime, pid) } else { 0 };
        let (base, mapped) = mmap_stage!(runtime, AnonymousReserve, reserve_mapping(runtime, pid, len, Reservation::Anonymous(_prot)))?;
        if deferred && mapped == LINUX_PAGE_SIZE {
            runtime.managed_process(pid).ok_or(ESRCH)?.mappings.remember_single_page(base);
        } else if deferred {
            // A read-first fault may acquire shared zero aliases. Make
            // checked write preparation conservative for every VM peer.
            super::private_memory::mark_shared(runtime, pid);
            runtime.managed_process(pid).ok_or(ESRCH)?.mappings.remember_first_touch(base, base + mapped);
        }
        #[cfg(target_arch = "x86_64")]
        if deferred {
            // Only this branch has just reserved a fresh gap without publishing
            // backing. MAP_FIXED, file mappings and eager allocations never arm it.
            let after = reservation_generation(runtime, pid);
            runtime.reservation.reserved(pid, base, mapped, before, after);
        }
        return Ok(base);
    }

    let (base, _) = mmap_stage!(runtime, AnonymousConstruct, map_anonymous_tracked(runtime, pid, len, _prot)).map_err(|errno| {
        nanami_runtime::println!(
            "[alter/linux] mmap failed pid={} addr={:#x} len={:#x} prot={:#x} flags={:#x} fd={:#x} off={:#x} errno={}",
            pid,
            requested_addr,
            len,
            _prot,
            flags,
            fd,
            offset,
            errno
        );
        errno
    })?;
    Ok(base)
}

pub(super) fn sys_file_mmap(
    runtime: &mut Runtime,
    pid: Word,
    addr: Word,
    len: Word,
    prot: Word,
    flags: Word,
    file: LinuxFile,
    offset: Word,
) -> Result<Word, i32> {
    if offset & (LINUX_PAGE_SIZE - 1) != 0 || offset > isize::MAX as Word {
        return Err(EINVAL);
    }
    if flags & 3 != 1 && flags & 3 != 2 {
        return Err(EOPNOTSUPP);
    }
    if file.resource & LINUX_O_ACCMODE == LINUX_O_WRONLY {
        return Err(EACCES);
    }
    runtime.with_file_reader(file, |runtime| {
        sys_file_mmap_inner(runtime, pid, addr, len, prot, flags, file, offset)
    })
}

/// Commit a continuation's immutable source against the CURRENT VM layout.
/// No guest address or read-view generation survives a dispatch boundary.
pub(super) fn map_completed_source(runtime: &mut Runtime, pid: Word, mapped: Word, prot: Word,
    identity: Word, source: &crate::loader::CompletedSource,
) -> Result<Word, i32> {
    let views = mmap_stage!(runtime, ViewMaintenance, super::guest_views::BeforeMmap::capture(runtime, pid));
    let base = mmap_stage!(runtime, FileReserve, reserve_none_mapping(runtime, pid, mapped, false))?.0;
    let result = (|| {
        if !mmap_stage!(runtime, FileBookkeeping, runtime.can_protect_mapping(pid, base, mapped)) { return Err(ENOMEM); }
        if !mmap_stage!(runtime, FileSnapshot, super::file_snapshot::map_completed_readonly(runtime, pid, base, mapped, source, prot))?
            || !mmap_stage!(runtime, FileBookkeeping, runtime.protect_mapping(pid, base, mapped, prot)) { return Err(ENOMEM); }
        mmap_stage!(runtime, FileBookkeeping, super::file_remap::remember(runtime, pid, identity, source.size(), base, mapped, 0));
        if super::file_snapshot::completed_prefix(source, mapped.min(source.size()), prot).is_some() {
            runtime.readonly_mapping.set(runtime.vm_group(pid),
                runtime.readonly_mapping.get(runtime.vm_group(pid)).with_deferred_snapshot());
        }
        if let Some(before) = views { mmap_stage!(runtime, ViewMaintenance, before.completed(runtime, pid, base, mapped)); }
        Ok(base)
    })();
    if result.is_err() { let _ = sys_munmap(runtime, pid, base, mapped); }
    result
}

fn sys_file_mmap_inner(
    runtime: &mut Runtime,
    pid: Word,
    addr: Word,
    len: Word,
    prot: Word,
    flags: Word,
    file: LinuxFile,
    offset: Word,
) -> Result<Word, i32> {
    let metadata = if flags & 3 == 1 { 0 } else { posix::POSIX_STAT_INCLUDE_VERSION };
    let (identity, file_size, kind, _, _) = mmap_stage!(runtime, FileStat, runtime.file_reader.fstat(
        runtime.posix_port,
        file.posix_fd,
        metadata,
    ))
    .map_err(map_request_error)?;
    if kind != posix::POSIX_FILE_TYPE_REGULAR {
        return Err(ENODEV);
    }
    if flags & 3 == 1 {
        return super::memfd::map_shared_file(
            runtime, pid, addr, len, prot, flags, file, file_size, offset,
        );
    }
    if prot == LINUX_PROT_NONE {
        return Err(EOPNOTSUPP);
    }
    let mapped = len.checked_add(LINUX_PAGE_SIZE - 1).ok_or(ENOMEM)? & !(LINUX_PAGE_SIZE - 1);
    if mmap_stage!(runtime, FileRemap, super::file_remap::reuse(runtime, pid, identity, file_size, addr, mapped, offset, prot, flags))? {
        return Ok(addr);
    }
    // The outer private file mmap commits the one saved view generation only
    // after population and final protection succeed, not at this reservation.
    let base = if flags & LINUX_MAP_FIXED != 0 {
        mmap_stage!(runtime, FileReserve, sys_munmap(runtime, pid, addr, mapped))?;
        if !mmap_stage!(runtime, FileReserve, runtime.add_mapping(pid, addr, mapped, LINUX_PROT_NONE)) {
            return Err(ENOMEM);
        }
        addr
    } else {
        mmap_stage!(runtime, FileReserve, reserve_none_mapping(runtime, pid, mapped, false))?.0
    };
    let result = (|| {
        if !mmap_stage!(runtime, FileBookkeeping, runtime.can_protect_mapping(pid, base, mapped)) {
            return Err(ENOMEM);
        }
        let bytes = mapped.min(file_size.saturating_sub(offset));
        let mut initialized = false;
        let mut final_permissions = false;
        let mut deferred_initialization = false;
        if bytes != 0 {
            let file_source = if prot == LINUX_PROT_READ || prot == (LINUX_PROT_READ | LINUX_PROT_EXEC) {
                crate::loader::readonly_file_mapping_source
            } else {
                crate::loader::file_mapping_source
            };
            if let Some(source) = mmap_stage!(runtime, FileSource, file_source(
                runtime,
                file.posix_fd,
                identity,
                file_size,
                offset,
                bytes,
            ))
            .map_err(super::map_load_error)?
            {
                if mmap_stage!(runtime, FileSnapshot, crate::loader::profile_stage("snapshot-alias", mapped, || super::file_snapshot::map_readonly(
                    runtime, pid, base, mapped, source, bytes, prot, FINAL_PERMISSIONS,
                )))? {
                    if !mmap_stage!(runtime, FileBookkeeping, runtime.protect_mapping(pid, base, mapped, prot)) {
                        return Err(ENOMEM);
                    }
                    mmap_stage!(runtime, FileBookkeeping, super::file_remap::remember(runtime, pid, identity, file_size, base, mapped, offset));
                    if super::file_snapshot::deferred_prefix(runtime, source, bytes, prot).is_some() {
                        runtime.readonly_mapping.set(runtime.vm_group(pid), runtime.readonly_mapping.get(runtime.vm_group(pid)).with_deferred_snapshot());
                    }
                    return Ok(base);
                } else {
                    mmap_stage!(runtime, FileCopy, super::private_memory::with_mapping_mutation(runtime, pid, base, mapped, true, || {
                    if FINAL_PERMISSIONS {
                        nanami_runtime::request_process_map_initialized_protected_at(
                            pid, base, mapped, source, bytes, prot,
                        ).map_err(map_request_error)?;
                    } else {
                        nanami_runtime::request_process_map_initialized_at(
                            pid, base, mapped, source, bytes,
                        ).map_err(map_request_error)?;
                    }
                    Ok(())
                    }))?;
                    final_permissions = FINAL_PERMISSIONS;
                }
                initialized = true;
            }
        }
        if !initialized {
            deferred_initialization = mmap_stage!(runtime, FileStream, super::file_mapping::initialize(
                runtime, pid, base, mapped, file, offset, bytes,
                STREAMED_FINAL_PERMISSIONS.then_some(prot),
            ))?;
            final_permissions = STREAMED_FINAL_PERMISSIONS;
            #[cfg(target_os = "none")]
            if final_permissions && option_env!("NANAMI_STREAMED_MMAP_DIAG") == Some("1") {
                use core::sync::atomic::{AtomicBool, Ordering};
                static FILES: AtomicBool = AtomicBool::new(false);
                if runtime.managed_process(pid).is_some_and(|process| {
                    process.image_name[..process.image_name_len].rsplit(|byte| *byte == b'/').next()
                        == Some(&b"xfe"[..])
                }) && !FILES.swap(true, Ordering::Relaxed) {
                    nanami_runtime::println!("[linux.mmap] streamed-final-files pid={} bytes={} mapped={}", pid, bytes, mapped);
                }
            }
        }
        if !final_permissions {
            mmap_stage!(runtime, HardwareProtect, set_hardware_protection(runtime, pid, base, mapped, prot))?;
        }
        if !mmap_stage!(runtime, FileBookkeeping, runtime.protect_mapping(pid, base, mapped, prot)) {
            return Err(ENOMEM);
        }
        mmap_stage!(runtime, FileBookkeeping, super::file_remap::remember_copy(runtime, pid, identity, file_size, base, mapped, offset, prot));
        if deferred_initialization {
            runtime.readonly_mapping.set(runtime.vm_group(pid), runtime.readonly_mapping.get(runtime.vm_group(pid)).with_deferred_snapshot());
        }
        Ok(base)
    })();
    if result.is_err() {
        let _ = sys_munmap(runtime, pid, base, mapped);
    }
    result
}

// Initialize private file backing before publishing leaves with final rights.
// Requires the matching Alpha constructor; =0 restores the old two-step path.
const FINAL_PERMISSIONS: bool = match option_env!("NANAMI_MAP_FINAL_PERMISSIONS") {
    Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
    None => true,
};

// Private file fallback only. Anonymous mmap retains its existing constructor.
const STREAMED_FINAL_PERMISSIONS: bool = FINAL_PERMISSIONS
    && match option_env!("NANAMI_STREAMED_MMAP_FINAL") {
        Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
        None => true,
    };

/// A first touch must reach this controller before acquiring any backing.
/// All isolated threads have this property, including those with a private
/// identity receiver. For UtD keep the sole-user restriction. Its private
/// receiver must hand back before a new reservation can be created.
#[cfg(target_arch = "x86_64")]
fn reservation_generation(runtime: &Runtime, pid: Word) -> Word {
    use crate::state::{OsPersonality, VmMembers};
    if pid == 0 || runtime.current_fault_pid != pid || runtime.signals_pending {
        return 0;
    }
    let Some(slot) = runtime.managed_slot(pid) else { return 0; };
    let task = &runtime.managed[slot];
    if task.exited || task.vm_group == 0
        || (task.mode != nanami_uapi::alter::ExecutionMode::Isolated
            && task.vm_members != VmMembers::singleton(slot))
        || task.personality != OsPersonality::Linux
        || task.mmap_waiting || task.file_io_waiting || task.trace_enabled || task.diagnostics_enabled
    {
        return 0;
    }
    task.mappings.generation()
}

pub(super) fn guest_munmap(
    runtime: &mut Runtime, pid: Word, addr: Word, len: Word,
) -> Result<Word, i32> {
    #[cfg(target_arch = "x86_64")]
    let untouched = {
        let generation = reservation_generation(runtime, pid);
        runtime.reservation.take_release(pid, addr, len, generation)
    };
    #[cfg(not(target_arch = "x86_64"))]
    let untouched = false;
    let result = unmap(runtime, pid, addr, len, untouched);
    #[cfg(target_arch = "x86_64")]
    if untouched && result.is_ok() {
        let after = reservation_generation(runtime, pid);
        runtime.reservation.released(after);
    }
    result
}

pub(super) fn sys_munmap(
    runtime: &mut Runtime,
    pid: Word,
    addr: Word,
    len: Word,
) -> Result<Word, i32> {
    // Internal rollback, remap and MAP_FIXED always reconcile with Alpha.
    unmap(runtime, pid, addr, len, false)
}

fn unmap(
    runtime: &mut Runtime, pid: Word, addr: Word, len: Word, untouched: bool,
) -> Result<Word, i32> {
    if (addr & (LINUX_PAGE_SIZE - 1)) != 0 {
        return Err(EINVAL);
    }
    let mapped = len.checked_add(LINUX_PAGE_SIZE - 1).ok_or(ENOMEM)? & !(LINUX_PAGE_SIZE - 1);
    let framebuffer_index = runtime.graphics.iter().position(|session| {
        session.active
            && session.guest_pid == pid
            && session.guest_framebuffer == addr
            && align_up_word(session.guest_framebuffer_bytes, LINUX_PAGE_SIZE) == mapped
    });
    if let Some(index) = framebuffer_index {
        let _ = present_graphics_session(runtime, index as Word + 1, pid);
    }
    let end = addr.checked_add(mapped).ok_or(EINVAL)?;
    if !runtime.can_remove_mapping(pid, addr, mapped) {
        return Err(ENOMEM);
    }
    // A failed release can already have removed a prefix of the hardware
    // mappings. Reject old read leases even if logical metadata stays intact.
    if let Some(process) = runtime.managed_process(pid) {
        process.mappings.invalidate_views();
    }
    super::memfd::unmap(runtime, pid, addr, mapped)?;
    let mut cursor = addr;
    while let Some(mapping) = runtime.next_mapping(pid, cursor, end) {
        let start = cursor.max(mapping.base);
        let next = end.min(mapping.base.checked_add(mapping.size).ok_or(EINVAL)?);
        if !untouched || start != addr || next != end || !mapping.anonymous {
            release_present_mapping_pages(runtime, pid, start, next - start)?;
        }
        if !runtime.remove_mapping(pid, start, next - start) {
            return Err(ENOMEM);
        }
        cursor = next;
    }
    if let Some(index) = framebuffer_index {
        let session = runtime.graphics[index];
        honoka::honoka_detach_logical_framebuffer(session.honoka_port, session.window_id)
            .map_err(map_request_error)?;
        runtime.graphics[index].guest_pid = 0;
        runtime.graphics[index].guest_framebuffer = 0;
        runtime.graphics[index].guest_framebuffer_bytes = 0;
        runtime.graphics[index].framebuffer = 0;
    }
    Ok(0)
}

pub(super) fn sys_msync(
    runtime: &mut Runtime,
    pid: Word,
    addr: Word,
    len: Word,
    flags: u32,
) -> Result<Word, i32> {
    let request = super::memory_sync::Request::new(addr, len, flags)?;
    if len == 0 {
        return Ok(0);
    }
    let mut index = 0usize;
    while index < runtime.graphics.len() {
        let session = runtime.graphics[index];
        if session.active
            && session.guest_pid == pid
            && session.guest_framebuffer != 0
            && runtime
                .managed_process(pid)
                .map(|process| process.graphics_session == index as Word + 1)
                .unwrap_or(false)
            && addr >= session.guest_framebuffer
            && addr.saturating_add(len)
                <= session
                    .guest_framebuffer
                    .saturating_add(session.guest_framebuffer_bytes)
        {
            present_graphics_session(runtime, index as Word + 1, pid)?;
            return Ok(0);
        }
        index += 1;
    }
    request.apply(runtime, pid)?;
    Ok(0)
}

pub(super) fn sys_mprotect(
    runtime: &mut Runtime, pid: Word, addr: Word, len: Word, prot: Word,
) -> Result<Word, i32> {
    if prot & LINUX_PROT_WRITE != 0 && prot & !LINUX_PROT_ALL == 0
        && addr != 0 && addr & (LINUX_PAGE_SIZE - 1) == 0
    {
        let task = runtime.managed_process(pid).ok_or(ESRCH)?;
        if task.data_limit[0] != Word::MAX {
            let size = len.checked_add(LINUX_PAGE_SIZE - 1).ok_or(ENOMEM)? & !(LINUX_PAGE_SIZE - 1);
            if !task.mappings.permits_data_range(task.data_limit, addr, size, false) {
                return Err(ENOMEM);
            }
        }
    }
    super::memory_protection::protect(runtime, pid, addr, len, prot)
}

pub(super) fn sys_madvise(
    runtime: &Runtime,
    pid: Word,
    addr: Word,
    len: Word,
    advice: Word,
) -> Result<Word, i32> {
    if matches!(advice, LINUX_MADV_DONTNEED | LINUX_MADV_FREE) && len != 0
        && runtime.managed_process(pid).is_some_and(|p|
            p.mappings.has_page_lock(addr, addr.saturating_add(len)))
    {
        return Err(EINVAL);
    }
    super::memory_advice::advise(runtime, pid, addr, len, advice)
}

pub(super) fn reserve_none_mapping(
    runtime: &mut Runtime,
    pid: Word,
    len: Word,
    shared: bool,
) -> Result<(Word, Word), i32> {
    reserve_mapping(runtime, pid, len, Reservation::File { shared })
}

enum Reservation {
    Anonymous(Word),
    File { shared: bool },
}

fn reserve_mapping(
    runtime: &mut Runtime, pid: Word, len: Word, kind: Reservation,
) -> Result<(Word, Word), i32> {
    let mapped = len.checked_add(LINUX_PAGE_SIZE - 1).ok_or(ENOMEM)? & !(LINUX_PAGE_SIZE - 1);
    let process = runtime.managed_process(pid).ok_or(ESRCH)?;
    let base = super::address_gap::private_first_fit_with(
        process.mappings.iter().map(|mapping| (mapping.base, mapping.size)),
        LINUX_VIRTUAL_RESERVATION_BASE,
        mapped,
        LINUX_VIRTUAL_RESERVATION_LIMIT,
        process.mappings.reservation_cursor(),
        |start, alignment| process.mappings.indexed_gap(start, mapped, LINUX_VIRTUAL_RESERVATION_LIMIT, alignment),
    ).ok_or(ENOMEM)?;
    let added = match kind {
        Reservation::Anonymous(prot) => runtime.add_anonymous_mapping(pid, base, mapped, prot),
        Reservation::File { shared } => runtime.add_file_mapping(pid, base, mapped, LINUX_PROT_NONE, shared),
    };
    if !added {
        return Err(ENOMEM);
    }
    runtime.managed_process(pid).ok_or(ESRCH)?.mappings
        .advance_reservation_cursor(base + mapped);
    Ok((base, mapped))
}

pub(super) fn release_present_mapping_pages(
    runtime: &Runtime,
    pid: Word,
    base: Word,
    size: Word,
) -> Result<(), i32> {
    let mut cursor = base;
    let end = base.checked_add(size).ok_or(ENOMEM)?;
    while cursor < end {
        let mapping = runtime.mapping_at(pid, cursor).ok_or(ENOMEM)?;
        let next = crate::common::vdso::release_end(cursor,
            end.min(mapping.base.checked_add(mapping.size).ok_or(ENOMEM)?));
        super::private_memory::with_mapping_mutation(runtime, pid, cursor, next - cursor, false, ||
            nanami_runtime::request_process_mapping_release_sparse(pid, cursor, next - cursor)
                .map_err(map_request_error))?;
        cursor = next;
    }
    Ok(())
}

fn set_hardware_protection(runtime: &Runtime, pid: Word, base: Word, size: Word, prot: Word) -> Result<(), i32> {
    super::private_memory::with_mapping_mutation(runtime, pid, base, size, false, ||
        nanami_runtime::request_process_mapping_protect(pid, base, size, prot).map_err(map_request_error))
}

pub(super) fn sys_mremap(
    runtime: &mut Runtime,
    pid: Word,
    old_addr: Word,
    old_size: Word,
    new_size: Word,
    flags: Word,
    new_addr: Word,
) -> Result<Word, i32> {
    if old_addr == 0 || old_size == 0 || new_size == 0 || (old_addr & (LINUX_PAGE_SIZE - 1)) != 0 {
        return Err(EINVAL);
    }
    if (flags & !LINUX_MREMAP_SUPPORTED_FLAGS) != 0 {
        return Err(EINVAL);
    }
    if (flags & LINUX_MREMAP_FIXED) != 0
        && ((flags & LINUX_MREMAP_MAYMOVE) == 0
            || new_addr == 0
            || (new_addr & (LINUX_PAGE_SIZE - 1)) != 0)
    {
        return Err(EINVAL);
    }

    let old_mapped =
        old_size.checked_add(LINUX_PAGE_SIZE - 1).ok_or(ENOMEM)? & !(LINUX_PAGE_SIZE - 1);
    let new_mapped =
        new_size.checked_add(LINUX_PAGE_SIZE - 1).ok_or(ENOMEM)? & !(LINUX_PAGE_SIZE - 1);
    let prot = runtime
        .mapping_prot(pid, old_addr, old_mapped)
        .ok_or(EINVAL)?;
    let old_end = old_addr.checked_add(old_mapped).ok_or(ENOMEM)?;
    let anonymous = runtime.managed_process(pid).ok_or(ESRCH)?.mappings.iter().all(|mapping| {
        mapping.base >= old_end || mapping.base.saturating_add(mapping.size) <= old_addr || mapping.anonymous
    });

    if new_mapped == old_mapped && flags & LINUX_MREMAP_FIXED == 0 {
        return Ok(old_addr);
    }
    if new_mapped < old_mapped && flags & LINUX_MREMAP_FIXED == 0 {
        sys_munmap(runtime, pid, old_addr + new_mapped, old_mapped - new_mapped)?;
        return Ok(old_addr);
    }

    // A move or expansion would need to populate and transfer the lock.
    // Leave the old mapping intact until such a transaction is available.
    if runtime.managed_process(pid).ok_or(ESRCH)?.mappings.has_page_lock(old_addr, old_end) {
        return Err(EAGAIN);
    }
    let extra = new_mapped.saturating_sub(old_mapped);
    if prot & LINUX_PROT_WRITE != 0 {
        let task = runtime.managed_process(pid).ok_or(ESRCH)?;
        if task.data_limit[0] != Word::MAX {
            let original = runtime.mapping_at(pid, old_addr).ok_or(EINVAL)?;
            if task.mappings.any_checked_overlap(old_addr, old_end, |entry| {
                entry.data_exempt != original.data_exempt
            }) { return Err(EINVAL); }
            // Shared memfd remaps retain their exemption. The anonymous
            // move path constructs private pages and needs a full charge
            // if the source came from the initial stack.
            let growth = if original.data_exempt {
                if super::memfd::mapping_at(runtime, pid, old_addr).is_some_and(|(_, m)| m.shared) {
                    0
                } else { new_mapped }
            } else { extra };
            if !task.mappings.permits_data_growth(task.data_limit, growth) { return Err(ENOMEM); }
        }
    }
    if let Some(target) = super::memfd::remap(
        runtime, pid, old_addr, old_mapped, new_mapped, flags, new_addr, prot,
    )? {
        return Ok(target);
    }
    if (flags & LINUX_MREMAP_FIXED) == 0 && extra != 0 {
        if let Ok((base, granted)) = super::private_memory::with_mapping_mutation(
            runtime, pid, old_end, extra, true, ||
            nanami_runtime::request_process_map_anonymous_at(pid, old_end, extra).map_err(map_request_error))
        {
            let added = base == old_end && granted >= extra && if anonymous {
                runtime.add_anonymous_mapping(pid, base, granted, prot)
            } else {
                runtime.add_mapping(pid, base, granted, prot)
            };
            if base == old_end && granted >= extra && added
            {
                set_hardware_protection(runtime, pid, base, granted, prot)?;
                return Ok(old_addr);
            }
        }
    }

    if (flags & LINUX_MREMAP_MAYMOVE) == 0 {
        return Err(ENOMEM);
    }

    let target = if (flags & LINUX_MREMAP_FIXED) != 0 {
        map_with_views(
            runtime,
            pid,
            new_addr,
            new_mapped,
            prot,
            2 | LINUX_MAP_FIXED | LINUX_MAP_ANONYMOUS,
            !0,
            0,
        )?
    } else {
        map_with_views(
            runtime,
            pid,
            0,
            new_mapped,
            prot,
            2 | LINUX_MAP_ANONYMOUS,
            !0,
            0,
        )?
    };
    if !anonymous && (!runtime.remove_mapping(pid, target, new_mapped)
        || !runtime.add_mapping(pid, target, new_mapped, prot))
    {
        let _ = sys_munmap(runtime, pid, target, new_mapped);
        return Err(ENOMEM);
    }
    if let Err(errno) = copy_same_process_range(
        runtime,
        pid,
        old_addr,
        target,
        ::core::cmp::min(old_mapped, new_mapped),
    ) {
        let _ = sys_munmap(runtime, pid, target, new_mapped);
        return Err(errno);
    }
    sys_munmap(runtime, pid, old_addr, old_mapped)?;
    Ok(target)
}

pub(super) fn map_anonymous_tracked(
    runtime: &mut Runtime,
    pid: Word,
    len: Word,
    prot: Word,
) -> Result<(Word, Word), i32> {
    map_anonymous_tracked_impl(runtime, pid, None, len, prot)
}

pub(super) fn map_anonymous_at_tracked(
    runtime: &mut Runtime, pid: Word, base: Word, len: Word, prot: Word,
) -> Result<(Word, Word), i32> {
    map_anonymous_tracked_impl(runtime, pid, Some(base), len, prot)
}

fn map_anonymous_tracked_impl(
    runtime: &mut Runtime, pid: Word, requested: Option<Word>, len: Word, prot: Word,
) -> Result<(Word, Word), i32> {
    // Alpha only owns resident backing, not the personality's virtual holes.
    // Automatic mmap placement must therefore use the complete logical table
    // too; its native heap cursor could otherwise land inside MAP_NORESERVE.
    let (selected, plan) = if let Some(base) = requested { (base, None) } else {
        let mapped = len.checked_add(LINUX_PAGE_SIZE - 1).ok_or(ENOMEM)? & !(LINUX_PAGE_SIZE - 1);
        let process = runtime.managed_process(pid).ok_or(ESRCH)?;
        let base = super::address_gap::private_first_fit_with(
            process.mappings.iter().map(|mapping| (mapping.base, mapping.size)),
            LINUX_VIRTUAL_RESERVATION_BASE, mapped, LINUX_VIRTUAL_RESERVATION_LIMIT,
            process.mappings.reservation_cursor(),
            |start, alignment| process.mappings.indexed_gap(start, mapped, LINUX_VIRTUAL_RESERVATION_LIMIT, alignment),
        ).ok_or(ENOMEM)?;
        (base, Some(process.mappings.plan_anonymous(base, mapped, prot)))
    };
    let mapped = super::anonymous_mapping::map(
        runtime, pid, Some(selected), len, prot, plan.is_some_and(|p| p.populate()),
    )?;
    if let Some(plan) = plan {
        let mappings = &runtime.managed_process(pid).ok_or(ESRCH)?.mappings;
        mappings.advance_reservation_cursor(mapped.0 + mapped.1);
        mappings.published_anonymous(plan);
    }
    Ok(mapped)
}

pub(super) fn register_linux_stack_mappings(runtime: &mut Runtime, pid: Word) -> bool {
    let stack_base = LINUX_STACK_TOP - LINUX_STACK_BYTES;
    runtime.reset_stack_mapping(
        pid,
        stack_base,
        LINUX_STACK_BYTES,
        LINUX_PROT_READ | LINUX_PROT_WRITE,
    ) && runtime.add_mapping(
        pid,
        LINUX_STACK_TOP,
        LINUX_STACK_GUARD_BYTES,
        LINUX_PROT_NONE,
    ) && set_hardware_protection(
        runtime,
        pid,
        stack_base,
        LINUX_STACK_BYTES,
        LINUX_PROT_READ | LINUX_PROT_WRITE,
    )
    .is_ok()
}
