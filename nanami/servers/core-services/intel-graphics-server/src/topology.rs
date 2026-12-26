//! GT fuses read while GT and render forcewake are held. The private
//! topology packet uses the drm_i915_query_topology_info byte layout
//! consumed by Mesa. This is not an ioctl on the public render node.
use crate::gen9::Registers;
use nanami_runtime::{RequestError, Word};
use nanami_uapi::intel_graphics::{generation, Generation};

const FUSE2: Word = 0x9120;
const EU_DISABLE: Word = 0x9134;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Broadwell,
    Gen9(Generation),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub device: u16,
    pub revision: u8,
    pub platform: Platform,
}

impl Identity {
    // Recheck both PCI dwords before mapping the inherited BARs. PCI
    // enumeration does not include the revision in its packed reply.
    pub fn read(
        vendor: u16,
        device: u16,
        class: u32,
        mut config: impl FnMut(Word) -> Result<u32, RequestError>,
    ) -> Result<Self, RequestError> {
        let id = config(0)?;
        let class_rev = config(8)?;
        if id != u32::from(vendor) | (u32::from(device) << 16) || class_rev >> 8 != class {
            return Err(RequestError::Protocol);
        }
        if vendor != 0x8086 || !matches!(class >> 8, 0x0300 | 0x0302 | 0x0380) {
            return Err(RequestError::Unsupported);
        }
        // Broadwell has three GT bins and six PCI variants in each.
        // Detection alone never opts a chip into Gen9 display takeover.
        let platform = if matches!(device >> 4, 0x160..=0x162)
            && matches!(device & 15, 2 | 6 | 10 | 11 | 13 | 14)
        {
            Platform::Broadwell
        } else {
            Platform::Gen9(generation(vendor, device, class).ok_or(RequestError::Unsupported)?)
        };
        Ok(Self {
            device,
            revision: class_rev as u8,
            platform,
        })
    }
}

const HEADER: usize = 16;
const SLICES: usize = 3;
const EU_OFFSET: usize = 1 + SLICES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Topology {
    packet: [u8; HEADER + EU_OFFSET + SLICES * 4],
}

impl Topology {
    pub fn read(regs: &impl Registers, platform: Platform) -> Result<Self, RequestError> {
        let fuses = regs.read(FUSE2);
        let slices = ((fuses >> 25) & 7) as u8;
        let (width, subslices) = match platform {
            Platform::Broadwell => (3, ((!fuses >> 21) & 7) as u8),
            Platform::Gen9(_) => (4, ((!fuses >> 20) & 15) as u8),
        };
        if slices == 0 || subslices == 0 {
            return Err(RequestError::Unsupported);
        }
        let mut packet = [0; HEADER + EU_OFFSET + SLICES * 4];
        // flags, slice/subslice/EU maxima, subslice offset/stride and
        // EU offset/stride. Offsets count from the flexible data member.
        let fields = [
            0u16,
            SLICES as u16,
            width as u16,
            8,
            1,
            1,
            EU_OFFSET as u16,
            1,
        ];
        for (dst, value) in packet[..HEADER].chunks_exact_mut(2).zip(fields) {
            dst.copy_from_slice(&value.to_le_bytes());
        }
        let data = &mut packet[HEADER..];
        data[0] = slices;
        // Broadwell packs nine bytes across three registers. Gen9 uses
        // one complete register per enabled slice. Read each at most once.
        let mut disabled = [0u8; SLICES * 4];
        for index in 0..SLICES {
            if width == 3 || slices & (1 << index) != 0 {
                let word = regs.read(EU_DISABLE + index * 4);
                disabled[index * 4..][..4].copy_from_slice(&word.to_le_bytes());
            }
        }
        for slice in 0..SLICES {
            if slices & (1 << slice) == 0 {
                continue;
            }
            data[1 + slice] = subslices;
            for sub in 0..width {
                if subslices & (1 << sub) == 0 {
                    continue;
                }
                let index = slice * width + sub;
                let mask = !disabled[index];
                if mask == 0 {
                    return Err(RequestError::Protocol);
                }
                data[EU_OFFSET + index] = mask;
            }
        }
        Ok(Self { packet })
    }

    pub fn slices(&self) -> u8 {
        self.packet[HEADER]
    }

    pub fn subslices(&self) -> u8 {
        self.packet[HEADER + 1 + self.slices().trailing_zeros() as usize]
    }

    pub fn bytes(&self) -> &[u8] {
        let subslices_per_slice = self.packet[4] as usize;
        &self.packet[..HEADER + EU_OFFSET + SLICES * subslices_per_slice]
    }

    pub fn eu_masks(&self) -> &[u8] {
        &self.bytes()[HEADER + EU_OFFSET..]
    }

    pub fn eu_count(&self) -> u32 {
        self.eu_masks().iter().map(|mask| mask.count_ones()).sum()
    }
}
