use super::{
    ensure_udp_bound, map_network_error, map_request_error, net, network_ipv4,
    process_netlink_request, read_linux_iovecs, read_linux_msghdr, read_network_u16_be,
    read_network_u32_be, read_sockaddr_in, read_target_memory_to_network, sys_netlink_send,
    write_linux_ipv4_header, write_sockaddr_nl_value, write_sockaddr_result, write_target_memory,
    write_u32_to_target, LinuxFileKind, RequestError, Runtime, Word, EAGAIN, EBADF, EDESTADDRREQ,
    EFAULT, EIO, EMSGSIZE, ENOTCONN, ENOTSOCK, ICMP_SOCKET_PAYLOAD_MAX,
    LINUX_ICMP_HEADER_LEN, LINUX_IOV_MAX, LINUX_IPPROTO_ICMP, LINUX_IPV4_HEADER_LEN,
    LINUX_SOCKADDR_NL_LEN, NETWORK_PAYLOAD_OFFSET, NETWORK_SEND_RETRIES, TCP_FLAG_ACK,
    TCP_FLAG_PSH, UDP_SOCKET_PAYLOAD_MAX,
};

pub(super) fn sys_sendto(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    buffer: Word,
    len: Word,
    address: Word,
    address_len: Word,
) -> Result<Word, i32> {
    sys_socket_send(runtime, pid, fd, buffer, len, address, address_len)
}

pub(super) fn sys_socket_send(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    buffer: Word,
    len: Word,
    address: Word,
    address_len: Word,
) -> Result<Word, i32> {
    if buffer == 0 && len != 0 {
        return Err(EFAULT);
    }
    if runtime
        .linux_file(pid, fd)
        .is_some_and(|file| file.kind == LinuxFileKind::SocketNetlink)
    {
        return sys_netlink_send(runtime, pid, fd, buffer, len);
    }
    let load = |runtime: &Runtime, offset, bytes| {
        let source = buffer.checked_add(offset).ok_or(EFAULT)?;
        read_target_memory_to_network(runtime, pid, source, bytes)
    };
    socket_send_payload(runtime, pid, fd, len, address, address_len, load)
}

pub(super) fn socket_send_payload(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    len: Word,
    address: Word,
    address_len: Word,
    load: impl Fn(&Runtime, Word, Word) -> Result<(), i32>,
) -> Result<Word, i32> {
    let mut file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    match file.kind {
        LinuxFileKind::SocketUdp => {
            if len > UDP_SOCKET_PAYLOAD_MAX {
                return Err(EMSGSIZE);
            }
            let (peer_ip, peer_port) = if address != 0 {
                read_sockaddr_in(runtime, pid, address, address_len)?
            } else if file.peer_ip != 0 && file.peer_port != 0 {
                (file.peer_ip, file.peer_port)
            } else {
                return Err(EDESTADDRREQ);
            };
            file = ensure_udp_bound(runtime, pid, fd, file)?;
            load(runtime, 0, len)?;
            let mut attempts = 0usize;
            loop {
                match net::net_service_udp_send(
                    runtime.network_port,
                    0,
                    len,
                    file.local_port,
                    peer_port,
                    peer_ip,
                ) {
                    Ok(_) => return Ok(len),
                    Err(error) if attempts < NETWORK_SEND_RETRIES => {
                        attempts += 1;
                        let _ = net::net_service_control(
                            runtime.network_port,
                            net::NET_SERVICE_CONTROL_POLL,
                            0,
                            0,
                        );
                        if !matches!(
                            error,
                            RequestError::Status(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION)
                        ) {
                            return Err(map_network_error(error));
                        }
                    }
                    Err(error) => return Err(map_network_error(error)),
                }
            }
        }
        LinuxFileKind::SocketTcp => {
            if file.posix_fd == 0 {
                return Err(ENOTCONN);
            }
            super::tcp_write::send(len, runtime.network_shm_size, |offset, chunk| {
                load(runtime, offset, chunk)?;
                net::net_service_tcp_send_on_connection(
                    runtime.network_port,
                    file.posix_fd,
                    0,
                    chunk,
                    TCP_FLAG_ACK | TCP_FLAG_PSH,
                )
                .map_err(map_network_error)
            })
        }
        LinuxFileKind::SocketIcmp => {
            if len < LINUX_ICMP_HEADER_LEN || len > ICMP_SOCKET_PAYLOAD_MAX {
                return Err(EMSGSIZE);
            }
            let (peer_ip, _) = if address != 0 {
                read_sockaddr_in(runtime, pid, address, address_len)?
            } else if file.peer_ip != 0 {
                (file.peer_ip, 0)
            } else {
                return Err(EDESTADDRREQ);
            };
            load(runtime, 0, len)?;
            let identifier = read_network_u16_be(runtime, 4);
            file.local_port = identifier;
            file.peer_ip = peer_ip;
            if !runtime.set_linux_file(pid, fd, file) {
                return Err(EBADF);
            }
            let mut attempts = 0usize;
            loop {
                match net::net_service_icmp_send(runtime.network_port, 0, len, identifier, peer_ip)
                {
                    Ok(_) => return Ok(len),
                    Err(error) if attempts < NETWORK_SEND_RETRIES => {
                        attempts += 1;
                        let _ = net::net_service_control(
                            runtime.network_port,
                            net::NET_SERVICE_CONTROL_POLL,
                            0,
                            0,
                        );
                        if !matches!(
                            error,
                            RequestError::Status(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION)
                        ) {
                            return Err(map_network_error(error));
                        }
                    }
                    Err(error) => return Err(map_network_error(error)),
                }
            }
        }
        LinuxFileKind::SocketTcpListener => Err(ENOTCONN),
        _ => Err(ENOTSOCK),
    }
}

