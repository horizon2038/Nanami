use super::{
    map_network_error, net, write_sockaddr_result, LinuxFile, Runtime, Word, EAGAIN, EIO, ENOMEM, ENOTCONN,
    NETWORK_PAYLOAD_OFFSET,
};
use crate::state::tcp_receive::READ_AHEAD_BYTES;

pub(super) fn receive(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    len: Word,
    address: Word,
    address_len: Word,
    peek: bool,
    store: impl Fn(&Runtime, &[u8]) -> Result<(), i32>,
) -> Result<Word, i32> {
    let id = file.posix_fd;
    if id == 0 {
        return Err(ENOTCONN);
    }
    if !runtime.tcp_receive.readable(id) {
        if runtime.tcp_receive.state(id) == crate::state::tcp_receive::StreamState::Closed {
            return Ok(0);
        }
        let capacity = runtime
            .network_shm_size
            .saturating_sub(NETWORK_PAYLOAD_OFFSET);
        let buffered = (peek || len < READ_AHEAD_BYTES)
            && runtime
                .tcp_receive
                .prepare(id, capacity.min(READ_AHEAD_BYTES));
        // Native TCP removes received bytes. A peek must reserve storage
        // even for large requests and must never use the direct path.
        if peek && !buffered {
            return Err(ENOMEM);
        }
        let max_len = capacity.min(if buffered { READ_AHEAD_BYTES } else { len });
        let (received, connection) = net::net_service_tcp_recv_on_connection(
            runtime.network_port,
            id,
            0,
            NETWORK_PAYLOAD_OFFSET,
            max_len,
        )
        .map_err(map_network_error)?;
        if received == 0 {
            return match connection {
                0 => super::tcp_status::empty(runtime, id),
                other if other == id => Ok(0),
                _ => Err(EIO),
            };
        }
        if received > max_len || connection != id {
            return Err(EIO);
        }
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (runtime.network_shm + NETWORK_PAYLOAD_OFFSET) as *const u8,
                received,
            )
        };
        if !buffered {
            store(runtime, bytes)?;
            write_sockaddr_result(
                runtime,
                pid,
                address,
                address_len,
                file.peer_ip,
                file.peer_port,
            )?;
            return Ok(received);
        }
        if !runtime.tcp_receive.fill(id, bytes) {
            return Err(EIO);
        }
    }
    let bytes = runtime.tcp_receive.data(id, len).ok_or(EAGAIN)?;
    let received = bytes.len();
    store(runtime, bytes)?;
    write_sockaddr_result(
        runtime,
        pid,
        address,
        address_len,
        file.peer_ip,
        file.peer_port,
    )?;
    if !peek {
        runtime.tcp_receive.consume(id, received);
    }
    Ok(received)
}
