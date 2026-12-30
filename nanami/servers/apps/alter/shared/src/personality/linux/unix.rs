//! AF_UNIX is local to the Alter instance, not an IPv4/net-server transport.
use super::*;
use crate::state::readiness::{
    PollFd, ReadinessWait, UnixWakeTargets, READY_UNIX, READY_UNIX_READ, READY_UNIX_WRITE,
};
use crate::state::unix_sockets::{Address, Credentials, Kind, Name, Socket};
use alloc::vec::Vec;

pub(super) const AF_UNIX: Word = 1;
pub(super) const SOCK_SEQPACKET: Word = 5;
pub(super) const MSG_PEEK: Word = 2;
pub(super) const MSG_CTRUNC: Word = 8;
pub(super) const MSG_TRUNC: Word = 0x20;
pub(super) const MSG_DONTWAIT: Word = 0x40;
pub(super) const MSG_NOSIGNAL: Word = 0x4000;
pub(super) const MSG_CMSG_CLOEXEC: Word = 0x4000_0000;
pub(super) const ECONNRESET: i32 = 104;
pub(super) const ECONNREFUSED: i32 = 111;
pub(super) const EISCONN: i32 = 106;
pub(super) const EPROTOTYPE: i32 = 91;
const ENOPROTOOPT: i32 = 92;
const SO_REUSEADDR: Word = 2;
const SO_TYPE: Word = 3;
const SO_ERROR: Word = 4;
const SO_SNDBUF: Word = 7;
const SO_RCVBUF: Word = 8;
const SO_PASSCRED: Word = 16;
const SO_PEERCRED: Word = 17;
const SO_ACCEPTCONN: Word = 30;
const SO_PROTOCOL: Word = 38;
const SO_DOMAIN: Word = 39;

pub(super) fn file(id: Word, flags: Word) -> LinuxFile {
    LinuxFile {
        kind: LinuxFileKind::SocketUnix,
        posix_fd: id,
        resource: id,
        flags: if flags & LINUX_SOCK_CLOEXEC != 0 {
            LINUX_FD_CLOEXEC
        } else {
            0
        },
        ..LinuxFile::EMPTY
    }
}

// Sockets retain the backing credentials of the sender. Translate only
// while encoding a result for the receiving namespace.
pub(super) fn visible_credentials(runtime: &Runtime, pid: Word, mut id: Credentials) -> Result<Credentials, i32> {
    let root = &runtime.managed_process(pid).ok_or(ESRCH)?.rootfs;
    let namespace = root.pid_namespace;
    if namespace.init != 0 {
        let lookup = |id| runtime.managed_process(id).map(|p| p.rootfs.pid_namespace);
        id.pid = if namespace.init == id.pid_init as Word {
            namespace.local(id.pid as Word) as u32
        } else if id.pid_init != 0 && lookup(id.pid_init as Word)
            .is_some_and(|other| namespace.contains(other, lookup))
        {
            id.pid
        } else {
            0
        };
    }
    id.uid = root.user_ids.user(root.credentials.uid, id.uid);
    id.gid = root.user_ids.group(root.credentials.gid, id.gid);
    Ok(id)
}

pub(super) fn credentials(runtime: &Runtime, pid: Word) -> Result<Credentials, i32> {
    let process = runtime.managed_process(pid).ok_or(ESRCH)?;
    let ids = process.rootfs.credentials;
    Ok(Credentials {
        pid_init: process.rootfs.pid_namespace.init as u32,
        pid: runtime.thread_group(pid) as u32,
        uid: ids.uid,
        gid: ids.gid,
    })
}

fn kind(value: Word) -> Result<Kind, i32> {
    match value & LINUX_SOCK_TYPE_MASK {
        LINUX_SOCK_STREAM => Ok(Kind::Stream),
        LINUX_SOCK_DGRAM => Ok(Kind::Datagram),
        SOCK_SEQPACKET => Ok(Kind::SeqPacket),
        _ => Err(ESOCKTNOSUPPORT),
    }
}

