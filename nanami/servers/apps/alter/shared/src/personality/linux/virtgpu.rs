//! Venus transport for a graphics session. The guest can neither register
//! for another process tree nor issue KMS requests through its render node.
use super::*;
use crate::state::poll_objects::{
    drm::{Buffer, Device},
    syncobj::Snapshot,
    virtgpu::*,
    DmaBuf, Object,
};
use crate::state::readiness::{PollFd, ReadinessWait, READY_DRM_SYNC, READY_OBJECT};
use alloc::{boxed::Box, rc::Rc, vec::Vec};
use core::cell::Cell;
use nanami_uapi::alter::webgpu;

#[path = "virtgpu/native.rs"]
pub(crate) mod native;
const VENUS: u32 = 4;
const REGISTER: u32 = 0x4010_4e70;
const RECEIVE: u32 = 0x8030_4e71;
const COMPLETE: u32 = 0x4010_4e72;
const TRANSFER_NEXT: u32 = 0xc030_4e73;
const NATIVE_ALIVE: u32 = 0x4e74;
const NATIVE_RECEIVE: u32 = 0x8030_4e75;
// NNBL v1 maps supervised renderer storage. NNSB reports whether the
// provider also accepts writable PRIME exports and context fences.
// Completion notifications between the supervisor and the driver are
// private to Nanami. Do not extend the guest ABI with transport flags.
const PARAM_SUPERVISED_BLOBS: u64 = 0x4e4e_424c;
const PARAM_SHARED_BLOBS: u64 = 0x4e4e_5342;
#[path = "virtgpu/driver.rs"]
pub(super) mod driver;
#[path = "virtgpu/linear.rs"]
mod linear;
#[path = "virtgpu/submission.rs"]
mod submission;
use submission::Submission;

const FENCE_IN: u32 = 1;
const FENCE_OUT: u32 = 2;
const RING_IDX: u32 = 4;
const HOST3D: u32 = 2;
// Bound synchronous context and memory allocation requests even when
// a live renderer stops draining its control socket. Queue submission
// and user-specified fence waits keep their own completion semantics.
const CONTROL_TIMEOUT_NS: u128 = 30_000_000_000;
const MAX_BYTES: Word = 64 * 1024 * 1024;

pub(super) fn is_request(r: &Runtime, pid: Word, ctx: &LinuxSyscallContext) -> bool {
    let request = ctx.args[1];
    // The render path also owns handles imported before CONTEXT_INIT.
    // KMS imports still require CPU access.
    if request as u32 == 0xc00c_642e {
        return r.linux_file(pid, ctx.args[0]).is_some_and(|file| {
            file.kind == LinuxFileKind::Drm
                && card(r, file.resource).is_ok_and(|device| device.render.is_some())
        });
    }
    matches!(request as u32, REGISTER | webgpu::REGISTER_GPU | RECEIVE | COMPLETE | TRANSFER_NEXT | NATIVE_ALIVE | NATIVE_RECEIVE)
        || matches!(request & 0xffff, 0x6441..=0x644b)
}

fn word(input: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(input[offset..offset + 4].try_into().unwrap())
}
fn wide(input: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(input[offset..offset + 8].try_into().unwrap())
}

fn card(r: &Runtime, id: Word) -> Result<&Device, i32> {
    match r.poll_objects.get(id) {
        Some(Object::Drm(device)) => Ok(device),
        _ => Err(EBADF),
    }
}

/// One client ID per open file description, including dup and inherited
/// descriptors. Report DRM engine time only from a local hardware context.
pub(super) fn write_fdinfo(r: &Runtime, id: Word, out: &mut impl core::fmt::Write) -> Result<(), i32> {
    use nanami_uapi::gpu::venus::render::CLIENT_USAGE;
    let render = card(r, id)?.render.as_ref();
    let name = if render.is_some() { "virtio_gpu" } else { "nanami" };
    writeln!(out, "drm-driver:\t{name}\ndrm-client-id:\t{id}").map_err(|_| EIO)?;
    let Some(render) = render else { return Ok(()) };
    let Some(driver) = render.driver.as_ref() else { return Ok(()) };
    if render.lost.get() || !render.broker.upgrade().is_some_and(|b| b.features & CLIENT_USAGE != 0) {
        return Ok(());
    }
    let usage = driver.usage()?;
    writeln!(out, "drm-engine-render:\t{} ns", usage.engine_ns).map_err(|_| EIO)
}

