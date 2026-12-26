use super::*;
use crate::state::poll_objects::{EventCounter, Object};
use crate::state::readiness::{counter_readable, counter_writable, READY_OBJECT};

pub(super) fn allocate(
    runtime: &mut Runtime,
    pid: Word,
    kind: LinuxFileKind,
    object: Object,
    flags: Word,
) -> Result<Word, i32> {
    let id = runtime.poll_objects.insert(object).ok_or(ENOMEM)?;
    let file = LinuxFile {
        kind,
        posix_fd: id,
        flags: (flags & LINUX_O_NONBLOCK)
            | if flags & LINUX_O_CLOEXEC != 0 {
                LINUX_FD_CLOEXEC
            } else {
                0
            },
        resource: id,
        ..LinuxFile::EMPTY
    };
    match runtime.allocate_linux_file(pid, file, 0) {
        Some(fd) => Ok(fd),
        None => {
            runtime.poll_objects.remove(id);
            Err(EMFILE)
        }
    }
}

pub(super) fn create(
    runtime: &mut Runtime,
    pid: Word,
    value: Word,
    flags: Word,
) -> Result<Word, i32> {
    const SEMAPHORE: Word = 1;
    if flags & !(SEMAPHORE | LINUX_O_CLOEXEC | LINUX_O_NONBLOCK) != 0 {
        return Err(EINVAL);
    }
    allocate(
        runtime,
        pid,
        LinuxFileKind::EventFd,
        Object::Counter(EventCounter {
            value: value as u32 as u64,
            semaphore: flags & SEMAPHORE != 0,
            edge_registered: false,
            nonblocking: flags & LINUX_O_NONBLOCK != 0,
        }),
        flags,
    )
}

pub(super) fn read(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    buffer: Word,
    bytes: Word,
) -> Result<Word, i32> {
    if bytes < 8 {
        return Err(EINVAL);
    }
    let Some(Object::Counter(counter)) = runtime.poll_objects.get(file.resource) else {
        return Err(EBADF);
    };
    if counter.value == 0 {
        return Err(EAGAIN);
    }
    let value = if counter.semaphore { 1 } else { counter.value };
    write_guest_words(runtime, pid, buffer, [value as Word]).map_err(|_| EFAULT)?;
    let Some(counter) = runtime.poll_objects.counter_mut(file.resource) else {
        return Err(EBADF);
    };
    counter.value -= value;
    // Even a non-full counter may have a blocked multi-unit write.
    if counter.edge_registered {
        runtime.poll_objects.notify_file(file, LINUX_POLLOUT as u32);
    }
    runtime.readiness_changes |= counter_writable(file.resource);
    Ok(8)
}

pub(super) fn write(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    buffer: Word,
    bytes: Word,
) -> Result<Word, i32> {
    if bytes < 8 {
        return Err(EINVAL);
    }
    let [value] = read_guest_words(runtime, pid, buffer).map_err(|_| EFAULT)?;
    let value = value as u64;
    if value == u64::MAX {
        return Err(EINVAL);
    }
    let Some(counter) = runtime.poll_objects.counter_mut(file.resource) else {
        return Err(EBADF);
    };
    counter.value = counter
        .value
        .checked_add(value)
        .filter(|value| *value != u64::MAX)
        .ok_or(EAGAIN)?;
    if counter.edge_registered {
        runtime.poll_objects.notify_file(file, LINUX_POLLIN as u32);
    }
    runtime.readiness_changes |= counter_readable(file.resource);
    Ok(8)
}

// Revisit just the armed one-shot events at publication and completion.
// An idle session has no list to scan and no periodic wakeups.
pub(super) fn refresh_sync_events(r: &mut Runtime) {
    let mut i = 0;
    while i < r.poll_objects.sync_events.len() {
        let ready = r.poll_objects.sync_events[i].source.ready();
        if ready == Some(false) {
            i += 1;
            continue;
        }
        let event = r.poll_objects.sync_events.swap_remove(i);
        if ready == Some(true) {
            signal(r, event.counter);
        }
    }
}

// A kernel-style producer cannot block. At u64::MAX Linux reports
// POLLERR until the counter is drained.
pub(super) fn signal(runtime: &mut Runtime, id: Word) {
    let Some(counter) = runtime.poll_objects.counter_mut(id) else {
        return;
    };
    counter.value = counter.value.saturating_add(1);
    if counter.edge_registered {
        let events = LINUX_POLLIN
            | if counter.value == u64::MAX {
                LINUX_POLLERR
            } else {
                0
            };
        let file = LinuxFile {
            kind: LinuxFileKind::EventFd,
            posix_fd: id,
            resource: id,
            ..LinuxFile::EMPTY
        };
        runtime.poll_objects.notify_file(file, events as u32);
    }
    runtime.readiness_changes |= counter_readable(id);
}

pub(super) fn readiness(runtime: &Runtime, file: LinuxFile) -> i16 {
    let Some(Object::Counter(counter)) = runtime.poll_objects.get(file.resource) else {
        return LINUX_POLLNVAL;
    };
    let mut events = 0;
    if counter.value != 0 {
        events |= LINUX_POLLIN | LINUX_POLLRDNORM;
    }
    if counter.value == u64::MAX {
        events |= LINUX_POLLERR;
    }
    if counter.value < u64::MAX - 1 {
        events |= LINUX_POLLOUT | LINUX_POLLWRNORM;
    }
    events
}

pub(super) fn nonblocking(runtime: &Runtime, file: LinuxFile) -> bool {
    match runtime.poll_objects.get(file.resource) {
        Some(Object::Counter(counter)) => counter.nonblocking,
        Some(Object::Timer(timer)) => timer.nonblocking,
        Some(Object::Signals(signals)) => signals.nonblocking,
        Some(Object::Inotify(inotify)) => inotify.nonblocking,
        Some(Object::PidFd(pidfd)) => pidfd.nonblocking,
        _ => true,
    }
}

pub(super) fn set_nonblocking(
    runtime: &mut Runtime,
    file: LinuxFile,
    value: bool,
) -> Result<(), i32> {
    if !runtime.poll_objects.set_nonblocking(file.resource, value) {
        return Err(EBADF);
    }
    Ok(())
}

pub(super) fn same_file(left: LinuxFile, right: LinuxFile) -> bool {
    crate::state::poll_objects::same_description(left, right)
}

pub(super) fn release(runtime: &mut Runtime, file: LinuxFile) {
    // Watches do not own an FD reference. dup/fork aliases keep the object
    // alive, while final close removes its allocation (also on failed exec).
    if runtime.unix_sockets.references(file)
        || runtime.managed.iter().any(|process| {
            process.pid != 0 && process.files.iter().any(|other| same_file(*other, file))
        })
    {
        return;
    }
    runtime.poll_objects.remove(file.resource);
    // Dropping the last renderer reference fails pending fences, even
    // if a client already destroyed the corresponding DRM sync objects.
    if file.kind == LinuxFileKind::Drm && !runtime.poll_objects.sync_events.is_empty() {
        refresh_sync_events(runtime);
    }
    runtime.readiness_changes |= READY_OBJECT;
}
