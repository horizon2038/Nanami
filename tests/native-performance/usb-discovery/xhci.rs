use super::{input::Input, RequestError};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Disk {
    pub slot: u8,
    pub lun: u8,
}

#[derive(Default)]
pub struct Controller {
    pub(super) disks: Vec<Disk>,
    pub(super) changed: bool,
    pub failed: bool,
    pub large: bool,
    pub view: Vec<u8>,
    pub fail_view: bool,
    pub direct_writeback: bool,
    pub write_view: Vec<u8>,
    pub dma_writes: Vec<(usize, usize)>,
    pub short_read: bool,
    pub maximum_read: Option<usize>,
    pub read_probes: Vec<usize>,
    pub reject_read: bool,
    pub fail_read: bool,
    pub fail_write: bool,
    pub add_during_probe: bool,
    pub remove_during_probe: bool,
    pub scans: usize,
    pub commands: usize,
    pub opcodes: Vec<u8>,
    pub write_cache: Option<bool>,
    pub mode_ten_only: bool,
    pub malformed_mode: bool,
    pub mode_error: Option<RequestError>,
    pub flush_error: Option<RequestError>,
    pub flush_sense: Option<Vec<u8>>,
    pub sense_error: bool,
    pub(super) sense: Vec<u8>,
}
impl Controller {
    pub fn attach(&mut self) {
        self.disks.push(Disk {
            slot: self.disks.len() as u8 + 1,
            lun: 0,
        });
        self.changed = true;
    }
    pub fn detach(&mut self) {
        self.disks.clear();
        self.changed = true;
    }
    pub fn take_storage_change(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
    pub fn poll(&mut self, _: &mut Input) {
        if std::mem::take(&mut self.add_during_probe) {
            self.attach();
        }
        if std::mem::take(&mut self.remove_during_probe) {
            self.detach();
        }
    }
    pub fn storage_disks(&mut self, _: &mut Input) -> Result<Vec<Disk>, RequestError> {
        self.scans += 1;
        if self.failed {
            Err(RequestError::Transport)
        } else {
            Ok(self.disks.clone())
        }
    }
    pub fn prepare_root_io(&mut self, _: Disk, _: u64) -> usize {
        if self.large {
            super::mass_storage::MAX_DATA_BYTES
        } else {
            super::mass_storage::DATA_BYTES
        }
    }
    pub fn disk_present(&self, disk: Disk) -> bool {
        !self.failed && self.disks.contains(&disk)
    }
    pub fn open_view(
        &mut self,
        _: Disk,
        pid: usize,
        bytes: usize,
        view: super::mass_storage::View,
    ) -> Result<usize, RequestError> {
        assert_eq!(pid, 3);
        if matches!(view, super::mass_storage::View::Writeback) {
            if !self.direct_writeback {
                return Err(RequestError::Unsupported);
            }
            assert!(self.large && self.write_view.is_empty());
            self.write_view.resize(bytes, 0);
            return Ok(0x5000_0000);
        }
        assert!(self.view.is_empty());
        if self.fail_view {
            return Err(RequestError::Transport);
        }
        self.view.resize(bytes, 0);
        Ok(0x4000_0000)
    }
    pub fn scsi_data(
        &mut self,
        disk: Disk,
        cdb: &[u8],
        data: super::mass_storage::Data<'_>,
        input: &mut Input,
    ) -> Result<(bool, usize), RequestError> {
        use super::mass_storage::Data;
        match data {
            Data::Receive(buf) => self.scsi(disk, cdb, buf, true, input),
            Data::Send(buf) => self.scsi(disk, cdb, &mut buf.to_vec(), false, input),
            Data::WriteView { offset, bytes } => {
                assert_eq!(cdb[0], 0x2a);
                self.dma_writes.push((offset, bytes));
                let mut buf = std::mem::take(&mut self.write_view);
                let result = self.scsi(disk, cdb, &mut buf[offset..offset + bytes], false, input);
                self.write_view = buf;
                result
            }
            Data::ReadView(bytes) => {
                assert_eq!(cdb[0], 0x28);
                let mut view = std::mem::take(&mut self.view);
                let result = self.scsi(disk, cdb, &mut view[..bytes], true, input);
                self.view = view;
                result
            }
        }
    }
    pub fn scsi(
        &mut self,
        disk: Disk,
        cdb: &[u8],
        data: &mut [u8],
        input: bool,
        _: &mut Input,
    ) -> Result<(bool, usize), RequestError> {
        assert_eq!(
            input,
            !matches!(cdb[0], super::mass_storage::SYNCHRONIZE_CACHE_10 | 0x2a)
        );
        self.commands += 1;
        self.opcodes.push(cdb[0]);
        if !self.disk_present(disk) {
            return Err(RequestError::Transport);
        }
        match cdb[0] {
            super::mass_storage::MODE_SENSE_6 | super::mass_storage::MODE_SENSE_10 => {
                if let Some(error) = self.mode_error {
                    self.failed = true;
                    return Err(error);
                }
                let ten = cdb[0] == super::mass_storage::MODE_SENSE_10;
                if self.write_cache.is_none() || (!ten && self.mode_ten_only) {
                    self.sense = fixed_sense(5, 0x20, 0);
                    return Ok((false, 0));
                }
                data.fill(0);
                if self.malformed_mode {
                    return Ok((true, 2));
                }
                let header = if ten { 8 } else { 4 };
                let bytes = header + 20;
                if ten {
                    data[..2].copy_from_slice(&((bytes - 2) as u16).to_be_bytes());
                } else {
                    data[0] = (bytes - 1) as u8;
                }
                data[header] = super::mass_storage::CACHING_PAGE;
                data[header + 1] = 18;
                data[header + 2] = u8::from(self.write_cache == Some(true)) << 2;
                return Ok((true, bytes));
            }
            super::mass_storage::REQUEST_SENSE => {
                if self.sense_error {
                    return Ok((false, 0));
                }
                let bytes = data.len().min(self.sense.len());
                data[..bytes].copy_from_slice(&self.sense[..bytes]);
                return Ok((true, bytes));
            }
            super::mass_storage::SYNCHRONIZE_CACHE_10 => {
                assert_eq!(cdb, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                assert!(data.is_empty());
                if let Some(error) = self.flush_error {
                    return Err(error);
                }
                if let Some(sense) = &self.flush_sense {
                    self.sense.clone_from(sense);
                    return Ok((false, 0));
                }
                return Ok((true, 0));
            }
            0x00 | 0x12 => data.fill(0), // Ready, direct-access block device.
            0x25 => {
                data[..4].copy_from_slice(&16383u32.to_be_bytes());
                data[4..].copy_from_slice(&512u32.to_be_bytes());
            }
            0x28 | 0x2a => {
                let lba = u32::from_be_bytes(cdb[2..6].try_into().unwrap());
                if lba >= 34 {
                    let sectors = u16::from_be_bytes(cdb[7..9].try_into().unwrap());
                    assert_eq!(sectors as usize * 512, data.len());
                    assert!(lba + u32::from(sectors) <= 16001);
                    if input {
                        self.read_probes.push(data.len());
                        if self.fail_read {
                            self.failed = true;
                            return Err(RequestError::Transport);
                        }
                        if self.reject_read || self.maximum_read.is_some_and(|max| data.len() > max)
                        {
                            self.sense = fixed_sense(5, 0x24, 0);
                            return Ok((false, 0));
                        }
                        data.fill(0xab);
                        if self.short_read {
                            return Ok((true, data.len() - 512));
                        }
                    } else if self.fail_write {
                        self.sense = fixed_sense(3, 0x0c, 0);
                        return Ok((false, 0));
                    } else {
                        assert!(data.iter().all(|&b| b == 0xab));
                    }
                    return Ok((true, data.len()));
                }
                assert!(input);
                let (header, entries) = gpt();
                data.copy_from_slice(match lba {
                    1 => &header,
                    2 => &entries,
                    _ => panic!("unexpected LBA"),
                });
            }
            _ => panic!("unexpected SCSI command"),
        }
        Ok((true, data.len()))
    }
}

pub fn fixed_sense(key: u8, asc: u8, ascq: u8) -> Vec<u8> {
    let mut data = vec![0; 18];
    data[0] = 0x70;
    data[2] = key;
    data[7] = 10;
    data[12] = asc;
    data[13] = ascq;
    data
}

fn gpt() -> ([u8; 512], [u8; 512]) {
    let mut entries = [0; 512];
    entries[..16].copy_from_slice(&nanami_gpt::NANAMI_ROOT_TYPE_GUID);
    entries[32..40].copy_from_slice(&34u64.to_le_bytes());
    entries[40..48].copy_from_slice(&16000u64.to_le_bytes());
    let mut header = [0; 512];
    header[..8].copy_from_slice(b"EFI PART");
    for (offset, value) in [(24, 1u64), (32, 16383), (40, 34), (48, 16350), (72, 2)] {
        header[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }
    for (offset, value) in [
        (8, 0x10000u32),
        (12, 92),
        (80, 4),
        (84, 128),
        (88, nanami_gpt::crc32(&entries)),
    ] {
        header[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    let crc = nanami_gpt::crc32(&header[..92]);
    header[16..20].copy_from_slice(&crc.to_le_bytes());
    (header, entries)
}