pub(super) fn registered(r: &Runtime, session: Word) -> Option<Rc<Broker>> {
    r.poll_objects.render_providers.get(&session)?.broker()
}

fn render_broker(provider: &Provider) -> Option<Rc<Broker>> {
    let broker = provider.broker()?;
    // A private native mailbox has no DRM transport. A WebGPU worker
    // requesting a GPU has a separate, supervisor-selected provider.
    {
        let queue = broker.queue.borrow();
        if let Some(native) = &queue.native {
            return native.provider.clone();
        }
    }
    Some(broker)
}

pub(super) fn available(r: &Runtime, session: Option<Word>) -> bool {
    match session.and_then(|id| r.poll_objects.render_providers.get(&id)) {
        Some(provider) => render_broker(provider).is_some(),
        None => driver::adapter(r).is_ok(),
    }
}

pub(super) fn open(r: &mut Runtime, pid: Word, flags: Word) -> Result<Word, i32> {
    let session = ensure_render_session(r, pid)?;
    let (broker, new) = match r.poll_objects.render_providers.get(&session) {
        Some(provider) => (render_broker(provider).ok_or(ENODEV)?, false),
        None => (driver::provider(r, session)?, true),
    };
    let mut device = Device::new(session, false);
    device.render = Some(Box::new(Render {
        broker: Rc::downgrade(&broker),
        driver: None,
        context: 0,
        rings: 0,
        resources: Default::default(),
        lost: Default::default(),
    }));
    let fd = eventfd::allocate(r, pid, LinuxFileKind::Drm, Object::Drm(device), flags)?;
    if new {
        r.poll_objects.render_providers.insert(session, Provider::Service(broker));
    }
    Ok(fd)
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
    let command = ctx.args[1] as u32;
    let address = ctx.args[2];
    let device = card(r, id)?;
    if matches!(command, REGISTER | webgpu::REGISTER_GPU | RECEIVE | COMPLETE | TRANSFER_NEXT | NATIVE_ALIVE | NATIVE_RECEIVE) {
        if device.render.is_some() {
            return Err(EACCES);
        }
        if matches!(command, REGISTER | webgpu::REGISTER_GPU) {
            if !device.master
                || graphics_session(r, device.session)?.root_pid != pid
                || registered(r, device.session).is_some()
            {
                return Err(EACCES);
            }
            let mut info = [0; 16];
            copyin_bytes(r, pid, address, &mut info)?;
            let size = word(&info, 8) as Word;
            let abi = word(&info, 0);
            let webgpu_worker = abi == webgpu::WORKER_ABI;
            if command == webgpu::REGISTER_GPU && !webgpu_worker { return Err(EINVAL); }
            let caps = if webgpu_worker {
                // A WebGPU worker is private to its launcher. It exports
                // no VirtGPU capabilities and accepts no Venus commands.
                if word(&info, 4) != webgpu::VERSION
                    || size != 0
                    || word(&info, 12) as Word != nanami_uapi::alter::venus::PAGE
                {
                    return Err(EINVAL);
                }
                Vec::new()
            } else {
                if !matches!(abi, 1 | 2 | 3 | IMPORT_ABI | LINEAR_ABI | EXCHANGE_ABI)
                    || size == 0
                    || size > MAX_CAPS
                    || word(&info, 12) as Word != MAX_COMMAND
                {
                    return Err(EINVAL);
                }
                let mut caps = alloc::vec![0; size];
                copyin_bytes(r, pid, address.checked_add(16).ok_or(EFAULT)?, &mut caps)?;
                caps
            };
            let mut queue = Queue::default();
            if abi == 3 || webgpu_worker {
                let fd_at = address.checked_add(16 + size).ok_or(EFAULT)?;
                let mut fd = [0; 4];
                copyin_bytes(r, pid, fd_at, &mut fd)?;
                queue.next_resource = nanami_uapi::alter::venus::RESOURCE;
                let mut native = native::register(
                    r,
                    id,
                    pid,
                    u32::from_le_bytes(fd) as Word,
                    webgpu_worker,
                )?;
                if command == webgpu::REGISTER_GPU {
                    native.provider = Some(driver::provider(r, native.session)?);
                }
                queue.native = Some(native);
            }
            let broker = Rc::new(Broker {
                caps: caps.into(),
                abi,
                version: word(&info, 4),
                features: 0,
                queue: core::cell::RefCell::new(queue),
            });
            let provider = Provider::Worker(Rc::downgrade(&broker));
            let device = r.poll_objects.drm_mut(id).ok_or(EBADF)?;
            let session = device.session;
            device.broker = Some(broker);
            device.master = false;
            r.poll_objects.render_providers.insert(session, provider);
        } else {
            let broker = device.broker.clone().ok_or(EACCES)?;
            if broker.abi == DRIVER_ABI { return Err(EACCES); }
            if command == NATIVE_RECEIVE {
                let queue = broker.queue.borrow();
                let native = queue.native.as_ref().ok_or(EACCES)?;
                if native.webgpu || graphics_session(r, native.session)?.root_pid != pid {
                    return Err(EACCES);
                }
                drop(queue);
                return drm_sync::receive_native(r, pid, ctx, &broker);
            }
            if command == NATIVE_ALIVE {
                let queue = broker.queue.borrow();
                let native = queue.native.as_ref().ok_or(EACCES)?;
                if native.closed
                    || !native.attached
                    || graphics_session(r, native.session)?.root_pid != pid
                {
                    return Err(EACCES);
                }
                return match nanami_runtime::request_process_alive(native.owner) {
                    Ok(true) => Ok(Some(0)),
                    Ok(false) => Err(ESRCH),
                    Err(_) => Err(EIO),
                };
            }
            if command == TRANSFER_NEXT {
                return transfer_next(r, pid, address, &broker).map(Some);
            }
            if command == RECEIVE {
                receive(r, pid, address, &broker)?;
            } else {
                complete(r, pid, address, &broker)?;
            }
        }
        return Ok(Some(0));
    }
    let render = device.render.as_ref().ok_or(ENOTTY)?;
    if render.lost.get() {
        return Err(EIO);
    }
    let broker = render.broker.upgrade().ok_or(ENODEV)?;
    let number = command & 255;
    let size = ((command >> 16) & 0x3fff) as usize;
    if command & 0xc000_ff00 != 0xc000_6400
        || !matches!(
            (number, size),
            (0x2e, 12) | (0x41 | 0x43 | 0x45 | 0x4b, 16) | (0x42, 40 | 64) | (0x44, 56) | (0x46 | 0x47, 44)
                | (0x48, 8) | (0x49, 24) | (0x4a, 48)
        )
    {
        return Err(ENOTTY);
    }
    let mut data = [0; 64];
    copyin_bytes(r, pid, address, &mut data[..size])?;
    let early_import = number == 0x2e && broker.abi == DRIVER_ABI;
    match number {
        0x43 => {
            let value: u32 = match wide(&data, 0) {
                1..=4 | 6 => 1,
                5 | 8 | 9 => 0,
                7 => 1 << VENUS,
                PARAM_SUPERVISED_BLOBS if broker.abi == DRIVER_ABI => 1,
                PARAM_SHARED_BLOBS if broker.abi == DRIVER_ABI => {
                    use nanami_uapi::gpu::venus::render::{CONTEXT_FENCES, SHARED_BLOBS};
                    (broker.features & (SHARED_BLOBS | CONTEXT_FENCES)) as u32
                }
                _ => return Err(EINVAL),
            };
            copyout_owned(r, pid, wide(&data, 8) as Word, &value.to_le_bytes())?;
        }
        0x49 => {
            if word(&data, 0) != VENUS || word(&data, 4) > broker.version || word(&data, 20) != 0 {
                return Err(EINVAL);
            }
            let length = (word(&data, 16) as Word).min(broker.caps.len());
            if length == 0 {
                return Err(EINVAL);
            }
            copyout_owned(r, pid, wide(&data, 8) as Word, &broker.caps[..length])?;
        }
        0x4b => {
            if render.context != 0 {
                return Err(EBUSY);
            }
            let count = word(&data, 0) as usize;
            if count == 0 || count > 3 || word(&data, 4) != 0 {
                return Err(EINVAL);
            }
            let mut params = [0; 48];
            copyin_bytes(r, pid, wide(&data, 8) as Word, &mut params[..count * 16])?;
            let mut mask = 0;
            let mut rings = 1;
            for pair in params[..count * 16].chunks_exact(16) {
                let key = wide(pair, 0);
                let value = wide(pair, 8);
                match (key, value) {
                    (1, 4) | (3, 0) => {}
                    (2, 1..=64) => rings = value as u32,
                    _ => return Err(EINVAL),
                }
                if mask & (1 << key) != 0 {
                    return Err(EINVAL);
                }
                mask |= 1 << key;
            }
            if mask & 2 == 0 {
                return Err(EINVAL);
            }
            let context = u32::try_from(id).map_err(|_| ENOSPC)?;
            let header = Header {
                op: OPEN,
                context,
                flags: rings,
                ..Header::default()
            };
            return enqueue(r, pid, ctx, id, &broker, header, Vec::new(), Submission::default());
        }
        _ if render.rings == 0 && !early_import => return Err(EINVAL),
        0x41 => {
            let handle = word(&data, 8);
            if word(&data, 12) != 0 || !render.resources.contains_key(&handle) {
                return Err(EINVAL);
            }
            // VIRTGPU_MAP returns an offset. Check CPU visibility on
            // the actual mmap, including attempts to supply an offset directly.
            let token = u64::from(handle) * LINUX_PAGE_SIZE as u64;
            copyout_owned(r, pid, address, &token.to_le_bytes())?;
        }
        0x44 | 0x46 | 0x47 if !matches!(broker.abi, LINEAR_ABI | EXCHANGE_ABI | DRIVER_ABI) => return Err(ENOTTY),
        0x44 => {
            let header = linear::create(&broker, render, &data)?;
            return enqueue(r, pid, ctx, id, &broker, header, Vec::new(), Submission::default());
        }
        0x46 | 0x47 => {
            let op = if number == 0x46 { FROM_HOST } else { TO_HOST };
            let (header, view) = linear::transfer(device, render, op, &data)?;
            let submission = Submission::transfer(r, view)?;
            return enqueue(r, pid, ctx, id, &broker, header, Vec::new(), submission);
        }
        0x48 => {
            let handle = word(&data, 0);
            let buffer = device.buffers.get(&handle).filter(|b| b.open).ok_or(ENOENT)?;
            let snapshot = r.poll_objects.dma_reservations.snapshot(buffer.view, true);
            return drm_sync::wait_buffer(r, pid, ctx, snapshot, word(&data, 4) & 1 != 0);
        }
        0x45 => {
            let handle = word(&data, 0);
            let resource = render.resources.get(&handle).ok_or(ENOENT)?;
            let bytes = device.buffers.get(&handle).ok_or(ENOENT)?.view.bytes;
            let memory = if resource.linear.is_some() { 0 } else { HOST3D };
            data[4..8].copy_from_slice(&resource.id.to_le_bytes());
            data[8..12].copy_from_slice(&(bytes as u32).to_le_bytes());
            data[12..16].copy_from_slice(&memory.to_le_bytes());
            copyout_owned(r, pid, address, &data[..16])?;
        }
        0x2e => {
            if !broker.imports() {
                return Err(EACCES);
            }
            if word(&data, 4) != 0 {
                return Err(EINVAL);
            }
            let file = r.linux_file(pid, word(&data, 8) as Word).ok_or(EBADF)?;
            let view = dma_buf::view(r, file)?;
            // Imported Vulkan resources can be written by the renderer.
            if !view.writable {
                return Err(EACCES);
            }
            if view.bytes == 0 || view.bytes > MAX_BYTES
                || (view.offset | view.bytes) % LINUX_PAGE_SIZE != 0
            {
                return Err(EINVAL);
            }
            if let Some(handle) = imported_handle(device, view) {
                copyout_owned(r, pid, address, &handle.to_le_bytes())?;
                return Ok(Some(0));
            }
            if render.rings == 0 {
                // GBM also opens a render file just to obtain GEM handles.
                // It must not need an extra Venus context or CPU mapping.
                driver::import_without_context(r, pid, id, address, view)?;
                return Ok(Some(0));
            }
            let header = Header {
                op: IMPORT,
                context: render.context,
                resource: reserve_resource(&broker, render)?,
                bytes: view.bytes as u64,
                ..Header::default()
            };
            return enqueue(r, pid, ctx, id, &broker, header, Vec::new(), Submission::import(view));
        }
        0x4a => {
            let bytes = wide(&data, 16);
            let flags = word(&data, 4);
            let blob = wide(&data, 40);
            if word(&data, 0) != HOST3D
                || nanami_uapi::gpu::venus::render::blob_pages(blob, bytes as Word, flags as Word).is_none()
                || bytes > MAX_BYTES as u64
                || wide(&data, 24) != 0
                || wide(&data, 32) != 0
            {
                return Err(EINVAL);
            }
            let resource = reserve_resource(&broker, render)?;
            let header = Header {
                op: BLOB,
                context: render.context,
                resource,
                flags,
                bytes,
                blob,
                ..Header::default()
            };
            return enqueue(r, pid, ctx, id, &broker, header, Vec::new(), Submission::default());
        }
        0x42 => {
            let flags = word(&data, 0);
            let length = word(&data, 4) as usize;
            let count = word(&data, 24) as usize;
            let ring = word(&data, 32);
            if flags & !(FENCE_IN | FENCE_OUT | RING_IDX) != 0
                || count > MAX_RESOURCES
                || length > MAX_COMMAND
                || length % 4 != 0
                || ring >= render.rings
                || (flags & RING_IDX == 0 && ring != 0)
            {
                return Err(EINVAL);
            }
            let mut handles = alloc::vec![0; count * 4];
            if count != 0 {
                copyin_bytes(r, pid, wide(&data, 16) as Word, &mut handles)?;
            }
            let mut command = alloc::vec![0; length];
            if length > 0 {
                copyin_bytes(r, pid, wide(&data, 8) as Word, &mut command)?;
            }
            let header = Header {
                op: SUBMIT,
                context: render.context,
                flags,
                ring,
                length: length as u32,
                ..Header::default()
            };
            let mut submission = Submission::read(r, pid, id, &data)?;
            submission.prepare_buffers(r, id, &handles)?;
            return enqueue(r, pid, ctx, id, &broker, header, command, submission);
        }
        _ => return Err(ENOTTY),
    }
    Ok(Some(0))
}

