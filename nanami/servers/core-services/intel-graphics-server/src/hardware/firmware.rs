//! Evidence needed to keep using the firmware framebuffer through a GT
//! reset. None of these operations programs a plane, pipe, PLL or link.
use crate::{gen9::Registers, handoff, topology::Platform};
use nanami_runtime::{RequestError, Word};

const ENABLED: u32 = 1 << 31;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Survey {
    /// All frame counters seen running, including pipes with no primary.
    pub pipes: u8,
    /// A fully populated GGTT can be reused outside the CPU aperture
    /// only if every primary plane fits and there are no other readers.
    pub aperture_only: bool,
}

pub(crate) fn survey(
    regs: &impl Registers,
    platform: Platform,
    aperture_bytes: Word,
    settle: impl FnOnce() -> Result<(), RequestError>,
) -> Result<Survey, RequestError> {
    let before = handoff::frames(regs);
    settle()?;
    let after = handoff::frames(regs);
    let mut pipes = 0;
    let mut aperture_only = regs.read(0x43208) & ENABLED == 0
        && regs.read(0x64800) & ENABLED == 0;
    for pipe in 0..3 {
        let step = pipe * 0x1000;
        let primary = regs.read(0x70180 + step);
        let overlay = regs.read(0x70280 + step) & ENABLED != 0
            || (matches!(platform, Platform::Gen9(_)) && regs.read(0x70380 + step) & ENABLED != 0);
        if before[pipe] != after[pipe] && after[pipe] != u32::MAX {
            pipes |= 1 << pipe;
        } else if overlay || primary & ENABLED != 0 || regs.read(0x70080 + step) & 0x3f != 0 {
            // A frozen or inaccessible display cannot prove liveness across reset.
            return Err(RequestError::Unsupported);
        }
        aperture_only &= !overlay;
        if primary & ENABLED != 0 {
            aperture_only &= in_aperture(regs, platform, step, primary, aperture_bytes);
        }
    }
    Ok(Survey { pipes, aperture_only })
}

fn in_aperture(regs: &impl Registers, platform: Platform, step: Word, control: u32, limit: Word) -> bool {
    let surface = regs.read(0x7019c + step);
    if surface & 0xfff != 0 || regs.read(0x701ac + step) & !0xfff != surface
        || regs.read(0x701a4 + step) != 0 {
        return false;
    }
    let stride = regs.read(0x70188 + step) as Word;
    // Scaling is immaterial here. Bound the bytes read from the source.
    let (width, height, stride) = match platform {
        Platform::Broadwell => {
            if !matches!((control >> 26) & 15, 6 | 7 | 14 | 15)
                || control & ((1 << 25) | (1 << 15) | (1 << 10) | (1 << 9)) != 0 {
                return false;
            }
            let source = regs.read(0x6001c + step) as Word;
            ((source >> 16) + 1, (source & 0xffff) + 1, stride)
        }
        Platform::Gen9(_) => {
            if (control >> 24) & 15 != 4 || control & ((1 << 15) | (7 << 10) | (1 << 9) | 3) != 0 {
                return false;
            }
            let size = regs.read(0x70190 + step) as Word;
            ((size & 0xffff) + 1, (size >> 16) + 1, (stride & 0xfff) * 64)
        }
    };
    stride >= width * 4 && stride & 63 == 0
        && stride.checked_mul(height)
            .and_then(|bytes| (surface as Word).checked_add(bytes))
            .is_some_and(|end| end <= limit)
}