pub(super) fn sys_recvfrom(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    buffer: Word,
    len: Word,
    flags: Word,
    address: Word,
    address_len: Word,
) -> Result<Word, i32> {
    if buffer == 0 && len != 0 {
        return Err(EFAULT);
    }
    let store = |runtime: &Runtime, bytes: &[u8]| {
        super::copyout_owned(runtime, pid, buffer, bytes)
    };
    socket_recv_payload(runtime, pid, fd, len, flags, address, address_len, store)
}

pub(super) fn socket_recv_payload(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    len: Word,
    flags: Word,
    address: Word,
    address_len: Word,
    store: impl Fn(&Runtime, &[u8]) -> Result<(), i32>,
) -> Result<Word, i32> {
    let mut file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if len == 0 && file.kind != LinuxFileKind::SocketNetlink {
        return Ok(0);
    }
    let (received, source_offset, peer_ip, peer_port) = match file.kind {
        LinuxFileKind::SocketUdp => {
            file = ensure_udp_bound(runtime, pid, fd, file)?;
            let max_len = len.min(
                runtime
                    .network_shm_size
                    .saturating_sub(NETWORK_PAYLOAD_OFFSET),
            );
            let received = net::net_service_udp_recv_on_port(
                runtime.network_port,
                file.local_port,
                0,
                NETWORK_PAYLOAD_OFFSET,
                max_len,
            )
            .map_err(map_network_error)?;
            if received == 0 {
                return Err(EAGAIN);
            }
            if received > max_len {
                return Err(EIO);
            }
            (
                received,
                NETWORK_PAYLOAD_OFFSET,
                read_network_u32_be(runtime, 0),
                read_network_u16_be(runtime, 4),
            )
        }
        LinuxFileKind::SocketTcp => {
            return super::tcp_read::receive(runtime, pid, file, len, address, address_len, store);
        }
        LinuxFileKind::SocketIcmp => {
            if len <= LINUX_IPV4_HEADER_LEN {
                return Err(EMSGSIZE);
            }
            let max_len = (len - LINUX_IPV4_HEADER_LEN).min(
                runtime
                    .network_shm_size
                    .saturating_sub(NETWORK_PAYLOAD_OFFSET),
            );
            let received = net::net_service_icmp_recv(
                runtime.network_port,
                0,
                NETWORK_PAYLOAD_OFFSET,
                max_len,
                file.local_port,
            )
            .map_err(map_network_error)?;
            if received == 0 {
                return Err(EAGAIN);
            }
            if received > max_len {
                return Err(EIO);
            }
            let peer_ip = read_network_u32_be(runtime, 0);
            let ttl = unsafe { ::core::ptr::read((runtime.network_shm + 4) as *const u8) };
            unsafe {
                ::core::ptr::copy(
                    (runtime.network_shm + NETWORK_PAYLOAD_OFFSET) as *const u8,
                    (runtime.network_shm + LINUX_IPV4_HEADER_LEN) as *mut u8,
                    received as usize,
                );
                write_linux_ipv4_header(
                    runtime.network_shm,
                    received + LINUX_IPV4_HEADER_LEN,
                    peer_ip,
                    if peer_ip >> 24 == 127 {
                        0x7f000001
                    } else {
                        network_ipv4(runtime)?
                    },
                    ttl,
                    LINUX_IPPROTO_ICMP as u8,
                );
            }
            (received + LINUX_IPV4_HEADER_LEN, 0, peer_ip, 0)
        }
        LinuxFileKind::SocketNetlink => {
            return super::netlink::receive(runtime, pid, fd, file, flags, |runtime, bytes| {
                let copied = bytes.min(len);
                if copied != 0 {
                    let data = unsafe {
                        core::slice::from_raw_parts(runtime.posix_shm as *const u8, copied)
                    };
                    store(runtime, data)?;
                }
                if address != 0 {
                    super::netlink::write_sender(runtime, pid, address, address_len, 0)?;
                }
                Ok(copied)
            });
        }
        LinuxFileKind::SocketTcpListener => return Err(ENOTCONN),
        _ => return Err(ENOTSOCK),
    };
    if received != 0 {
        let bytes = unsafe {
            core::slice::from_raw_parts((runtime.network_shm + source_offset) as *const u8, received)
        };
        store(runtime, bytes)?;
    }
    write_sockaddr_result(runtime, pid, address, address_len, peer_ip, peer_port)?;
    Ok(received)
}