fn imported_handle(device: &Device, view: DmaBuf) -> Option<u32> {
    device.buffers.iter().find_map(|(&handle, buffer)| {
        (buffer.open && buffer.view == view).then_some(handle)
    })
}

fn reserve_resource(broker: &Broker, render: &Render) -> Result<u32, i32> {
    if render.resources.len() >= MAX_RESOURCES {
        return Err(ENOSPC);
    }
    let mut queue = broker.queue.borrow_mut();
    queue.next_resource = queue.next_resource.checked_add(1).ok_or(ENOSPC)?;
    Ok(queue.next_resource)
}

fn enqueue(
    r: &mut Runtime,
    pid: Word,
    ctx: LinuxSyscallContext,
    id: Word,
    broker: &Rc<Broker>,
    mut header: Header,
    command: Vec<u8>,
    mut submission: Submission,
) -> Result<Option<Word>, i32> {
    let lost = card(r, id)?.render.as_ref().ok_or(ENODEV)?.lost.clone();
    if broker.abi == DRIVER_ABI && matches!(header.op, OPEN | BLOB | LINEAR | IMPORT)
        && !driver::queue_allocation(broker, header) && !driver::releasing(r)
        && !broker.queue.borrow().jobs.iter().any(|j| j.header.context == header.context) {
        let pending = Pending {
            broker: Rc::downgrade(broker), token: 0, pid, output: ctx.args[2], import: submission.import,
            status: Cell::new(None),
        };
        driver::control(r, broker, header, &pending)?;
        return Ok(Some(0));
    }
    {
        let mut queue = broker.queue.borrow_mut();
        if !queue.has_capacity() {
            drop(queue);
            // libdrm retries EAGAIN immediately. While a teardown owns the
            // service port, wait at most until its existing watchdog.
            // No output descriptor or submission is published yet.
            if header.op == SUBMIT
                && broker.abi == DRIVER_ABI
                && r.linux_file(pid, ctx.args[0]).is_some_and(|f| f.flags & LINUX_O_NONBLOCK == 0)
            {
                if let Some(end) = r.poll_objects.render_release_deadline {
                    return drm_sync::wait_for_unmap(r, pid, ctx, end);
                }
            }
            return Err(EAGAIN);
        }
        queue.next_token = queue.next_token.checked_add(1).ok_or(ENOSPC)?;
        header.token = queue.next_token;
    }
    let mut completion = Completion {
        pending: None,
        fence: submission.buffer_fence.clone(),
        lost,
    };
    let result = if matches!(header.op, TO_HOST | FROM_HOST) {
        submission.publish(r, &mut header, &mut completion);
        Some(0)
    } else if header.op == SUBMIT {
        header.flags &= !FENCE_IN;
        if header.flags & FENCE_OUT != 0 {
            let address = ctx.args[2].checked_add(28).ok_or(EFAULT)?;
            let fence = completion.fence.get_or_insert_with(Fence::default);
            let fd = eventfd::allocate(
                r,
                pid,
                LinuxFileKind::DrmFence,
                Object::DrmFence(Snapshot::Single(fence.clone()).into()),
                LINUX_O_CLOEXEC,
            )?;
            if let Err(error) = copyout_owned(r, pid, address, &(fd as u32).to_le_bytes()) {
                close_linux_fd(r, pid, fd)?;
                return Err(error);
            }
        }
        submission.publish(r, &mut header, &mut completion);
        Some(0)
    } else {
        let slot = r.managed_slot(pid).ok_or(ESRCH)?;
        refresh_clock(r)?;
        let deadline = poll_deadline(r.monotonic_ticks, r.monotonic_tick_hz, CONTROL_TIMEOUT_NS);
        let pending = Rc::new(Pending {
            broker: Rc::downgrade(broker),
            token: header.token,
            pid,
            output: ctx.args[2],
            import: submission.import,
            status: Cell::new(None),
        });
        let wait = ReadinessWait {
            context: ctx,
            unix_io_resource: 0,
            entries: [PollFd::EMPTY; PollFd::INLINE],
            count: 0,
            sources: READY_DRM_SYNC,
            files_generation: 0,
            unix_interests: Default::default(),
            deadline: Some(deadline),
            select: false,
        };
        if !r.park_readiness_wait(pid, wait) {
            return Err(ENOMEM);
        }
        if let Err(error) = arm_clock_timer(r) {
            r.clear_readiness_wait(pid);
            return Err(error);
        }
        if header.op == OPEN {
            // Reserve the identity before another thread sharing the same
            // file description can race a second CONTEXT_INIT.
            r.poll_objects
                .drm_mut(id)
                .ok_or(EBADF)?
                .render
                .as_mut()
                .ok_or(ENODEV)?
                .context = header.context;
        }
        completion.pending = Some(Rc::downgrade(&pending));
        r.readiness_waiters.gpu.insert(slot, pending);
        None
    };
    let mut queue = broker.queue.borrow_mut();
    let idle = queue.ready_index().is_none();
    queue.jobs.push_back(Job {
        header,
        command,
        pins: submission.pins,
        waits: submission.waits,
        completion: Some(completion),
    });
    if broker.abi == DRIVER_ABI {
        drop(queue);
        driver::progress(r, broker);
    } else if idle && queue.ready_index().is_some() {
        r.readiness_changes |= READY_OBJECT;
    }
    Ok(result)
}