fn create_id(
    runtime: &mut Runtime,
    pid: Word,
    socket_type: Word,
    protocol: Word,
) -> Result<Word, i32> {
    if socket_type & !(LINUX_SOCK_TYPE_MASK | LINUX_SOCK_NONBLOCK | LINUX_SOCK_CLOEXEC) != 0 {
        return Err(EINVAL);
    }
    if protocol != 0 {
        return Err(EPROTONOSUPPORT);
    }
    let owner = credentials(runtime, pid)?;
    runtime
        .unix_sockets
        .create(
            kind(socket_type)?,
            owner,
            socket_type & LINUX_SOCK_NONBLOCK != 0,
        )
        .ok_or(ENOMEM)
}

pub(super) fn create(
    runtime: &mut Runtime,
    pid: Word,
    socket_type: Word,
    protocol: Word,
) -> Result<Word, i32> {
    let id = create_id(runtime, pid, socket_type, protocol)?;
    match runtime.allocate_linux_file(pid, file(id, socket_type), 0) {
        Some(fd) => Ok(fd),
        None => {
            runtime.unix_sockets.remove(id);
            Err(EMFILE)
        }
    }
}

fn pair(runtime: &mut Runtime, pid: Word, args: [Word; 6]) -> Result<Word, i32> {
    if args[0] != AF_UNIX {
        return Err(EAFNOSUPPORT);
    }
    let owner = credentials(runtime, pid)?;
    let left = create_id(runtime, pid, args[1], args[2])?;
    let right = match create_id(runtime, pid, args[1], args[2]) {
        Ok(id) => id,
        Err(error) => {
            runtime.unix_sockets.remove(left);
            return Err(error);
        }
    };
    join(runtime, left, right, owner, owner);
    let a = runtime.allocate_linux_file(pid, file(left, args[1]), 0);
    let b = runtime.allocate_linux_file(pid, file(right, args[1]), 0);
    let result = match (a, b) {
        (Some(a), Some(b)) => {
            let pair = [a as u32, b as u32].map(u32::to_ne_bytes);
            guest_memory::copyout_owned(runtime, pid, args[3], pair.as_flattened())
                .map(|_| 0)
                .map_err(|_| EFAULT)
        }
        _ => Err(EMFILE),
    };
    if result.is_err() {
        if let Some(fd) = a {
            runtime.clear_linux_file(pid, fd);
        }
        if let Some(fd) = b {
            runtime.clear_linux_file(pid, fd);
        }
        collect(runtime);
    }
    result
}

fn join(runtime: &mut Runtime, left: Word, right: Word, a: Credentials, b: Credentials) {
    let left_address = runtime.unix_sockets.get(left).unwrap().address;
    let right_address = runtime.unix_sockets.get(right).unwrap().address;
    let socket = runtime.unix_sockets.get_mut(left).unwrap();
    socket.peer = Some(right);
    socket.peer_address = right_address;
    socket.peer_credentials = Some(b);
    let socket = runtime.unix_sockets.get_mut(right).unwrap();
    socket.peer = Some(left);
    socket.peer_address = left_address;
    socket.peer_credentials = Some(a);
}

pub(super) fn socket(runtime: &Runtime, id: Word) -> Result<&Socket, i32> {
    runtime.unix_sockets.get(id).ok_or(EBADF)
}

// Linux SIOCINQ (FIONREAD) returns the first datagram's size, but sums
// all unread bytes for both streams and sequenced packets. The receive
// queue is bounded by QUEUE_BYTES and already tracks partial reads.
pub(super) fn inq_len(runtime: &Runtime, id: Word) -> Result<u32, i32> {
    let socket = socket(runtime, id)?;
    if socket.listening {
        return Err(EINVAL);
    }
    let bytes = match socket.kind {
        Kind::Datagram => socket.packets.front().map_or(0, |p| p.data.len() - p.offset),
        Kind::Stream | Kind::SeqPacket => socket.queued_bytes,
    };
    Ok(bytes as u32)
}

fn read_address(
    runtime: &mut Runtime,
    pid: Word,
    pointer: Word,
    len: Word,
) -> Result<Address, i32> {
    if !(3..=110).contains(&len) {
        return Err(EINVAL);
    }
    read_target_memory(runtime, pid, pointer, len).map_err(|_| EFAULT)?;
    let bytes = unsafe { core::slice::from_raw_parts(runtime.posix_shm as *const u8, len) };
    if u16::from_ne_bytes(bytes[..2].try_into().unwrap()) != AF_UNIX as u16 {
        return Err(EAFNOSUPPORT);
    }
    let mut address = Address::UNNAMED;
    address.bytes[..len].copy_from_slice(bytes);
    address.len = len;
    if bytes[2] != 0 {
        let used = bytes[2..]
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(len - 2);
        if used == 0 {
            return Err(EINVAL);
        }
        address.len = used + 3;
    }
    Ok(address)
}

