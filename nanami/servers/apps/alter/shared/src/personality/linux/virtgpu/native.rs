//! Bind the caller of SPAWN_LINUX to its own opted-in graphics worker.
//! Only short context commands (ring setup, waits and teardown) transit
//! the supervisor. Vulkan calls go directly through the shared vkr ring.
use super::*;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use nanami_uapi::alter::venus as wire;

// Slots 16..19 correspond one-to-one with the four graphics sessions.
// A new owner replaces only the notification alias for this session.
const SLOT_BASE: Word = 16;

fn slot(session: Word) -> Result<Word, i32> {
    if !(1..=4).contains(&session) {
        return Err(ENODEV);
    }
    Ok(SLOT_BASE + session - 1)
}

pub(crate) fn wake(session: Word) -> Result<(), i32> {
    use nanami_runtime::ipc;
    ipc::notification_notify(ipc::process_slot_descriptor(slot(session)?)).map_err(|_| EIO)
}

fn memory(r: &Runtime, pid: Word, fd: Word) -> Result<Word, i32> {
    let file = r.linux_file(pid, fd).ok_or(EBADF)?;
    // Only an owned, writable, shrink-sealed shmem blob. This also
    // excludes VFS mappings, sysv memory and arbitrary guest addresses.
    if memfd::export_size(r, file)? != 2 * wire::PAGE {
        return Err(EINVAL);
    }
    Ok(file.resource)
}

pub(super) fn register(
    r: &Runtime,
    id: Word,
    pid: Word,
    fd: Word,
    webgpu: bool,
) -> Result<Native, i32> {
    let session = card(r, id)?.session;
    let owner = r.managed_process(pid).ok_or(ESRCH)?.owner_pid;
    if owner == 0 || graphics_session(r, session)?.root_pid != pid {
        return Err(EACCES);
    }
    let memory = memory(r, pid, fd)?;
    if r.graphics[session - 1].native_waiter {
        wake(session)?;
    }
    Ok(Native {
        webgpu,
        session,
        owner,
        memory,
        fd,
        ..Native::default()
    })
}

// venus_hw.h places vk_extension_mask1 after five u32 fields. Only
// advertise explicitly negotiated extensions. Older capsets are usable
// with the core-only codec, as are short or unversioned masks.
pub(super) fn protocol_mask(caps: &[u8]) -> [u32; wire::EXTENSION_WORDS] {
    const OFFSET: usize = 5 * 4;
    if caps.len() < OFFSET + wire::EXTENSION_BYTES || word(caps, OFFSET) & 1 == 0 {
        return [0; wire::EXTENSION_WORDS];
    }
    core::array::from_fn(|i| word(caps, OFFSET + i * 4))
}

fn attach(
    r: &mut Runtime,
    owner: Word,
    pid: Word,
    session: Word,
    webgpu: bool,
    extensions: Option<Word>,
) -> Result<(Word, Word), i32> {
    let destination = slot(session)?;
    if !r.graphics[session - 1].native_waiter {
        nanami_runtime::request_notification_port_copy(
            owner,
            wire::NOTIFICATION_SLOT,
            destination,
            wire::EVENT,
        )
        .map_err(|_| EIO)?;
        r.graphics[session - 1].native_waiter = true;
    }
    // Registration and this subscription are serialized in the Alter
    // dispatcher. A register-before-attach race needs no extra wakeup.
    let Some(broker) = registered(r, session) else {
        return Ok((0, 0));
    };
    let mut queue = broker.queue.borrow_mut();
    let native = queue.native.as_mut().ok_or(ENODEV)?;
    if native.webgpu != webgpu || native.owner != owner || native.attached || native.closed {
        return Err(EACCES);
    }
    if memory(r, pid, native.fd)? != native.memory {
        return Err(EBADF);
    }
    let command = memfd::page(r, native.memory, 0)?;
    let reply = memfd::page(r, native.memory, 1)?;
    // Never replay a partly completed mapping operation. The native
    // process owns the lifetime of its two aliases.
    native.closed = true;
    let share = |address| {
        nanami_runtime::request_mapping_share(owner, address, wire::PAGE).map_err(|_| EIO)
    };
    let command_alias = share(command)?;
    let reply_alias = share(reply).map_err(|e| {
        let _ = nanami_runtime::request_process_mapping_release(owner, command_alias, wire::PAGE);
        e
    })?;
    if let Some(base) = extensions {
        for (i, value) in protocol_mask(&broker.caps).into_iter().enumerate() {
            let ptr = (base + i * 4) as *const AtomicU32;
            unsafe { &*ptr }.store(value, Ordering::Release);
        }
    }
    let pair = (command_alias, reply_alias);
    native.attached = true;
    native.closed = false;
    Ok(pair)
}

