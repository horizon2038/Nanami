use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};
pub use nanami_uapi::pci::*;

pub fn connect(slot: Word) -> Result<Word, RequestError> {
    // Registration happens asynchronously after driver-manager spawns PCI.
    // PCI runs at boot priority 31, including on a single CPU.
    crate::registry::connect_boot_service(PCI_SERVICE, slot)?;
    Ok(nanami_runtime::ipc::process_slot_descriptor(slot))
}

pub fn enumerate(port: Word, index: Word) -> Result<Option<Device>, RequestError> {
    let (status, address, info) = call_port(port, PCI_REQUEST_ENUMERATE, index, 0, 0, 0, 2)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if address == PCI_ENUM_END {
        return Ok(None);
    }
    Device::from_words(address, info)
        .map(Some)
        .ok_or(RequestError::Protocol)
}

/// Fetch UTF-8 diagnostic text without embedding the ID database in clients.
/// Unknown IDs return an empty string; callers should still display numeric IDs.
pub fn name<'a>(
    port: Word,
    index: Word,
    field: Word,
    buffer: &'a mut [u8],
) -> Result<&'a str, RequestError> {
    if field > PCI_NAME_INTERFACE {
        return Err(RequestError::InvalidArgument);
    }
    let mut offset = 0;
    let mut expected = None;
    loop {
        let (status, total, chunk) = call_port(port, PCI_REQUEST_NAME, index, field, offset, 0, 4)?;
        if status != OS_RESPONSE_OK {
            return Err(RequestError::Status(status));
        }
        if total > buffer.len()
            || expected.is_some_and(|expected| expected != total)
            || offset > total
        {
            return Err(RequestError::Protocol);
        }
        expected = Some(total);
        let count = (total - offset).min(PCI_NAME_CHUNK_BYTES);
        buffer[offset..offset + count].copy_from_slice(&(chunk as u64).to_le_bytes()[..count]);
        offset += count;
        if offset == total {
            return core::str::from_utf8(&buffer[..total]).map_err(|_| RequestError::Protocol);
        }
    }
}

pub fn remapping(port: Word, address: Address) -> Result<Remapping, RequestError> {
    let (status, value, reserved) =
        call_port(port, PCI_REQUEST_REMAPPING, address.packed(), 0, 0, 0, 2)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if reserved != 0 {
        return Err(RequestError::Protocol);
    }
    Remapping::decode(value).ok_or(RequestError::Protocol)
}