fn address_name(
    runtime: &mut Runtime,
    pid: Word,
    address: Address,
    create: bool,
) -> Result<(Name, Option<Word>), i32> {
    if address.bytes[2] == 0 {
        let namespace = runtime.managed_process(pid).ok_or(ESRCH)?.rootfs.leader;
        let mut bytes = Vec::new();
        bytes.try_reserve(address.len - 2).map_err(|_| ENOMEM)?;
        bytes.extend_from_slice(&address.bytes[2..address.len]);
        return Ok((Name::Abstract { namespace, bytes }, None));
    }
    let len = address.len - 3;
    unsafe {
        core::ptr::copy_nonoverlapping(
            address.bytes[2..].as_ptr(),
            runtime.posix_shm as *mut u8,
            len,
        );
    }
    if create {
        let mode = super::filesystem::creation_mode(runtime, pid, 0o777)?;
        let (inode, pin) = super::namespace::bind_socket(runtime, pid, len, mode)
            .map_err(|e| if e == EEXIST { EADDRINUSE } else { e })?;
        return Ok((Name::Inode(inode), Some(pin)));
    }
    let len = resolve_current_shm_path(runtime, pid, len)?;
    let len = translate_guest_path_for_vfs(runtime, pid, len)?;
    let stat = posix::posix_stat(runtime.posix_port, 0, len).map_err(map_path_request_error)?;
    if stat.2 != posix::POSIX_FILE_TYPE_SOCKET {
        return Err(ECONNREFUSED);
    }
    Ok((Name::Inode(stat.0), None))
}

pub(super) fn destination(
    runtime: &mut Runtime,
    pid: Word,
    pointer: Word,
    len: Word,
) -> Result<Word, i32> {
    let address = read_address(runtime, pid, pointer, len)?;
    let (name, _) = address_name(runtime, pid, address, false)?;
    runtime.unix_sockets.find_name(&name).ok_or(ECONNREFUSED)
}

fn bind(runtime: &mut Runtime, pid: Word, id: Word, pointer: Word, len: Word) -> Result<Word, i32> {
    if socket(runtime, id)?.address.len != 2 {
        return Err(EINVAL);
    }
    let address = read_address(runtime, pid, pointer, len)?;
    let (name, pin) = address_name(runtime, pid, address, true)?;
    if runtime.unix_sockets.find_name(&name).is_some() {
        if let Some(pin) = pin {
            let _ = posix::posix_close(runtime.posix_port, pin);
        }
        return Err(EADDRINUSE);
    }
    let socket = runtime.unix_sockets.get_mut(id).ok_or(EBADF)?;
    socket.name = Some(name);
    socket.inode_pin = pin;
    socket.address = address;
    Ok(0)
}

fn listen(runtime: &mut Runtime, pid: Word, id: Word, backlog: Word) -> Result<Word, i32> {
    let owner = credentials(runtime, pid)?;
    let socket = runtime.unix_sockets.get_mut(id).ok_or(EBADF)?;
    if socket.kind == Kind::Datagram {
        return Err(EOPNOTSUPP);
    }
    if socket.peer.is_some() || socket.address.len == 2 {
        return Err(EINVAL);
    }
    socket.listening = true;
    socket.credentials = owner;
    socket.backlog = (backlog as i32).clamp(0, 127) as usize + 1;
    Ok(0)
}

