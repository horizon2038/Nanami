use super::{
    map_network_bind_error, map_network_error, net, network_ipv4, read_network_u16_be,
    read_network_u32_be, read_guest_bytes, read_guest_u32, read_sockaddr_nl,
    copyout_owned, write_sockaddr_nl, write_sockaddr_result, write_guest_u32,
    LinuxFile, LinuxFileKind, RequestError, Runtime, Word, ALTER_DEFAULT_SHM_BYTES, EADDRINUSE,
    EADDRNOTAVAIL, EAFNOSUPPORT, EAGAIN, EBADF, EFAULT, EINPROGRESS, EINVAL, EMFILE, ENETDOWN,
    ENOTCONN, ENOTSOCK, EPROTONOSUPPORT, ESOCKTNOSUPPORT, LINUX_AF_INET, LINUX_AF_NETLINK,
    LINUX_FD_CLOEXEC, LINUX_IPPROTO_ICMP, LINUX_IPPROTO_TCP, LINUX_IPPROTO_UDP,
    LINUX_NETLINK_ROUTE, LINUX_SOCKADDR_IN_LEN, LINUX_SOCK_CLOEXEC, LINUX_SOCK_DGRAM,
    LINUX_SOCK_NONBLOCK, LINUX_SOCK_RAW, LINUX_SOCK_STREAM, LINUX_SOCK_TYPE_MASK, LINUX_SOL_SOCKET,
    LINUX_SO_ACCEPTCONN, LINUX_SO_ERROR, LINUX_SO_TYPE, SLOT_NETWORK_SERVICE, TCP_FLAG_ACK, TCP_FLAG_FIN,
};

pub(super) fn ensure_network(runtime: &mut Runtime) -> Result<(), i32> {
    if runtime.network_port != 0 && runtime.network_shm != 0 {
        return Ok(());
    }
    nanami_client::registry::connect_network_service(SLOT_NETWORK_SERVICE).map_err(|_| ENETDOWN)?;
    let port = nanami_runtime::ipc::process_slot_descriptor(SLOT_NETWORK_SERVICE);
    let self_pid = nanami_runtime::get_self_pid().map_err(|_| ENETDOWN)?;
    let (status, peer, size) = net::net_service_control_ex(
        port,
        net::NET_SERVICE_CONTROL_ATTACH_SHARED_MEMORY,
        self_pid,
        ALTER_DEFAULT_SHM_BYTES,
    )
    .map_err(map_network_error)?;
    if status != nanami_runtime::OS_RESPONSE_OK || peer == 0 || size == 0 {
        return Err(ENETDOWN);
    }
    net::net_service_attach_rx_notification(port, nanami_runtime::PROCESS_SLOT_NOTIFICATION)
        .map_err(map_network_error)?;
    runtime.network_port = port;
    runtime.network_shm = peer;
    runtime.network_shm_size = size;
    Ok(())
}

// The network server assigns connection IDs after connect. A socket already
// has an open file description when created, even before bind or connect.
fn install_socket(runtime: &mut Runtime, pid: Word, mut file: LinuxFile) -> Result<Word, i32> {
    if file.kind == LinuxFileKind::SocketTcp {
        file.resource = runtime.next_tcp_description;
        runtime.next_tcp_description = file.resource.checked_add(1).ok_or(EMFILE)?;
    }
    runtime.allocate_linux_file(pid, file, 0).ok_or(EMFILE)
}

