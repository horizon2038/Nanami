//! One bulk transfer descriptor, possibly spanning several Normal TRBs.
use super::ring::{Trb, CHAIN, IOC};

pub(super) const BOUNDARY: usize = 1 << 16;

pub(super) fn prepare(
    trbs: &mut [Trb],
    physical: u64,
    bytes: usize,
    packet: usize,
) -> Option<&[Trb]> {
    if bytes == 0 || packet == 0 {
        return None;
    }
    physical.checked_add((bytes - 1) as u64)?;
    let mut done = 0;
    for (index, trb) in trbs.iter_mut().enumerate() {
        let address = physical + done as u64;
        let chunk = (BOUNDARY - (address as usize & (BOUNDARY - 1))).min(bytes - done);
        done += chunk;
        // xHCI 1.x 4.11.2.4: number of packets left, including any
        // partial packet at the split. Only the last TRB requests IOC.
        let (remaining, flags) = if done == bytes {
            (0, IOC)
        } else {
            ((bytes.div_ceil(packet) - done / packet).min(31), CHAIN)
        };
        *trb = Trb {
            parameter: address,
            status: chunk as u32 | (remaining as u32) << 17,
            control: (1 << 10) | flags | (1 << 2), // Normal, ISP
        };
        if done == bytes {
            return Some(&trbs[..=index]);
        }
    }
    None
}

/// The event points to the TRB that completed, which can be in the middle
/// of the TD for a short packet. Residual bytes belong to that TRB alone.
pub(super) fn transferred(trbs: &[Trb], index: usize, event: Trb) -> Option<usize> {
    let trb = trbs.get(index)?;
    let residual = (event.status & 0xffffff) as usize;
    let chunk = (trb.status & 0x1ffff) as usize;
    match event.code() {
        1 if index + 1 == trbs.len() && residual == 0 => {}
        13 if residual <= chunk => {}
        _ => return None,
    }
    Some((trb.parameter - trbs[0].parameter) as usize + chunk - residual)
}
