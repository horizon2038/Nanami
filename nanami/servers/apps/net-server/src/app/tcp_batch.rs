use super::*;
use core::ptr;
use nanami_client::net::*;
const _: () = assert!(NET_TCP_BATCH_HEADER >= super::TCP_RX_META_LEN);
const _: () = assert!(NET_TCP_BATCH_HEADER + TCP_PAYLOAD_MAX <= NET_TCP_BATCH_STRIDE);

#[derive(Clone, Copy, Default)]
struct Tx {
    id: Word,
    len: Word,
    flags: Word,
}

pub(super) fn handle(
    runtime: &mut NetRuntime,
    request: nanami_runtime::ipc::ServiceRequest,
    stats: &mut NetStats,
) -> (Word, Word, Word) {
    let Some(session) = session_for(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_PERMISSION_DENIED, 0, 0);
    };
    let (tx, count, rx, slots) = (request.arg0, request.arg1, request.arg2, request.arg3);
    if count > NET_TCP_BATCH_MAX
        || slots > NET_TCP_BATCH_MAX
        || count + slots == 0
        || tx > session.shm_size
        || count * NET_TCP_BATCH_STRIDE > session.shm_size - tx
        || rx > session.shm_size
        || slots * NET_TCP_BATCH_STRIDE > session.shm_size - rx
        || (count != 0
            && slots != 0
            && tx < rx + slots * NET_TCP_BATCH_STRIDE
            && rx < tx + count * NET_TCP_BATCH_STRIDE)
    {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    let mut entries = [Tx::default(); NET_TCP_BATCH_MAX];
    for (i, entry) in entries.iter_mut().take(count).enumerate() {
        let p = (session.shm_local + tx + i * NET_TCP_BATCH_STRIDE) as *const u32;
        let read = |n| unsafe { u32::from_le(ptr::read_unaligned(p.add(n))) as Word };
        *entry = Tx {
            id: read(0),
            len: read(1),
            flags: read(2),
        };
        if entry.id == 0 || entry.len > TCP_PAYLOAD_MAX || entry.flags & !0xff != 0 || read(3) != 0
        {
            return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
        }
    }
    runtime.backend_tx.begin();
    for (i, entry) in entries.iter().take(count).enumerate() {
        let offset = tx + i * NET_TCP_BATCH_STRIDE;
        let (status, sent, _) = handle_tcp_send_request(
            runtime,
            nanami_runtime::ipc::ServiceRequest {
                code: NET_SERVICE_REQUEST_TCP_SEND,
                identifier: request.identifier,
                arg0: offset + NET_TCP_BATCH_HEADER,
                arg1: entry.len,
                arg2: entry.flags,
                arg3: entry.id,
            },
            stats,
        );
        unsafe {
            let p = (session.shm_local + offset) as *mut u32;
            let status = u32::try_from(status).unwrap_or(nanami_runtime::OS_RESPONSE_FATAL as u32);
            for (n, value) in [entry.id as u32, entry.len as u32, status, sent as u32]
                .iter()
                .enumerate()
            {
                ptr::write_unaligned(p.add(n), value.to_le());
            }
        }
    }
    runtime.backend_tx.finish(&mut super::backend_tx::Device(
        runtime.net_device_port,
        runtime.backend_async,
        runtime.backend_shm_local,
    ));
    if slots != 0 && runtime.tcp_rx.count == 0 {
        let _ = pump_backend_with_budget(runtime, stats, REQUEST_PUMP_BURST);
    }
    let mut received = 0;
    while received < slots {
        let offset = rx + received * NET_TCP_BATCH_STRIDE;
        let (status, len, id) = handle_tcp_recv_request(
            runtime,
            nanami_runtime::ipc::ServiceRequest {
                code: NET_SERVICE_REQUEST_TCP_RECV,
                identifier: request.identifier,
                arg0: offset,
                arg1: offset + NET_TCP_BATCH_HEADER,
                arg2: TCP_PAYLOAD_MAX,
                arg3: 0,
            },
            stats,
        );
        if status != nanami_runtime::OS_RESPONSE_OK || id == 0 {
            break;
        }
        let local_fin = len == 0
            && active_tcp_connection_index(runtime, request.identifier, id).is_some_and(|i| {
                matches!(
                    runtime.tcp_connections[i].state,
                    TCP_STATE_LAST_ACK | TCP_STATE_FIN_WAIT1 | TCP_STATE_FIN_WAIT2
                )
            });
        unsafe {
            let p = (session.shm_local + offset) as *mut u32;
            for (n, value) in [id, len, local_fin as Word, 0].iter().enumerate() {
                ptr::write_unaligned(p.add(n), (*value as u32).to_le());
            }
        }
        received += 1;
    }
    (nanami_runtime::OS_RESPONSE_OK, count, received)
}
