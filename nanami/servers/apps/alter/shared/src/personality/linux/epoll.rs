use super::*;
use crate::state::poll_objects::{Epoll, EpollSources, Object, Watch, EPOLL_EDGE as EDGE, WATCH_LIMIT};
use crate::state::readiness::*;
use alloc::vec::Vec;

const ONESHOT: u32 = 1 << 30;
// A bounded reply is independent of the registration limit. The next
// epoll_wait resumes at the watch after the last successfully copied event.
const EVENT_BATCH: usize = 256;

#[cfg(test)]
std::thread_local! {
    static WATCH_QUERIES: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}
#[cfg(test)]
pub(super) fn take_watch_queries() -> usize {
    WATCH_QUERIES.replace(0)
}

fn regular_kind(kind: LinuxFileKind) -> bool {
    matches!(kind, LinuxFileKind::Posix | LinuxFileKind::MemoryFile
        | LinuxFileKind::VirtualFile | LinuxFileKind::VirtualDirectory
        | LinuxFileKind::Framebuffer)
}
#[cfg(target_arch = "x86_64")]
const EVENT_BYTES: usize = 12;
#[cfg(target_arch = "aarch64")]
const EVENT_BYTES: usize = 16;

pub(super) fn is_wait(number: Word) -> bool {
    matches!(number, SYS_EPOLL_WAIT | SYS_EPOLL_PWAIT)
}

fn object(runtime: &Runtime, id: Word) -> Result<&Epoll, i32> {
    match runtime.poll_objects.get(id) {
        Some(Object::Epoll(epoll)) => Ok(epoll),
        _ => Err(EBADF),
    }
}

fn object_mut(runtime: &mut Runtime, id: Word) -> Result<&mut Epoll, i32> {
    runtime.poll_objects.epoll_mut(id).ok_or(EBADF)
}

pub(super) fn create(runtime: &mut Runtime, pid: Word, flags: Word) -> Result<Word, i32> {
    if flags & !LINUX_O_CLOEXEC != 0 {
        return Err(EINVAL);
    }
    super::eventfd::allocate(
        runtime,
        pid,
        LinuxFileKind::Epoll,
        Object::Epoll(Epoll {
            watches: Vec::new(),
            cursor: 0,
            source_mask: core::cell::Cell::new(None),
        }),
        flags,
    )
}

pub(super) fn control(
    runtime: &mut Runtime,
    pid: Word,
    epfd: Word,
    op: Word,
    fd: Word,
    event: Word,
) -> Result<Word, i32> {
    let epoll = runtime.linux_file(pid, epfd).ok_or(EBADF)?;
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if epoll.kind != LinuxFileKind::Epoll || super::eventfd::same_file(epoll, file) {
        return Err(EINVAL);
    }
    if regular_kind(file.kind) {
        return Err(EPERM);
    }
    if file.kind == LinuxFileKind::Epoll {
        return Err(EOPNOTSUPP);
    }
    if !(1..=3).contains(&op) {
        return Err(EINVAL);
    }
    let (events, data) = if op == 2 {
        (0, 0)
    } else {
        if event == 0 {
            return Err(EFAULT);
        }
        read_target_memory(runtime, pid, event, EVENT_BYTES).map_err(|_| EFAULT)?;
        let events = unsafe { (runtime.posix_scratch as *const u32).read_unaligned() };
        // Other providers remain level-triggered until they publish real
        // edge events. Exclusive wakeups are not implemented.
        if events & (1 << 28) != 0
            || (events & EDGE != 0 && file.kind != LinuxFileKind::EventFd
                && !super::unix::supports_edge(runtime, file)) {
            return Err(EOPNOTSUPP);
        }
        let offset = EVENT_BYTES - 8;
        let data = unsafe { ((runtime.posix_scratch + offset) as *const u64).read_unaligned() };
        (events, data)
    };
    let terminal = runtime.terminal_id(pid).unwrap_or(0);
    let id = epoll.resource;
    let epoll = object_mut(runtime, id)?;
    let index = epoll
        .watches
        .iter()
        .position(|watch| watch.fd == fd && super::eventfd::same_file(watch.file, file));
    match (op, index) {
        (1, Some(_)) => return Err(EEXIST),
        (1, None) => {
            if epoll.watches.len() == WATCH_LIMIT {
                return Err(ENOSPC);
            }
            epoll.watches.try_reserve(1).map_err(|_| ENOMEM)?;
            epoll.watches.push(Watch {
                fd,
                file,
                terminal,
                events,
                data,
                armed: true,
                pending: u32::MAX,
            });
        }
        (2, Some(index)) => {
            epoll.watches.remove(index);
        }
        (3, Some(index)) => {
            epoll.watches[index] = Watch {
                fd,
                file,
                terminal,
                events,
                data,
                armed: true,
                pending: u32::MAX,
            };
        }
        _ => return Err(ENOENT),
    }
    epoll.source_mask.set(None);
    if events & EDGE != 0 && file.kind == LinuxFileKind::EventFd {
        if let Some(counter) = runtime.poll_objects.counter_mut(file.resource) {
            counter.edge_registered = true;
        }
    } else if events & EDGE != 0 && file.kind == LinuxFileKind::SocketUnix {
        super::unix::note_edge_interest(runtime, file.resource, events as u16);
    }
    runtime.readiness_changes |= object_readable(id);
    Ok(0)
}