pub(super) fn sys_socket(
    runtime: &mut Runtime,
    pid: Word,
    domain: Word,
    socket_type: Word,
    protocol: Word,
) -> Result<Word, i32> {
    let base_type = socket_type & LINUX_SOCK_TYPE_MASK;
    let flags = (if (socket_type & LINUX_SOCK_CLOEXEC) != 0 {
        LINUX_FD_CLOEXEC
    } else {
        0
    }) | (socket_type & LINUX_SOCK_NONBLOCK);
    let file = match domain {
        LINUX_AF_INET => {
            ensure_network(runtime)?;
            match base_type {
                LINUX_SOCK_DGRAM if protocol == 0 || protocol == LINUX_IPPROTO_UDP => {
                    LinuxFile::socket_udp(flags)
                }
                LINUX_SOCK_STREAM if protocol == 0 || protocol == LINUX_IPPROTO_TCP => {
                    LinuxFile::socket_tcp(flags)
                }
                LINUX_SOCK_RAW if protocol == LINUX_IPPROTO_ICMP => LinuxFile::socket_icmp(flags),
                LINUX_SOCK_DGRAM | LINUX_SOCK_STREAM | LINUX_SOCK_RAW => {
                    return Err(EPROTONOSUPPORT);
                }
                _ => return Err(ESOCKTNOSUPPORT),
            }
        }
        LINUX_AF_NETLINK => {
            if base_type != LINUX_SOCK_RAW {
                return Err(ESOCKTNOSUPPORT);
            }
            if protocol != LINUX_NETLINK_ROUTE {
                return Err(EPROTONOSUPPORT);
            }
            ensure_network(runtime)?;
            LinuxFile::socket_netlink(flags)
        }
        _ => return Err(EAFNOSUPPORT),
    };
    install_socket(runtime, pid, file)
}

pub(super) fn sys_connect(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    address: Word,
    address_len: Word,
) -> Result<Word, i32> {
    let mut file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if file.kind == LinuxFileKind::SocketNetlink {
        read_sockaddr_nl(runtime, pid, address, address_len)?;
        file.local_port = 1;
        if !runtime.set_linux_file(pid, fd, file) {
            return Err(EBADF);
        }
        return Ok(0);
    }
    if file.kind != LinuxFileKind::SocketUdp && file.kind != LinuxFileKind::SocketTcp {
        return Err(ENOTSOCK);
    }
    let (ip, port) = read_sockaddr_in(runtime, pid, address, address_len)?;
    file.peer_ip = ip;
    file.peer_port = port;
    if file.kind == LinuxFileKind::SocketTcp {
        if file.local_port == 0 {
            file.local_port = allocate_ephemeral_port(runtime)?;
        }
        if !runtime.update_socket_file(pid, fd, file) {
            return Err(EBADF);
        }
        match net::net_service_tcp_connect(
            runtime.network_port,
            file.local_port,
            file.peer_ip,
            file.peer_port,
        ) {
            Ok(connection_id) if connection_id != 0 => {
                file.posix_fd = connection_id;
                if !runtime.update_socket_file(pid, fd, file) {
                    return Err(EBADF);
                }
                return Ok(0);
            }
            Ok(_) | Err(RequestError::Status(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION
                | net::NET_SERVICE_RESPONSE_WOULD_BLOCK)) => {
                return Err(EINPROGRESS);
            }
            Err(error) => return Err(map_network_error(error)),
        }
    }
    file = ensure_udp_bound(runtime, pid, fd, file)?;
    if !runtime.set_linux_file(pid, fd, file) {
        return Err(EBADF);
    }
    Ok(0)
}

pub(super) fn sys_bind(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    address: Word,
    address_len: Word,
) -> Result<Word, i32> {
    let mut file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if file.kind == LinuxFileKind::SocketNetlink {
        if file.local_port != 0 {
            return Err(EINVAL);
        }
        read_sockaddr_nl(runtime, pid, address, address_len)?;
        file.local_port = 1;
        if !runtime.set_linux_file(pid, fd, file) {
            return Err(EBADF);
        }
        return Ok(0);
    }
    if file.kind != LinuxFileKind::SocketUdp && file.kind != LinuxFileKind::SocketTcp {
        return Err(ENOTSOCK);
    }
    if file.local_port != 0 {
        return Err(EINVAL);
    }
    let (ip, mut port) = read_sockaddr_in(runtime, pid, address, address_len)?;
    if ip != 0 && ip != network_ipv4(runtime)? {
        return Err(EADDRNOTAVAIL);
    }
    if port == 0 {
        port = allocate_ephemeral_port(runtime)?;
    } else if socket_port_in_use(runtime, file.kind, port) {
        return Err(EADDRINUSE);
    }
    if file.kind == LinuxFileKind::SocketUdp {
        bind_network_port(runtime, net::NET_SERVICE_CONTROL_UDP_BIND, port)?;
    }
    file.local_port = port;
    if !runtime.update_socket_file(pid, fd, file) {
        return Err(EBADF);
    }
    Ok(0)
}

