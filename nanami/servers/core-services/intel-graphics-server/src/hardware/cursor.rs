//! Gen9 cursor plane for an inherited, unscaled single-pipe display.
//! Reuse only a dedicated, enabled watermark allocation. Neither link
//! timing nor the display data buffer (DDB) may change on pointer motion.
//! Register layout and arming order follow i915 intel_cursor.c and
//! intel_cursor_regs.h. See also skl_watermark.c for the DDB limits.
use super::{gen9, Mode, Registers, RequestError, Scanout, Word, PAGE_BYTES};
use nanami_gpu::{transaction::CURSOR_SIDE, Buffer, Layout};

const PIPE_STEP: Word = 0x1000;
const CTL: Word = 0x70080;
const BASE: Word = 0x70084;
const POS: Word = 0x70088;
const FBC: Word = 0x700a0;
const LIVE: Word = 0x700ac;
const WM: Word = 0x70140;
const WM_TRANS: Word = 0x70168;
const CURSOR_DDB: Word = 0x7017c;
const PRIMARY_CTL: Word = 0x70180;
const PRIMARY_DDB: Word = 0x7027c;
const ENABLE: u32 = 1 << 31;
const GAMMA: u32 = 1 << 26;
const CSC: u32 = 1 << 24;
const ARGB_64: u32 = 0x27;
const _: () = assert!(CURSOR_SIDE == 64);

// CURPOS stores each top-left coordinate as a sign and a magnitude.
// Keep the hotspot on the requested pixel when the image extends past
// the top or left of the pipe.
fn coordinate(point: Word, hot: Word) -> Result<u32, RequestError> {
    if hot >= CURSOR_SIDE || point.abs_diff(hot) > 0x7fff {
        return Err(RequestError::InvalidArgument);
    }
    let sign = if point < hot { 1 << 15 } else { 0 };
    Ok(sign | point.abs_diff(hot) as u32)
}

pub(super) struct Plane {
    control: u32,
    surface: Option<Word>,
    failed: bool,
}

fn allocation(value: u32) -> Option<core::ops::Range<u32>> {
    // SKL/KBL/CFL have one slice with four bypass blocks out of 896.
    // The hardware stores the last block inclusively.
    let start = value & 0xffff;
    let end = (value >> 16) + 1;
    (start < end && end > 1 && end <= 896 - 4).then_some(start..end)
}

fn watermarks(regs: &impl Registers, step: Word) -> bool {
    let Some(primary) = allocation(regs.read(PRIMARY_DDB + step)) else {
        return false;
    };
    let Some(cursor) = allocation(regs.read(CURSOR_DDB + step)) else {
        return false;
    };
    let count = cursor.end - cursor.start;
    if count < 32 || (cursor.start < primary.end && primary.start < cursor.end) {
        return false;
    }
    let mut previous = 0;
    let mut disabled = false;
    for level in 0..8 {
        let wm = regs.read(WM + step + level * 4);
        if wm & ENABLE == 0 {
            if level == 0 {
                return false;
            }
            disabled = true;
            continue;
        }
        let blocks = wm & 0xfff;
        let lines = (wm >> 14) & 0x1fff;
        if disabled || blocks == 0 || blocks >= count || blocks < previous || lines > 31 {
            return false;
        }
        previous = blocks;
    }
    let transition = regs.read(WM_TRANS + step);
    transition & ENABLE == 0 || (1..count).contains(&(transition & 0xfff))
}

impl Plane {
    pub(super) fn discover(regs: &impl Registers, mode: Mode) -> Option<Self> {
        let step = mode.pipe * PIPE_STEP;
        let primary = regs.read(PRIMARY_CTL + step);
        if primary & ENABLE == 0
            || primary == u32::MAX
            || regs.read(CTL + step) & !(GAMMA | CSC) != 0
            || regs.read(FBC + step) & ENABLE != 0
            || regs.read(BASE + step) != 0
            || regs.read(LIVE + step) != 0
            || !watermarks(regs, step)
        {
            return None;
        }
        let mut control = ARGB_64;
        if primary & (1 << 30) != 0 {
            control |= GAMMA;
        }
        if primary & (1 << 23) != 0 {
            control |= CSC;
        }
        Some(Self {
            control,
            surface: None,
            failed: false,
        })
    }

