//! BOT command sequencing and recovery. HID events continue to be dispatched
//! while synchronous block I/O waits for its command/data/status stages.
use super::*;
use crate::usb::mass_storage::{self, Data};
use bulk::Storage;

#[derive(Clone, Copy, Debug)]
pub struct Disk {
    pub slot: u8,
    pub lun: u8,
    generation: u64,
}

impl Controller {
    pub fn storage_disks(&mut self, input: &mut Input) -> Result<Vec<Disk>, RequestError> {
        if !self.running {
            return Err(RequestError::Transport);
        }
        let mut disks = Vec::new();
        for slot in 1..self.slots.len() {
            let Some(mut device) = self.borrow_device(slot as u8) else {
                continue;
            };
            let result = if let Some(storage) = &device.storage {
                let interface = storage.interface;
                match self.control(
                    slot as u8,
                    &mut device,
                    0xa1,
                    0xfe,
                    0,
                    interface as u16,
                    1,
                    input,
                ) {
                    Ok(1) => {
                        let max = unsafe { *(device.dma.virtual_at(0x3000) as *const u8) };
                        if max <= 15 {
                            Ok(Some(max))
                        } else {
                            Err(RequestError::Protocol)
                        }
                    }
                    Err(RequestError::Unsupported) => Ok(Some(0)), // GET_MAX_LUN STALL means LUN zero.
                    Ok(_) => Err(RequestError::Protocol),
                    Err(error) => Err(error),
                }
            } else {
                Ok(None)
            };
            if let Ok(Some(max)) = result {
                for lun in 0..=max {
                    disks.push(Disk {
                        slot: slot as u8,
                        lun,
                        generation: device.generation,
                    });
                }
            }
            self.return_device(slot as u8, device, input);
            result?;
        }
        Ok(disks)
    }

    pub fn disk_present(&self, disk: Disk) -> bool {
        self.running
            && self
                .slots
                .get(disk.slot as usize)
                .and_then(Option::as_ref)
                .is_some_and(|device| {
                    device.generation == disk.generation
                        && device
                            .storage
                            .as_ref()
                            .is_some_and(|storage| !storage.failed)
                        && unsafe { read(self.op, PORTSC + (device.port as usize - 1) * 16) }
                            & (1 | (1 << 17))
                            == 1
                })
    }

    /// Ordinary I/O uses private staging. A timeout cannot leave DMA
    /// accessing reusable filesystem scratch. Grow only the selected root.
    /// Older controllers and USB2 keep the single-TRB buffer.
    pub fn prepare_root_io(&mut self, disk: Disk, sectors: u64) -> usize {
        if !self.xhci_1 {
            return mass_storage::DATA_BYTES;
        }
        let Some(device) = self
            .slots
            .get_mut(disk.slot as usize)
            .and_then(Option::as_mut)
            .filter(|device| device.generation == disk.generation && device.speed_class == 4)
        else {
            return mass_storage::DATA_BYTES;
        };
        let storage = device.storage.as_mut().unwrap();
        if storage.data.bytes == mass_storage::DATA_BYTES {
            for bytes in mass_storage::root_windows(sectors) {
                if let Ok(dma) = Dma::allocate(bytes, self.address64) {
                    storage.data = dma;
                    break;
                }
            }
        }
        storage.data.bytes
    }

    /// Each direction owns distinct pages, separate from command/status,
    /// sense, probing and ordinary I/O. A timeout never recycles a mapping.
    pub fn open_view(
        &mut self,
        disk: Disk,
        pid: Word,
        bytes: Word,
        view: mass_storage::View,
    ) -> Result<Word, RequestError> {
        let storage = self
            .slots
            .get_mut(disk.slot as usize)
            .and_then(Option::as_mut)
            .filter(|device| device.generation == disk.generation)
            .and_then(|device| device.storage.as_mut())
            .ok_or(RequestError::Transport)?;
        let target = match view {
            mass_storage::View::Read => &mut storage.read_view,
            mass_storage::View::Writeback => &mut storage.write_view,
        };
        if bytes <= mass_storage::DATA_BYTES
            || bytes > storage.data.bytes
            || bytes & 4095 != 0
            || target.is_some()
        {
            return Err(RequestError::InvalidArgument);
        }
        let dma = Dma::allocate(bytes, self.address64)?;
        let peer = nanami_runtime::request_mapping_share(pid, dma.virtual_address, bytes)
            .inspect_err(|_| {
                // It was never submitted to the controller.
                let _ = nanami_runtime::request_mapping_release(dma.virtual_address, bytes);
            })?;
        *target = Some(dma);
        Ok(peer)
    }

    pub fn scsi(
        &mut self,
        disk: Disk,
        cdb: &[u8],
        data: &mut [u8],
        receive: bool,
        input: &mut Input,
    ) -> Result<(bool, usize), RequestError> {
        let payload = if receive {
            Data::Receive(data)
        } else {
            Data::Send(data)
        };
        self.scsi_data(disk, cdb, payload, input)
    }

