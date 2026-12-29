//! Production ARP/IP/TCP-send and HTTP reactor code with IPC/device I/O mocked.
#![allow(dead_code)]
extern crate alloc;
extern crate self as nanami_client;
extern crate self as nanami_runtime;

use std::cell::RefCell;
use std::collections::VecDeque;
pub use std::print;
pub use std::println;
pub mod diagnostics {
    pub fn local_stamp() -> Option<u64> {
        Some(0)
    }
}
#[path = "../../../nanami/servers/libs/nanami-runtime/src/net_profile.rs"]
pub mod net_profile;
pub type Word = usize;
pub const OS_RESPONSE_OK: Word = 0;
pub const OS_RESPONSE_INVALID_ARGUMENT: Word = 1;
pub const OS_RESPONSE_PERMISSION_DENIED: Word = 2;
pub const OS_RESPONSE_ILLEGAL_OPERATION: Word = 4;
pub const OS_RESPONSE_FATAL: Word = 5;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestError {
    Status(Word),
    InvalidArgument,
    Transport,
    Protocol,
}
pub struct NanamiError(pub Word);
impl From<RequestError> for NanamiError {
    fn from(error: RequestError) -> Self {
        Self(match error {
            RequestError::Status(s) => s,
            _ => OS_RESPONSE_FATAL,
        })
    }
}
pub type NanamiResult = Result<(), NanamiError>;
pub const PROCESS_SLOT_NOTIFICATION: Word = 21;
pub fn request_notification_port_copy(
    _: Word,
    _: Word,
    _: Word,
    _: Word,
) -> Result<(), RequestError> {
    Ok(())
}
pub mod timer {
    use super::*;
    pub const TIMER_NOTIFICATION_IDENTIFIER_BIT: Word = 1 << 63;
    pub fn timer_service_sleep_async_on_notification_milliseconds(
        _: Word,
        _: Word,
        _: Word,
    ) -> Result<(), RequestError> {
        Ok(())
    }
}
pub mod debug {
    pub fn print_char(c: char) {
        print!("{c}");
    }
}

#[derive(Default)]
struct Fake {
    shm: Word,
    send_error: Option<RequestError>,
    sent: Vec<(Word, Vec<u8>, Word)>,
    incoming: VecDeque<(Word, Vec<u8>)>,
    sleeps: Vec<Word>,
    polls: usize,
    waits: usize,
    recv_calls: usize,
    send_limit: Option<usize>,
    logs: usize,
    segment_fail_after: Option<usize>,
    segments: Vec<(u32, u8, usize)>,
    exchanges: usize,
    batches: usize,
    exchange_feature: bool,
    blocked_ids: Vec<Word>,
    closed_ids: Vec<Word>,
}
thread_local! { static FAKE: RefCell<Fake> = RefCell::new(Fake::default()); }

pub mod ipc {
    use super::*;
    pub fn process_slot_descriptor(slot: Word) -> Word {
        slot
    }
    pub fn notification_notify(_: Word) -> Result<(), RequestError> {
        Ok(())
    }
    pub fn notification_poll(_: Word) -> Result<Word, RequestError> {
        Ok(0)
    }
    #[derive(Default)]
    pub struct ServiceRequest {
        pub identifier: Word,
        pub code: Word,
        pub arg0: Word,
        pub arg1: Word,
        pub arg2: Word,
        pub arg3: Word,
    }
    pub fn notification_wait(_: Word) -> Result<Word, RequestError> {
        FAKE.with(|fake| fake.borrow_mut().waits += 1);
        Ok(1)
    }
}