pub(super) fn sys_listen(runtime: &mut Runtime, pid: Word, fd: Word) -> Result<Word, i32> {
    let mut file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if file.kind != LinuxFileKind::SocketTcp {
        return Err(ENOTSOCK);
    }
    if file.posix_fd != 0 {
        return Err(EINVAL);
    }
    if file.local_port == 0 {
        file.local_port = allocate_ephemeral_port(runtime)?;
    }
    bind_network_port(runtime, net::NET_SERVICE_CONTROL_TCP_BIND, file.local_port)?;
    file.kind = LinuxFileKind::SocketTcpListener;
    if !runtime.update_socket_file(pid, fd, file) {
        return Err(EBADF);
    }
    Ok(0)
}

pub(super) fn sys_accept(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    address: Word,
    address_len: Word,
    flags: Word,
) -> Result<Word, i32> {
    let listener = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if listener.kind != LinuxFileKind::SocketTcpListener {
        return Err(ENOTSOCK);
    }
    if flags & !(LINUX_SOCK_NONBLOCK | LINUX_SOCK_CLOEXEC) != 0 {
        return Err(EINVAL);
    }
    let connection_id = net::net_service_tcp_accept(runtime.network_port, listener.local_port, 0)
        .map_err(map_network_error)?;
    if connection_id == 0 {
        return Err(EAGAIN);
    }
    let peer_ip = read_network_u32_be(runtime, 0);
    let peer_port = read_network_u16_be(runtime, 4);
    let mut accepted = LinuxFile::socket_tcp(
        (flags & LINUX_SOCK_NONBLOCK)
            | if (flags & LINUX_SOCK_CLOEXEC) != 0 {
                LINUX_FD_CLOEXEC
            } else {
                0
            },
    );
    accepted.posix_fd = connection_id;
    accepted.local_port = listener.local_port;
    accepted.peer_ip = peer_ip;
    accepted.peer_port = peer_port;
    let new_fd = install_socket(runtime, pid, accepted)?;
    if let Err(errno) =
        write_sockaddr_result(runtime, pid, address, address_len, peer_ip, peer_port)
    {
        let _ = runtime.clear_linux_file(pid, new_fd);
        return Err(errno);
    }
    Ok(new_fd)
}

pub(super) fn sys_shutdown(runtime: &mut Runtime, pid: Word, fd: Word) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if file.kind != LinuxFileKind::SocketTcp || file.posix_fd == 0 {
        return Err(ENOTCONN);
    }
    use crate::state::tcp_receive::StreamState;
    if runtime.tcp_receive.state(file.posix_fd) != StreamState::Open {
        return Ok(0);
    }
    if !runtime.tcp_receive.set_state(file.posix_fd, StreamState::Open) {
        return Err(super::ENOMEM);
    }
    let result = net::net_service_tcp_send_on_connection(
        runtime.network_port,
        file.posix_fd,
        0,
        0,
        TCP_FLAG_FIN | TCP_FLAG_ACK,
    )
    .map_err(map_network_error);
    super::tcp_status::sent(runtime, file.posix_fd, result)?;
    runtime.tcp_receive.set_state(file.posix_fd, StreamState::WriteShut);
    Ok(0)
}

