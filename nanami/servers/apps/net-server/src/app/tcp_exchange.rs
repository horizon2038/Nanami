//! Owner-scoped, synchronous full-duplex IPC; no new on-wire TCP behavior.
use super::*;
use nanami_client::net::*;
const _: () = assert!(NET_TCP_EXCHANGE_RX_MAX == TCP_PAYLOAD_MAX);
const _: () = assert!(super::TCP_RX_META_LEN <= NET_TCP_EXCHANGE_RX_OFFSET);
pub(super) fn handle(
    runtime: &mut NetRuntime,
    mut request: nanami_runtime::ipc::ServiceRequest,
    stats: &mut NetStats,
) -> (Word, Word, Word) {
    let Some(session) = session_for(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_PERMISSION_DENIED, 0, 0);
    };
    if session.shm_size < NET_TCP_EXCHANGE_RESERVED
        || request.arg0 > session.shm_size
        || request.arg1 > session.shm_size - request.arg0
        || request.arg1 > u32::MAX as Word
        || request.arg3 > u32::MAX as Word
        || (request.arg1 != 0 && request.arg0 < NET_TCP_EXCHANGE_RESERVED)
        || request.arg2 & !(0xff | NET_TCP_EXCHANGE_RECEIVE) != 0
        || (request.arg3 == 0 && (request.arg1 != 0 || request.arg2 & 0xff != 0))
    {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    let receive = request.arg2 & NET_TCP_EXCHANGE_RECEIVE != 0;
    request.arg2 &= 0xff;
    let caller = request.identifier;
    let (status, sent, _) = if request.arg3 == 0 {
        (nanami_runtime::OS_RESPONSE_OK, 0, 0)
    } else {
        handle_tcp_send_request(runtime, request, stats)
    };
    let (mut received, mut id) = (0, 0);
    let mut local_fin = 0;
    if receive {
        if runtime.tcp_rx.count == 0 {
            let _ = pump_backend_with_budget(runtime, stats, REQUEST_PUMP_BURST);
        }
        let result = handle_tcp_recv_request(
            runtime,
            nanami_runtime::ipc::ServiceRequest {
                code: NET_SERVICE_REQUEST_TCP_RECV,
                identifier: caller,
                arg0: 0,
                arg1: NET_TCP_EXCHANGE_RX_OFFSET,
                arg2: NET_TCP_EXCHANGE_RX_MAX,
                arg3: 0,
            },
            stats,
        );
        if result.0 == nanami_runtime::OS_RESPONSE_OK {
            received = result.1;
            id = result.2;
            if received == 0 && id != 0 {
                if let Some(index) = active_tcp_connection_index(runtime, caller, id) {
                    if matches!(
                        runtime.tcp_connections[index].state,
                        TCP_STATE_LAST_ACK | TCP_STATE_FIN_WAIT1 | TCP_STATE_FIN_WAIT2
                    ) {
                        local_fin = NET_TCP_EXCHANGE_LOCAL_FIN;
                    }
                }
            }
        }
    }
    // Bounds above make RX deterministic. Always report the consumed TX prefix
    // independently, even if a future RX implementation can return an error.
    let status = u32::try_from(status).unwrap_or(nanami_runtime::OS_RESPONSE_FATAL as u32) as Word;
    (
        nanami_runtime::OS_RESPONSE_OK,
        status | (sent << 32),
        received | (id << 16) | local_fin,
    )
}