pub fn read(port: Word, address: Address, offset: Word, width: Word) -> Result<u32, RequestError> {
    if !valid_register(address, offset, width) {
        return Err(RequestError::InvalidArgument);
    }
    let (status, value, _) = call_port(
        port,
        PCI_REQUEST_READ,
        address.packed(),
        offset,
        width,
        0,
        4,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(value as u32)
}

pub fn write(
    port: Word,
    address: Address,
    offset: Word,
    width: Word,
    value: u32,
) -> Result<(), RequestError> {
    if !valid_register(address, offset, width) {
        return Err(RequestError::InvalidArgument);
    }
    let (status, _, _) = call_port(
        port,
        PCI_REQUEST_WRITE,
        address.packed(),
        offset | (width << 16),
        value as Word,
        0,
        4,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}

/// The owner must quiesce the device before probing: address decoding is briefly
/// disabled. The complete probe/restore sequence is one server transaction.
pub fn probe_bar(port: Word, address: Address, index: Word) -> Result<Bar, RequestError> {
    let (status, physical, flags) = call_port(
        port,
        PCI_REQUEST_PROBE_BAR,
        address.packed(),
        index,
        0,
        0,
        3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    let bytes = flags & !3;
    if !bytes.is_power_of_two() || physical == 0 || physical & (bytes - 1) != 0 {
        return Err(RequestError::Protocol);
    }
    Ok(Bar {
        physical,
        bytes,
        io: flags & PCI_BAR_IO != 0,
        prefetchable: flags & PCI_BAR_PREFETCHABLE != 0,
    })
}

/// Bring an owned type-0 PCI function to D0 before probing its BARs.
/// The power state can be D3hot after firmware initialization. Preserve
/// unrelated PMCSR bits and never acknowledge PME status (write-one-clear).
pub fn power_up(
    port: Word, address: Address, delay_ms: impl FnOnce(Word) -> Result<(), RequestError>,
) -> Result<(), RequestError> {
    if read(port, address, 6, 2)? & (1 << 4) == 0 {
        return Ok(());
    }
    let mut cap = read(port, address, 0x34, 1)? as u8 & !3;
    let mut seen = 0u64;
    let mut pmcsr = None;
    while cap != 0 {
        let bit = 1u64 << (cap / 4);
        if cap < 0x40 || seen & bit != 0 {
            return Err(RequestError::Protocol);
        }
        seen |= bit;
        let header = read(port, address, cap as Word, 4)?;
        if header as u8 == 1 {
            if cap > 0xf8 || pmcsr.is_some() {
                return Err(RequestError::Protocol);
            }
            pmcsr = Some(cap as Word + 4);
        }
        cap = (header >> 8) as u8 & !3;
    }
    if let Some(offset) = pmcsr {
        let old = read(port, address, offset, 2)?;
        if old & 3 != 0 {
            write(port, address, offset, 2, old & !0x8003)?;
            delay_ms(10)?;
            if read(port, address, offset, 2)? & 3 != 0 {
                return Err(RequestError::Protocol);
            }
        }
    }
    Ok(())
}

/// Preserve unrelated capability controls and never write PCI status RW1C bits.
pub fn disable_message_interrupts(port: Word, address: Address) -> Result<(), RequestError> {
    prepare_message_interrupts(port, address).map(|_| ())
}

/// One conventional MSI capability on a quiesced PCI function. Only the
/// function owner may configure it, before enabling device interrupt sources.
pub struct DisabledMsi {
    port: Word,
    address: Address,
    offset: Word,
    control: u32,
}

impl DisabledMsi {
    /// Select one vector and enable delivery only after programming the entire
    /// message. On a failed transaction the caller must keep the source masked.
    pub fn enable_single(self, destination: u32, data: u16) -> Result<(), RequestError> {
        let Self { port, address, offset, control } = self;
        let wide = control & (1 << 7) != 0;
        let masked = control & (1 << 8) != 0;
        let payload = offset + if wide { 12 } else { 8 };
        if destination & 3 != 0 || payload + if masked { 12 } else { 4 } > 256 {
            return Err(RequestError::InvalidArgument);
        }
        let command = read(port, address, 4, 2)?;
        write(port, address, 4, 2, command | (1 << 10))?;
        write(port, address, offset + 4, 4, destination)?;
        if wide {
            write(port, address, offset + 8, 4, 0)?;
        }
        write(port, address, payload, 2, data as u32)?;
        if masked {
            let mask = read(port, address, payload + 4, 4)?;
            write(port, address, payload + 4, 4, mask & !1)?;
        }
        // Multiple Message Enable = 0, MSI Enable = 1.
        write(port, address, offset + 2, 2, (control & !0x70) | 1)?;
        if read(port, address, offset + 2, 2)? & 0x71 != 1 {
            return Err(RequestError::Protocol);
        }
        Ok(())
    }
}

/// Disable MSI and MSI-X in the same walk, including when the caller needs
/// the INTx fallback. Never return a partially scanned capability list.
pub fn prepare_message_interrupts(
    port: Word, address: Address,
) -> Result<Option<DisabledMsi>, RequestError> {
    prepare_message_routes(port, address).map(|(msi, _)| msi)
}

/// Quiesce both message mechanisms in one walk. The second value is the
/// offset of a disabled, function-masked MSI-X capability, when present.
/// The device owner must validate its table and pending bits against its BARs.
pub fn prepare_message_routes(
    port: Word, address: Address,
) -> Result<(Option<DisabledMsi>, Option<Word>), RequestError> {
    scan_message_interrupts(port, address, true)
}

/// Probe an inactive, MSI-only function without changing configuration.
/// Refuse an enabled route or an MSI-X capability owned by someone else.
pub fn inactive_msi(port: Word, address: Address) -> Result<Option<DisabledMsi>, RequestError> {
    scan_message_interrupts(port, address, false).map(|(msi, _)| msi)
}

fn scan_message_interrupts(
    port: Word, address: Address, quiesce: bool,
) -> Result<(Option<DisabledMsi>, Option<Word>), RequestError> {
    if read(port, address, 6, 2)? & (1 << 4) == 0 {
        return Ok((None, None));
    }
    let mut msi = None;
    let mut msix = None;
    let mut cap = read(port, address, 0x34, 1)? as Word & !3;
    let mut seen = [false; 64];
    for _ in 0..48 {
        if cap == 0 {
            return Ok((msi, msix));
        }
        if cap < 0x40 || seen[cap / 4] {
            return Err(RequestError::Protocol);
        }
        seen[cap / 4] = true;
        let value = read(port, address, cap, 4)?;
        let control = (value >> 16) as u16;
        if !quiesce && (value as u8 == 0x11
            || (value as u8 == 5 && (control & 1 != 0 || msi.is_some())))
        {
            return Err(RequestError::Unsupported);
        }
        let next = match value as u8 {
            5 => control & !1,
            0x11 => (control & !(1 << 15)) | (1 << 14),
            _ => control,
        };
        if next != control {
            write(port, address, cap + 2, 2, next as u32)?;
        }
        if value as u8 == 5 {
            if msi.is_some() {
                return Err(RequestError::Protocol);
            }
            msi = Some(DisabledMsi { port, address, offset: cap, control: next as u32 });
        } else if value as u8 == 0x11 && msix.replace(cap).is_some() {
            return Err(RequestError::Protocol);
        }
        cap = ((value >> 8) as u8 & !3) as Word;
    }
    Err(RequestError::Protocol)
}
