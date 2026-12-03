//! Existing net-device SHM/batch protocol, bound to one owning network server.
use crate::{registers::*, ring::Rings, ServiceRequest, CLIENT_NOTIFICATION};
use core::ptr;
use nanami_client::net::*;
use nanami_runtime::{RequestError, Word};

pub struct Service {
    physical: u64,
    mac: [u8; 6],
    owner: Word,
    shared: Word,
    bytes: Word,
    notification: Word,
    enabled: bool,
    packet_mode: bool,
}

impl Service {
    pub fn authorized(&self, caller: Word) -> bool {
        caller != 0 && self.owner == caller
    }

    pub fn select(&mut self, physical: u64, mac: [u8; 6]) {
        self.physical = physical;
        self.mac = mac;
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn new(physical: u64, mac: [u8; 6]) -> Self {
        Self {
            physical,
            mac,
            owner: 0,
            shared: 0,
            bytes: 0,
            notification: 0,
            enabled: true,
            packet_mode: false,
        }
    }

    fn packet_rings(&self) -> Result<(packet_ring::Ring, packet_ring::Ring), RequestError> {
        unsafe {
            Ok((
                packet_ring::Ring::at(self.shared + packet_ring::TX_OFFSET)?,
                packet_ring::Ring::at(self.shared + packet_ring::RX_OFFSET)?,
            ))
        }
    }
    pub fn discard_packets(&self) -> Result<(), RequestError> {
        if self.packet_mode {
            unsafe {
                self.packet_rings()?.0.discard()?;
            }
        }
        Ok(())
    }
    /// Bounded asynchronous service: no reply IPC on the packet data path.
    /// Returns whether queued software TX still needs a DMA-progress retry.
    pub fn pump_packets(
        &self,
        regs: &mut impl Registers,
        rings: &mut Rings,
    ) -> Result<bool, RequestError> {
        if !self.packet_mode || !self.enabled {
            return Ok(false);
        }
        let (tx, rx) = self.packet_rings()?;
        let mut tx_progress = false;
        let mut budget = packet_ring::CAPACITY;
        while budget != 0 {
            let span = unsafe { tx.readable()? };
            let count = span.count().min(budget);
            if count == 0 {
                break;
            }
            let mut lengths = [0; packet_ring::CAPACITY];
            for (i, len) in lengths.iter_mut().take(count).enumerate() {
                *len = unsafe { packet_ring::Ring::length(span, i)? };
            }
            let (sent, status) = nanami_runtime::net_profile::measure(
                nanami_runtime::net_profile::Stage::NicTx,
                || unsafe {
                    rings.send_batch(
                        regs,
                        self.physical,
                        span.address(),
                        &lengths[..count],
                        packet_ring::STRIDE,
                    )
                },
            );
            unsafe {
                tx.consume(span, sent)?;
            }
            tx_progress |= sent != 0;
            budget -= sent;
            if status == NET_DEVICE_RESPONSE_WOULD_BLOCK {
                break;
            }
            if status != 0 {
                return Err(RequestError::Status(status));
            }
        }
        budget = packet_ring::CAPACITY;
        while budget != 0 {
            let span = unsafe { rx.writable()? };
            let slots = span.count().min(budget);
            if slots == 0 {
                break;
            }
            let count = nanami_runtime::net_profile::measure(
                nanami_runtime::net_profile::Stage::NicRx,
                || unsafe { rings.receive_batch(regs, span.address(), slots, packet_ring::STRIDE) },
            );
            unsafe {
                rx.produce(span, count)?;
            }
            budget -= count;
            if count < slots {
                break;
            }
        }
        // Includes an undrained suffix after the network server's last budget.
        // A notification may coalesce, but never relies on a full/empty guess.
        if self.notification != 0 && (tx_progress || unsafe { rx.readable()?.count() } != 0) {
            nanami_runtime::ipc::notification_notify(self.notification)?;
        }
        Ok(unsafe { tx.readable()?.count() } != 0)
    }

    fn range(&self, offset: usize, bytes: usize) -> Result<usize, RequestError> {
        if self.shared == 0 || offset.checked_add(bytes).is_none_or(|end| end > self.bytes) {
            return Err(RequestError::InvalidArgument);
        }
        self.shared
            .checked_add(offset)
            .ok_or(RequestError::InvalidArgument)
    }

    pub fn notify_rx(&self, rings: &Rings) {
        if !self.packet_mode && self.enabled && self.notification != 0 && rings.pending() {
            let _ = nanami_runtime::ipc::notification_notify(self.notification);
        }
    }

    pub fn request(
        &mut self,
        request: ServiceRequest,
        regs: &mut impl Registers,
        rings: &mut Rings,
    ) -> (Word, Word, Word) {
        // GET_MAC/features are read-only. All state and DMA operations belong
        // to the first nonzero client attaching a shared memory mapping.
        if request.identifier == 0 || (self.owner != 0 && request.identifier != self.owner) {
            return (nanami_runtime::OS_RESPONSE_PERMISSION_DENIED, 0, 0);
        }
        let result = self.handle(request, regs, rings);
        match result {
            Ok((a, b)) => (nanami_runtime::OS_RESPONSE_OK, a, b),
            Err(RequestError::InvalidArgument) => {
                (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0)
            }
            Err(RequestError::Status(s)) => (s, 0, 0),
            Err(_) => (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0),
        }
    }

    fn handle(
        &mut self,
        request: ServiceRequest,
        regs: &mut impl Registers,
        rings: &mut Rings,
    ) -> Result<(Word, Word), RequestError> {
        if self.packet_mode && request.code != NET_DEVICE_REQUEST_CONTROL {
            return Err(RequestError::Unsupported);
        }
        match request.code {
            NET_DEVICE_REQUEST_SEND => {
                if !self.enabled {
                    return Err(RequestError::Unsupported);
                }
                let source = self.range(request.arg0, request.arg1)?;
                let bytes = unsafe { rings.send(regs, self.physical, source, request.arg1)? };
                Ok((bytes, 0))
            }
            NET_DEVICE_REQUEST_SEND_BATCH => {
                if !self.enabled || !(1..=NET_DEVICE_TX_BATCH_MAX).contains(&request.arg1) {
                    return Err(RequestError::InvalidArgument);
                }
                let base = self.range(request.arg0, request.arg1 * NET_DEVICE_TX_SLOT_STRIDE)?;
                // Snapshot metadata before DMA side effects; never reread a
                // caller-mutable length after validating the batch.
                let mut lengths = [0; NET_DEVICE_TX_BATCH_MAX];
                for (i, length) in lengths.iter_mut().take(request.arg1).enumerate() {
                    *length = unsafe {
                        u32::from_le(ptr::read_unaligned(
                            (base + i * NET_DEVICE_TX_SLOT_STRIDE) as *const u32,
                        )) as usize
                    };
                    if !(14..=NET_DEVICE_RX_FRAME_MAX).contains(length) {
                        return Err(RequestError::InvalidArgument);
                    }
                }
                Ok(unsafe {
                    rings.send_batch(
                        regs,
                        self.physical,
                        base,
                        &lengths[..request.arg1],
                        NET_DEVICE_TX_SLOT_STRIDE,
                    )
                })
            }
            NET_DEVICE_REQUEST_RECV => {
                if !self.enabled || request.arg1 == 0 {
                    return Err(RequestError::InvalidArgument);
                }
                let bytes = request.arg1.min(NET_DEVICE_RX_FRAME_MAX);
                let destination = self.range(request.arg0, bytes)?;
                Ok((unsafe { rings.receive(regs, destination, bytes) }, 0))
            }
            NET_DEVICE_REQUEST_RECV_BATCH => {
                if !self.enabled || !(1..=NET_DEVICE_RX_BATCH_MAX).contains(&request.arg1) {
                    return Err(RequestError::InvalidArgument);
                }
                let destination =
                    self.range(request.arg0, request.arg1 * NET_DEVICE_RX_SLOT_STRIDE)?;
                Ok((
                    unsafe {
                        rings.receive_batch(
                            regs,
                            destination,
                            request.arg1,
                            NET_DEVICE_RX_SLOT_STRIDE,
                        )
                    },
                    0,
                ))
            }
            NET_DEVICE_REQUEST_CONTROL => match request.arg0 {
                NET_DEVICE_CONTROL_ENABLE_PACKET_RINGS => {
                    if self.owner == 0
                        || self.notification == 0
                        || self.bytes < packet_ring::SHM_BYTES
                        || request.arg1 != packet_ring::VERSION
                        || request.arg2 != 0
                    {
                        return Err(RequestError::InvalidArgument);
                    }
                    if !self.packet_mode {
                        let (tx, rx) = self.packet_rings()?;
                        unsafe {
                            tx.initialize();
                            rx.initialize();
                        }
                        self.packet_mode = true;
                    }
                    Ok((packet_ring::VERSION, packet_ring::CAPACITY))
                }
                NET_DEVICE_CONTROL_PURGE_PACKET_RINGS => {
                    if !self.packet_mode {
                        return Err(RequestError::Unsupported);
                    }
                    self.discard_packets()?;
                    Ok((0, 0))
                }
                NET_DEVICE_CONTROL_REPORT_STATUS => {
                    if self.owner == 0 {
                        return Err(RequestError::InvalidArgument);
                    }
                    Ok(rings.report_status(regs))
                }
                NET_DEVICE_CONTROL_GET_FEATURES => Ok((
                    NET_DEVICE_FEATURE_RECV_BATCH
                        | NET_DEVICE_FEATURE_SEND_BATCH
                        | NET_DEVICE_FEATURE_PACKET_RINGS,
                    0,
                )),
                NET_DEVICE_CONTROL_GET_MAC => {
                    let mut value = 0;
                    for (index, byte) in self.mac.iter().enumerate() {
                        value |= (*byte as Word) << (index * 8);
                    }
                    Ok((value, 0))
                }
                NET_DEVICE_CONTROL_ATTACH_SHARED_MEMORY => {
                    if self.packet_mode
                        || request.arg1 == 0
                        || request.arg2 == 0
                        || request.arg1.checked_add(request.arg2).is_none()
                    {
                        return Err(RequestError::InvalidArgument);
                    }
                    self.owner = request.identifier;
                    self.shared = request.arg1;
                    self.bytes = request.arg2;
                    Ok((0, 0))
                }
                NET_DEVICE_CONTROL_ATTACH_RX_NOTIFICATION => {
                    if self.owner == 0 {
                        return Err(RequestError::InvalidArgument);
                    }
                    if self.notification != 0 {
                        return Ok((1, 0));
                    }
                    let slot = if request.arg1 == 0 {
                        nanami_runtime::PROCESS_SLOT_NOTIFICATION
                    } else {
                        request.arg1
                    };
                    nanami_runtime::request_notification_port_copy(
                        request.identifier,
                        slot,
                        CLIENT_NOTIFICATION,
                        NET_NOTIFICATION_RX,
                    )?;
                    self.notification =
                        nanami_runtime::ipc::process_slot_descriptor(CLIENT_NOTIFICATION);
                    self.notify_rx(rings);
                    // True means asynchronous RX wakeups, including timer fallback.
                    Ok((1, 0))
                }
                NET_DEVICE_CONTROL_LINK_UP | NET_DEVICE_CONTROL_LINK_DOWN => {
                    if self.owner == 0 {
                        return Err(RequestError::InvalidArgument);
                    }
                    if request.arg0 == NET_DEVICE_CONTROL_LINK_DOWN {
                        self.discard_packets()?;
                    }
                    self.enabled = request.arg0 == NET_DEVICE_CONTROL_LINK_UP;
                    regs.write(RCTL, if self.enabled { RX_CONTROL } else { 0 });
                    regs.write(TCTL, if self.enabled { TX_CONTROL } else { 0 });
                    regs.flush();
                    Ok((0, 0))
                }
                _ => Err(RequestError::Unsupported),
            },
            _ => Err(RequestError::Unsupported),
        }
    }
}