pub(super) fn receive(r: &mut Runtime, pid: Word, address: Word, broker: &Broker) -> Result<(), i32> {
    let mut queue = broker.queue.borrow_mut();
    // Only the serial dispatch loop calls RECEIVE. A successful unfenced
    // SUBMIT has no client waiter. Fences remain active until their callback.
    queue.unfenced = None;
    let index = queue.ready_index().ok_or(EAGAIN)?;
    let job = &queue.jobs[index];
    let header = job.header.encode();
    if job.header.op == IMPORT {
        let pending = job.completion.as_ref().and_then(|c| c.pending.as_ref())
            .and_then(|p| p.upgrade());
        let Some(view) = pending.and_then(|p| p.import) else {
            // Cancelled before dispatch. No descriptor has crossed yet.
            queue.jobs.remove(index);
            return Err(EAGAIN);
        };
        let fd = match eventfd::allocate(
            r, pid, LinuxFileKind::DmaBuf, Object::DmaBuf(view), LINUX_O_CLOEXEC,
        ) {
            Ok(fd) => fd,
            Err(error) => {
                if let Some(completion) = queue.jobs.remove(index).and_then(|job| job.completion) {
                    completion.finish(error);
                    r.readiness_changes |= READY_DRM_SYNC;
                }
                return Err(EAGAIN);
            }
        };
        // Only the worker-local descriptor is visible on the wire.
        let message = Header { blob: fd as u64, ..job.header };
        if let Err(error) = copyout_owned(r, pid, address, &message.encode()) {
            close_linux_fd(r, pid, fd)?;
            return Err(error);
        }
    } else if job.command.is_empty() {
        copyout_owned(r, pid, address, &header)?;
    } else {
        let body = address.checked_add(header.len()).ok_or(EFAULT)?;
        guest_memory::copyout_owned_many(r, pid, &[(address, &header), (body, &job.command)])?;
    }
    let job = queue.jobs.remove(index).ok_or(EAGAIN)?;
    if let Some(completion) = job.completion {
        if broker.abi >= 2 && job.header.op == SUBMIT && completion.fence.is_none() {
            queue.unfenced = Some((job.header, completion));
        } else {
            queue
                .active
                .insert(job.header.token, (job.header, completion));
        }
    }
    Ok(())
}

