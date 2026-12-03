//! Real SDK encoding/decoding; only the IPC boundary is replaced.
#![allow(dead_code)]
pub use nanami_uapi::{RequestError, Word};
use std::cell::RefCell;
pub const OS_RESPONSE_OK: Word = 0;
pub mod ipc {
    pub fn bound_notification_slot() -> Result<usize, super::RequestError> {
        Ok(21)
    }
    pub fn process_slot_descriptor(slot: usize) -> usize {
        slot
    }
}

#[derive(Default)]
struct Io {
    reply: (Word, Word, Word),
    calls: Vec<[Word; 7]>,
    error: Option<RequestError>,
}
thread_local! { static IO: RefCell<Io> = RefCell::default(); }
fn call_port(
    port: Word,
    code: Word,
    a: Word,
    b: Word,
    c: Word,
    d: Word,
    words: Word,
) -> Result<(Word, Word, Word), RequestError> {
    IO.with_borrow_mut(|io| {
        io.calls.push([port, code, a, b, c, d, words]);
        if let Some(error) = io.error {
            return Err(error);
        }
        Ok(io.reply)
    })
}
mod net {
    pub use nanami_uapi::net::*;
    pub mod constants {
        pub use nanami_uapi::net::*;
    }
    pub mod service {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../nanami/servers/libs/nanami-client/src/net/service.rs"
        ));
    }
    pub mod device {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../nanami/servers/libs/nanami-client/src/net/device.rs"
        ));
    }
}
use net::{service::*, *};

#[test]
fn tcp_batch_sdk_checks_completed_and_received_counts_without_replay() {
    reply((0, 3, 2));
    assert_eq!(net_service_tcp_batch(7, 65536, 3, 0, 32), Ok(2));
    IO.with_borrow(|io| {
        assert_eq!(
            io.calls,
            [[7, NET_SERVICE_REQUEST_TCP_BATCH, 65536, 3, 0, 32, 5]]
        )
    });
    for response in [(0, 2, 2), (0, 4, 2), (0, 3, 33)] {
        reply(response);
        assert_eq!(
            net_service_tcp_batch(7, 65536, 3, 0, 32),
            Err(RequestError::Protocol)
        );
        IO.with_borrow(|io| assert_eq!(io.calls.len(), 1));
    }
}

#[test]
fn device_batch_preserves_partial_progress_and_rejects_ambiguous_replies() {
    reply((0, 2, NET_DEVICE_RESPONSE_WOULD_BLOCK));
    assert_eq!(
        net::device::net_device_send_batch(7, 65536, 3),
        Ok((2, NET_DEVICE_RESPONSE_WOULD_BLOCK))
    );
    IO.with_borrow(|io| {
        assert_eq!(
            io.calls,
            [[7, NET_DEVICE_REQUEST_SEND_BATCH, 65536, 3, 0, 0, 3]]
        )
    });
    for result in [(0, 2, 0), (0, 4, 0)] {
        reply(result);
        assert_eq!(
            net::device::net_device_send_batch(7, 65536, 3),
            Err(RequestError::Protocol)
        );
    }
    reply((4, 0, 0));
    assert_eq!(
        net::device::net_device_send_batch(7, 65536, 3),
        Err(RequestError::Status(4))
    );
}

fn reply(value: (Word, Word, Word)) {
    IO.with_borrow_mut(|io| {
        *io = Io {
            reply: value,
            ..Io::default()
        }
    });
}

#[test]
fn exchange_encodes_one_rpc_and_decodes_independent_send_and_receive_progress() {
    reply((0, 300 << 32, (0xfedc_ba98 << 16) | 42));
    let got = net_service_tcp_exchange(7, 123, 32768, 462, 0x19, true).unwrap();
    assert_eq!(got.send_result(), Ok(300));
    assert_eq!(
        (got.received, got.connection_id, got.local_fin),
        (42, 0xfedc_ba98, false)
    );
    IO.with_borrow(|io| {
        assert_eq!(
            io.calls,
            [[
                7,
                NET_SERVICE_REQUEST_TCP_EXCHANGE,
                32768,
                462,
                0x119,
                123,
                5
            ]]
        )
    });
    reply((0, NET_SERVICE_RESPONSE_WOULD_BLOCK, (42 << 16) | 10));
    let got = net_service_tcp_exchange(7, 123, 32768, 462, 0x19, true).unwrap();
    assert_eq!(
        got.send_result(),
        Err(RequestError::Status(NET_SERVICE_RESPONSE_WOULD_BLOCK))
    );
    assert_eq!((got.received, got.connection_id), (10, 42));
}

#[test]
fn exchange_preserves_local_fin_on_eof_without_hiding_the_connection() {
    reply((0, 0, (123 << 16) | NET_TCP_EXCHANGE_LOCAL_FIN));
    let got = net_service_tcp_exchange(7, 0, 0, 0, 0, true).unwrap();
    assert_eq!(
        (got.received, got.connection_id, got.local_fin),
        (0, 123, true)
    );
}

#[test]
fn exchange_rejects_impossible_reply_lengths_ids_and_reserved_bits() {
    for (tx, rx) in [
        (463 << 32, 0),
        (0, (1 << 16) | (NET_TCP_EXCHANGE_RX_MAX + 1)),
        (0, 10), // Bytes without a stream ID.
        (0, 1 << 49),
        (0, NET_TCP_EXCHANGE_LOCAL_FIN),
        (0, NET_TCP_EXCHANGE_LOCAL_FIN | (1 << 16) | 1),
    ] {
        reply((0, tx, rx));
        assert!(matches!(
            net_service_tcp_exchange(7, 123, 32768, 462, 0x19, true),
            Err(RequestError::Protocol)
        ));
    }
    reply((0, 0, 123 << 16));
    assert!(matches!(
        net_service_tcp_exchange(7, 123, 32768, 462, 0x19, false),
        Err(RequestError::Protocol)
    ));
}

#[test]
fn exchange_propagates_rpc_failures_without_automatic_replay() {
    reply((4, 0, 0));
    assert!(matches!(
        net_service_tcp_exchange(7, 123, 32768, 462, 0x19, false),
        Err(RequestError::Status(4))
    ));
    IO.with_borrow_mut(|io| {
        assert_eq!(io.calls.len(), 1);
        assert_eq!(io.calls[0][4], 0x19);
        io.error = Some(RequestError::Protocol);
        io.calls.clear();
    });
    assert!(matches!(
        net_service_tcp_exchange(7, 123, 32768, 462, 0x19, true),
        Err(RequestError::Protocol)
    ));
    IO.with_borrow(|io| assert_eq!(io.calls.len(), 1));
}