pub(super) fn sys_getsockname(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    address: Word,
    address_len: Word,
    peer: bool,
) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if !is_socket_kind(file.kind) {
        return Err(ENOTSOCK);
    }
    if file.kind == LinuxFileKind::SocketNetlink {
        if peer {
            return Err(ENOTCONN);
        }
        return write_sockaddr_nl(runtime, pid, address, address_len, pid as u32);
    }
    let (ip, port) = if peer {
        if file.peer_ip == 0 || file.peer_port == 0 {
            return Err(ENOTCONN);
        }
        (file.peer_ip, file.peer_port)
    } else {
        (network_ipv4(runtime)?, file.local_port)
    };
    write_sockaddr_result(runtime, pid, address, address_len, ip, port)?;
    Ok(0)
}

pub(super) fn sys_setsockopt(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    _level: Word,
    _option: Word,
    value: Word,
    value_len: Word,
) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if !is_socket_kind(file.kind) {
        return Err(ENOTSOCK);
    }
    if value == 0 && value_len != 0 {
        return Err(EFAULT);
    }
    Ok(0)
}

pub(super) fn sys_getsockopt(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    level: Word,
    option: Word,
    value: Word,
    value_len: Word,
) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if !is_socket_kind(file.kind) {
        return Err(ENOTSOCK);
    }
    if value == 0 || value_len == 0 {
        return Err(EFAULT);
    }
    let requested = read_guest_u32(runtime, pid, value_len)? as usize;
    let reset = level == LINUX_SOL_SOCKET && option == LINUX_SO_ERROR
        && file.kind == LinuxFileKind::SocketTcp
        && super::tcp_status::pending(runtime, file.posix_fd)?;
    let result = if reset {
        super::ECONNRESET as Word
    } else if level == LINUX_SOL_SOCKET && option == LINUX_SO_TYPE {
        match file.kind {
            LinuxFileKind::SocketUdp => LINUX_SOCK_DGRAM,
            LinuxFileKind::SocketIcmp | LinuxFileKind::SocketNetlink => LINUX_SOCK_RAW,
            LinuxFileKind::SocketTcp | LinuxFileKind::SocketTcpListener => LINUX_SOCK_STREAM,
            _ => return Err(ENOTSOCK),
        }
    } else if level == LINUX_SOL_SOCKET && option == LINUX_SO_ACCEPTCONN {
        (file.kind == LinuxFileKind::SocketTcpListener) as Word
    } else {
        0
    };
    let bytes = (result as u32).to_ne_bytes();
    copyout_owned(runtime, pid, value, &bytes[..requested.min(bytes.len())])?;
    write_guest_u32(runtime, pid, value_len, requested.min(bytes.len()) as u32)?;
    if reset {
        super::tcp_status::consume(runtime, file.posix_fd)?;
    }
    Ok(0)
}

pub(super) fn ensure_udp_bound(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    mut file: LinuxFile,
) -> Result<LinuxFile, i32> {
    if file.local_port != 0 {
        return Ok(file);
    }
    file.local_port = allocate_ephemeral_port(runtime)?;
    bind_network_port(runtime, net::NET_SERVICE_CONTROL_UDP_BIND, file.local_port)?;
    if !runtime.set_linux_file(pid, fd, file) {
        return Err(EBADF);
    }
    Ok(file)
}

pub(super) fn bind_network_port(runtime: &Runtime, control: Word, port: u16) -> Result<(), i32> {
    net::net_service_control(runtime.network_port, control, port as Word, 0)
        .map_err(map_network_bind_error)
}

pub(super) fn allocate_ephemeral_port(runtime: &mut Runtime) -> Result<u16, i32> {
    let mut attempts = 0usize;
    while attempts < 16384 {
        let port = runtime.next_ephemeral_port.max(49152);
        runtime.next_ephemeral_port = if port == 65535 { 49152 } else { port + 1 };
        if !socket_any_port_in_use(runtime, port) {
            return Ok(port);
        }
        attempts += 1;
    }
    Err(EADDRINUSE)
}

