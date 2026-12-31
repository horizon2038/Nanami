//! A targeted native receive returns (0, 0) for both a quiet queue and a
//! retired connection. Only the latter reports NET_READY_ERROR. Resolve
//! ambiguous results here and consume SO_ERROR once per open stream.
use super::{map_network_error, net, Runtime, Word, EAGAIN, ECONNRESET, ENOMEM, EPIPE};
use crate::state::tcp_receive::StreamState;

fn retired(runtime: &Runtime, id: Word) -> Result<bool, i32> {
    match net::net_service_readiness(runtime.network_port, net::NET_READINESS_TCP, id)
        .map_err(map_network_error)
    {
        Ok(mask) => Ok(mask & net::NET_READY_ERROR != 0),
        Err(EAGAIN) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn pending(runtime: &Runtime, id: Word) -> Result<bool, i32> {
    if id == 0 || runtime.tcp_receive.state(id) != StreamState::Open {
        return Ok(false);
    }
    retired(runtime, id)
}

pub(super) fn consume(runtime: &mut Runtime, id: Word) -> Result<(), i32> {
    if runtime.tcp_receive.set_state(id, StreamState::Closed) {
        Ok(())
    } else {
        Err(ENOMEM)
    }
}

pub(super) fn empty(runtime: &mut Runtime, id: Word) -> Result<Word, i32> {
    if !retired(runtime, id)? {
        return Err(EAGAIN);
    }
    // The native server also releases the slot after a local FIN and
    // the peer's final ACK/FIN. In that case the stream ended normally.
    let reset = runtime.tcp_receive.state(id) == StreamState::Open;
    consume(runtime, id)?;
    if reset { Err(ECONNRESET) } else { Ok(0) }
}

// Called after prefix accounting. Preserve the error for a future call if
// this one already transferred bytes, including a multi-chunk TLS write.
pub(super) fn sent(runtime: &mut Runtime, id: Word, result: Result<Word, i32>) -> Result<Word, i32> {
    if result != Err(EAGAIN) || id == 0 {
        return result;
    }
    if runtime.tcp_receive.state(id) != StreamState::Open {
        return Err(EPIPE);
    }
    if retired(runtime, id)? {
        consume(runtime, id)?;
        return Err(ECONNRESET);
    }
    result
}