    pub fn scsi_data(
        &mut self,
        disk: Disk,
        cdb: &[u8],
        data: Data<'_>,
        input: &mut Input,
    ) -> Result<(bool, usize), RequestError> {
        if !self.disk_present(disk) {
            return Err(RequestError::Transport);
        }
        let mut device = self
            .borrow_device(disk.slot)
            .ok_or(RequestError::Transport)?;
        // disk_present already checked that this generation has storage.
        let mut storage = device.storage.take().unwrap();
        let dma = match &data {
            Data::ReadView(_) => storage.read_view,
            Data::WriteView { offset, bytes } => storage.write_view.and_then(|dma| {
                if *bytes == 0 || offset.checked_add(*bytes)? > dma.bytes {
                    return None;
                }
                Some(Dma {
                    physical: dma.physical_at(*offset),
                    virtual_address: dma.virtual_at(*offset),
                    bytes: *bytes,
                })
            }),
            _ => Some(storage.data),
        };
        let result = if let Some(dma) = dma.filter(|dma| data.len() <= dma.bytes) {
            let result = self.bot(disk, &mut device, &mut storage, cdb, data, dma, input);
            // Also close the interrupt handshake on short transfers, failed
            // status checks and reset recovery, before releasing the slot.
            let rearmed = self.finish_completions(input);
            result.and_then(|value| rearmed.map(|()| value))
        } else {
            Err(RequestError::InvalidArgument)
        };
        if result.is_err() {
            storage.failed = true;
        }
        device.storage = Some(storage);
        self.return_device(disk.slot, device, input);
        result
    }

    fn clear_halt(
        &mut self,
        slot: u8,
        device: &mut Device,
        endpoint: &mut bulk::BulkEndpoint,
        input: &mut Input,
    ) -> Result<(), RequestError> {
        // USB endpoint toggle state and xHCI endpoint dequeue are independent.
        self.control(slot, device, 2, 1, 0, endpoint.address as u16, 0, input)?;
        self.reset_endpoint(
            slot,
            endpoint.dci(),
            &mut endpoint.ring,
            endpoint.halted,
            input,
        )?;
        endpoint.halted = false;
        Ok(())
    }

    fn bot(
        &mut self,
        disk: Disk,
        device: &mut Device,
        storage: &mut Storage,
        cdb: &[u8],
        data: Data<'_>,
        dma: Dma,
        input: &mut Input,
    ) -> Result<(bool, usize), RequestError> {
        let receive = !data.outgoing();
        storage.tag = storage.tag.wrapping_add(1);
        let cbw = mass_storage::cbw(storage.tag, disk.lun, cdb, data.len(), receive)
            .map_err(|_| RequestError::InvalidArgument)?;
        let result = (|| {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    cbw.as_ptr(),
                    storage.scratch.virtual_address as *mut u8,
                    cbw.len(),
                )
            };
            if self.bulk(
                disk.slot,
                &mut storage.endpoints[0],
                storage.scratch,
                cbw.len(),
                input,
                "cbw",
            )? != cbw.len()
            {
                return Err(RequestError::Protocol);
            }
            let mut transferred = 0;
            if data.len() != 0 {
                if let Data::Send(data) = &data {
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            data.as_ptr(),
                            dma.virtual_address as *mut u8,
                            data.len(),
                        )
                    };
                }
                let endpoint = &mut storage.endpoints[receive as usize];
                transferred = match self.bulk(disk.slot, endpoint, dma, data.len(), input, "data") {
                    Ok(bytes) => bytes,
                    Err(RequestError::Unsupported) => {
                        self.clear_halt(disk.slot, device, endpoint, input)?;
                        0 // Fetch CSW; the failed SCSI command can then request sense.
                    }
                    Err(error) => return Err(error),
                };
                if receive {
                    // Reusing Bulk IN immediately can publish the CSW TRB
                    // while an emulated HC is still in the data completion
                    // callback. Serialize with the HC before changing Cycle:
                    // the HC can fetch the next TRB even before its doorbell.
                    unsafe { read(self.op, USBSTS) };
                }
            }
            let csw_len = match self.bulk(
                disk.slot,
                &mut storage.endpoints[1],
                storage.scratch,
                13,
                input,
                "csw",
            ) {
                Err(RequestError::Unsupported) => {
                    self.clear_halt(disk.slot, device, &mut storage.endpoints[1], input)?;
                    self.bulk(
                        disk.slot,
                        &mut storage.endpoints[1],
                        storage.scratch,
                        13,
                        input,
                        "csw-retry",
                    )?
                }
                other => other?,
            };
            let csw = unsafe {
                core::slice::from_raw_parts(storage.scratch.virtual_address as *const u8, csw_len)
            };
            let (passed, processed) = mass_storage::csw(csw, storage.tag, data.len(), transferred)
                .map_err(|_| RequestError::Protocol)?;
            if let Data::Receive(data) = data {
                if passed && processed != 0 {
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            dma.virtual_address as *const u8,
                            data.as_mut_ptr(),
                            processed,
                        )
                    };
                }
            }
            Ok((passed, processed))
        })();
        if result.is_err() && self.running {
            // BOT reset recovery: class reset, clear IN, clear OUT. Do not retry
            // the command: a failed write may already have reached the medium.
            let recovered = self
                .control(
                    disk.slot,
                    device,
                    0x21,
                    0xff,
                    0,
                    storage.interface as u16,
                    0,
                    input,
                )
                .and_then(|_| self.clear_halt(disk.slot, device, &mut storage.endpoints[1], input))
                .and_then(|_| self.clear_halt(disk.slot, device, &mut storage.endpoints[0], input));
            if recovered.is_err() {
                self.fail(input);
            }
        }
        result
    }
}