pub(super) fn wait_set(
    runtime: &Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Result<ReadinessWait, i32> {
    let file = runtime.linux_file(pid, context.args[0]).ok_or(EBADF)?;
    if file.kind != LinuxFileKind::Epoll || context.args[2] as i32 <= 0 {
        return Err(EINVAL);
    }
    if context.args[1] == 0 {
        return Err(EFAULT);
    }
    object(runtime, file.resource)?;
    let mut entries = [PollFd::EMPTY; PollFd::INLINE];
    entries[0] = PollFd {
        fd: context.args[0] as i32,
        events: LINUX_POLLIN,
        revents: 0,
    };
    Ok(ReadinessWait {
        context,
        unix_io_resource: 0,
        entries,
        count: 1,
        sources: 0,
        files_generation: 0,
        unix_interests: Default::default(),
        deadline: None,
        select: false,
    })
}

pub(super) fn sources(runtime: &Runtime, id: Word) -> Word {
    interests(runtime, id).map_or(READY_OBJECT, |interests| interests.sources)
}

fn interests(runtime: &Runtime, id: Word) -> Result<EpollSources, i32> {
    let epoll = object(runtime, id)?;
    if let Some(interests) = epoll.source_mask.get() { return Ok(interests); }
    // A peer can add a ready watch to an empty set or rearm a one-shot
    // through a duplicate FD. Include this description even when none
    // of the watched providers can wake the caller yet.
    let mut interests = EpollSources {
        sources: READY_OBJECT | object_readable(id),
        endpoints: (0, 0),
    };
    let mut unix = UnixWakeTargets::EMPTY;
    let mut pipes = (0, 0);
    for watch in epoll.watches.iter().filter(|watch| watch.armed) {
        let events = watch.events as i16;
        interests.sources |= super::readiness::file_sources(watch.file, events);
        if watch.file.kind == LinuxFileKind::PipeRead {
            pipes.0 |= crate::state::pipe_target(watch.file.posix_fd);
        } else if watch.file.kind == LinuxFileKind::PipeWrite {
            pipes.1 |= crate::state::pipe_target(watch.file.posix_fd);
        } else if watch.file.kind == LinuxFileKind::SocketUnix {
            if events & (LINUX_POLLIN | LINUX_POLLRDNORM) != 0 {
                unix.note_read(watch.file.resource);
            }
            if events & (LINUX_POLLOUT | LINUX_POLLWRNORM) != 0 {
                unix.note_write(Some(watch.file.resource));
            }
        }
    }
    // Offset small pipe IDs from small UNIX socket IDs.
    let (read, write) = unix.masks();
    interests.endpoints = (read | pipes.0.rotate_left(Word::BITS / 2),
                           write | pipes.1.rotate_left(Word::BITS / 2));
    epoll.source_mask.set(Some(interests));
    Ok(interests)
}

pub(super) fn pipe_targets_match(runtime: &Runtime, id: Word, targets: Word) -> bool {
    interests(runtime, id).map_or(true, |interests| {
        let (read, write) = interests.endpoints;
        (read | write) & targets.rotate_left(Word::BITS / 2) != 0
    })
}

pub(super) fn unix_targets_match(runtime: &Runtime, id: Word, sources: Word,
    targets: UnixWakeTargets) -> bool
{
    // The caller excludes general close/state, object and timer notifications.
    // Unknown objects retain the ordinary error/readiness path.
    interests(runtime, id).map_or(true, |interests| targets.intersects(sources, interests.endpoints))
}

fn watch_events(
    runtime: &mut Runtime,
    pid: Word,
    id: Word,
    index: usize,
    input_pumped: &mut bool,
) -> Result<u32, i32> {
    #[cfg(test)]
    WATCH_QUERIES.set(WATCH_QUERIES.get() + 1);
    let watch = object(runtime, id)?.watches[index];
    let quiet_edges = option_env!("NANAMI_EPOLL_EDGE_QUIET") != Some("0");
    if !watch.armed || (quiet_edges && watch.events & EDGE != 0 && watch.pending == 0) {
        return Ok(0);
    }
    let available = if watch.file.kind == LinuxFileKind::SocketUnix {
        // The registration follows the open description. UNIX readiness
        // needs only its stable resource ID, not a current FD-table owner.
        // SCM_RIGHTS may be its only live reference; final-close/GC cleanup
        // retires the watch with the description. Socket IDs are not reused.
        super::unix::readiness(runtime, watch.file.resource)?
    } else {
        // Context-dependent providers still resolve a live descriptor. The
        // original number may have been closed or reused after registration.
        let current = runtime.linux_file(pid, watch.fd).filter(|file| {
            super::eventfd::same_file(*file, watch.file)
                && (file.kind != LinuxFileKind::Terminal
                    || runtime.terminal_id(pid) == Some(watch.terminal))
        });
        let owner = current.map(|file| (pid, watch.fd, file)).or_else(|| {
            runtime.managed.iter().find_map(|process| {
                if process.pid == 0
                    || (watch.file.kind == LinuxFileKind::Terminal
                        && process.terminal_id != watch.terminal)
                {
                    return None;
                }
                process
                    .files
                    .iter()
                    .enumerate()
                    .find(|(_, file)| super::eventfd::same_file(**file, watch.file))
                    .map(|(fd, file)| (process.pid, fd, *file))
            })
        });
        let Some((owner, fd, file)) = owner else {
            return Ok(0);
        };
        super::readiness::fd_readiness(
            runtime,
            if matches!(
                watch.file.kind,
                LinuxFileKind::Terminal | LinuxFileKind::SignalFd
            ) {
                pid
            } else {
                owner
            },
            fd,
            // The registered snapshot can predate bind, connect or listen.
            file,
            watch.events as i16,
            input_pumped,
        )?
    };
    let mask = watch.events | LINUX_POLLERR as u32 | LINUX_POLLHUP as u32;
    let available = available as u16 as u32 & mask;
    if watch.events & EDGE != 0 {
        if watch.file.kind == LinuxFileKind::EventFd {
            // A matching counter wakeup queues the description once.
            // Report its whole current IN/OUT mask, including a still
            // writable counter on an IN wakeup. Keep it queued if
            // copying the event to the caller fails.
            if watch.pending == 0 { return Ok(0); }
            let ready = available & (LINUX_POLLIN | LINUX_POLLOUT) as u32;
            object_mut(runtime, id)?.watches[index].pending = ready;
            return Ok(ready);
        }
        let ready = available & watch.pending;
        if quiet_edges && ready != watch.pending {
            // Stream readiness is supervisor-local, and every send/capacity/
            // shutdown change publishes a new edge. Clear only events proved
            // absent by this query; no future quiet scan needs to repeat it.
            // Initial ADD/MOD uses MAX to request the first readiness check.
            // Deliverable bits stay pending until copyout succeeds below.
            object_mut(runtime, id)?.watches[index].pending = ready;
        }
        return Ok(ready);
    }
    Ok(available)
}

pub(super) fn ready(runtime: &mut Runtime, pid: Word, id: Word, input_pumped: &mut bool) -> Result<bool, i32> {
    let count = object(runtime, id)?.watches.len();
    for index in 0..count {
        if watch_events(runtime, pid, id, index, input_pumped)? != 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn complete(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, context.args[0]).ok_or(EBADF)?;
    if file.kind != LinuxFileKind::Epoll {
        return Err(EINVAL);
    }
    let id = file.resource;
    let count = object(runtime, id)?.watches.len();
    let max = (context.args[2] as usize)
        .min(EVENT_BATCH)
        .min(runtime.posix_scratch_size / EVENT_BYTES);
    if max == 0 {
        return Err(EINVAL);
    }
    let start = object(runtime, id)?.cursor;
    // Empty readiness attempts must not initialize event/selection buffers.
    // Keep both request-local and materialize them only on the first event.
    let mut output = None;
    let mut written = 0;
    // One drain covers all input sessions, as in a regular poll scan. Keep
    // this local to the batch so the next readiness attempt drains again.
    let mut input_pumped = false;
    // DEL can leave cursor beyond the new count. Normalize once, then keep
    // the request-local index in range without a division per watched FD.
    let mut next_index = if count == 0 { 0 } else { start % count };
    for _ in 0..count {
        let index = next_index;
        next_index += 1;
        if next_index == count {
            next_index = 0;
        }
        let events = watch_events(runtime, pid, id, index, &mut input_pumped)?;
        if events == 0 {
            continue;
        }
        let (bytes, selected) = output.get_or_insert_with(|| (
            [0u8; EVENT_BATCH * EVENT_BYTES], [0usize; EVENT_BATCH],
        ));
        let event = &mut bytes[written * EVENT_BYTES..(written + 1) * EVENT_BYTES];
        event[..4].copy_from_slice(&events.to_le_bytes());
        event[EVENT_BYTES - 8..].copy_from_slice(&object(runtime, id)?.watches[index].data.to_le_bytes());
        selected[written] = index;
        written += 1;
        if written == max {
            break;
        }
    }
    if let Some((bytes, selected)) = output.as_ref() {
        write_events(runtime, pid, context.args[1], &bytes[..written * EVENT_BYTES])?;
        let epoll = object_mut(runtime, id)?;
        for (position, index) in selected[..written].iter().enumerate() {
            let events = u32::from_le_bytes(bytes[position * EVENT_BYTES..position * EVENT_BYTES + 4].try_into().unwrap());
            epoll.watches[*index].pending &= !events;
            if epoll.watches[*index].events & ONESHOT != 0 {
                epoll.watches[*index].armed = false;
                epoll.source_mask.set(None);
            }
        }
        let next = selected[written - 1] + 1;
        epoll.cursor = if next == count { 0 } else { next };
    }
    Ok(written)
}

fn write_events(runtime: &mut Runtime, pid: Word, output: Word, bytes: &[u8]) -> Result<(), i32> {
    // The event bytes remain owned for the entire synchronous copyout. Avoid
    // staging through SHM and keep the existing bounded writable-view path.
    super::copyout_owned(runtime, pid, output, bytes).map_err(|_| EFAULT)
}

pub(super) fn forget_closed(runtime: &mut Runtime, pid: Word, file: LinuxFile) {
    // control() rejects these immutable description kinds. No registration
    // can match them, so global FD/SCM_RIGHTS reference discovery cannot affect
    // watch cleanup. This does not skip the caller's actual close/release.
    if regular_kind(file.kind)
        || matches!(file.kind, LinuxFileKind::Empty | LinuxFileKind::Epoll)
        || runtime.poll_objects.is_empty()
    {
        return;
    }
    let terminal = runtime.terminal_id(pid).unwrap_or(0);
    // Without a matching registration, discovering aliases cannot change
    // cleanup. Include disabled one-shot watches in this exact identity test.
    if !runtime.poll_objects.has_file_watch(file, terminal) {
        return;
    }
    let referenced = runtime.managed.iter().any(|process| {
        process.pid != 0
            && (file.kind != LinuxFileKind::Terminal || process.terminal_id == terminal)
            && (process.files.iter().any(|other| super::eventfd::same_file(*other, file))
                || (file.kind == LinuxFileKind::SocketUnix && !process.exited
                    && process.readiness_wait.as_ref()
                        .is_some_and(|wait| wait.unix_io_resource == file.resource)))
    });
    if !referenced && !runtime.unix_sockets.references(file) {
        runtime.poll_objects.forget_file(file, terminal);
    }
}
