//! Bind the caller of SPAWN_LINUX to its own opted-in Venus worker.
//! Only short context commands (ring setup, waits and teardown) transit
//! the supervisor. Vulkan calls go directly through the shared vkr ring.
use super::*;
use core::sync::atomic::{AtomicU64, Ordering};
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

pub(super) fn register(r: &Runtime, id: Word, pid: Word, fd: Word) -> Result<Native, i32> {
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
        session,
        owner,
        memory,
        fd,
        ..Native::default()
    })
}

fn attach(r: &mut Runtime, owner: Word, pid: Word, session: Word) -> Result<(Word, Word), i32> {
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
    if native.owner != owner || native.attached || native.closed {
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
    let pair = (share(command)?, share(reply)?);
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
    if operation == wire::ATTACH && bytes == 0 && sequence == 0 {
        return attach(r, owner, pid, session);
    }
    let broker = registered(r, session).ok_or(ENODEV)?;
    let mut q = broker.queue.borrow_mut();
    let queue = &mut *q;
    let native = queue.native.as_mut().ok_or(ENODEV)?;
    if !native.attached || native.owner != owner || native.closed || native.submitted {
        return Err(EACCES);
    }
    if operation == wire::CLOSE && bytes == 0 && sequence == 0 {
        native.closed = true;
        queue.retire(CLOSE, wire::CONTEXT, 0);
    } else {
        if operation != wire::SUBMIT
            || bytes == 0
            || bytes > wire::MAX_CONTROL
            || bytes & 3 != 0
            || bytes > size - wire::CONTROL_OFFSET
            || sequence == 0
            || sequence > Word::MAX / 2
            || sequence as u64 != queue.next_token + 1
        {
            return Err(EINVAL);
        }
        // Snapshot exactly once. Do not retain a slice of client-writable memory.
        let mut command = alloc::vec![0u8; bytes];
        for (i, dst) in command.iter_mut().enumerate() {
            *dst = unsafe {
                core::ptr::read_volatile((address + wire::CONTROL_OFFSET + i) as *const u8)
            };
        }
        native.submitted = true;
        queue.next_token = sequence as u64;
        queue.jobs.push_back(Job {
            header: Header {
                token: sequence as u64,
                op: SUBMIT,
                context: wire::CONTEXT,
                flags: FENCE_OUT,
                length: bytes as u32,
                ..Header::default()
            },
            command,
            completion: None,
        });
    }
    r.readiness_changes |= READY_OBJECT;
    Ok((0, 0))
}

pub(super) fn complete(r: &Runtime, broker: &Broker, token: u64, ok: bool) -> Result<(), i32> {
    let mut queue = broker.queue.borrow_mut();
    if !queue.jobs.is_empty() || queue.next_token != token {
        return Err(ENOENT);
    }
    let native = queue.native.as_mut().ok_or(ENODEV)?;
    if !native.submitted {
        return Err(ENOENT);
    }
    native.submitted = false;
    native.closed = !ok;
    let (address, bytes) = r.client_memory(native.owner).ok_or(ESRCH)?;
    if address == 0 || address & 7 != 0 || bytes < wire::CONTROL_OFFSET {
        return Err(EFAULT);
    }
    // The first word of the owner's control mapping carries the fence
    // sequence and the failure bit. The notification alone proves nothing.
    unsafe { &*(address as *const AtomicU64) }
        .store((token << 1) | u64::from(!ok), Ordering::Release);
    wake(native.session)
}
