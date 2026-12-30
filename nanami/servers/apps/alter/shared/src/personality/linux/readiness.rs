use super::{
    keyboard_event_ready, mouse_event_ready, pump_input_events, socket_readiness,
    terminal_readable, LinuxFile, LinuxFileKind, Runtime, Word, EBADF, LINUX_PIPE_BYTES,
    LINUX_POLLERR, LINUX_POLLHUP, LINUX_POLLIN, LINUX_POLLNVAL, LINUX_POLLOUT, LINUX_POLLPRI,
    LINUX_POLLRDNORM, LINUX_POLLWRNORM,
};
use crate::state::readiness::*;

pub(super) fn file_sources(file: LinuxFile, events: i16) -> Word {
    match file.kind {
        LinuxFileKind::Terminal => READY_TERMINAL,
        LinuxFileKind::PtyMaster | LinuxFileKind::PtySlave => READY_PTY,
        LinuxFileKind::PipeRead => READY_PIPE | if events & (LINUX_POLLIN | LINUX_POLLRDNORM) != 0 {
            READY_PIPE_READ
        } else { 0 },
        LinuxFileKind::PipeWrite => READY_PIPE | if events & (LINUX_POLLOUT | LINUX_POLLWRNORM) != 0 {
            READY_PIPE_WRITE
        } else { 0 },
        LinuxFileKind::PidFd | LinuxFileKind::Inotify | LinuxFileKind::DrmFence | LinuxFileKind::DmaBuf | LinuxFileKind::Epoll => READY_OBJECT,
        LinuxFileKind::Drm => {
            // Flips and immediate vblank events make only this DRM event
            // queue readable. Close and registration changes still broadcast.
            READY_OBJECT | if events & (LINUX_POLLIN | LINUX_POLLRDNORM) != 0 {
                object_readable(file.resource)
            } else { 0 }
        }
        LinuxFileKind::EventFd => {
            // Registration changes and final close still broadcast READY_OBJECT.
            let mut sources = READY_OBJECT;
            if events & (LINUX_POLLIN | LINUX_POLLRDNORM) != 0 {
                sources |= object_readable(file.resource);
            }
            if events & (LINUX_POLLOUT | LINUX_POLLWRNORM) != 0 {
                sources |= object_writable(file.resource);
            }
            sources
        }
        LinuxFileKind::IoUring => READY_OBJECT,
        LinuxFileKind::TimerFd => READY_OBJECT | READY_TIMER,
        LinuxFileKind::Audio => READY_OBJECT | READY_TIMER,
        LinuxFileKind::SignalFd => READY_OBJECT,
        LinuxFileKind::SocketUnix => {
            let mut sources = READY_UNIX;
            if events & (LINUX_POLLIN | LINUX_POLLRDNORM) != 0 {
                sources |= READY_UNIX_READ;
            }
            if events & (LINUX_POLLOUT | LINUX_POLLWRNORM) != 0 {
                sources |= READY_UNIX_WRITE;
            }
            sources
        }
        LinuxFileKind::EvdevKeyboard | LinuxFileKind::EvdevMouse => READY_INPUT,
        LinuxFileKind::SocketUdp
        | LinuxFileKind::SocketTcp
        | LinuxFileKind::SocketTcpListener
        | LinuxFileKind::SocketIcmp => READY_NETWORK,
        _ => 0,
    }
}

#[cfg(test)]
pub(super) fn scan_readiness(
    runtime: &mut Runtime,
    pid: Word,
    wait: &mut ReadinessWait,
) -> Result<Word, i32> {
    scan_selected(runtime, pid, wait, None, &mut [])
}