pub mod net {
    use super::*;
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../nanami/servers/uapi/src/net.rs"
    ));
    pub fn net_device_control(_: Word, _: Word, _: Word, _: Word) -> Result<(), RequestError> {
        Ok(())
    }

    pub struct TcpExchange {
        pub sent: Word,
        pub send_status: Word,
        pub received: Word,
        pub connection_id: Word,
        pub local_fin: bool,
    }
    impl TcpExchange {
        pub fn send_result(&self) -> Result<Word, RequestError> {
            if self.send_status != 0 {
                return Err(RequestError::Status(self.send_status));
            }
            Ok(self.sent)
        }
    }
    pub fn net_service_control_ex(
        _: Word,
        code: Word,
        _: Word,
        _: Word,
    ) -> Result<(Word, Word, Word), RequestError> {
        assert_eq!(code, NET_SERVICE_CONTROL_GET_FEATURES);
        if !FAKE.with(|f| f.borrow().exchange_feature) {
            return Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT));
        }
        Ok((0, NET_SERVICE_FEATURE_TCP_EXCHANGE, 0))
    }
    pub fn net_service_tcp_exchange(
        port: Word,
        id: Word,
        offset: Word,
        len: Word,
        flags: Word,
        receive: bool,
    ) -> Result<TcpExchange, RequestError> {
        FAKE.with(|f| f.borrow_mut().exchanges += 1);
        let (sent, status) = if id != 0 {
            match net_service_tcp_send_on_connection(port, id, offset, len, flags) {
                Ok(n) => (n, 0),
                Err(RequestError::Status(s)) => (0, s),
                Err(e) => return Err(e),
            }
        } else {
            (0, 0)
        };
        let (received, id) = if receive {
            net_service_tcp_recv_ex(port, 0, NET_TCP_EXCHANGE_RX_OFFSET, NET_TCP_EXCHANGE_RX_MAX)?
        } else {
            (0, 0)
        };
        let local_fin =
            id != 0 && received == 0 && FAKE.with(|f| f.borrow().closed_ids.contains(&id));
        Ok(TcpExchange {
            sent,
            send_status: status,
            received,
            connection_id: id,
            local_fin,
        })
    }

    pub fn net_service_tcp_batch(
        port: Word,
        tx: Word,
        count: Word,
        rx: Word,
        slots: Word,
    ) -> Result<Word, RequestError> {
        let shm = FAKE.with(|f| {
            let mut f = f.borrow_mut();
            f.batches += 1;
            f.shm
        });
        let read = |offset, field| unsafe {
            u32::from_le(std::ptr::read_unaligned(
                ((shm + offset) as *const u32).add(field),
            )) as Word
        };
        let write = |offset, field, value: Word| unsafe {
            std::ptr::write_unaligned(
                ((shm + offset) as *mut u32).add(field),
                (value as u32).to_le(),
            );
        };
        for n in 0..count {
            let offset = tx + n * NET_TCP_BATCH_STRIDE;
            let result = net_service_tcp_send_on_connection(
                port,
                read(offset, 0),
                offset + NET_TCP_BATCH_HEADER,
                read(offset, 1),
                read(offset, 2),
            );
            let (status, sent) = match result {
                Ok(sent) => (0, sent),
                Err(RequestError::Status(status)) => (status, 0),
                Err(error) => return Err(error),
            };
            write(offset, 2, status);
            write(offset, 3, sent);
        }
        let mut count = 0;
        while count < slots {
            let offset = rx + count * NET_TCP_BATCH_STRIDE;
            let (len, id) = net_service_tcp_recv_ex(
                port,
                offset,
                offset + NET_TCP_BATCH_HEADER,
                NET_TCP_EXCHANGE_RX_MAX,
            )?;
            if id == 0 {
                break;
            }
            let local_fin = len == 0 && FAKE.with(|f| f.borrow().closed_ids.contains(&id));
            for (i, value) in [id, len, local_fin as Word, 0].iter().enumerate() {
                write(offset, i, *value);
            }
            count += 1;
        }
        Ok(count)
    }

    pub fn net_device_recv(_: Word, offset: Word, _: Word) -> Result<Word, RequestError> {
        backend::receive(offset, 1, false)
    }
    pub fn net_device_recv_batch(_: Word, offset: Word, slots: Word) -> Result<Word, RequestError> {
        backend::receive(offset, slots, true)
    }

    pub fn net_service_tcp_send_on_connection(
        _: Word,
        id: Word,
        offset: Word,
        len: Word,
        flags: Word,
    ) -> Result<Word, RequestError> {
        FAKE.with(|fake| {
            let mut fake = fake.borrow_mut();
            if fake.blocked_ids.contains(&id) {
                return Err(RequestError::Status(NET_SERVICE_RESPONSE_WOULD_BLOCK));
            }
            if let Some(error) = fake.send_error {
                return Err(error);
            }
            let accepted = fake.send_limit.unwrap_or(len).min(len);
            if accepted == len && flags & 1 != 0 {
                fake.closed_ids.push(id);
            }
            let data = if accepted == 0 {
                Vec::new()
            } else {
                unsafe {
                    std::slice::from_raw_parts((fake.shm + offset) as *const u8, accepted).to_vec()
                }
            };
            fake.sent
                .push((id, data, if accepted == len { flags } else { flags & !1 }));
            Ok(accepted)
        })
    }
    pub fn net_service_tcp_recv_ex(
        _: Word,
        _: Word,
        offset: Word,
        max: Word,
    ) -> Result<(Word, Word), RequestError> {
        net_service_tcp_recv_on_connection(0, 0, 0, offset, max)
    }
    pub fn net_service_tcp_recv_on_connection(
        _: Word,
        connection: Word,
        _: Word,
        offset: Word,
        max: Word,
    ) -> Result<(Word, Word), RequestError> {
        FAKE.with(|fake| {
            let mut fake = fake.borrow_mut();
            fake.recv_calls += 1;
            let index = if connection == 0 {
                0
            } else {
                let Some(index) = fake.incoming.iter().position(|(id, _)| *id == connection) else {
                    return Ok((0, 0));
                };
                index
            };
            let Some((id, data)) = fake.incoming.remove(index) else {
                return Ok((0, 0));
            };
            assert!(data.len() <= max);
            unsafe {
                std::ptr::copy_nonoverlapping(
                    data.as_ptr(),
                    (fake.shm + offset) as *mut u8,
                    data.len(),
                );
            }
            Ok((data.len(), id))
        })
    }
    pub fn net_service_control(
        _: Word,
        command: Word,
        _: Word,
        _: Word,
    ) -> Result<(), RequestError> {
        assert_eq!(command, NET_SERVICE_CONTROL_POLL);
        FAKE.with(|fake| fake.borrow_mut().polls += 1);
        Ok(())
    }
}

mod backend;
mod backend_connect;
mod http;
mod neighbors;
mod tcp;
const CLIENT_SESSION_MAX: usize = 4;
const UDP_PAYLOAD_MAX: usize = 1472;
#[path = "../../../nanami/servers/apps/net-server/src/app/udp_rx.rs"]
mod udp_rx;
mod udp;
mod virtio;
mod virtio_tx;
