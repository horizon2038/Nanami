//! Intel HDA register protocol. Only the first output stream is owned.
//! Codec verbs use the single outstanding immediate command interface.
use crate::codec::{self, Link};
use nanami_client::RequestError;

pub const MMIO_BYTES: usize = 0x4000;
const GCAP: usize = 0;
const GCTL: usize = 0x08;
const STATESTS: usize = 0x0e;
const INTCTL: usize = 0x20;
const WALLCLK: usize = 0x30;
const CORBCTL: usize = 0x4c;
const RIRBCTL: usize = 0x5c;
const ICOI: usize = 0x60;
const ICII: usize = 0x64;
const ICIS: usize = 0x68;
const SRST: u32 = 1;
const RUN: u32 = 2;

pub trait Registers {
    fn read16(&self, offset: usize) -> u16;
    fn read32(&self, offset: usize) -> u32;
    fn write8(&mut self, offset: usize, value: u8);
    fn write16(&mut self, offset: usize, value: u16);
    fn write32(&mut self, offset: usize, value: u32);
    fn delay_ms(&mut self, ms: usize) -> Result<(), RequestError>;
}

pub struct Controller<R> {
    pub registers: R,
    stream: usize,
    wide: bool,
}

impl<R: Registers> Controller<R> {
    pub fn reset(registers: R) -> Result<(Self, u16), RequestError> {
        let caps = registers.read16(GCAP);
        if caps == u16::MAX || caps >> 12 == 0 {
            return Err(RequestError::Unsupported);
        }
        // Input descriptors precede output descriptors. The offset of the
        // output stream is not the same across all chipsets.
        let mut card = Self {
            registers,
            stream: 0x80 + usize::from((caps >> 8) & 15) * 32,
            wide: caps & 1 != 0,
        };
        card.registers.write32(INTCTL, 0);
        card.registers.write8(CORBCTL, 0);
        card.registers.write8(RIRBCTL, 0);
        card.registers.write32(GCTL, 0);
        card.wait(|r| r.read32(GCTL) & 1 == 0)?;
        card.registers.delay_ms(1)?;
        card.registers.write32(GCTL, 1);
        card.wait(|r| r.read32(GCTL) & 1 != 0)?;
        // The link needs at least 25 frames for codec address assignment.
        card.registers.delay_ms(2)?;
        let present = card.registers.read16(STATESTS) & 0x7fff;
        if present == 0 {
            return Err(RequestError::Unsupported);
        }
        Ok((card, present))
    }

    fn wait(&mut self, ready: impl Fn(&R) -> bool) -> Result<(), RequestError> {
        // Normal MMIO handshakes need at most a few reads. Yield the core
        // on slow hardware and bound every wait, including codec timeouts.
        for _ in 0..32 {
            if ready(&self.registers) {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        for _ in 0..20 {
            self.registers.delay_ms(1)?;
            if ready(&self.registers) {
                return Ok(());
            }
        }
        Err(RequestError::Protocol)
    }

    pub fn validate_dma(&self, physical: usize, bytes: usize) -> Result<(), RequestError> {
        let end = physical
            .checked_add(bytes)
            .ok_or(RequestError::InvalidArgument)?;
        if bytes == 0 || physical & 127 != 0 || (!self.wide && end - 1 > u32::MAX as usize) {
            return Err(RequestError::Unsupported);
        }
        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), RequestError> {
        let s = self.stream;
        self.registers.write32(s, u32::from(codec::TAG) << 20);
        self.wait(|r| r.read32(s) & RUN == 0)
    }

    pub fn prepare(
        &mut self,
        bdl: usize,
        entries: usize,
        bytes: usize,
    ) -> Result<(), RequestError> {
        if !(2..=256).contains(&entries)
            || bytes == 0
            || bytes > u32::MAX as usize
            || bytes & 127 != 0
        {
            return Err(RequestError::InvalidArgument);
        }
        self.validate_dma(bdl, entries * 16)?;
        self.stop()?;
        let s = self.stream;
        self.registers.write32(s, SRST);
        self.wait(|r| r.read32(s) & SRST != 0)?;
        self.registers.write32(s, 0);
        self.wait(|r| r.read32(s) & SRST == 0)?;
        self.registers.write8(s + 3, 0x1c);
        self.registers.write32(s + 8, bytes as u32);
        self.registers.write16(s + 0x0c, (entries - 1) as u16);
        self.registers.write16(s + 0x12, codec::FORMAT);
        self.registers.write32(s + 0x18, bdl as u32);
        self.registers.write32(s + 0x1c, (bdl as u64 >> 32) as u32);
        self.registers.write32(s, u32::from(codec::TAG) << 20);
        Ok(())
    }

    pub fn start(&mut self) -> Result<(), RequestError> {
        let s = self.stream;
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.registers
            .write32(s, (u32::from(codec::TAG) << 20) | RUN);
        self.wait(|r| r.read32(s) & RUN != 0)
    }

    pub fn position(&self) -> Result<usize, RequestError> {
        let control = self.registers.read32(self.stream);
        if control & (RUN | (0x18 << 24)) != RUN {
            return Err(RequestError::Protocol);
        }
        Ok(self.registers.read32(self.stream + 4) as usize)
    }

    pub fn wall_clock(&self) -> u32 {
        self.registers.read32(WALLCLK)
    }
}

impl<R: Registers> Link for Controller<R> {
    fn command(&mut self, address: u8, node: u8, verb: u32) -> Result<u32, RequestError> {
        if address >= 15 || node >= 128 || verb >= 1 << 20 {
            return Err(RequestError::InvalidArgument);
        }
        self.wait(|r| r.read16(ICIS) & 1 == 0)?;
        self.registers.write16(ICIS, 2); // acknowledge any previous response
        self.registers.write32(
            ICOI,
            u32::from(address) << 28 | u32::from(node) << 20 | verb,
        );
        self.registers.write16(ICIS, 1);
        self.wait(|r| r.read16(ICIS) & 3 == 2)?;
        let value = self.registers.read32(ICII);
        self.registers.write16(ICIS, 2);
        Ok(value)
    }
    fn settle(&mut self) -> Result<(), RequestError> {
        self.registers.delay_ms(1)
    }
}
