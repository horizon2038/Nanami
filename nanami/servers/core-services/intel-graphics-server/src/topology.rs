//! Gen9 GT (SKL/KBL/CFL) fuse discovery while GT and render forcewake
//! are held. Gen9 LP and Gen8 have different layouts.
use crate::gen9::Registers;
use nanami_runtime::{RequestError, Word};

const FUSE2: Word = 0x9120;
const EU_DISABLE: Word = 0x9134;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Topology {
    pub slices: u8,
    pub subslices: u8,
    pub eu_masks: [[u8; 4]; 3],
}

impl Topology {
    pub fn read(regs: &impl Registers) -> Result<Self, RequestError> {
        let fuses = regs.read(FUSE2);
        let slices = ((fuses >> 25) & 7) as u8;
        let subslices = ((!fuses >> 20) & 15) as u8;
        if slices == 0 || subslices == 0 {
            return Err(RequestError::Unsupported);
        }
        let mut eu_masks = [[0; 4]; 3];
        for (slice, masks) in eu_masks.iter_mut().enumerate() {
            if slices & (1 << slice) == 0 {
                continue;
            }
            let enabled = (!regs.read(EU_DISABLE + slice * 4)).to_le_bytes();
            for (subslice, mask) in masks.iter_mut().enumerate() {
                if subslices & (1 << subslice) != 0 {
                    *mask = enabled[subslice];
                    if *mask == 0 {
                        return Err(RequestError::Protocol);
                    }
                }
            }
        }
        Ok(Self {
            slices,
            subslices,
            eu_masks,
        })
    }

    pub fn eu_count(&self) -> u32 {
        self.eu_masks
            .iter()
            .flatten()
            .map(|mask| mask.count_ones())
            .sum()
    }
}
