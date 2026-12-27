//! Immutable Gen9 Core HDMI/DVI link. Check the actual PLL and every
//! inherited dependency before advertising a change to blanking intervals.
use super::*;
use nanami_client::gfx::display::{
    CONNECTOR_DVI, CONNECTOR_HDMI, MODE_HSYNC_POSITIVE, MODE_VSYNC_POSITIVE,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Pll {
    id: u32,
    cfg1: u32,
    cfg2: u32,
}

impl Pll {
    fn read(regs: &impl Registers, port: u8) -> Option<Self> {
        // DPLL_CTRL2 has one override and two selection bits per port.
        let map = regs.read(0x6c05c);
        let shift = port * 3;
        let id = (map >> (shift + 1)) & 3;
        let control = regs.read(0x6c058) >> (id * 6);
        if map & (1 << shift) == 0 || map & (1 << (port + 15)) != 0
            || id == 0 || control & 0x31 != 0x21 // HDMI, no SSC, override
            || regs.read(0x6c060) & (1 << (id * 8)) == 0
        {
            return None;
        }
        let cfg = 0x6c040 + (id as Word - 1) * 8;
        Some(Self {
            id,
            cfg1: regs.read(cfg),
            cfg2: regs.read(cfg + 4),
        })
    }

    fn dot_khz(self) -> Option<u32> {
        // WRPLL DCO (9.15, 24 MHz reference), divided by P*K*Q
        // and the TMDS 5x multiplier. Round only once at the end.
        let p = match (self.cfg2 >> 2) & 7 {
            0 => 1u64,
            1 => 2,
            2 => 3,
            4 => 7,
            _ => return None,
        };
        let k = [5, 2, 3, 1][(self.cfg2 as Word >> 5) & 3];
        let q = if self.cfg2 & (1 << 7) != 0 {
            (self.cfg2 >> 8) & 0xff
        } else {
            1
        };
        if self.cfg1 & ENABLE == 0 || q == 0 {
            return None;
        }
        let fraction = (self.cfg1 >> 9) & 0x7fff;
        let dco = u64::from(((self.cfg1 & 0x1ff) << 15) | fraction) * 24_000;
        let divisor = (1 << 15) * 5 * p * k * u64::from(q);
        u32::try_from((dco + divisor / 2) / divisor).ok()
    }
}

fn powered(regs: &impl Registers, port: u8) -> bool {
    // Firmware or the local driver must hold *requests*, not just state
    // bits which can disappear as soon as we disable the pipe.
    let bios = regs.read(0x45400);
    let driver = regs.read(0x45404);
    let fuse = regs.read(0x42000);
    let wells = (5 << 28) | 1 | (1 << (2 * (port + 1))); // PG1/2, misc and DDI IO
    bios != u32::MAX
        && driver != u32::MAX
        && fuse != u32::MAX
        && (bios | driver) & (wells | (wells << 1)) == (wells | (wells << 1))
        && (fuse >> 25) & 7 == 7
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Link {
    pub route: Route,
    pub port_ctl: u32,
    pub func: u32,
    pub conf: u32,
    pub select: u32,
    pub primary: u32,
    pub base: Timing,
    pub active: Timing,
    pub(super) pll: Pll,
}

impl Link {
    pub fn stable(&self, regs: &impl Registers) -> bool {
        powered(regs, self.route.port) && Pll::read(regs, self.route.port) == Some(self.pll)
    }

    pub fn read(regs: &impl Registers, mode: Mode, output: &Connector, front: u32) -> Option<Self> {
        let route = output.route;
        if mode.pipe != route.pipe as Word
            || !(1..=3).contains(&route.port)
            || !matches!(route.kind, CONNECTOR_DVI | CONNECTOR_HDMI)
            || output.ddc_pin.is_none()
            || !powered(regs, route.port)
            || crate::connector::active_route(regs, route.pipe).ok()? != route
        {
            return None;
        }
        let adopted = gen9::discover(regs, 1usize << 32).ok()?;
        let step = mode.pipe * PIPE_STEP;
        let select = regs.read(clock(route));
        let port_ctl = regs.read(port_control(route));
        let func = regs.read(TRANS_DDI + step);
        let conf = regs.read(TRANS_CONF + step);
        let primary = regs.read(PLANE_CTL + step);
        if adopted != (Mode { original_surface: front, refresh_millihz: 0, ..mode })
            || regs.read(PLANE_LIVE + step) != front
            || regs.read(0x41000) & ENABLE == 0 // VGA still enabled
            || regs.read(0x70080 + step) & 0x3f != 0
            || regs.read(0x70084 + step) != 0 || regs.read(0x700ac + step) != 0
            || regs.read(0x68180 + mode.pipe * 0x800) & ENABLE != 0
            || (mode.pipe < 2 && regs.read(0x68280 + mode.pipe * 0x800) & ENABLE != 0)
            || regs.read(0x70030 + step) & ((3 << 26) | (1 << 11) | (7 << 5)) != 0
            || regs.read(0x650c0) & (15 << (4 * mode.pipe)) != 0 // audio/ELD
            || regs.read(0x60200 + step) != 0 // packets need separate programming
            || regs.read(0x60028 + step) != 0 // VSYNCSHIFT
            || select >> 29 != u32::from(route.port) + 1
            || port_ctl & (ENABLE | IDLE) != ENABLE
            || conf & (ENABLE | RUNNING | (3 << 21)) != (ENABLE | RUNNING)
            // 8 bpc, single link, no HDCP, scrambling or high TMDS rate.
            || func & ((7 << 20) | (1 << 15) | (1 << 9) | 0xf1) != 0
            || [0x60400, 0x61400, 0x62400, 0x6f400].into_iter()
                .any(|other| other != TRANS_DDI + step && regs.read(other) & ENABLE != 0)
        {
            return None;
        }
        let pll = Pll::read(regs, route.port)?;
        let dot = pll.dot_khz()?;
        // A monitor can also advertise timings for faster HDMI sources.
        // Gen9 Core native 8 bpc TMDS tops out at 300 MHz.
        if dot > 300_000 {
            return None;
        }
        let words: [u32; 6] = core::array::from_fn(|i| regs.read(TIMINGS + step + i * 4));
        let polarity = MODE_HSYNC_POSITIVE | MODE_VSYNC_POSITIVE;
        let active = output.edid.progressive_rgb().find(|t| {
            t.clock_khz == dot
                && dimensions(*t, mode)
                && t.flags & polarity == (func >> 16) & 3
                && timing_words(*t) == words
                && matches_refresh(*t, mode.refresh_millihz)
        })?;
        Some(Self {
            route,
            port_ctl,
            func,
            conf,
            select,
            primary,
            pll,
            base: active,
            active,
        })
    }

    fn compatible(&self, candidate: Timing, mode: Mode) -> bool {
        let base = self.base;
        // Keep bandwidth, FIFO and watermark requirements bounded by
        // the original mode even over several consecutive transitions.
        dimensions(candidate, mode)
            && candidate.clock_khz == base.clock_khz
            && (candidate.flags ^ base.flags) & (MODE_HSYNC_POSITIVE | MODE_VSYNC_POSITIVE) == 0
            && candidate.htotal >= base.htotal
            && candidate.vtotal >= base.vtotal
    }

    fn unambiguous(&self, output: &Connector, mode: Mode, candidate: Timing) -> bool {
        // The public mode descriptor doesn't convey sync positions.
        // Reject ambiguity instead of relying on EDID order.
        !output.edid.progressive_rgb().any(|other| {
            other != candidate
                && self.compatible(other, mode)
                && refresh(other) == refresh(candidate)
        })
    }

    pub fn alternatives<'a>(
        &'a self,
        output: &'a Connector,
        mode: Mode,
    ) -> impl Iterator<Item = Timing> + 'a {
        // The public selector must also be able to restore the old mode.
        let reversible = self.unambiguous(output, mode, self.active);
        output.edid.progressive_rgb().filter(move |&candidate| {
            reversible && self.compatible(candidate, mode)
                && refresh(candidate) != refresh(self.active)
                && refresh(candidate) != mode.refresh_millihz
                && self.unambiguous(output, mode, candidate)
        })
    }
}

fn dimensions(t: Timing, mode: Mode) -> bool {
    t.valid()
        && t.hactive as Word == mode.width
        && t.vactive as Word == mode.height
        && t.htotal <= 8192
        && t.vtotal <= 4096
        && t.hsync_end < t.htotal
        && t.vsync_end < t.vtotal
        && (10_000..=240_000).contains(&refresh(t))
}

pub(super) fn refresh(t: Timing) -> u32 {
    t.nominal_millihz().unwrap_or(0)
}

pub(super) fn matches_refresh(t: Timing, measured: u32) -> bool {
    // A microsecond at each sample can account for up to 0.05% at 240 Hz.
    // Require the measured frame period to agree to within 0.1%.
    measured.abs_diff(refresh(t)) <= refresh(t) / 1_000
}

pub(super) fn timing_words(t: Timing) -> [u32; 6] {
    fn pair(a: u16, b: u16) -> u32 {
        u32::from(a - 1) | (u32::from(b - 1) << 16)
    }
    let h = pair(t.hactive, t.htotal);
    let v = pair(t.vactive, t.vtotal);
    [
        h,
        h,
        pair(t.hsync_start, t.hsync_end),
        v,
        v,
        pair(t.vsync_start, t.vsync_end),
    ]
}