fn connect(
    runtime: &mut Runtime,
    pid: Word,
    id: Word,
    pointer: Word,
    len: Word,
) -> Result<Word, i32> {
    let this = socket(runtime, id)?;
    let kind = this.kind;
    if kind == Kind::Datagram && len == 2 {
        read_target_memory(runtime, pid, pointer, 2).map_err(|_| EFAULT)?;
        if read_shm_u16(runtime, 0) == 0 {
            runtime.unix_sockets.get_mut(id).unwrap().peer = None;
            return Ok(0);
        }
    }
    if this.listening {
        return Err(EINVAL);
    }
    if kind != Kind::Datagram && this.peer.is_some() {
        return Err(EISCONN);
    }
    let destination = destination(runtime, pid, pointer, len)?;
    let target = socket(runtime, destination)?;
    if target.kind != kind {
        return Err(EPROTOTYPE);
    }
    if kind == Kind::Datagram {
        let address = target.address;
        let socket = runtime.unix_sockets.get_mut(id).unwrap();
        socket.peer = Some(destination);
        socket.peer_address = address;
        return Ok(0);
    }
    if !target.listening {
        return Err(ECONNREFUSED);
    }
    if target.pending.len() >= target.backlog {
        return Err(EAGAIN);
    }
    let peer_cred = target.credentials;
    let passcred = target.passcred;
    let local_address = target.address;
    runtime
        .unix_sockets
        .get_mut(destination)
        .unwrap()
        .pending
        .try_reserve(1)
        .map_err(|_| ENOMEM)?;
    let owner = credentials(runtime, pid)?;
    let child = runtime
        .unix_sockets
        .create(kind, peer_cred, false)
        .ok_or(ENOMEM)?;
    let endpoint = runtime.unix_sockets.get_mut(child).unwrap();
    endpoint.address = local_address;
    endpoint.passcred = passcred;
    join(runtime, id, child, owner, peer_cred);
    runtime
        .unix_sockets
        .get_mut(destination)
        .unwrap()
        .pending
        .push_back(child);
    notify_edge(runtime, destination, LINUX_POLLIN);
    notify_edge(runtime, id, LINUX_POLLOUT);
    runtime.readiness_changes |= READY_UNIX;
    Ok(0)
}

pub(super) fn write_address(
    runtime: &mut Runtime,
    pid: Word,
    address: Address,
    pointer: Word,
    length: Word,
) -> Result<(), i32> {
    if pointer == 0 {
        return Ok(());
    }
    let capacity = read_guest_u32(runtime, pid, length).map_err(|_| EFAULT)? as usize;
    unsafe {
        core::ptr::copy_nonoverlapping(
            address.bytes.as_ptr(),
            runtime.posix_shm as *mut u8,
            address.len,
        );
    }
    write_target_memory(runtime, pid, pointer, capacity.min(address.len)).map_err(|_| EFAULT)?;
    write_u32_to_target(runtime, pid, length, address.len as u32).map(|_| ())
}

fn accept(
    runtime: &mut Runtime,
    pid: Word,
    id: Word,
    address: Word,
    len: Word,
    flags: Word,
) -> Result<Word, i32> {
    if flags & !(LINUX_SOCK_NONBLOCK | LINUX_SOCK_CLOEXEC) != 0 {
        return Err(EINVAL);
    }
    let listener = socket(runtime, id)?;
    if !listener.listening {
        return Err(EINVAL);
    }
    let child = *listener.pending.front().ok_or(EAGAIN)?;
    let peer_address = socket(runtime, child)?.peer_address;
    let fd = runtime
        .allocate_linux_file(pid, file(child, flags), 0)
        .ok_or(EMFILE)?;
    if let Err(error) = write_address(runtime, pid, peer_address, address, len) {
        runtime.clear_linux_file(pid, fd);
        return Err(error);
    }
    runtime
        .unix_sockets
        .get_mut(id)
        .unwrap()
        .pending
        .pop_front();
    runtime.unix_sockets.get_mut(child).unwrap().nonblocking = flags & LINUX_SOCK_NONBLOCK != 0;
    runtime.readiness_changes |= READY_UNIX;
    Ok(fd)
}

fn shutdown(runtime: &mut Runtime, id: Word, how: Word) -> Result<Word, i32> {
    if how > 2 {
        return Err(EINVAL);
    }
    if socket(runtime, id)?.peer.is_none() {
        return Err(ENOTCONN);
    }
    let socket = runtime.unix_sockets.get_mut(id).unwrap();
    if how == 0 || how == 2 {
        socket.read_closed = true;
    }
    if how == 1 || how == 2 {
        socket.write_closed = true;
    }
    let peer = socket.peer;
    if how == 0 || how == 2 {
        super::unix_message::discard(runtime, id);
    }
    notify_edge(
        runtime,
        id,
        LINUX_POLLIN | LINUX_POLLOUT | LINUX_POLLHUP | LINUX_POLLERR,
    );
    if let Some(peer) = peer {
        notify_edge(
            runtime,
            peer,
            LINUX_POLLIN | LINUX_POLLOUT | LINUX_POLLHUP | LINUX_POLLERR,
        );
    }
    runtime.readiness_changes |= READY_UNIX;
    Ok(0)
}

