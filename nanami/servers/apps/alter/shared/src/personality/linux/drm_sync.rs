//! DRM sync objects for completed CPU work. Each description has a local
//! namespace. Opaque fds preserve identity across SCM_RIGHTS transfers.
//! There are no pending device fences in this backend, so submission and
//! completion coincide. Waiting for a future submission parks the caller.
use super::*;
use crate::state::poll_objects::{
    drm::{Device, SyncObject, SyncWait},
    Object,
};
use crate::state::readiness::{PollFd, ReadinessWait, READY_DRM_SYNC};
use alloc::vec::Vec;
use core::cell::Cell;

const LIMIT: usize = 256;
const ETIME: i32 = 62;
const ALL: u32 = 1;
const FOR_SUBMIT: u32 = 2;
const AVAILABLE: u32 = 4;

pub(super) fn is_request(request: Word) -> bool {
    matches!(request & 0xffff, 0x64bf..=0x64c5 | 0x64ca | 0x64cb | 0x64cd)
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

fn device(r: &Runtime, id: Word) -> Result<&Device, i32> {
    match r.poll_objects.get(id) {
        Some(Object::Drm(device)) => Ok(device),
        _ => Err(EBADF),
    }
}

fn lookup(r: &Runtime, id: Word, handle: u32) -> Result<SyncObject, i32> {
    device(r, id)?.syncs.get(&handle).cloned().ok_or(ENOENT)
}

fn publish(
    r: &mut Runtime,
    pid: Word,
    id: Word,
    address: Word,
    object: SyncObject,
) -> Result<(), i32> {
    let device = device(r, id)?;
    if device.syncs.len() >= LIMIT {
        return Err(ENOSPC);
    }
    let handle = device.next_sync;
    let next = handle.checked_add(1).ok_or(ENOSPC)?;
    copyout_owned(r, pid, address, &handle.to_le_bytes())?;
    let device = r.poll_objects.drm_mut(id).ok_or(EBADF)?;
    device.next_sync = next;
    device.syncs.insert(handle, object);
    Ok(())
}

pub(super) fn ioctl(
    r: &mut Runtime,
    pid: Word,
    ctx: LinuxSyscallContext,
) -> Result<Option<Word>, i32> {
    let file = r.linux_file(pid, ctx.args[0]).ok_or(EBADF)?;
    if file.kind != LinuxFileKind::Drm {
        return Err(ENOTTY);
    }
    let id = file.resource;
    let address = ctx.args[2];
    let command = ctx.args[1] as u32;
    let number = command & 0xff;
    let bytes = ((command >> 16) & 0x3fff) as usize;
    // Linux extended the handle and wait structures. Accept both layouts
    // and reject unsupported flags rather than reading past an old struct.
    if command & 0xc000_ff00 != 0xc000_6400
        || !matches!(
            (number, bytes),
            (0xbf | 0xc0, 8)
                | (0xc1 | 0xc2, 16 | 24)
                | (0xc3, 32 | 40)
                | (0xc4 | 0xc5, 16)
                | (0xca, 40 | 48)
                | (0xcb | 0xcd, 24)
        )
    {
        return Err(ENOTTY);
    }
    let mut input = [0; 48];
    copyin_bytes(r, pid, address, &mut input[..bytes])?;
    let handle = u32_at(&input, 0);
    let flags = u32_at(&input, 4);
    match number {
        0xbf => {
            if flags & !1 != 0 {
                return Err(EINVAL);
            }
            publish(
                r,
                pid,
                id,
                address,
                SyncObject::new(Cell::new((flags == 1).then_some(0))),
            )?;
        }
        0xc0 => {
            if flags != 0 {
                return Err(EINVAL);
            }
            r.poll_objects
                .drm_mut(id)
                .ok_or(EBADF)?
                .syncs
                .remove(&handle)
                .ok_or(ENOENT)?;
        }
        0xc1 | 0xc2 => {
            if u32_at(&input, 12) != 0 {
                return Err(EINVAL);
            }
            // No sync_file conversion until a device fence provider exists.
            if flags != 0 {
                return Err(EOPNOTSUPP);
            }
            if number == 0xc1 {
                let sync = lookup(r, id, handle)?;
                let target = address.checked_add(8).ok_or(EFAULT)?;
                let fd = eventfd::allocate(
                    r,
                    pid,
                    LinuxFileKind::DrmSync,
                    Object::DrmSync(sync),
                    LINUX_O_CLOEXEC,
                )?;
                if let Err(error) = copyout_owned(r, pid, target, &(fd as u32).to_le_bytes()) {
                    close_linux_fd(r, pid, fd)?;
                    return Err(error);
                }
            } else {
                let fd = r.linux_file(pid, u32_at(&input, 8) as Word).ok_or(EBADF)?;
                let sync = match r.poll_objects.get(fd.resource) {
                    Some(Object::DrmSync(sync)) if fd.kind == LinuxFileKind::DrmSync => {
                        sync.clone()
                    }
                    _ => return Err(EINVAL),
                };
                publish(r, pid, id, address, sync)?;
            }
        }
        _ => return array(r, pid, ctx, id, number, &input),
    }
    Ok(Some(0))
}

fn array(
    r: &mut Runtime,
    pid: Word,
    ctx: LinuxSyscallContext,
    id: Word,
    number: u32,
    input: &[u8],
) -> Result<Option<Word>, i32> {
    let timeline = matches!(number, 0xca | 0xcb | 0xcd);
    let wait = matches!(number, 0xc3 | 0xca);
    let header = if timeline { 16 } else { 8 };
    let count_offset = header + if wait { 8 } else { 0 };
    let count = u32_at(input, count_offset) as usize;
    let flags = u32_at(input, count_offset + 4);
    let allowed = if wait {
        ALL | FOR_SUBMIT | if timeline { AVAILABLE } else { 0 }
    } else if number == 0xcb {
        1
    } else {
        0
    };
    if count == 0
        || count > LIMIT
        || flags & !allowed != 0
        || (wait && u32_at(input, count_offset + 12) != 0)
    {
        return Err(EINVAL);
    }
    let mut handles = alloc::vec![0; count * 4];
    copyin_bytes(r, pid, u64_at(input, 0) as Word, &mut handles)?;
    let mut values = Vec::new();
    if timeline {
        values.resize(count * 8, 0);
        if number != 0xcb {
            copyin_bytes(r, pid, u64_at(input, 8) as Word, &mut values)?;
        }
    }
    // Resolve every handle and copy every point before changing any object.
    let mut points = Vec::new();
    points.try_reserve_exact(count).map_err(|_| ENOMEM)?;
    for i in 0..count {
        let sync = lookup(r, id, u32_at(&handles, i * 4))?;
        let value = if timeline { u64_at(&values, i * 8) } else { 0 };
        if number == 0xcb {
            values[i * 8..][..8].copy_from_slice(&sync.get().unwrap_or(0).to_le_bytes());
        }
        points.push((sync, value));
    }
    if number == 0xcb {
        copyout_owned(r, pid, u64_at(input, 8) as Word, &values)?;
    } else if wait {
        let first = ctx.args[2].checked_add(count_offset + 8).ok_or(EFAULT)?;
        let pending = SyncWait {
            points,
            first,
            all: flags & ALL != 0,
        };
        if flags & (FOR_SUBMIT | AVAILABLE) == 0
            && pending
                .points
                .iter()
                .any(|(sync, target)| sync.get().is_none_or(|point| point < *target))
        {
            return Err(EINVAL);
        }
        return start_wait(r, pid, ctx, pending, u64_at(input, header) as i64);
    } else {
        for (sync, value) in points {
            match number {
                0xc4 => sync.set(None),
                0xc5 => sync.set(Some(0)),
                0xcd => sync.set(Some(sync.get().unwrap_or(0).max(value))),
                _ => return Err(ENOTTY),
            }
        }
        r.readiness_changes |= READY_DRM_SYNC;
    }
    Ok(Some(0))
}

// Return a guest write only for WAIT_ANY. A reached point stays reached
// even if the corresponding handle is destroyed or reset before WAIT_ALL.
fn completion(pending: &mut SyncWait) -> Option<Option<(Word, u32)>> {
    if pending.all {
        pending
            .points
            .retain(|(sync, target)| sync.get().is_none_or(|v| v < *target));
        pending.points.is_empty().then_some(None)
    } else {
        let index = pending
            .points
            .iter()
            .position(|(sync, target)| sync.get().is_some_and(|v| v >= *target))?;
        Some(Some((pending.first, index as u32)))
    }
}

fn finish(r: &mut Runtime, pid: Word, first: Option<(Word, u32)>) -> Result<Option<Word>, i32> {
    if let Some((address, index)) = first {
        copyout_owned(r, pid, address, &index.to_le_bytes())?;
    }
    Ok(Some(0))
}

fn start_wait(
    r: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
    mut pending: SyncWait,
    timeout: i64,
) -> Result<Option<Word>, i32> {
    if let Some(first) = completion(&mut pending) {
        return finish(r, pid, first);
    }
    let deadline = if timeout == i64::MAX {
        None
    } else {
        if timeout <= 0 {
            return Err(ETIME);
        }
        refresh_clock(r)?;
        let ticks = (timeout as u128 * r.monotonic_tick_hz as u128)
            .div_ceil(1_000_000_000)
            .min(Word::MAX as u128) as Word;
        if ticks <= r.monotonic_ticks {
            return Err(ETIME);
        }
        Some(ticks)
    };
    let slot = r.managed_slot(pid).ok_or(ESRCH)?;
    let wait = ReadinessWait {
        context,
        unix_io_resource: 0,
        entries: [PollFd::EMPTY; PollFd::INLINE],
        count: 0,
        sources: READY_DRM_SYNC,
        files_generation: 0,
        unix_interests: Default::default(),
        deadline,
        select: false,
    };
    if !r.park_readiness_wait(pid, wait) {
        return Err(ENOMEM);
    }
    r.readiness_waiters.drm_sync.insert(slot, pending);
    if deadline.is_some() {
        if let Err(error) = arm_clock_timer(r) {
            r.clear_readiness_wait(pid);
            return Err(error);
        }
    }
    Ok(None)
}

pub(super) fn retry(
    r: &mut Runtime,
    pid: Word,
    deadline: Option<Word>,
) -> Result<Option<Word>, i32> {
    let slot = r.managed_slot(pid).ok_or(ESRCH)?;
    if let Some(pending) = r.readiness_waiters.gpu.get(&slot) {
        return match pending.status.get() {
            None => Ok(None),
            Some(0) => Ok(Some(0)),
            Some(error) => Err(error),
        };
    }
    let pending = r.readiness_waiters.drm_sync.get_mut(&slot).ok_or(EINVAL)?;
    if let Some(first) = completion(pending) {
        return finish(r, pid, first);
    }
    if deadline.is_some_and(|ticks| ticks <= r.monotonic_ticks) {
        return Err(ETIME);
    }
    Ok(None)
}
