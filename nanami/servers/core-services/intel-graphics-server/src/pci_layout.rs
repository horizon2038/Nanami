//! Read the inherited Gen9 BAR layout without sizing writes to a live GPU.
//! Gen9 GTTMMADR is fixed at 16 MiB; MSAC[4:0] describes GMADR's size.
use nanami_client::pci;
use nanami_runtime::{RequestError, Word};

const DECODE: u32 = 1 << 1;
const BUS_MASTER: u32 = 1 << 2;
const MMIO_LENGTH: Word = 16 << 20;
const PCI_LIMIT: Word = 1usize << 39;

fn memory_command(command: u32) -> Result<u32, RequestError> {
    if command >= u32::from(u16::MAX) || command & DECODE == 0 {
        return Err(RequestError::Unsupported);
    }
    Ok(command)
}

/// Keep any firmware interrupt and power-management settings. Enabling
/// bus mastering can resume a firmware engine, so only do it after GT
/// retirement. A pre-existing grant does not require a PCI write.
pub fn ensure_bus_master(
    port: Word,
    address: pci::Address,
    gt_retired: bool,
) -> Result<(), RequestError> {
    let read = || memory_command(pci::read(port, address, 4, 2)?);
    let command = read()?;
    if command & BUS_MASTER != 0 {
        return Ok(());
    }
    if !gt_retired {
        return Err(RequestError::Unsupported);
    }
    let enabled = command | BUS_MASTER;
    pci::write(port, address, 4, 2, enabled)?;
    if read()? != enabled {
        return Err(RequestError::Transport);
    }
    Ok(())
}

pub struct Layout {
    pub registers: Word,
    pub aperture: Word,
    pub aperture_bytes: Word,
}

pub fn read(
    mut config: impl FnMut(Word, Word) -> Result<u32, RequestError>,
) -> Result<Layout, RequestError> {
    memory_command(config(4, 2)?)?;
    let registers = bar(&mut config, 0x10)?;
    let aperture = bar(&mut config, 0x18)?;
    let size = config(0x62, 1)? as Word & 0x1f;
    if !matches!(size, 0 | 1 | 3 | 7 | 15 | 31) {
        return Err(RequestError::Unsupported);
    }
    let aperture_bytes = (size + 1) * 128 * 1024 * 1024;
    if registers & (MMIO_LENGTH - 1) != 0
        || aperture & (aperture_bytes - 1) != 0
        || registers > PCI_LIMIT - MMIO_LENGTH
        || aperture > PCI_LIMIT - aperture_bytes
        || (registers < aperture + aperture_bytes && aperture < registers + MMIO_LENGTH)
    {
        return Err(RequestError::Unsupported);
    }
    Ok(Layout {
        registers,
        aperture,
        aperture_bytes,
    })
}

fn bar(
    config: &mut impl FnMut(Word, Word) -> Result<u32, RequestError>,
    offset: Word,
) -> Result<Word, RequestError> {
    let low = config(offset, 4)?;
    if low & 7 != 4 {
        return Err(RequestError::Unsupported); // Gen9 uses 64-bit memory BARs, not I/O.
    }
    let high = config(offset + 4, 4)?;
    let base = (low as Word & !15) | ((high as Word) << 32);
    if base == 0 {
        return Err(RequestError::Unsupported);
    }
    Ok(base)
}