pub(super) fn supports_edge(runtime: &Runtime, file: LinuxFile) -> bool {
    file.kind == LinuxFileKind::SocketUnix
        && runtime
            .unix_sockets
            .get(file.resource)
            .is_some_and(|socket| socket.kind == Kind::Stream)
}

pub(super) fn note_edge_interest(runtime: &mut Runtime, id: Word, events: u16) {
    if let Some(socket) = runtime.unix_sockets.get_mut(id) {
        socket.edge_interests |= events;
    }
}

pub(super) fn notify_edge(runtime: &mut Runtime, id: Word, events: i16) -> bool {
    // Only a pure I/O edge has an exact direction in the cached epoll
    // subscriptions. Close and error hints also reach other watch types.
    let mut targets = UnixWakeTargets::EMPTY;
    let source = match events {
        LINUX_POLLIN => {
            targets.note_read(id);
            READY_UNIX_READ
        }
        LINUX_POLLOUT => {
            targets.note_write(Some(id));
            READY_UNIX_WRITE
        }
        _ => 0,
    };
    let mut events = events;
    if events & LINUX_POLLIN != 0 {
        events |= LINUX_POLLRDNORM;
    }
    if events & LINUX_POLLOUT != 0 {
        events |= LINUX_POLLWRNORM;
    }
    if events & LINUX_POLLHUP != 0 {
        // Shutdown/last-close hints also dirty the independently requested
        // read-half-close bit. The subsequent readiness query filters out a
        // full HUP when only the peer's write side has closed.
        events |= LINUX_POLLRDHUP;
    }
    // Ordinary sends and receives need no epoll walk until an edge
    // registration asks for this direction. DEL and ONESHOT can leave
    // extra bits. Shutdown and error notifications still take the full path.
    if source != 0 && runtime.unix_sockets.get(id)
        .is_some_and(|s| s.edge_interests & events as u16 == 0)
    {
        return false;
    }
    runtime.poll_objects.notify_file_if(file(id, 0), events as u16 as u32, |mask| {
        source == 0 || targets.intersects(source, mask.endpoints)
    })
}

pub(super) fn readiness(runtime: &Runtime, id: Word) -> Result<i16, i32> {
    let this = socket(runtime, id)?;
    if this.listening {
        return Ok(if this.pending.is_empty() {
            0
        } else {
            LINUX_POLLIN | LINUX_POLLRDNORM
        });
    }
    let peer = this.peer.and_then(|id| runtime.unix_sockets.get(id));
    let connected = this.kind != Kind::Datagram && this.peer.is_some();
    let eof = this.read_closed || (connected && peer.is_none_or(|p| p.write_closed));
    let send_closed = this.write_closed || (connected && peer.is_none_or(|p| p.read_closed));
    let mut ready = 0;
    if !this.packets.is_empty() || eof {
        ready |= LINUX_POLLIN | LINUX_POLLRDNORM;
    }
    if eof {
        ready |= LINUX_POLLRDHUP;
    }
    // A disabled send direction completes writes immediately with EPIPE.
    // Reporting POLLERR here would also wake a read-only poll on an empty
    // one-way channel, even while the peer can still send.
    if this.write_closed || peer.is_none_or(|p| {
        p.read_closed || (p.queued_bytes < p.receive_limit.min(this.send_limit)
            && p.queued_rights < crate::state::unix_sockets::RIGHTS_LIMIT
            && p.packets.len() < crate::state::unix_sockets::QUEUE_MESSAGES)
    }) {
        ready |= LINUX_POLLOUT | LINUX_POLLWRNORM;
    }
    if (eof && send_closed) || (this.kind != Kind::Datagram && this.peer.is_none()) {
        ready |= LINUX_POLLHUP;
    }
    if this.reset_pending {
        ready |= LINUX_POLLERR;
    }
    Ok(ready)
}