fn complete(r: &mut Runtime, pid: Word, address: Word, broker: &Rc<Broker>) -> Result<(), i32> {
    let mut data = [0; 16];
    copyin_bytes(r, pid, address, &mut data)?;
    let token = wide(&data, 0);
    if broker.queue.borrow().native.is_some() {
        return native::complete(
            r,
            pid,
            broker,
            token,
            word(&data, 8) == 0,
            word(&data, 12) as Word,
        );
    }
    let (header, completion) = {
        let mut queue = broker.queue.borrow_mut();
        if queue
            .unfenced
            .as_ref()
            .is_some_and(|(h, _)| h.token == token)
        {
            queue.unfenced.take()
        } else {
            queue.active.remove(&token)
        }
        .ok_or(ENOENT)?
    };
    let ok = word(&data, 8) == 0;
    let status = if !ok {
        Err(EIO)
    } else if matches!(header.op, SUBMIT | TO_HOST | FROM_HOST) {
        Ok(())
    } else if let Some(pending) = completion.pending.as_ref().and_then(|p| p.upgrade()) {
        install(r, broker, header, Backing::Worker(pid, word(&data, 12) as Word), &pending)
    } else {
        Err(ESRCH)
    };
    if ok && status.is_err() {
        let mut queue = broker.queue.borrow_mut();
        if matches!(header.op, BLOB | IMPORT | LINEAR) {
            queue.retire(UNREF, header.context, header.resource);
        }
        if header.op == OPEN {
            queue.retire(CLOSE, header.context, 0);
        }
        r.readiness_changes |= READY_OBJECT;
    }
    finish_job(r, completion, status.err().unwrap_or(0));
    Ok(())
}