/// A mask is admitted only for a stable, previously empty ordinary poll set.
/// Other sources and changed descriptions retain the full provider scan.
pub(super) fn scan_selected(runtime: &mut Runtime, pid: Word, wait: &mut ReadinessWait,
    selected: Option<Word>, wide: &mut [PollFd]) -> Result<Word, i32>
{
    let mut ready = 0;
    let mut input_pumped = false;
    if selected.is_none() {
        wait.sources = 0;
        wait.unix_interests = UnixWakeTargets::EMPTY;
    }
    let entries = if wait.count <= PollFd::INLINE {
        &mut wait.entries[..wait.count]
    } else if wide.len() == wait.count {
        wide
    } else {
        return Err(super::EIO);
    };
    for (index, entry) in entries.iter_mut().enumerate() {
        if selected.is_some_and(|mask| index < Word::BITS as usize && mask & (1 << index) == 0) {
            // Zero was proved by the preceding scan. Preserve its source
            // subscriptions, not a cached live-ready result or guest bytes.
            entry.revents = 0;
            continue;
        }
        entry.revents = if entry.fd < 0 {
            0
        } else if let Some(file) = runtime.linux_file(pid, entry.fd as Word) {
            let sources = file_sources(file, entry.events);
            wait.sources |= sources;
            if file.kind == LinuxFileKind::SocketUnix {
                if sources & READY_UNIX_READ != 0 {
                    wait.unix_interests.note_read(file.resource);
                }
                if sources & READY_UNIX_WRITE != 0 {
                    wait.unix_interests.note_write(Some(file.resource));
                }
            } else if file.kind == LinuxFileKind::Epoll {
                // A peer can rearm or replace a watch without modifying our FD table.
                wait.unix_interests = UnixWakeTargets::ALL;
                wait.sources |= super::epoll::sources(runtime, file.resource);
            }
            // Read-only select exposes a boolean, not native ERR/HUP flags.
            // Locally held stream bytes prove readiness without another IPC.
            let buffered = wait.select
                && entry.events == LINUX_POLLIN
                && file.kind == LinuxFileKind::SocketTcp
                && runtime.tcp_receive.readable(file.posix_fd);
            let available = if buffered {
                LINUX_POLLIN | LINUX_POLLRDNORM
            } else {
                fd_readiness(
                    runtime,
                    pid,
                    entry.fd as Word,
                    file,
                    entry.events,
                    &mut input_pumped,
                )?
            };
            // ERR/HUP/NVAL are reported even when no events were requested.
            available & (entry.events | LINUX_POLLERR | LINUX_POLLHUP | LINUX_POLLNVAL)
        } else {
            LINUX_POLLNVAL
        };
        if wait.select && entry.revents & LINUX_POLLNVAL != 0 {
            return Err(EBADF);
        }
        let reported = if wait.select {
            (entry.events & LINUX_POLLIN != 0
                && entry.revents & (LINUX_POLLIN | LINUX_POLLHUP | LINUX_POLLERR) != 0)
                || (entry.events & LINUX_POLLOUT != 0
                    && entry.revents & (LINUX_POLLOUT | LINUX_POLLERR) != 0)
                || (entry.events & LINUX_POLLPRI != 0 && entry.revents & LINUX_POLLPRI != 0)
        } else {
            entry.revents != 0
        };
        ready += Word::from(reported);
    }
    wait.files_generation = runtime.files_generation(pid);
    Ok(ready)
}

