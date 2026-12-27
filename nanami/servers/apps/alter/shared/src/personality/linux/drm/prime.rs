//! PRIME handles name shared RAM ranges within one DRM file description.
//! An import never borrows the sender's handle table or framebuffer metadata.
use super::*;

pub(super) fn export(
    runtime: &mut Runtime,
    pid: Word,
    id: Word,
    argument: Word,
    data: &mut [u8],
    cloexec: Word,
) -> Result<Word, i32> {
    let flags = get32(data, 4) as Word;
    if flags & !(cloexec | LINUX_O_RDWR) != 0 {
        return Err(EINVAL);
    }
    let mut view = device(runtime, id)?
        .buffers
        .get(&get32(data, 0))
        .filter(|buffer| buffer.open)
        .ok_or(ENOENT)?
        .view;
    if flags & LINUX_O_RDWR != 0 && !view.writable {
        return Err(EACCES);
    }
    view.writable = flags & LINUX_O_RDWR != 0;
    let fd = eventfd::allocate(
        runtime,
        pid,
        LinuxFileKind::DmaBuf,
        Object::DmaBuf(view),
        if flags & cloexec != 0 { LINUX_O_CLOEXEC } else { 0 },
    )?;
    put32(data, 8, fd as u32);
    if let Err(error) = output(runtime, pid, argument, data) {
        descriptors::close_linux_fd(runtime, pid, fd)?;
        return Err(error);
    }
    Ok(0)
}

pub(super) fn import(
    runtime: &mut Runtime,
    pid: Word,
    id: Word,
    argument: Word,
    data: &mut [u8],
) -> Result<Word, i32> {
    if get32(data, 4) != 0 {
        return Err(EINVAL);
    }
    let file = runtime.linux_file(pid, get32(data, 8) as Word).ok_or(EBADF)?;
    let view = dma_buf::view(runtime, file)?;
    // Display imports are read by the software KMS path. The VirtGPU
    // render node has its own import path for device-only resources.
    dma_buf::check_cpu_access(runtime, view)?;
    if view.bytes > MAX_BUFFER_BYTES {
        return Err(EINVAL);
    }
    let device = device(runtime, id)?;
    // Bounded by BUFFER_LIMIT. A read-only alias must never resolve to a
    // writable handle. Reimporting an identical view returns the same handle.
    if let Some((&handle, _)) = device.buffers.iter().find(|(_, b)| b.open && b.view == view) {
        put32(data, 0, handle);
        output(runtime, pid, argument, data)?;
        return Ok(0);
    }
    if device.buffers.len() >= BUFFER_LIMIT {
        return Err(ENOMEM);
    }
    let handle = device.next_handle;
    let next = handle.checked_add(1).ok_or(ENOMEM)?;
    put32(data, 0, handle);
    output(runtime, pid, argument, data)?;
    let device = device_mut(runtime, id)?;
    device.next_handle = next;
    device.buffers.insert(handle, Buffer { view, open: true });
    Ok(0)
}
