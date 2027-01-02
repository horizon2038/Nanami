use super::*;
use crate::usb::mass_storage::Interface;

pub(super) struct BulkEndpoint {
    pub address: u8,
    packet: u16,
    pub ring: Producer,
    pub halted: bool,
}

impl BulkEndpoint {
    pub fn dci(&self) -> u8 {
        (self.address & 15) * 2 + (self.address >> 7)
    }
}

pub(super) struct Storage {
    pub interface: u8,
    pub endpoints: [BulkEndpoint; 2], // OUT, IN
    pub scratch: Dma,
    pub data: Dma,
    pub read_view: Option<Dma>,
    pub write_view: Option<Dma>,
    pub tag: u32,
    pub failed: bool,
}

impl Controller {
    pub(super) fn configure_storage(
        &self,
        device: &mut Device,
        interface: Interface,
        flags: &mut u32,
        highest: &mut u8,
    ) -> Result<(), RequestError> {
        let mut endpoints = Vec::new();
        for (index, endpoint) in [interface.output, interface.input].iter().enumerate() {
            let valid_packet = match device.speed_class {
                1 => endpoint.packet <= 64,
                3 => endpoint.packet == 512,
                4 => endpoint.packet == 1024,
                _ => false,
            };
            let dci = (endpoint.address & 15) * 2 + (endpoint.address >> 7);
            if !valid_packet || *flags & (1 << dci) != 0 {
                return Err(RequestError::Protocol);
            }
            *flags |= 1 << dci;
            *highest = (*highest).max(dci);
            let offset = BULK_BASE + index * 4096;
            let kind = if index == 0 { 2 } else { 6 };
            self.endpoint_context(
                device,
                dci as usize + 1,
                kind,
                endpoint.packet,
                0,
                device.dma.physical_at(offset),
            );
            self.set_context32(
                device,
                dci as usize + 1,
                1,
                (endpoint.packet as u32) << 16 | (endpoint.burst as u32) << 8 | kind << 3 | 3 << 1,
            );
            endpoints.push(BulkEndpoint {
                address: endpoint.address,
                packet: endpoint.packet,
                ring: unsafe {
                    Producer::new(
                        device.dma.physical_at(offset),
                        device.dma.virtual_at(offset),
                    )
                },
                halted: false,
            });
        }
        // A 64-KiB-aligned buffer cannot cross the xHCI 64-KiB TRB boundary.
        // Reserve alignment slack per slot; the controller allocation need only
        // be page-aligned. Only the selected root can grow this buffer.
        let data_bytes = crate::usb::mass_storage::DATA_BYTES;
        let data_physical = (device.dma.physical_at(BULK_BASE + 0x3000) + data_bytes as u64 - 1)
            & !(data_bytes as u64 - 1);
        let data_offset = (data_physical - device.dma.physical) as usize;
        if data_offset + data_bytes > device.dma.bytes {
            return Err(RequestError::Protocol);
        }
        device.storage = Some(Storage {
            interface: interface.number,
            endpoints: endpoints.try_into().map_err(|_| RequestError::Protocol)?,
            scratch: Dma {
                physical: device.dma.physical_at(BULK_BASE + 0x2000),
                virtual_address: device.dma.virtual_at(BULK_BASE + 0x2000),
                bytes: 4096,
            },
            data: Dma {
                physical: data_physical,
                virtual_address: device.dma.virtual_at(data_offset),
                bytes: data_bytes,
            },
            read_view: None,
            write_view: None,
            tag: 0,
            failed: false,
        });
        Ok(())
    }

    pub(super) fn reset_endpoint(
        &mut self,
        slot: u8,
        dci: u8,
        ring: &mut Producer,
        halted: bool,
        input: &mut Input,
    ) -> Result<(), RequestError> {
        let result = (|| {
            self.command(
                Trb {
                    // Halted -> Reset Endpoint; Running -> Stop Endpoint.
                    control: ((if halted { 14 } else { 15 }) << 10)
                        | (dci as u32) << 16
                        | (slot as u32) << 24,
                    ..Trb::default()
                },
                input,
            )?;
            unsafe { ring.reset() };
            self.command(
                Trb {
                    parameter: ring.physical | 1,
                    control: (16 << 10) | (dci as u32) << 16 | (slot as u32) << 24,
                    ..Trb::default()
                },
                input,
            )?;
            Ok(())
        })();
        if result.is_err() {
            self.fail(input);
        }
        result
    }

    pub(super) fn bulk(
        &mut self,
        slot: u8,
        endpoint: &mut BulkEndpoint,
        buffer: Dma,
        len: usize,
        input: &mut Input,
        phase: &'static str,
    ) -> Result<usize, RequestError> {
        if !self.running || endpoint.halted {
            return Err(RequestError::Transport);
        }
        if len > buffer.bytes {
            return Err(RequestError::InvalidArgument);
        }
        // One extra TRB covers a DMA allocation starting inside a 64-KiB region.
        const TRBS: usize = crate::usb::mass_storage::MAX_DATA_BYTES / bulk_td::BOUNDARY + 1;
        const _: () = assert!(TRBS < ring::ENTRIES - 1);
        let mut trbs = [Trb::default(); TRBS];
        let td = bulk_td::prepare(&mut trbs, buffer.physical, len, endpoint.packet as usize)
            .ok_or(RequestError::InvalidArgument)?;
        let pointer = endpoint.ring.submit(td).ok_or(RequestError::Protocol)?;
        io_trace!(
            "bulk begin slot={} ep={} trb={:#x} bytes={}",
            slot,
            endpoint.dci(),
            pointer,
            len
        );
        self.doorbell(slot, endpoint.dci());
        let context = if nanami_runtime::diagnostics::ENABLED {
            self.dma.virtual_at(
                SLOT_BASE
                    + (slot as usize - 1) * SLOT_BYTES
                    + 0x1000
                    + endpoint.dci() as usize * self.context_bytes,
            )
        } else {
            0
        };
        let target = super::wait_trace::Target {
            phase,
            slot,
            dci: endpoint.dci(),
            td: pointer,
            bytes: len,
            context,
        };
        self.wait_bulk_completion(5000, input, target, |this, input, event| {
            if event.kind() == 32 && event.slot() == slot && event.endpoint() == endpoint.dci() {
                let Some(index) = endpoint.ring.pending_index(event.parameter & !15) else {
                    this.fail(input);
                    return Err(RequestError::Protocol);
                };
                if event.code() == 6 {
                    endpoint.halted = true;
                    return Err(RequestError::Unsupported); // Caller clears the halt before reuse.
                }
                if let Some(bytes) = bulk_td::transferred(td, index, event) {
                    endpoint.ring.complete();
                    io_trace!(
                        "bulk end slot={} ep={} bytes={}",
                        slot,
                        endpoint.dci(),
                        bytes
                    );
                    return Ok(Some(bytes));
                }
                nanami_runtime::println!(
                    "[usb-server] bulk slot={} ep={} code={}",
                    slot,
                    endpoint.dci(),
                    event.code()
                );
                this.fail(input);
                return Err(RequestError::Transport);
            }
            this.dispatch(event, input);
            Ok(None)
        })
    }
}
