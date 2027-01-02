//! Stable readiness while a single UtD task has exclusive use of its VM
//! and FD table. No provider may be polled or pumped from the receiver.
use super::*;
use crate::state::poll_objects::Object;
use crate::state::unix_sockets::Kind;

// A large alias search would cost more than the calls it might save.
const FILE_BUDGET: usize = 16 * 1024;

fn private(runtime: &Runtime, pid: Word, file: LinuxFile, budget: &mut usize) -> bool {
    if runtime.unix_sockets.references(file) { return false; }
    let mut owned = false;
    for task in runtime.managed.iter().filter(|p| p.pid != 0) {
        // A parked reader can retain a UNIX description across FD reuse.
        if task.pid != pid && file.kind == LinuxFileKind::SocketUnix
            && task.readiness_wait.as_ref().is_some_and(|w| w.unix_io_resource == file.resource)
        {
            return false;
        }
        let Some(left) = budget.checked_sub(task.files.len()) else { return false; };
        *budget = left;
        if task.files.iter().any(|&other| eventfd::same_file(other, file)) {
            if task.pid != pid { return false; }
            owned = true;
        }
    }
    owned
}

fn private_pair(runtime: &Runtime, pid: Word, file: LinuxFile, budget: &mut usize) -> Option<i16> {
    let endpoint = runtime.unix_sockets.get(file.resource)?;
    let peer = runtime.unix_sockets.get(endpoint.peer?)?;
    // Only a reciprocal, unnamed stream or sequenced packet pair. A name,
    // listener, datagram destination or transferred FD permits outside I/O.
    if endpoint.kind == Kind::Datagram || endpoint.kind != peer.kind
        || peer.peer != Some(file.resource) || endpoint.id() == peer.id()
        || [endpoint, peer].iter().any(|s| s.name.is_some() || s.listening || !s.pending.is_empty())
        || !private(runtime, pid, file, budget)
        || !private(runtime, pid, unix::file(peer.id(), 0), budget)
    {
        return None;
    }
    unix::readiness(runtime, file.resource).ok()
}

pub(super) fn poll_mask(runtime: &Runtime, pid: Word, fd: i32) -> Option<i16> {
    if fd < 0 { return Some(0); }
    let Some(file) = runtime.linux_file(pid, fd as Word) else {
        return Some(LINUX_POLLNVAL);
    };
    let read = LINUX_POLLIN | LINUX_POLLRDNORM;
    match file.kind {
        LinuxFileKind::Posix | LinuxFileKind::MemoryFile
        | LinuxFileKind::VirtualFile | LinuxFileKind::Framebuffer =>
            Some(read | LINUX_POLLOUT | LINUX_POLLWRNORM),
        LinuxFileKind::VirtualDirectory => Some(read),
        LinuxFileKind::SocketUnix => {
            let mut budget = FILE_BUDGET;
            private_pair(runtime, pid, file, &mut budget)
        }
        _ => None,
    }
}

/// Only EAGAIN on a nonempty receive buffer. The same readiness
/// computation includes buffered messages, EOF and pending resets.
pub(super) fn empty_socket(runtime: &Runtime, pid: Word, fd: Word) -> bool {
    let Some(file) = runtime.linux_file(pid, fd).filter(|f| f.kind == LinuxFileKind::SocketUnix)
        else { return false; };
    let mut budget = FILE_BUDGET;
    private_pair(runtime, pid, file, &mut budget)
        .is_some_and(|mask| mask & (LINUX_POLLIN | LINUX_POLLERR | LINUX_POLLHUP) == 0)
}

/// Only an empty level-triggered poll can skip the event copy, rotation
/// and one-shot transitions. Recheck the entire interest set at admission.
pub(super) fn empty_epoll(runtime: &Runtime, pid: Word, fd: Word) -> bool {
    let Some(file) = runtime.linux_file(pid, fd).filter(|f| f.kind == LinuxFileKind::Epoll)
        else { return false; };
    let Some(Object::Epoll(epoll)) = runtime.poll_objects.get(file.resource)
        else { return false; };
    let mut budget = FILE_BUDGET;
    if epoll.watches.len() > 8 || !private(runtime, pid, file, &mut budget) { return false; }
    epoll.watches.iter().all(|watch| {
        // ADD/MOD initialize pending to all ones for both trigger modes.
        // Only edge-triggered watches consume it. Level readiness is live.
        // Admit only readiness bits, excluding edge and one-shot modifiers.
        if !watch.armed || watch.events > u16::MAX as u32
            || watch.file.kind != LinuxFileKind::SocketUnix
        {
            return false;
        }
        let mask = watch.events | (LINUX_POLLERR | LINUX_POLLHUP) as u32;
        private_pair(runtime, pid, watch.file, &mut budget)
            .is_some_and(|events| (events as u16 as u32) & mask == 0)
    })
}
