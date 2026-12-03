//! Optional packet-ring transport. Legacy providers keep synchronous IPC.
use core::ptr;
use nanami_client::net::{
    packet_ring::{self, Ring},
    *,
};
use nanami_runtime::{RequestError, Word};

#[derive(Clone, Copy)]
pub struct Backend {
    pub tx: Ring,
    pub rx: Ring,
    notification: Word,
}
impl Backend {
    pub fn connect(port: Word, pid: Word, shared: Word) -> Result<Self, RequestError> {
        // 24 is the persistent settings VFS connection; client RX aliases
        // start at 32. Keep the reverse NIC doorbell in its own capability.
        const SLOT: Word = 25;
        nanami_runtime::request_notification_port_copy(
            pid,
            nanami_runtime::PROCESS_SLOT_NOTIFICATION,
            SLOT,
            NET_NOTIFICATION_TX,
        )?;
        let (status, version, capacity) = net_device_control_ex(
            port,
            NET_DEVICE_CONTROL_ENABLE_PACKET_RINGS,
            packet_ring::VERSION,
            0,
        )?;
        if status != 0 {
            return Err(RequestError::Status(status));
        }
        if version != packet_ring::VERSION || capacity != packet_ring::CAPACITY {
            return Err(RequestError::Protocol);
        }
        Ok(Self {
            tx: unsafe { Ring::at(shared + packet_ring::TX_OFFSET)? },
            rx: unsafe { Ring::at(shared + packet_ring::RX_OFFSET)? },
            notification: nanami_runtime::ipc::process_slot_descriptor(SLOT),
        })
    }
    pub fn wake(self) -> Result<(), RequestError> {
        nanami_runtime::ipc::notification_notify(self.notification)
    }
    /// Source records have already been validated by the local TX queue.
    pub unsafe fn send(self, source: Word, lengths: &[usize]) -> Result<usize, RequestError> {
        let mut sent = 0;
        while sent < lengths.len() {
            let span = self.tx.writable()?;
            let count = span.count().min(lengths.len() - sent);
            if count == 0 {
                break;
            }
            for i in 0..count {
                let n = lengths[sent + i];
                if !(14..=NET_DEVICE_RX_FRAME_MAX).contains(&n) {
                    return Err(RequestError::InvalidArgument);
                }
                let out = (span.address() + i * packet_ring::STRIDE) as *mut u8;
                ptr::write_unaligned(out.cast::<u32>(), (n as u32).to_le());
                ptr::copy_nonoverlapping(
                    (source + (sent + i) * NET_DEVICE_TX_SLOT_STRIDE + 4) as *const u8,
                    out.add(4),
                    n,
                );
            }
            self.tx.produce(span, count)?;
            sent += count;
        }
        // Also wake a full producer ring: the consumer may have stopped at a
        // full DMA ring, and needs another progress opportunity to drain it.
        self.wake().map_err(|_| RequestError::Protocol)?;
        Ok(sent)
    }
}