fn finish_job(r: &mut Runtime, completion: Completion, status: i32) {
    if completion.fence.is_some() {
        completion.finish_at(status, drm_sync::signal_time(r));
    } else {
        completion.finish(status);
    }
    if completion.pending.is_some()
        || (completion.fence.is_some()
            && (!r.readiness_waiters.drm_sync.is_empty() || !r.poll_objects.drm_commits.is_empty()
                || !r.poll_objects.render_waiters.is_empty()))
    {
        r.readiness_changes |= READY_DRM_SYNC;
    }
    if completion.fence.is_some() {
        eventfd::refresh_sync_events(r);
        r.readiness_changes |= READY_OBJECT;
    }
}

// A serial worker can retire a successful copy and claim the next
// ready transfer in one ioctl. Errors still use COMPLETE. The ack
// commits before looking for work, even if the next copyout fails.
// Never consume an unrelated job or an asynchronous driver callback.
fn transfer_next(r: &mut Runtime, pid: Word, address: Word, broker: &Broker) -> Result<Word, i32> {
    if broker.abi != EXCHANGE_ABI {
        return Err(ENOTTY);
    }
    let mut input = [0; 8];
    copyin_bytes(r, pid, address, &mut input)?;
    let token = wide(&input, 0);
    let completion = {
        let mut queue = broker.queue.borrow_mut();
        let (active, _) = queue.active.get(&token).ok_or(ENOENT)?;
        if !matches!(active.op, TO_HOST | FROM_HOST) {
            return Err(EINVAL);
        }
        queue.active.remove(&token).ok_or(ENOENT)?.1
    };
    finish_job(r, completion, 0);
    let mut queue = broker.queue.borrow_mut();
    let Some(index) = queue.ready_index() else { return Ok(0) };
    let next = &queue.jobs[index];
    if !matches!(next.header.op, TO_HOST | FROM_HOST) {
        return Ok(0);
    }
    // Do not drain a producer's entire backlog before it gets to
    // submit work or poll. Bypass poll only along the dependency
    // chain of an existing blocking waiter for this exact transfer.
    let fence = next.completion.as_ref().and_then(|c| c.fence.as_ref()).ok_or(EIO)?;
    if !fence.has_waiter() {
        return Ok(0);
    }
    copyout_owned(r, pid, address, &next.header.encode())?;
    let job = queue.jobs.remove(index).ok_or(EAGAIN)?;
    let completion = job.completion.ok_or(EIO)?;
    queue.active.insert(job.header.token, (job.header, completion));
    Ok(1)
}

