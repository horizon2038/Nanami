//! A DMA-BUF can name a coherent memory range or a device-only GPU allocation.
//! A PRIME export does not by itself grant CPU access.
use super::*;
use crate::state::poll_objects::{DmaBuf, Object};
use core::sync::atomic::{fence, Ordering};

pub(super) fn check_cpu_access(runtime: &Runtime, window: DmaBuf) -> Result<(), i32> {
    if runtime.poll_objects.render_leases.get(&window.memory).is_some_and(|lease| !lease.mappable()) {
        return Err(EINVAL);
    }
    Ok(())
}

pub(super) fn view(runtime: &Runtime, file: LinuxFile) -> Result<DmaBuf, i32> {
    match runtime.poll_objects.get(file.resource) {
        Some(Object::DmaBuf(view)) if file.kind == LinuxFileKind::DmaBuf => Ok(*view),
        _ => Err(EBADF),
    }
}

pub(super) fn create(runtime: &mut Runtime, pid: Word, request: &[u8; 24]) -> Result<Word, i32> {
    let fd = u32::from_le_bytes(request[..4].try_into().unwrap()) as Word;
    let flags = u32::from_le_bytes(request[4..8].try_into().unwrap());
    let offset = u64::from_le_bytes(request[8..16].try_into().unwrap()) as Word;
    let bytes = u64::from_le_bytes(request[16..].try_into().unwrap()) as Word;
    const CLOEXEC: u32 = 1;
    if flags & !CLOEXEC != 0 || bytes == 0 || (bytes | offset) & (LINUX_PAGE_SIZE - 1) != 0 {
        return Err(EINVAL);
    }
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    let size = memfd::export_size(runtime, file)?;
    if offset.checked_add(bytes).is_none_or(|end| end > size) {
        return Err(EINVAL);
    }
    eventfd::allocate(
        runtime,
        pid,
        LinuxFileKind::DmaBuf,
        Object::DmaBuf(DmaBuf {
            memory: file.resource,
            writable: true,
            offset,
            bytes,
        }),
        if flags & CLOEXEC != 0 {
            LINUX_O_CLOEXEC
        } else {
            0
        },
    )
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
    let window = view(runtime, file)?;
    map_view(runtime, pid, address, bytes, prot, flags, window, offset)
}

pub(super) fn map_view(
    runtime: &mut Runtime,
    pid: Word,
    address: Word,
    bytes: Word,
    prot: Word,
    flags: Word,
    window: DmaBuf,
    offset: Word,
) -> Result<Word, i32> {
    check_cpu_access(runtime, window)?;
    if !window.writable && prot & LINUX_PROT_WRITE != 0 {
        return Err(EACCES);
    }
    if bytes == 0
        || flags & 3 != 1
        || prot & LINUX_PROT_EXEC != 0
        || offset
            .checked_add(bytes)
            .is_none_or(|end| end > window.bytes)
    {
        return Err(EINVAL);
    }
    let backing = LinuxFile {
        // Preserve the access ceiling in the VMA across mprotect and fork.
        kind: LinuxFileKind::DmaBuf,
        flags: if window.writable { LINUX_O_RDWR } else { LINUX_O_RDONLY },
        resource: window.memory,
        posix_fd: window.memory,
        ..LinuxFile::EMPTY
    };
    // The window and its end were validated at creation and shrink is sealed.
    memfd::map(
        runtime,
        pid,
        address,
        bytes,
        prot,
        flags,
        backing,
        window.offset + offset,
    )
}

pub(super) fn seek(
    runtime: &Runtime,
    file: LinuxFile,
    offset: Word,
    whence: Word,
) -> Result<Word, i32> {
    let window = view(runtime, file)?;
    match (offset, whence) {
        (0, 0) => Ok(0),
        (0, 2) => Ok(window.bytes),
        _ => Err(EINVAL),
    }
}

pub(super) fn sync(runtime: &Runtime, file: LinuxFile, flags: u64) -> Result<Word, i32> {
    let window = view(runtime, file)?;
    check_cpu_access(runtime, window)?;
    if flags & 2 != 0 && !window.writable {
        return Err(EACCES);
    }
    const RW: u64 = 3;
    const END: u64 = 4;
    if flags & RW == 0 || flags & !(RW | END) != 0 {
        return Err(EINVAL);
    }
    // Normal, coherent pages shared by CPUs. No device-local or noncoherent
    // storage enters this path. External execution fences are independent.
    fence(if flags & END != 0 {
        Ordering::Release
    } else {
        Ordering::Acquire
    });
    Ok(0)
}

pub(super) fn release(runtime: &mut Runtime, file: LinuxFile) {
    if let Ok(window) = view(runtime, file) {
        eventfd::release(runtime, file);
        if runtime.poll_objects.get(file.resource).is_none() {
            memfd::collect(runtime, window.memory);
        }
    }
}