pub(crate) fn control(
    r: &mut Runtime,
    owner: Word,
    pid: Word,
    operation: Word,
    bytes: Word,
    sequence: Word,
) -> Result<(Word, Word), i32> {
    let process = r.managed_process(pid).ok_or(ESRCH)?;
    if owner == 0 || process.owner_pid != owner || process.exited {
        return Err(EACCES);
    }
    let (address, size) = r.client_memory(owner).ok_or(EACCES)?;
    if address == 0 || address & 7 != 0 || size < wire::CONTROL_OFFSET {
        return Err(EFAULT);
    }
    let session = ensure_graphics_session(r, pid)?;
    if graphics_session(r, session)?.root_pid != pid {
        return Err(EACCES);
    }
    if matches!(operation, wire::ATTACH | webgpu::ATTACH) && sequence == 0 {
        let extensions = match (operation, bytes) {
            (_, 0) => None,
            (wire::ATTACH, wire::EXTENSION_BYTES) if bytes <= size - wire::CONTROL_OFFSET => {
                Some(address + wire::CONTROL_OFFSET)
            }
            _ => return Err(EINVAL),
        };
        return attach(
            r,
            owner,
            pid,
            session,
            operation == webgpu::ATTACH,
            extensions,
        );
    }
    let broker = registered(r, session).ok_or(ENODEV)?;
    let mut q = broker.queue.borrow_mut();
    let queue = &mut *q;
    let native = queue.native.as_mut().ok_or(ENODEV)?;
    if !native.attached || native.owner != owner || native.closed || native.submitted.is_some() {
        return Err(EACCES);
    }
    if operation == wire::CLOSE && bytes == 0 && sequence == 0 {
        native.closed = true;
        queue.retire(CLOSE, wire::CONTEXT, 0);
    } else {
        if bytes == 0
            || sequence == 0
            || sequence > Word::MAX / 2
            || sequence as u64 != queue.next_token + 1
        {
            return Err(EINVAL);
        }
        let mut header = Header {
            token: sequence as u64,
            context: wire::CONTEXT,
            ..Header::default()
        };
        let available = size - wire::CONTROL_OFFSET;
        let payload = address + wire::CONTROL_OFFSET;
        let command = match operation {
            webgpu::DISPATCH if native.webgpu && bytes <= wire::PAGE => {
                // The isolated consumer snapshots the shared request page.
                // No writable client storage is decoded in the supervisor.
                header.op = webgpu::WORKER_DISPATCH;
                header.bytes = bytes as u64;
                Vec::new()
            }
            wire::SUBMIT
                if !native.webgpu
                    && bytes <= wire::MAX_CONTROL
                    && bytes & 3 == 0
                    && bytes <= available =>
            {
                // Snapshot exactly once. Never retain a client-writable slice.
                let mut command = alloc::vec![0u8; bytes];
                for (i, dst) in command.iter_mut().enumerate() {
                    *dst = unsafe { core::ptr::read_volatile((payload + i) as *const u8) };
                }
                header.op = SUBMIT;
                header.flags = FENCE_OUT;
                header.length = bytes as u32;
                command
            }
            wire::EXPORT
                if bytes % wire::PAGE == 0
                    && bytes / wire::PAGE <= wire::MAX_EXPORT_PAGES
                    && bytes / wire::PAGE <= available / 8 =>
            {
                let id = unsafe { &*(payload as *const AtomicU64) }.load(Ordering::Acquire);
                if id == 0
                    || (native.webgpu
                        && (id != webgpu::OUTPUT || queue.next_resource != wire::RESOURCE))
                {
                    return Err(EINVAL);
                }
                if queue.next_resource as usize >= MAX_RESOURCES {
                    return Err(ENOSPC);
                }
                queue.next_resource += 1;
                header.op = BLOB;
                header.resource = queue.next_resource;
                header.flags = 1; // VIRTGPU_BLOB_FLAG_USE_MAPPABLE
                header.blob = id;
                header.bytes = bytes as u64;
                Vec::new()
            }
            _ => return Err(EINVAL),
        };
        native.submitted = Some(header);
        queue.next_token = sequence as u64;
        queue.jobs.push_back(Job {
            waits: Vec::new(),
            pins: Vec::new(),
            header,
            command,
            completion: None,
        });
    }
    r.readiness_changes |= READY_OBJECT;
    if !r.readiness_waiters.drm_sync.is_empty() {
        r.readiness_changes |= READY_DRM_SYNC;
    }
    Ok((0, 0))
}