fn option(
    runtime: &mut Runtime,
    pid: Word,
    id: Word,
    args: [Word; 6],
    set: bool,
) -> Result<Word, i32> {
    if args[1] != LINUX_SOL_SOCKET {
        return Err(ENOPROTOOPT);
    }
    if set {
        if args[4] < 4 {
            return Err(EINVAL);
        }
        let value = read_guest_u32(runtime, pid, args[3]).map_err(|_| EFAULT)? as usize;
        let socket = runtime.unix_sockets.get_mut(id).ok_or(EBADF)?;
        let size = value
            .saturating_mul(2)
            .clamp(256, crate::state::unix_sockets::QUEUE_BYTES);
        match args[2] {
            SO_SNDBUF => socket.send_limit = size,
            SO_RCVBUF => socket.receive_limit = size,
            SO_PASSCRED => {
                socket.passcred = value != 0;
                return Ok(0);
            }
            SO_REUSEADDR => {} // This does not change UNIX name uniqueness.
            _ => return Err(ENOPROTOOPT),
        }
        let peer = socket.peer;
        notify_edge(runtime, id, LINUX_POLLOUT);
        if let Some(peer) = peer {
            notify_edge(runtime, peer, LINUX_POLLOUT);
        }
        runtime.readiness_changes |= READY_UNIX;
        return Ok(0);
    }
    let capacity = read_guest_u32(runtime, pid, args[4]).map_err(|_| EFAULT)? as usize;
    let socket = socket(runtime, id)?;
    let mut output = [0u8; 12];
    let size = if args[2] == SO_PEERCRED {
        let cred = visible_credentials(runtime, pid, socket.peer_credentials.ok_or(ENOTCONN)?)?;
        output[..4].copy_from_slice(&cred.pid.to_ne_bytes());
        output[4..8].copy_from_slice(&cred.uid.to_ne_bytes());
        output[8..].copy_from_slice(&cred.gid.to_ne_bytes());
        12
    } else {
        let value: u32 = match args[2] {
            SO_TYPE => match socket.kind {
                Kind::Stream => 1,
                Kind::Datagram => 2,
                Kind::SeqPacket => 5,
            },
            SO_ERROR => {
                let pending = &mut runtime.unix_sockets.get_mut(id).ok_or(EBADF)?.reset_pending;
                if core::mem::take(pending) {
                    report_disconnect(runtime, pid, id, args[0], SYS_GETSOCKOPT, ECONNRESET);
                    ECONNRESET as u32
                } else {
                    0
                }
            }
            SO_SNDBUF => socket.send_limit as u32,
            SO_RCVBUF => socket.receive_limit as u32,
            SO_PASSCRED => u32::from(socket.passcred),
            SO_ACCEPTCONN => socket.listening as u32,
            SO_PROTOCOL => 0,
            SO_DOMAIN => AF_UNIX as u32,
            _ => return Err(ENOPROTOOPT),
        };
        output[..4].copy_from_slice(&value.to_ne_bytes());
        4
    };
    unsafe {
        core::ptr::copy_nonoverlapping(output.as_ptr(), runtime.posix_shm as *mut u8, size);
    }
    write_target_memory(runtime, pid, args[3], size.min(capacity)).map_err(|_| EFAULT)?;
    write_u32_to_target(runtime, pid, args[4], size as u32).map(|_| 0)
}

// Use the held description, not the current FD table: a parked descriptor
// may already have been closed and its number reused for a different socket.
pub(super) fn report_disconnect(
    runtime: &mut Runtime,
    pid: Word,
    id: Word,
    fd: Word,
    syscall: Word,
    errno: i32,
) {
    let (bit, event) = match errno {
        EPIPE => (1, "EPIPE"),
        ECONNRESET => (2, "ECONNRESET"),
        0 => (4, "EOF"),
        _ => return,
    };
    // A description can be shared with another process. A quiet reader
    // must not suppress the first diagnostic for a traced reader.
    let Some(index) = runtime.managed_slot(pid) else { return };
    let task = &runtime.managed[index];
    if !diagnostics::enabled(task) {
        return;
    }
    let Some(socket) = runtime.unix_sockets.get_mut(id) else {
        return;
    };
    if socket.kind == Kind::Datagram || socket.reported_disconnects & bit != 0 {
        return;
    }
    let peer = socket.peer.unwrap_or(0);
    let queued = socket.queued_bytes;
    let write_closed = socket.write_closed;
    socket.reported_disconnects |= bit;
    nanami_runtime::println!(
        "[alter/linux] unix disconnect pid={} tgid={} image={:?} fd={} socket={} peer={} syscall={} event={} queued={} write_closed={}",
        pid, task.tgid, diagnostics::image(task), fd, id, peer, syscall, event, queued, write_closed
    );
}

