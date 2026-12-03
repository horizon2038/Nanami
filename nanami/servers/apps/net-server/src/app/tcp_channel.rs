use super::*;
use nanami_client::net::tcp_channel as wire;
use nanami_client::net::*;
#[path = "tcp_channel/queue.rs"]
mod queue;
pub(super) use queue::State;

pub(super) fn enable(
    runtime: &mut NetRuntime,
    request: nanami_runtime::ipc::ServiceRequest,
) -> (Word, Word, Word) {
    let Some(index) = session_index(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_PERMISSION_DENIED, 0, 0);
    };
    let session = runtime.sessions[index];
    if request.arg1 != wire::VERSION
        || request.arg2 == 0
        || session.rx_notification == 0
        || session.shm_size < wire::SHM_BYTES
    {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    let result = (|| {
        let complete = 36 + index;
        let writable = 40 + index;
        if !runtime.channels[index].installed() {
            nanami_runtime::request_notification_port_copy(
                request.identifier,
                request.arg2,
                complete,
                wire::COMPLETE,
            )?;
            nanami_runtime::request_notification_port_copy(
                request.identifier,
                request.arg2,
                writable,
                wire::WRITABLE,
            )?;
        }
        unsafe {
            runtime.channels[index].enable(
                session.shm_local,
                session.shm_size,
                nanami_runtime::ipc::process_slot_descriptor(complete),
                nanami_runtime::ipc::process_slot_descriptor(writable),
            )?;
        }
        Ok::<_, RequestError>(())
    })();
    match result {
        Ok(()) => (0, wire::VERSION, wire::CAPACITY),
        Err(error) => (map_request_error_to_status(error), 0, 0),
    }
}

struct Adapter<'a> {
    runtime: &'a mut NetRuntime,
    stats: &'a mut NetStats,
    owner: Word,
}
impl queue::Io for Adapter<'_> {
    fn begin(&mut self) {
        self.runtime.backend_tx.begin();
    }
    fn finish(&mut self) -> Result<(), RequestError> {
        self.runtime.backend_tx.finish(&mut backend_tx::Device(
            self.runtime.net_device_port,
            self.runtime.backend_async,
            self.runtime.backend_shm_local,
        ));
        if let Some(error) = self.runtime.backend_tx.failure() {
            return Err(error);
        }
        Ok(())
    }
    fn send(&mut self, id: Word, offset: Word, bytes: Word, flags: Word) -> (Word, Word) {
        let (status, sent, _) = handle_tcp_send_request(
            self.runtime,
            nanami_runtime::ipc::ServiceRequest {
                identifier: self.owner,
                code: NET_SERVICE_REQUEST_TCP_SEND,
                arg0: offset,
                arg1: bytes,
                arg2: flags,
                arg3: id,
            },
            self.stats,
        );
        (status, sent)
    }
    fn receive(&mut self, id: Word, meta: Word, payload: Word) -> (Word, Word, Word, bool) {
        let (status, bytes, got) = handle_tcp_recv_request(
            self.runtime,
            nanami_runtime::ipc::ServiceRequest {
                identifier: self.owner,
                code: NET_SERVICE_REQUEST_TCP_RECV,
                arg0: meta,
                arg1: payload,
                arg2: TCP_PAYLOAD_MAX,
                arg3: id,
            },
            self.stats,
        );
        let mut local_fin = false;
        if bytes == 0 && got != 0 {
            if let Some(index) = active_tcp_connection_index(self.runtime, self.owner, got) {
                local_fin = matches!(
                    self.runtime.tcp_connections[index].state,
                    TCP_STATE_LAST_ACK | TCP_STATE_FIN_WAIT1 | TCP_STATE_FIN_WAIT2
                );
                self.runtime.tcp_rx.consume_channel_eof(index);
                self.runtime.tcp_connections[index].eof_pending = false;
            }
        }
        (status, bytes, got, local_fin)
    }
    fn writable(&self, id: Word) -> bool {
        let Some(index) = active_tcp_connection_index(self.runtime, self.owner, id) else {
            return true;
        };
        if !self.runtime.backend_tx.can_queue() {
            return false;
        }
        arp_lookup(
            self.runtime,
            next_hop_ip(self.runtime, self.runtime.tcp_connections[index].peer_ip),
        )
        .is_some()
    }
    fn notify(&mut self, descriptor: Word) -> Result<(), RequestError> {
        nanami_runtime::ipc::notification_notify(descriptor)
    }
}
pub(super) fn pump(runtime: &mut NetRuntime, stats: &mut NetStats, progress: bool) {
    for index in 0..CLIENT_SESSION_MAX {
        if !runtime.sessions[index].active || !runtime.channels[index].installed() {
            continue;
        }
        let owner = runtime.sessions[index].caller_id;
        let mut state = core::mem::replace(&mut runtime.channels[index], State::EMPTY);
        let mut adapter = Adapter {
            runtime,
            stats,
            owner,
        };
        let result = nanami_runtime::net_profile::measure(nanami_runtime::net_profile::Stage::NetChannel,
            || state.pump(&mut adapter));
        if result.is_ok() && progress {
            let _ = state.progress(&mut adapter);
        }
        runtime.channels[index] = state;
    }
}
pub(super) fn configuration_changed(runtime: &mut NetRuntime) {
    for state in &mut runtime.channels {
        if state.installed() {
            state.reset_configuration();
            let _ = nanami_runtime::ipc::notification_notify(state.reset_wake_descriptor());
        }
    }
}