enum Backing {
    Worker(Word, Word),
    Driver(DmaBuf),
    Attachment(Rc<dyn Lease>),
}

fn install(
    r: &mut Runtime,
    broker: &Rc<Broker>,
    header: Header,
    backing: Backing,
    pending: &Pending,
) -> Result<(), i32> {
    let id = header.context as Word;
    let device = card(r, id)?;
    let render = device.render.as_ref().ok_or(ENODEV)?;
    if !render.broker.ptr_eq(&Rc::downgrade(broker)) {
        return Err(EACCES);
    }
    if header.op == OPEN {
        let render = r
            .poll_objects
            .drm_mut(id)
            .ok_or(EBADF)?
            .render
            .as_mut()
            .ok_or(ENODEV)?;
        render.context = header.context;
        render.rings = header.flags;
        return Ok(());
    }
    let mut attachment = None;
    let view = if header.op == IMPORT {
        let view = pending.import.ok_or(EINVAL)?;
        // Multiple callers can race an import on the same file description.
        if let Some(handle) = imported_handle(device, view) {
            copyout_owned(r, pending.pid, pending.output, &handle.to_le_bytes())?;
            if matches!(backing, Backing::Worker(..)) {
                broker.queue.borrow_mut().retire(UNREF, header.context, header.resource);
                r.readiness_changes |= READY_OBJECT;
            }
            return Ok(());
        }
        if let Backing::Attachment(lease) = backing {
            attachment = Some(lease);
        }
        view
    } else {
        match backing {
            Backing::Worker(pid, fd) => exported_view(r, pid, fd, header.bytes)?,
            Backing::Driver(view) => view,
            Backing::Attachment(_) => return Err(EINVAL),
        }
    };
    if render.resources.len() >= MAX_RESOURCES {
        return Err(ENOSPC);
    }
    let handle = device.next_handle;
    let next = handle.checked_add(1).ok_or(ENOSPC)?;
    if header.op == IMPORT {
        copyout_owned(r, pending.pid, pending.output, &handle.to_le_bytes())?;
    } else {
        let mut output = [0; 8];
        output[..4].copy_from_slice(&handle.to_le_bytes());
        output[4..].copy_from_slice(&header.resource.to_le_bytes());
        copyout_owned(
            r,
            pending.pid,
            pending.output.checked_add(if header.op == LINEAR { 40 } else { 8 }).ok_or(EFAULT)?,
            &output,
        )?;
    }
    let device = r.poll_objects.drm_mut(id).ok_or(EBADF)?;
    let render = device.render.as_mut().ok_or(ENODEV)?;
    let linear = (header.op == LINEAR).then_some(Linear {
        width: header.blob as u32,
        height: (header.blob >> 32) as u32,
        pitch: header.ring,
        cpp: header.flags,
    });
    render.resources.insert(handle, Resource { id: header.resource, linear, attachment });
    device.next_handle = next;
    device.buffers.insert(handle, Buffer { view, open: true });
    Ok(())
}

fn exported_view(r: &Runtime, pid: Word, fd: Word, bytes: u64) -> Result<DmaBuf, i32> {
    let file = r.linux_file(pid, fd).ok_or(EBADF)?;
    let mut view = match file.kind {
        LinuxFileKind::MemoryFile => DmaBuf {
            memory: file.resource,
            offset: 0,
            bytes: memfd::export_size(r, file)?,
            writable: true,
        },
        LinuxFileKind::DmaBuf => dma_buf::view(r, file)?,
        _ => return Err(EBADF),
    };
    if !view.writable || bytes > view.bytes as u64 {
        return Err(EINVAL);
    }
    view.bytes = bytes as Word;
    Ok(view)
}
