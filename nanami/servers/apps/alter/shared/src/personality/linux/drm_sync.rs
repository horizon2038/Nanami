//! DRM sync objects live in a per-open namespace. Opaque fds share the
//! mutable object. A sync_file pins the submitted fence at export time.
//! Both submission and completion waits park on readiness notifications.
use super::*;
use crate::state::poll_objects::{
    drm::{DisplayCommit, Device, SyncObject, SyncState, SyncWait, WaitPoint},
    syncobj::{Event, EventSource, Snapshot, Waiting},
    virtgpu::Signal,
    Object,
};
use crate::state::readiness::{PollFd, ReadinessWait, READY_DRM_SYNC};
use alloc::vec::Vec;
use core::cell::RefCell;

const DMA_BUF_EXPORT_SYNC_FILE: u32 = 0xc008_6202;
const DMA_BUF_IMPORT_SYNC_FILE: u32 = 0x4008_6203;
const SYNC_IOC_MERGE: u32 = 0xc030_3e03;
const SYNC_IOC_FILE_INFO: u32 = 0xc038_3e04;
const LIMIT: usize = 256;
const ETIME: i32 = 62;
const ALL: u32 = 1;
const FOR_SUBMIT: u32 = 2;
const AVAILABLE: u32 = 4;

pub(super) fn is_request(request: Word) -> bool {
    matches!(
        request as u32,
        SYNC_IOC_MERGE | SYNC_IOC_FILE_INFO | DMA_BUF_EXPORT_SYNC_FILE | DMA_BUF_IMPORT_SYNC_FILE
    ) || matches!(request & 0xffff, 0x64bf..=0x64c5 | 0x64ca..=0x64cd | 0x64cf)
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

fn sync_file(r: &Runtime, file: LinuxFile) -> Result<&Snapshot, i32> {
    match r.poll_objects.get(file.resource) {
        Some(Object::DrmFence(fence)) if file.kind == LinuxFileKind::DrmFence => {
            Ok(&fence.snapshot)
        }
        _ => Err(ENOENT),
    }
}

// The supervisor clock is monotonic. A failed sample must not prevent
// signaling, and a missing timestamp must never be replaced by query time.
pub(super) fn signal_time(r: &mut Runtime) -> u64 {
    if refresh_clock(r).is_err() || r.monotonic_tick_hz == 0 {
        return 0;
    }
    if r.monotonic_tick_hz == 1_000_000_000 {
        return r.monotonic_ticks as u64;
    }
    (r.monotonic_ticks as u128 * 1_000_000_000 / r.monotonic_tick_hz as u128).min(u64::MAX as u128)
        as u64
}

fn file_status(signal: Option<Signal>) -> i32 {
    match signal {
        None => 0,
        Some(Signal { status: 0, .. }) => 1,
        Some(error) => -error.status,
    }
}

fn file_info(
    r: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    address: Word,
) -> Result<Option<Word>, i32> {
    if file.kind != LinuxFileKind::DrmFence {
        return Err(ENOTTY);
    }
    let mut info = [0; 56];
    copyin_bytes(r, pid, address, &mut info)?;
    let capacity = u32_at(&info, 40) as usize;
    if u32_at(&info, 36) != 0 || u32_at(&info, 44) != 0 {
        return Err(EINVAL);
    }
    let Some(Object::DrmFence(sync)) = r.poll_objects.get(file.resource) else {
        return Err(EBADF);
    };
    let snapshot = &sync.snapshot;
    let width = snapshot.width();
    if capacity != 0 && capacity < width {
        return Err(EINVAL);
    }
    info[..32].copy_from_slice(&sync.name);
    info[32..36].copy_from_slice(&file_status(snapshot.signal()).to_le_bytes());
    info[40..44].copy_from_slice(&(width as u32).to_le_bytes());
    if capacity == 0 {
        // Mesa validates imported descriptors with this metadata-only query.
        copyout_owned(r, pid, address, &info)?;
        return Ok(Some(0));
    }
    // Size the array from the bounded snapshot, never from user capacity.
    let pointer = u64_at(&info, 48) as Word;
    let mut entries = Vec::new();
    entries.try_reserve_exact(width * 80).map_err(|_| ENOMEM)?;
    entries.resize(width * 80, 0u8);
    for (index, entry) in entries.chunks_exact_mut(80).enumerate() {
        let signal = match snapshot {
            Snapshot::Ready(value) => Some(*value),
            Snapshot::Single(fence) => fence.get(),
            Snapshot::Group(fences, _) => fences[index].get(),
        };
        entry[..10].copy_from_slice(b"nanami-drm");
        entry[32..38].copy_from_slice(b"nanami");
        entry[64..68].copy_from_slice(&file_status(signal).to_le_bytes());
        if let Some(value) = signal {
            entry[72..80].copy_from_slice(&value.time_ns.to_le_bytes());
        }
    }
    guest_memory::copyout_owned_many(r, pid, &[(pointer, &entries), (address, &info)])?;
    Ok(Some(0))
}

fn dma_sync_file(
    r: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    address: Word,
    export: bool,
) -> Result<Option<Word>, i32> {
    if file.kind != LinuxFileKind::DmaBuf {
        return Err(ENOTTY);
    }
    let view = dma_buf::view(r, file)?;
    let mut data = [0; 8];
    copyin_bytes(r, pid, address, &mut data)?;
    let flags = u32_at(&data, 0);
    if flags == 0 || flags & !3 != 0 {
        return Err(EINVAL);
    }
    // A read waits only for earlier writers. A write waits for all users.
    // Importing a fence conveys no additional memory access rights.
    let write = flags & 2 != 0;
    if export {
        let snapshot = r.poll_objects.dma_reservations.snapshot(view, write);
        let fd = eventfd::allocate(
            r,
            pid,
            LinuxFileKind::DrmFence,
            Object::DrmFence(snapshot.into()),
            LINUX_O_CLOEXEC,
        )?;
        data[4..].copy_from_slice(&(fd as u32).to_le_bytes());
        if let Err(error) = copyout_owned(r, pid, address, &data) {
            close_linux_fd(r, pid, fd)?;
            return Err(error);
        }
    } else {
        let source = r.linux_file(pid, u32_at(&data, 4) as Word).ok_or(EINVAL)?;
        let fence = sync_file(r, source).map_err(|_| EINVAL)?.clone();
        r.poll_objects
            .dma_reservations
            .prepare(view, write, &fence)
            .ok_or(ENOMEM)?
            .publish();
    }
    Ok(Some(0))
}

fn merge_files(
    r: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    address: Word,
) -> Result<Option<Word>, i32> {
    if file.kind != LinuxFileKind::DrmFence {
        return Err(ENOTTY);
    }
    let mut data = [0; 48];
    copyin_bytes(r, pid, address, &mut data)?;
    if u32_at(&data, 40) != 0 || u32_at(&data, 44) != 0 {
        return Err(EINVAL);
    }
    let other = r.linux_file(pid, u32_at(&data, 32) as Word).ok_or(ENOENT)?;
    let merged = sync_file(r, file)?
        .merge(sync_file(r, other)?)
        .ok_or(ENOMEM)?;
    let mut merged = crate::state::poll_objects::syncobj::SyncFile::from(merged);
    let end = data[..31].iter().position(|&b| b == 0).unwrap_or(31);
    if end != 0 {
        merged.name.fill(0);
        merged.name[..end].copy_from_slice(&data[..end]);
    }
    let fd = eventfd::allocate(
        r,
        pid,
        LinuxFileKind::DrmFence,
        Object::DrmFence(merged),
        LINUX_O_CLOEXEC,
    )?;
    data[31] = 0;
    data[36..40].copy_from_slice(&(fd as u32).to_le_bytes());
    if let Err(error) = copyout_owned(r, pid, address, &data) {
        close_linux_fd(r, pid, fd)?;
        return Err(error);
    }
    Ok(Some(0))
}

fn register_event(r: &mut Runtime, pid: Word, id: Word, input: &[u8]) -> Result<(), i32> {
    let flags = u32_at(input, 4);
    if flags & !AVAILABLE != 0 || u32_at(input, 20) != 0 {
        return Err(EINVAL);
    }
    let sync = lookup(r, id, u32_at(input, 0))?;
    let file = r.linux_file(pid, u32_at(input, 16) as Word).ok_or(EBADF)?;
    if file.kind != LinuxFileKind::EventFd {
        return Err(EINVAL);
    }
    let mut source = EventSource::Point {
        sync: SyncObject::downgrade(&sync),
        target: u64_at(input, 8),
        available: flags == AVAILABLE,
    };
    if source.ready() == Some(true) {
        eventfd::signal(r, file.resource);
        return Ok(());
    }
    if r.poll_objects.sync_events.len() >= LIMIT {
        eventfd::refresh_sync_events(r);
        if r.poll_objects.sync_events.len() >= LIMIT {
            return Err(ENOSPC);
        }
    }
    let events = &mut r.poll_objects.sync_events;
    events.try_reserve(1).map_err(|_| ENOMEM)?;
    events.push(Event {
        counter: file.resource,
        source,
    });
    Ok(())
}

pub(super) fn ioctl(
    r: &mut Runtime,
    pid: Word,
    ctx: LinuxSyscallContext,
) -> Result<Option<Word>, i32> {
    let file = r.linux_file(pid, ctx.args[0]).ok_or(EBADF)?;
    match ctx.args[1] as u32 {
        SYNC_IOC_FILE_INFO => return file_info(r, pid, file, ctx.args[2]),
        SYNC_IOC_MERGE => return merge_files(r, pid, file, ctx.args[2]),
        command @ (DMA_BUF_EXPORT_SYNC_FILE | DMA_BUF_IMPORT_SYNC_FILE) => {
            return dma_sync_file(
                r,
                pid,
                file,
                ctx.args[2],
                command == DMA_BUF_EXPORT_SYNC_FILE,
            );
        }
        _ => {}
    }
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
                | (0xcb | 0xcd | 0xcf, 24)
                | (0xcc, 32)
        )
    {
        return Err(ENOTTY);
    }
    let mut input = [0; 48];
    copyin_bytes(r, pid, address, &mut input[..bytes])?;
    let handle = u32_at(&input, 0);
    let flags = u32_at(&input, 4);
    match number {
        0xcf => register_event(r, pid, id, &input)?,
        0xbf => {
            if flags & !1 != 0 {
                return Err(EINVAL);
            }
            let initial = (flags == 1).then(|| Signal {
                status: 0,
                time_ns: signal_time(r),
            });
            publish(
                r,
                pid,
                id,
                address,
                SyncObject::new(RefCell::new(SyncState::new(initial))),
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
            // A sync_file captures the prefix up to a point. Opaque fds
            // continue to refer to the live timeline across submissions.
            if flags != 0 && flags != 1 && !(flags == 3 && bytes == 24) {
                return Err(EINVAL);
            }
            if flags == 0 && u64_at(&input, 16) != 0 {
                return Err(EINVAL);
            }
            let point = if flags == 3 { u64_at(&input, 16) } else { 0 };
            if number == 0xc1 {
                let sync = lookup(r, id, handle)?;
                let target = address.checked_add(8).ok_or(EFAULT)?;
                let (kind, object) = if flags & 1 != 0 {
                    let fence = sync.borrow_mut().snapshot(point).ok_or(EINVAL)?;
                    (LinuxFileKind::DrmFence, Object::DrmFence(fence.into()))
                } else {
                    (LinuxFileKind::DrmSync, Object::DrmSync(sync))
                };
                let fd = eventfd::allocate(r, pid, kind, object, LINUX_O_CLOEXEC)?;
                if let Err(error) = copyout_owned(r, pid, target, &(fd as u32).to_le_bytes()) {
                    close_linux_fd(r, pid, fd)?;
                    return Err(error);
                }
            } else {
                let fd = r.linux_file(pid, u32_at(&input, 8) as Word).ok_or(EBADF)?;
                if flags & 1 != 0 {
                    let fence = sync_file(r, fd).map_err(|_| EINVAL)?.clone();
                    let dest = lookup(r, id, handle)?;
                    store_fence(&dest, point, fence)?;
                    eventfd::refresh_sync_events(r);
                    r.readiness_changes |= READY_DRM_SYNC;
                    return Ok(Some(0));
                }
                let sync = match r.poll_objects.get(fd.resource) {
                    Some(Object::DrmSync(sync)) if fd.kind == LinuxFileKind::DrmSync => {
                        sync.clone()
                    }
                    _ => return Err(EINVAL),
                };
                publish(r, pid, id, address, sync)?;
            }
        }
        0xcc => {
            if u32_at(&input, 24) != 0 || u32_at(&input, 28) != 0 {
                return Err(EINVAL);
            }
            let src = lookup(r, id, handle)?;
            let dest = lookup(r, id, u32_at(&input, 4))?;
            let fence = src.borrow_mut().snapshot(u64_at(&input, 8)).ok_or(EINVAL)?;
            store_fence(&dest, u64_at(&input, 16), fence)?;
            eventfd::refresh_sync_events(r);
            r.readiness_changes |= READY_DRM_SYNC;
        }
        _ => return array(r, pid, ctx, id, number, &input),
    }
    Ok(Some(0))
}

pub(super) fn prepare(sync: &SyncObject, point: u64, width: usize) -> Result<(), i32> {
    let mut state = sync.borrow_mut();
    if point != 0 && state.last().is_some_and(|last| last >= point) {
        return Err(EINVAL);
    }
    if !state.reserve(point, width) {
        return Err(ENOMEM);
    }
    Ok(())
}

fn store_fence(sync: &SyncObject, point: u64, fence: Snapshot) -> Result<(), i32> {
    prepare(sync, point, fence.width())?;
    sync.borrow_mut().publish(point, fence);
    Ok(())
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
            let mut state = sync.borrow_mut();
            let point = if flags == 1 {
                state.last().unwrap_or(0)
            } else {
                state.current()
            };
            values[i * 8..][..8].copy_from_slice(&point.to_le_bytes());
        }
        points.push(WaitPoint {
            sync,
            target: value,
            pinned: None,
        });
    }
    if number == 0xcb {
        copyout_owned(r, pid, u64_at(input, 8) as Word, &values)?;
    } else if wait {
        let first = ctx.args[2].checked_add(count_offset + 8).ok_or(EFAULT)?;
        if flags & (FOR_SUBMIT | AVAILABLE) == 0 && points.iter().any(|point| !submitted(point)) {
            return Err(EINVAL);
        }
        let pending = SyncWait::Points {
            points,
            first,
            all: flags & ALL != 0,
            available: flags & AVAILABLE != 0,
        };
        return start_wait(r, pid, ctx, pending, u64_at(input, header) as i64);
    } else {
        if number != 0xc4 {
            for (index, point) in points.iter().enumerate() {
                if points[..index].iter().any(|earlier| {
                    (earlier.target != 0 || point.target != 0)
                        && SyncObject::ptr_eq(&earlier.sync, &point.sync)
                }) {
                    return Err(EINVAL);
                }
                prepare(&point.sync, point.target, 1)?;
            }
        }
        let time_ns = if number == 0xc4 { 0 } else { signal_time(r) };
        for point in points {
            let mut state = point.sync.borrow_mut();
            if number == 0xc4 {
                state.reset();
            } else {
                state.publish(point.target, Snapshot::Ready(Signal { status: 0, time_ns }));
            }
        }
        eventfd::refresh_sync_events(r);
        r.readiness_changes |= READY_DRM_SYNC;
    }
    Ok(Some(0))
}