pub(super) fn nonblocking(runtime: &Runtime, file: LinuxFile) -> bool {
    runtime
        .unix_sockets
        .get(file.resource)
        .is_none_or(|socket| socket.nonblocking)
}

fn attempt(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Option<Result<Word, i32>> {
    // This handler is tried before the generic Linux syscall dispatcher, and
    // again when a poll/select wait completes. Most of those calls have no
    // socket FD in args[0]. Reject them before walking the process/FD tables;
    // classification of actual socket operations still uses the live FD.
    if option_env!("NANAMI_UNIX_DISPATCH_FILTER") != Some("0")
        && !matches!(
            context.number,
            SYS_BIND | SYS_LISTEN | SYS_CONNECT | SYS_ACCEPT | SYS_ACCEPT4 | SYS_SHUTDOWN
                | SYS_GETSOCKNAME | SYS_GETPEERNAME | SYS_SETSOCKOPT | SYS_GETSOCKOPT
                | SYS_READ | SYS_WRITE | SYS_READV | SYS_WRITEV | SYS_SENDTO | SYS_RECVFROM
                | SYS_SENDMSG | SYS_RECVMSG
        )
    {
        return None;
    }
    let file = runtime.linux_file(pid, context.args[0])?;
    attempt_file(runtime, pid, context, file)
}

fn attempt_file(
    runtime: &mut Runtime, pid: Word, context: LinuxSyscallContext, file: LinuxFile,
) -> Option<Result<Word, i32>> {
    if file.kind != LinuxFileKind::SocketUnix {
        return None;
    }
    let id = file.resource;
    let a = context.args;
    Some(match context.number {
        SYS_BIND => bind(runtime, pid, id, a[1], a[2]),
        SYS_LISTEN => listen(runtime, pid, id, a[1]),
        SYS_CONNECT => connect(runtime, pid, id, a[1], a[2]),
        SYS_ACCEPT | SYS_ACCEPT4 => accept(
            runtime,
            pid,
            id,
            a[1],
            a[2],
            if context.number == SYS_ACCEPT4 {
                a[3]
            } else {
                0
            },
        ),
        SYS_SHUTDOWN => shutdown(runtime, id, a[1]),
        SYS_GETSOCKNAME | SYS_GETPEERNAME => {
            let address = socket(runtime, id).and_then(|socket| {
                let address = if context.number == SYS_GETPEERNAME {
                    socket
                        .peer
                        .map(|id| {
                            runtime
                                .unix_sockets
                                .get(id)
                                .map_or(socket.peer_address, |peer| peer.address)
                        })
                        .ok_or(ENOTCONN)
                } else {
                    Ok(socket.address)
                }?;
                Ok(address)
            });
            address.and_then(|address| write_address(runtime, pid, address, a[1], a[2]).map(|_| 0))
        }
        SYS_SETSOCKOPT | SYS_GETSOCKOPT => {
            option(runtime, pid, id, a, context.number == SYS_SETSOCKOPT)
        }
        SYS_READ | SYS_WRITE | SYS_READV | SYS_WRITEV | SYS_SENDTO | SYS_RECVFROM | SYS_SENDMSG
        | SYS_RECVMSG => super::unix_message::io(runtime, pid, file, context),
        _ => return None,
    })
}

fn message_flags(context: LinuxSyscallContext) -> Word {
    match context.number {
        SYS_SENDTO | SYS_RECVFROM => context.args[3],
        SYS_SENDMSG | SYS_RECVMSG => context.args[2],
        _ => 0,
    }
}

pub(super) fn retry(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Option<Result<Word, i32>> {
    let result = attempt(runtime, pid, context)?;
    finish_retry(runtime, pid, context, result)
}

/// The caller must resolve this description from an actual FD or a parked I/O
/// root. It must never substitute an untrusted guest-supplied resource number.
pub(super) fn retry_file(
    runtime: &mut Runtime, pid: Word, context: LinuxSyscallContext, file: LinuxFile,
) -> Option<Result<Word, i32>> {
    let result = attempt_file(runtime, pid, context, file)?;
    finish_retry(runtime, pid, context, result)
}

fn finish_retry(
    runtime: &mut Runtime, pid: Word, context: LinuxSyscallContext, result: Result<Word, i32>,
) -> Option<Result<Word, i32>> {
    if result == Err(EPIPE) && message_flags(context) & MSG_NOSIGNAL == 0 {
        let _ = signals_runtime::queue(runtime, pid, crate::common::signals::Info::new(13, 0, pid));
    }
    Some(result)
}

pub(super) fn dispatch(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Option<EmulationAction> {
    let result = if context.number == SYS_SOCKETPAIR {
        pair(runtime, pid, context.args)
    } else if context.number == SYS_SOCKET && context.args[0] == AF_UNIX {
        create(runtime, pid, context.args[1], context.args[2])
    } else {
        retry(runtime, pid, context)?
    };
    let flags = message_flags(context);
    if result == Err(EAGAIN) {
        let file = runtime.linux_file(pid, context.args[0])?;
        if !nonblocking(runtime, file) && flags & MSG_DONTWAIT == 0 {
            let (events, sources) = match context.number {
                SYS_READ | SYS_READV | SYS_RECVFROM | SYS_RECVMSG | SYS_ACCEPT | SYS_ACCEPT4 => {
                    (LINUX_POLLIN, READY_UNIX | READY_UNIX_READ)
                }
                SYS_WRITE | SYS_WRITEV | SYS_SENDTO | SYS_SENDMSG | SYS_CONNECT => {
                    (LINUX_POLLOUT, READY_UNIX | READY_UNIX_WRITE)
                }
                _ => return Some(EmulationAction::Return(-(EAGAIN as isize))),
            };
            let mut entries = [PollFd::EMPTY; PollFd::INLINE];
            entries[0] = PollFd {
                fd: context.args[0] as i32,
                events,
                revents: 0,
            };
            if !runtime.park_readiness_wait(pid, ReadinessWait {
                context,
                unix_io_resource: file.resource,
                entries,
                count: 1,
                sources,
                files_generation: 0,
                unix_interests: Default::default(),
                deadline: None,
                select: false,
            }) { return None; }
            return Some(EmulationAction::Park);
        }
    }
    Some(EmulationAction::Return(result_to_linux_return(result)))
}

/// Trace descriptor/accept ownership so SCM_RIGHTS cycles cannot leak sockets.
pub(super) fn collect(runtime: &mut Runtime) {
    if runtime.unix_sockets.is_empty() {
        return;
    }
    runtime.unix_sockets.reset_marks();
    for process in &runtime.managed {
        if process.pid == 0 {
            continue;
        }
        for file in process.files.iter() {
            if file.kind == LinuxFileKind::SocketUnix {
                runtime.unix_sockets.mark(file.resource);
            }
        }
        if !process.exited {
            if let Some(wait) = process.readiness_wait.as_ref() {
                if wait.unix_io_resource != 0 {
                    runtime.unix_sockets.mark(wait.unix_io_resource);
                }
            }
        }
    }
    runtime.unix_sockets.trace_marks();
    // Queued descriptions in unreachable endpoints are not GC roots. Exclude
    // them during the sweep so cleanup needs no allocation or recursion.
    runtime.unix_sockets.set_sweeping(true);
    let mut cursor = 0;
    while let Some(socket) = runtime.unix_sockets.take_unmarked_from(&mut cursor) {
        if let Some(peer) = socket.peer {
            // Closing with unread input resets the surviving endpoint. Its
            // error is consumed once by receive or SO_ERROR, across all FDs.
            if socket.kind != Kind::Datagram && !socket.packets.is_empty() {
                if let Some(other) = runtime.unix_sockets.get_mut(peer) {
                    other.reset_pending = true;
                }
            }
            notify_edge(runtime, peer, LINUX_POLLIN | LINUX_POLLOUT | LINUX_POLLHUP | LINUX_POLLERR);
        }
        super::epoll::forget_closed(runtime, 0, file(socket.id(), 0));
        if let Some(pin) = socket.inode_pin {
            let _ = posix::posix_close(runtime.posix_port, pin);
        }
        for packet in socket.packets {
            for file in packet.rights {
                release_held(runtime, file);
            }
        }
    }
    runtime.unix_sockets.set_sweeping(false);
    runtime.readiness_changes |= READY_UNIX;
}

pub(super) fn release_held(runtime: &mut Runtime, file: LinuxFile) {
    if file.kind == LinuxFileKind::SocketUnix {
        return;
    }
    super::epoll::forget_closed(runtime, 0, file);
    super::descriptors::release_file_description(runtime, file);
}
