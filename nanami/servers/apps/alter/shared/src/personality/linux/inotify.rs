//! Translate the VFS change stream into Linux inotify open descriptions.
use super::*;
use crate::state::poll_objects::{Inotify, Object};
use alloc::collections::{BTreeSet, VecDeque};
use nanami_client::vfs::{self, watch::*};

fn object(runtime: &Runtime, id: Word) -> Result<&Inotify, i32> {
    match runtime.poll_objects.get(id) {
        Some(Object::Inotify(value)) => Ok(value),
        _ => Err(EINVAL),
    }
}
fn object_mut(runtime: &mut Runtime, id: Word) -> Result<&mut Inotify, i32> {
    match runtime.poll_objects.get_mut(id) {
        Some(Object::Inotify(value)) => Ok(value),
        _ => Err(EINVAL),
    }
}
fn port(runtime: &mut Runtime) -> Result<Word, i32> {
    runtime
        .rooted_channel
        .port(runtime.posix_port)
        .ok_or(EOPNOTSUPP)
}
pub(super) fn create(runtime: &mut Runtime, pid: Word, flags: Word) -> Result<Word, i32> {
    if flags & !(LINUX_O_NONBLOCK | LINUX_O_CLOEXEC) != 0 {
        return Err(EINVAL);
    }
    if runtime.vfs_watch_queue == 0 {
        let port = port(runtime)?;
        let (base, bytes) = vfs::vfs_watch_attach(port, nanami_runtime::PROCESS_SLOT_NOTIFICATION)
            .map_err(map_request_error)?;
        if base == 0 || bytes != BYTES {
            return Err(EIO);
        }
        runtime.vfs_watch_queue = base;
    }
    eventfd::allocate(
        runtime,
        pid,
        LinuxFileKind::Inotify,
        Object::Inotify(Inotify {
            nonblocking: flags & LINUX_O_NONBLOCK != 0,
            next_watch: 1,
            watches: BTreeSet::new(),
            events: VecDeque::new(),
        }),
        flags,
    )
}
pub(super) fn add(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    path: Word,
    mask: Word,
) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    let mask = mask as u32;
    // Cached readonly reads do not cross VFS. Do not promise access events
    // until those clients participate in the provider's access-notify contract.
    if mask & ACCESS != 0 {
        return Err(EOPNOTSUPP);
    }
    if mask & EVENTS == 0
        || mask & !(EVENTS | ONLYDIR | DONT_FOLLOW | EXCL_UNLINK | MASK_ADD | MASK_CREATE | ONESHOT)
            != 0
        || mask & (MASK_ADD | MASK_CREATE) == (MASK_ADD | MASK_CREATE)
    {
        return Err(EINVAL);
    }
    let watch = object(runtime, file.resource)?.next_watch;
    let next = watch
        .checked_add(1)
        .filter(|next| *next <= i32::MAX as u32)
        .ok_or(ENOSPC)?;
    let bytes = read_c_string(runtime, pid, path)?;
    let bytes =
        namespace::resolve_at(runtime, pid, LINUX_AT_FDCWD, bytes, mask & DONT_FOLLOW == 0)?;
    if current_virtual_node(runtime, pid, bytes).is_some() {
        return Err(EOPNOTSUPP);
    }
    let bytes = translate_guest_path_for_vfs(runtime, pid, bytes)?;
    let path = unsafe { core::slice::from_raw_parts(runtime.posix_shm as *const u8, bytes) };
    let token = ((u32::try_from(file.resource).map_err(|_| ENOSPC)? as Word) << 32) | watch as Word;
    let (token, exists) = runtime
        .rooted_channel
        .watch_path(runtime.posix_port, path, token, mask)
        .map_err(namespace::path_error)?;
    if exists {
        return Err(EEXIST);
    }
    let object = object_mut(runtime, file.resource)?;
    object.next_watch = next;
    object.watches.insert(token as u32);
    Ok(token as u32 as Word)
}
pub(super) fn remove(runtime: &mut Runtime, pid: Word, fd: Word, watch: Word) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if !object(runtime, file.resource)?
        .watches
        .contains(&(watch as u32))
    {
        return Err(EINVAL);
    }
    vfs::vfs_watch_remove(port(runtime)?, (file.resource << 32) | watch as u32 as Word)
        .map_err(map_request_error)?;
    drain(runtime);
    Ok(0)
}
fn packet(watch: u32, mask: u32, cookie: u32, name: &[u8]) -> alloc::vec::Vec<u8> {
    let length = if name.is_empty() {
        0
    } else {
        (name.len() + 1).div_ceil(16) * 16
    };
    let mut packet = alloc::vec![0; 16 + length];
    for (index, value) in [watch, mask, cookie, length as u32].into_iter().enumerate() {
        packet[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    packet[16..16 + name.len()].copy_from_slice(name);
    packet
}
pub(super) fn drain(runtime: &mut Runtime) {
    if runtime.vfs_watch_queue == 0 {
        return;
    }
    let queue = unsafe { Queue::new(runtime.vfs_watch_queue) };
    while let Some(event) = queue.pop() {
        let overflow = event.mask == OVERFLOW;
        for (id, object) in runtime.poll_objects.inotify_mut() {
            if !overflow && id != (event.watch >> 32) as Word {
                continue;
            }
            let watch = event.watch as u32;
            if event.mask & IGNORED != 0 {
                object.watches.remove(&watch);
            }
            let name = &event.name[..event.name_len.min(event.name.len() - 1)];
            let event = packet(
                if overflow { u32::MAX } else { watch },
                event.mask,
                event.cookie,
                name,
            );
            const PENDING_LIMIT: usize = 64;
            if object.events.len() >= PENDING_LIMIT {
                object.events.pop_back();
                object.events.push_back(packet(u32::MAX, OVERFLOW, 0, &[]));
            } else if object.events.back() != Some(&event) {
                object.events.push_back(event);
            }
        }
        runtime.readiness_changes |= crate::state::readiness::READY_OBJECT;
    }
}
pub(super) fn ready(runtime: &mut Runtime, id: Word) -> bool {
    drain(runtime);
    object(runtime, id).is_ok_and(|object| !object.events.is_empty())
}
pub(super) fn read(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    output: Word,
    bytes: Word,
) -> Result<Word, i32> {
    if bytes == 0 {
        return Ok(0);
    }
    drain(runtime);
    let mut copied = 0;
    while let Some(event) = object(runtime, file.resource)?.events.front() {
        if event.len() > bytes - copied {
            if copied == 0 {
                return Err(EINVAL);
            }
            break;
        }
        let size = event.len();
        if let Err(error) = super::guest_memory::copyout_owned(
            runtime,
            pid,
            output.checked_add(copied).ok_or(EFAULT)?,
            event,
        ) {
            if copied == 0 {
                return Err(error);
            }
            break;
        }
        object_mut(runtime, file.resource)?.events.pop_front();
        copied += size;
    }
    if copied == 0 {
        return Err(EAGAIN);
    }
    Ok(copied)
}
pub(super) fn ioctl(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    request: Word,
    argument: Word,
) -> Result<Word, i32> {
    if request != 0x541b {
        return Err(ENOTTY);
    } // FIONREAD
    drain(runtime);
    let bytes: usize = object(runtime, file.resource)?
        .events
        .iter()
        .map(|event| event.len())
        .sum();
    write_u32_to_target(runtime, pid, argument, bytes as u32)?;
    Ok(0)
}
pub(super) fn release(runtime: &mut Runtime, file: LinuxFile) {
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
    let watches = object(runtime, file.resource)
        .map(|object| object.watches.clone())
        .unwrap_or_default();
    if let Ok(port) = port(runtime) {
        for watch in watches {
            let _ = vfs::vfs_watch_remove(port, file.resource << 32 | watch as Word);
        }
    }
    runtime.poll_objects.remove(file.resource);
}