fn submitted(point: &WaitPoint) -> bool {
    point
        .sync
        .borrow()
        .last()
        .is_some_and(|last| last >= point.target)
}

fn reached(point: &mut WaitPoint, available: bool) -> bool {
    if let Some(fence) = &point.pinned {
        return fence.get().is_some();
    }
    if available {
        return submitted(point);
    }
    // The wait keeps its prefix even if the object is reset or re-used.
    let Some(fence) = point.sync.borrow_mut().snapshot(point.target) else {
        return false;
    };
    if fence.get().is_some() {
        return true;
    }
    point.pinned = Some(fence);
    false
}

// Return a guest write only for WAIT_ANY. A reached point stays reached
// even if the corresponding handle is destroyed or reset before WAIT_ALL.
fn completion(pending: &mut SyncWait) -> Option<Option<(Word, u32)>> {
    match pending {
        SyncWait::NativeReceive { .. } | SyncWait::Commit(_) | SyncWait::RenderQueueFull => None,
        SyncWait::Buffer(snapshot) => snapshot.target().get().map(|_| None),
        SyncWait::Points {
            points,
            first,
            all,
            available,
        } => {
            if *all {
                points.retain_mut(|point| !reached(point, *available));
                points.is_empty().then_some(None)
            } else {
                let index = points
                    .iter_mut()
                    .position(|point| reached(point, *available))?;
                Some(Some((*first, index as u32)))
            }
        }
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
    park(r, pid, context, pending, deadline)
}

pub(super) fn wait_commit(
    r: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
    plan: DisplayCommit,
) -> Result<Option<Word>, i32> {
    park(
        r,
        pid,
        context,
        SyncWait::Commit(alloc::boxed::Box::new(Waiting::new(plan))),
        None,
    )
}

pub(super) fn wait_buffer(
    r: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
    snapshot: Snapshot,
    nowait: bool,
) -> Result<Option<Word>, i32> {
    // Linux virtgpu waits for all existing readers and writers, including
    // fences imported via PRIME. A signaled fence ends the wait even on error.
    if snapshot.get().is_some() {
        return Ok(Some(0));
    }
    if nowait {
        return Err(EBUSY);
    }
    refresh_clock(r)?;
    let deadline = poll_deadline(r.monotonic_ticks, r.monotonic_tick_hz, 15_000_000_000);
    park(r, pid, context, SyncWait::Buffer(Waiting::new(snapshot)), Some(deadline))
}

// Native Venus has exactly one control queue and no exit pipe. Deliver
// the command in the waiting ioctl, including when it was already queued.
// An idle timeout returns to the renderer for its launcher liveness check.
pub(super) fn receive_native(
    r: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
    broker: &alloc::rc::Rc<crate::state::poll_objects::virtgpu::Broker>,
) -> Result<Option<Word>, i32> {
    let output = context.args[2];
    match virtgpu::receive(r, pid, output, broker) {
        Err(EAGAIN) if !broker.queue.borrow().native.as_ref().is_some_and(|n| n.closed) => {}
        Err(EAGAIN) => return Err(EIO),
        result => return result.map(|()| Some(0)),
    }
    refresh_clock(r)?;
    let deadline = poll_deadline(r.monotonic_ticks, r.monotonic_tick_hz, 30_000_000_000);
    let pending = SyncWait::NativeReceive { broker: alloc::rc::Rc::downgrade(broker), output };
    park(r, pid, context, pending, Some(deadline))
}

pub(super) fn wait_for_unmap(
    r: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
    deadline: Word,
) -> Result<Option<Word>, i32> {
    park(r, pid, context, SyncWait::RenderQueueFull, Some(deadline))
}

pub(super) fn native_receiver(r: &Runtime, slot: usize) -> bool {
    matches!(r.readiness_waiters.drm_sync.get(&slot), Some(SyncWait::NativeReceive { .. }))
}

fn park(
    r: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
    pending: SyncWait,
    deadline: Option<Word>,
) -> Result<Option<Word>, i32> {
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
    let arm = if matches!(pending, SyncWait::NativeReceive { .. }) {
        super::poll_wait::can_change_alarm(r, deadline)
    } else {
        deadline.is_some()
    };
    r.readiness_waiters.drm_sync.insert(slot, pending);
    if arm {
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
            None if deadline.is_some_and(|ticks| ticks <= r.monotonic_ticks) => {
                pending.expire(ETIMEDOUT);
                Err(ETIMEDOUT)
            }
            None => Ok(None),
            Some(0) => Ok(Some(0)),
            Some(error) => Err(error),
        };
    }
    let pending = r.readiness_waiters.drm_sync.get_mut(&slot).ok_or(EINVAL)?;
    // A notification may already have started another unmap. Do not
    // extend this wait or replay the original ioctl on changed inputs.
    if matches!(pending, SyncWait::RenderQueueFull)
        && deadline != r.poll_objects.render_release_deadline
    {
        return Err(EAGAIN);
    }
    if let SyncWait::NativeReceive { broker, output } = pending {
        let broker = broker.upgrade().ok_or(EIO)?;
        let output = *output;
        return match virtgpu::receive(r, pid, output, &broker) {
            Err(EAGAIN) if deadline.is_some_and(|end| end <= r.monotonic_ticks) => Err(ETIMEDOUT),
            Err(EAGAIN) => Ok(None),
            result => result.map(|()| Some(0)),
        };
    }
    if let SyncWait::Commit(plan) = pending {
        if plan.target().input().get().is_none() {
            return Ok(None);
        }
        let plan = plan.target().clone();
        return super::drm::resume_display(r, pid, plan).map(|()| Some(0));
    }
    if let Some(first) = completion(pending) {
        return finish(r, pid, first);
    }
    if deadline.is_some_and(|ticks| ticks <= r.monotonic_ticks) {
        return Err(match pending {
            SyncWait::Buffer(_) | SyncWait::Commit(_) => EBUSY,
            SyncWait::NativeReceive { .. } => ETIMEDOUT,
            SyncWait::RenderQueueFull => EAGAIN,
            SyncWait::Points { .. } => ETIME,
        });
    }
    Ok(None)
}