pub(super) fn socket_port_in_use(runtime: &Runtime, kind: LinuxFileKind, port: u16) -> bool {
    runtime.managed.iter().any(|process| {
        process.pid != 0
            && process.files.iter().any(|file| {
                file.is_open()
                    && file.local_port == port
                    && socket_kinds_share_port_space(file.kind, kind)
            })
    })
}

pub(super) fn socket_kinds_share_port_space(left: LinuxFileKind, right: LinuxFileKind) -> bool {
    matches!(left, LinuxFileKind::SocketUdp) && matches!(right, LinuxFileKind::SocketUdp)
        || matches!(
            left,
            LinuxFileKind::SocketTcp | LinuxFileKind::SocketTcpListener
        ) && matches!(
            right,
            LinuxFileKind::SocketTcp | LinuxFileKind::SocketTcpListener
        )
}

pub(super) fn socket_any_port_in_use(runtime: &Runtime, port: u16) -> bool {
    runtime.managed.iter().any(|process| {
        process.pid != 0
            && process.files.iter().any(|file| {
                file.is_open()
                    && file.local_port == port
                    && matches!(
                        file.kind,
                        LinuxFileKind::SocketUdp
                            | LinuxFileKind::SocketTcp
                            | LinuxFileKind::SocketTcpListener
                    )
            })
    })
}

pub(super) fn is_socket_kind(kind: LinuxFileKind) -> bool {
    matches!(
        kind,
        LinuxFileKind::SocketUnix
            | LinuxFileKind::SocketUdp
            | LinuxFileKind::SocketTcp
            | LinuxFileKind::SocketTcpListener
            | LinuxFileKind::SocketIcmp
            | LinuxFileKind::SocketNetlink
    )
}

pub(super) fn read_sockaddr_in(
    runtime: &mut Runtime,
    pid: Word,
    address: Word,
    address_len: Word,
) -> Result<(u32, u16), i32> {
    if address == 0 {
        return Err(EFAULT);
    }
    if address_len < LINUX_SOCKADDR_IN_LEN {
        return Err(EINVAL);
    }
    let bytes = read_guest_bytes::<LINUX_SOCKADDR_IN_LEN>(runtime, pid, address)?;
    if u16::from_ne_bytes([bytes[0], bytes[1]]) as Word != LINUX_AF_INET {
        return Err(EAFNOSUPPORT);
    }
    let port = u16::from_be_bytes([bytes[2], bytes[3]]);
    let ip = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    Ok((ip, port))
}

pub(super) fn close_socket_file(runtime: &mut Runtime, file: LinuxFile) {
    if socket_file_still_open(runtime, file) {
        return;
    }
    if file.kind == LinuxFileKind::SocketTcp {
        runtime.tcp_receive.release(file.posix_fd);
    }
    if runtime.network_port == 0 {
        return;
    }
    match file.kind {
        LinuxFileKind::SocketUdp if file.local_port != 0 => {
            let _ = net::net_service_control(
                runtime.network_port,
                net::NET_SERVICE_CONTROL_UDP_UNBIND,
                file.local_port as Word,
                0,
            );
        }
        LinuxFileKind::SocketTcpListener if file.local_port != 0 => {
            let _ = net::net_service_control(
                runtime.network_port,
                net::NET_SERVICE_CONTROL_TCP_UNBIND,
                file.local_port as Word,
                0,
            );
        }
        LinuxFileKind::SocketTcp if file.posix_fd != 0 => {
            let _ = net::net_service_tcp_send_on_connection(
                runtime.network_port,
                file.posix_fd,
                0,
                0,
                TCP_FLAG_FIN | TCP_FLAG_ACK,
            );
        }
        _ => {}
    }
}

pub(super) fn socket_file_still_open(runtime: &Runtime, file: LinuxFile) -> bool {
    runtime.unix_sockets.references(file)
        || runtime.managed.iter().any(|process| {
            process.pid != 0
                && process.files.iter().any(|candidate| {
                    candidate.is_open()
                        && candidate.local_port == file.local_port
                        && super::eventfd::same_file(*candidate, file)
                })
        })
}