pub(super) fn sys_sendmsg(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    message: Word,
    flags: Word,
) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if file.kind != LinuxFileKind::SocketNetlink {
        return super::message_io::send(runtime, pid, fd, message, flags);
    }
    let (_, _, iov, iov_count) = read_linux_msghdr(runtime, pid, message)?;
    let mut bases = [0 as Word; LINUX_IOV_MAX as usize];
    let mut lens = [0 as Word; LINUX_IOV_MAX as usize];
    read_linux_iovecs(runtime, pid, iov, iov_count, &mut bases, &mut lens)?;

    let mut total: Word = 0;
    let mut index = 0usize;
    while index < iov_count as usize {
        let len = lens[index];
        if total
            .checked_add(len)
            .filter(|end| *end <= runtime.posix_shm_size)
            .is_none()
        {
            return Err(EMSGSIZE);
        }
        if len != 0 {
            super::copyin_into(runtime, pid, bases[index], runtime.posix_shm + total, len)?;
        }
        total += len;
        index += 1;
    }
    process_netlink_request(runtime, pid, fd, total)
}

pub(super) fn sys_recvmsg(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    message: Word,
    flags: Word,
) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if file.kind != LinuxFileKind::SocketNetlink {
        return super::message_io::recv(runtime, pid, fd, message, flags);
    }
    if file.peer_port == 0 {
        return Err(EAGAIN);
    }

    let (name, name_len, iov, iov_count) = read_linux_msghdr(runtime, pid, message)?;
    let mut bases = [0 as Word; LINUX_IOV_MAX as usize];
    let mut lens = [0 as Word; LINUX_IOV_MAX as usize];
    read_linux_iovecs(runtime, pid, iov, iov_count, &mut bases, &mut lens)?;
    super::netlink::receive(runtime, pid, fd, file, flags, |runtime, bytes| {
        let mut copied = 0;
        for i in 0..iov_count {
            let chunk = lens[i].min(bytes - copied);
            if chunk != 0 {
                super::copyout_from(runtime, pid, bases[i], runtime.posix_shm + copied, chunk)?;
                copied += chunk;
            }
            if copied == bytes { break; }
        }
        let actual = if name != 0 {
            write_sockaddr_nl_value(runtime.posix_shm, 0);
            if name_len != 0 {
                write_target_memory(runtime, pid, name, name_len.min(LINUX_SOCKADDR_NL_LEN))?;
            }
            LINUX_SOCKADDR_NL_LEN
        } else { 0 };
        write_u32_to_target(runtime, pid, message + 8, actual as u32)?;
        super::write_guest_words(runtime, pid, message + 40, [0])?;
        let output_flags = if copied < bytes { super::unix::MSG_TRUNC } else { 0 };
        write_u32_to_target(runtime, pid, message + 48, output_flags as u32)?;
        Ok(copied)
    })
}