fn export_pages(
    r: &Runtime,
    pid: Word,
    native: &Native,
    header: Header,
    fd: Word,
    address: Word,
    bytes: Word,
) -> Result<(), i32> {
    let view = exported_view(r, pid, fd, header.bytes)?;
    let pages = view.bytes / wire::PAGE;
    if view.memory == native.memory
        || view.offset % wire::PAGE != 0
        || pages > (bytes - wire::CONTROL_OFFSET) / 8
    {
        return Err(EINVAL);
    }
    // The receiver owns completed aliases. Keep rollback addresses private
    // until all the mappings have succeeded, even if its control block changes.
    let mut aliases = Vec::with_capacity(pages);
    for i in 0..pages {
        let alias = memfd::page(r, view.memory, view.offset / wire::PAGE + i).and_then(|page| {
            nanami_runtime::request_mapping_share(native.owner, page, wire::PAGE).map_err(|_| EIO)
        });
        match alias {
            Ok(a) => aliases.push(a),
            Err(e) => {
                for a in aliases {
                    let _ = nanami_runtime::request_process_mapping_release(
                        native.owner,
                        a,
                        wire::PAGE,
                    );
                }
                return Err(e);
            }
        }
    }
    for (i, a) in aliases.into_iter().enumerate() {
        let ptr = (address + wire::CONTROL_OFFSET + i * 8) as *const AtomicU64;
        unsafe { &*ptr }.store(a as u64, Ordering::Relaxed);
    }
    Ok(())
}

pub(super) fn complete(
    r: &Runtime,
    pid: Word,
    broker: &Broker,
    token: u64,
    mut ok: bool,
    fd: Word,
) -> Result<(), i32> {
    let mut queue = broker.queue.borrow_mut();
    if !queue.jobs.is_empty() || queue.next_token != token {
        return Err(ENOENT);
    }
    let native = queue.native.as_mut().ok_or(ENODEV)?;
    let header = native.submitted.take().ok_or(ENOENT)?;
    let (address, bytes) = r.client_memory(native.owner).ok_or(ESRCH)?;
    if address == 0 || address & 7 != 0 || bytes < wire::CONTROL_OFFSET {
        return Err(EFAULT);
    }
    if ok && header.op == BLOB {
        ok = export_pages(r, pid, native, header, fd, address, bytes).is_ok();
    }
    native.closed = !ok;
    // Release-publish every page address before reporting the token.
    unsafe { &*(address as *const AtomicU64) }
        .store((token << 1) | u64::from(!ok), Ordering::Release);
    wake(native.session)
}