    pub(super) fn pins(&self, buffer: Buffer) -> bool {
        self.surface == Some(buffer.allocation.gpu)
    }
}

impl Scanout {
    pub fn cursor_available(&self) -> bool {
        self.direct_available() && self.cursor.as_ref().is_some_and(|p| !p.failed)
    }

    pub fn update_cursor(
        &mut self,
        buffer: Buffer,
        x: Word,
        y: Word,
        hotspot: [Word; 2],
        upload: bool,
    ) -> Result<(), RequestError> {
        self.ensure_healthy()?;
        let mode = self.mode;
        let gpu = buffer.allocation.gpu;
        if x >= mode.width
            || y >= mode.height
            || gpu == 0
            || gpu & (PAGE_BYTES - 1) != 0
            || Layout::new(CURSOR_SIDE, CURSOR_SIDE, CURSOR_SIDE * 4) != Some(buffer.layout)
            || gpu
                .checked_add(buffer.layout.bytes)
                .is_none_or(|end| end > 1usize << 32 || end / PAGE_BYTES > self.hardware.entries)
        {
            return Err(RequestError::InvalidArgument);
        }
        let position = coordinate(x, hotspot[0])? | (coordinate(y, hotspot[1])? << 16);
        let plane = self.cursor.as_mut().ok_or(RequestError::Unsupported)?;
        if plane.failed {
            return Err(RequestError::Transport);
        }
        let control = plane.control;
        let step = mode.pipe * PIPE_STEP;
        if upload {
            // Rediscover on activation to reject an intervening change.
            if plane.surface.is_some()
                || !Plane::discover(&self.hardware, mode)
                    .is_some_and(|current| current.control == plane.control)
            {
                return Err(RequestError::Unsupported);
            }
            crate::cache::flush(buffer.allocation.local, buffer.layout.bytes);
            plane.surface = Some(gpu);
            self.hardware.write(CTL + step, plane.control);
        } else if !plane.pins(buffer) {
            return Err(RequestError::InvalidArgument);
        }
        // BASE arms POS even when reusing the same GGTT image. Coalesced
        // movement needs no frame wait, rebind, cache clean or primary flip.
        self.hardware.write(POS + step, position);
        self.hardware.write(BASE + step, gpu as u32);
        if upload {
            self.wait_cursor(gpu as u32, control)?;
        }
        Ok(())
    }

    pub fn hide_cursor(&mut self, buffer: Buffer) -> Result<(), RequestError> {
        let plane = self.cursor.as_ref().ok_or(RequestError::Unsupported)?;
        if plane.surface.is_none() {
            return Ok(());
        }
        if !plane.pins(buffer) {
            return Err(RequestError::InvalidArgument);
        }
        let step = self.mode.pipe * PIPE_STEP;
        self.hardware.write(CTL + step, 0);
        self.hardware.write(POS + step, 0);
        self.hardware.write(BASE + step, 0);
        self.wait_cursor(0, 0)?;
        self.cursor.as_mut().unwrap().surface = None;
        Ok(())
    }

    fn wait_cursor(&mut self, base: u32, control: u32) -> Result<(), RequestError> {
        let step = self.mode.pipe * PIPE_STEP;
        let _ = self.hardware.read(BASE + step);
        let start = gen9::frame(&self.hardware, self.mode);
        let plane = self.cursor.as_mut().unwrap();
        // A programming readback alone cannot establish DMA retirement.
        // Require a frame boundary and the live surface, even on disable.
        for _ in 0..200 {
            let frame = gen9::frame(&self.hardware, self.mode);
            if frame != start
                && frame != u32::MAX
                && self.hardware.read(CTL + step) == control
                && self.hardware.read(BASE + step) == base
                && self.hardware.read(LIVE + step) == base
            {
                return Ok(());
            }
            if nanami_client::timer::timer_service_sleep_milliseconds(self.timer, 1).is_err() {
                break;
            }
        }
        plane.failed = true;
        Err(RequestError::Transport)
    }
}