pub(super) fn fd_readiness(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    file: LinuxFile,
    events: i16,
    input_pumped: &mut bool,
) -> Result<i16, i32> {
    let read = LINUX_POLLIN | LINUX_POLLRDNORM;
    let write = LINUX_POLLOUT | LINUX_POLLWRNORM;
    Ok(match file.kind {
        LinuxFileKind::PtyMaster | LinuxFileKind::PtySlave => super::pty::readiness(runtime, file)?,
        LinuxFileKind::SocketUnix => super::unix::readiness(runtime, file.resource)?,
        LinuxFileKind::DrmSync => 0,
        LinuxFileKind::DmaBuf => {
            let view = super::dma_buf::view(runtime, file)?;
            let reservations = &runtime.poll_objects.dma_reservations;
            let readable = events & read != 0 && reservations.snapshot(view, false).get().is_some();
            let writable = events & write != 0 && reservations.snapshot(view, true).get().is_some();
            (if readable { read } else { 0 }) | (if writable { write } else { 0 })
        }
        LinuxFileKind::DrmFence => match runtime.poll_objects.get(file.resource) {
            Some(crate::state::poll_objects::Object::DrmFence(fence)) => match fence.snapshot.get() {
                None => 0,
                Some(0) => read,
                Some(_) => LINUX_POLLERR,
            },
            _ => return Err(EBADF),
        },
        LinuxFileKind::Drm => {
            if super::drm::ready(runtime, file.resource) { read } else { 0 }
        }
        LinuxFileKind::EventFd => super::eventfd::readiness(runtime, file),
        LinuxFileKind::Audio => super::alsa::readiness(runtime, file)?,
        LinuxFileKind::Inotify => {
            if super::inotify::ready(runtime, file.resource) { read } else { 0 }
        }
        LinuxFileKind::PidFd => super::pidfd::readiness(runtime, file)?,
        LinuxFileKind::IoUring => super::io_uring::readiness(runtime, file.resource)?,
        LinuxFileKind::TimerFd | LinuxFileKind::SignalFd => {
            super::fd_events::readiness(runtime, pid, file)?
        }
        LinuxFileKind::Epoll => {
            if super::epoll::ready(runtime, pid, file.resource, input_pumped)? {
                read
            } else {
                0
            }
        }
        LinuxFileKind::Terminal => {
            write
                | if events & read != 0 && terminal_readable(runtime, pid)? {
                    read
                } else {
                    0
                }
        }
        LinuxFileKind::Posix
        | LinuxFileKind::MemoryFile
        | LinuxFileKind::VirtualFile
        | LinuxFileKind::Framebuffer => read | write,
        LinuxFileKind::VirtualDirectory => read,
        LinuxFileKind::PipeRead => match runtime.pipe(file.posix_fd) {
            Some(pipe) => {
                (if pipe.len != 0 { read } else { 0 })
                    | (if pipe.writers == 0 { LINUX_POLLHUP } else { 0 })
            }
            None => LINUX_POLLNVAL,
        },
        LinuxFileKind::PipeWrite => match runtime.pipe(file.posix_fd) {
            Some(pipe) => {
                (if pipe.len < LINUX_PIPE_BYTES {
                    write
                } else {
                    0
                }) | (if pipe.readers == 0 { LINUX_POLLERR } else { 0 })
            }
            None => LINUX_POLLNVAL,
        },
        LinuxFileKind::SocketNetlink => write | if file.peer_port != 0 { read } else { 0 },
        LinuxFileKind::SocketUdp
        | LinuxFileKind::SocketTcp
        | LinuxFileKind::SocketTcpListener
        | LinuxFileKind::SocketIcmp => socket_readiness(runtime, pid, fd, file)?,
        LinuxFileKind::EvdevKeyboard | LinuxFileKind::EvdevMouse => {
            let console = super::console::device(file).is_some();
            let writable = if console && super::console::writable(runtime, file) {
                write
            } else {
                0
            };
            if events & read == 0 {
                return Ok(writable);
            }
            if !*input_pumped {
                pump_input_events(runtime);
                *input_pumped = true;
            }
            if console {
                return Ok(writable
                    | if super::console::ready(runtime, file) {
                        read
                    } else {
                        0
                    });
            }
            let ready = if file.kind == LinuxFileKind::EvdevKeyboard {
                keyboard_event_ready(runtime, file.resource >> 32)
            } else {
                mouse_event_ready(runtime, file.resource >> 32)
            };
            if ready {
                read
            } else {
                0
            }
        }
        LinuxFileKind::Empty => LINUX_POLLNVAL,
    })
}
