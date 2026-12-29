//! Gen9 Core same-dot-clock HDMI/DVI switching (SKL PRM vol. 12,
//! "Sequences for HDMI and DVI"). The firmware retains power and PLL
//! requests throughout. No other pipe, audio, scaler, or cursor is active.
use super::{fence, gen9, Mode, Ordering, Registers, RequestError, Scanout, Word};
use crate::{
    connector::{Connector, Route},
    ddc,
    topology::Platform,
};
use nanami_client::gfx::display::Timing;
use nanami_gpu::{transaction::Mode as Target, Buffer};

#[path = "modeset/link.rs"]
mod link;
use link::{matches_refresh, refresh, timing_words, Link};

const PIPE_STEP: Word = 0x1000;
const TRANS_DDI: Word = 0x60400;
const TRANS_CONF: Word = 0x70008;
const TIMINGS: Word = 0x60000;
const PLANE_CTL: Word = 0x70180;
const PLANE_SURF: Word = 0x7019c;
const PLANE_LIVE: Word = 0x701ac;
const ENABLE: u32 = 1 << 31;
const RUNNING: u32 = 1 << 30;
const IDLE: u32 = 1 << 7;

fn clock(route: Route) -> Word {
    0x46140 + route.pipe as Word * 4
}
fn port_control(route: Route) -> Word {
    0x64000 + route.port as Word * 0x100
}

fn target(t: Timing, mode: Mode) -> Target {
    Target {
        width: u32::from(t.hactive),
        height: u32::from(t.vactive),
        stride_bytes: mode.stride as u32,
        refresh_millihz: refresh(t),
    }
}

#[derive(Clone, Copy)]
pub(super) struct Pipeline(Link);

impl Pipeline {
    pub fn discover(
        regs: &impl Registers,
        mode: Mode,
        output: &Connector,
        platform: Platform,
    ) -> Option<Self> {
        if !matches!(platform, Platform::Gen9(_)) {
            return None;
        }
        let link = Link::read(regs, mode, output, mode.original_surface)?;
        link.alternatives(output, mode).next()?;
        Some(Self(link))
    }

    fn validate(&self, regs: &impl Registers, mode: Mode, output: &Connector, front: u32) -> bool {
        let link = self.0;
        Link::read(regs, mode, output, front)
            == Some(Link {
                base: link.active,
                ..link
            })
    }
}

impl Scanout {
    pub(super) fn discover_modes(&mut self, output: &Connector) {
        if option_env!("NANAMI_INTEL_MODESET") == Some("1") {
            self.pipeline =
                Pipeline::discover(&self.hardware, self.mode, output, self.identity.platform);
            if self.pipeline.is_some() {
                nanami_runtime::println!(
                    "[intel-graphics] same-clock modes available on DDI {}",
                    output.route.port
                );
            }
        }
    }

    pub fn modeset_available(&self) -> bool {
        self.pipeline.is_some() && self.direct_available()
    }

    pub fn alternate_mode(&self, ordinal: Word) -> Option<Target> {
        let link = self.pipeline.as_ref()?.0;
        let candidate = link
            .alternatives(self.output.as_ref()?, self.mode)
            .nth(ordinal.checked_sub(1)?)?;
        Some(target(candidate, self.mode))
    }

    fn transition(&self, buffer: Buffer, requested: Target) -> Result<Transition, RequestError> {
        self.check_scanout(buffer)?;
        let current = self.direct.ok_or(RequestError::Unsupported)?.allocation.gpu;
        let pipeline = self.pipeline.ok_or(RequestError::Unsupported)?;
        let output = self.output.as_ref().ok_or(RequestError::Unsupported)?;
        if !pipeline.validate(&self.hardware, self.mode, output, current as u32) {
            return Err(RequestError::Unsupported);
        }
        let desired = pipeline
            .0
            .alternatives(output, self.mode)
            .find(|&t| target(t, self.mode) == requested)
            .ok_or(RequestError::Unsupported)?;
        Ok(Transition {
            mode: self.mode,
            link: pipeline.0,
            desired,
            old: current as u32,
            new: buffer.allocation.gpu as u32,
        })
    }

    pub fn test_modeset(&self, buffer: Buffer, requested: Target) -> Result<(), RequestError> {
        self.transition(buffer, requested).map(|_| ())
    }

    pub fn modeset_scanout(
        &mut self,
        buffer: Buffer,
        requested: Target,
    ) -> Result<(), RequestError> {
        let plan = self.transition(buffer, requested)?;
        let output = self.output.as_ref().ok_or(RequestError::Unsupported)?;
        // EDID may have changed since boot or the preceding TEST. Recheck
        // the same VBT/PCH-selected DDC pin before blanking the display.
        let mut delay = ddc::TimerDelay {
            port: self.timer,
            remaining: 256,
        };
        let live = ddc::gmbus(
            &mut self.hardware,
            &mut delay,
            output.ddc_pin.ok_or(RequestError::Unsupported)?,
        )?;
        if live.len != output.edid.len || live.bytes != output.edid.bytes {
            return Err(RequestError::Unsupported);
        }
        fence(Ordering::Acquire);
        crate::cache::flush(buffer.allocation.local, self.mode.bytes);
        self.pending_direct = Some(buffer.allocation.gpu);
        let timer = self.timer;
        // An attempted modeset can stop or reset the pipe even on rollback.
        self.profile.break_sequence();
        let result = plan.commit(&mut self.hardware, output, |_| {
            nanami_client::timer::timer_service_sleep_milliseconds(timer, 1)
        });
        match result {
            Outcome::Applied(measured) => {
                self.mode.refresh_millihz = measured;
                self.pipeline = Some(Pipeline(Link {
                    active: plan.desired,
                    ..plan.link
                }));
                self.direct = Some(buffer);
                self.pending_direct = None;
                fence(Ordering::Release);
                nanami_runtime::println!(
                    "[intel-graphics] modeset latched refresh-millihz={}",
                    measured
                );
                Ok(())
            }
            Outcome::Unchanged(error) => {
                self.pending_direct = None;
                Err(error)
            }
            Outcome::Lost => {
                // Either address may still be scanned. Release neither.
                self.failed = true;
                nanami_runtime::println!(
                    "[intel-graphics] modeset rollback unconfirmed; retaining both surfaces"
                );
                Err(RequestError::Transport)
            }
        }
    }
}

struct Transition {
    mode: Mode,
    link: Link,
    desired: Timing,
    old: u32,
    new: u32,
}

enum Outcome {
    Applied(u32),
    Unchanged(RequestError),
    Lost,
}

impl Transition {
    fn commit<R: Registers>(
        &self,
        regs: &mut R,
        output: &Connector,
        mut sleep: impl FnMut(&mut R) -> Result<(), RequestError>,
    ) -> Outcome {
        if !Pipeline(self.link).validate(regs, self.mode, output, self.old) {
            return Outcome::Unchanged(RequestError::Unsupported);
        }
        match self.apply(regs, output, self.desired, self.new, &mut sleep) {
            Ok(rate) => Outcome::Applied(rate),
            Err(error) => {
                // Repeat the disable sequence from the actual partial state.
                // Never release a buffer based solely on register readback.
                if self
                    .apply(regs, output, self.link.active, self.old, &mut sleep)
                    .is_ok()
                {
                    Outcome::Unchanged(error)
                } else {
                    Outcome::Lost
                }
            }
        }
    }

    fn apply<R: Registers>(
        &self,
        regs: &mut R,
        output: &Connector,
        timing: Timing,
        surface: u32,
        sleep: &mut impl FnMut(&mut R) -> Result<(), RequestError>,
    ) -> Result<u32, RequestError> {
        let link = self.link;
        let step = self.mode.pipe * PIPE_STEP;
        let conf = TRANS_CONF + step;
        let func = TRANS_DDI + step;
        let port = port_control(link.route);
        let clk = clock(link.route);
        let ctl = PLANE_CTL + step;
        let surf = PLANE_SURF + step;
        // Two frame periods of the slower timing, rounded up to ms.
        let timeout = 2_000_000u32.div_ceil(refresh(link.active).min(refresh(self.desired)));
        if !link.stable(regs) {
            return Err(RequestError::Transport);
        }

        if regs.read(conf) & (ENABLE | RUNNING) == (ENABLE | RUNNING) {
            let address = regs.read(surf);
            if address != self.new && address != self.old {
                return Err(RequestError::Protocol);
            }
            write(regs, ctl, link.primary & !ENABLE, !0)?;
            write(regs, surf, address, !0)?;
            let frame = gen9::frame(regs, self.mode);
            wait(regs, sleep, timeout, |r| gen9::frame(r, self.mode) != frame)?;
        }
        write(regs, conf, link.conf & !(ENABLE | RUNNING), !RUNNING)?;
        wait(regs, sleep, timeout, |r| r.read(conf) & RUNNING == 0)?;
        write(regs, func, link.func & !(ENABLE | (7 << 28)), !0)?;
        write(regs, clk, link.select & !(7 << 29), !0)?;
        write(regs, port, link.port_ctl & !ENABLE, !IDLE)?;
        wait(regs, sleep, timeout, |r| r.read(port) & IDLE != 0)?;

        if !link.stable(regs) {
            return Err(RequestError::Transport);
        }
        write(regs, clk, link.select, !0)?;
        for (i, value) in timing_words(timing).into_iter().enumerate() {
            write(regs, TIMINGS + step + i * 4, value, !0)?;
        }
        write(regs, func, link.func, !0)?;
        write(regs, conf, link.conf & !RUNNING, !RUNNING)?;
        write(regs, port, link.port_ctl, !IDLE)?;
        wait(regs, sleep, timeout, |r| {
            r.read(port) & IDLE == 0 && r.read(conf) & RUNNING != 0
        })?;

        write(regs, ctl, link.primary, !0)?;
        write(regs, surf, surface, !0)?;
        let frame = gen9::frame(regs, self.mode);
        wait(regs, sleep, timeout, |r| {
            gen9::frame(r, self.mode) != frame && r.read(PLANE_LIVE + step) == surface
        })?;

        // A changing frame number alone cannot verify the new timings.
        let first = gen9::Vblank::read(regs, self.mode);
        let mut measured = 0;
        wait(regs, sleep, timeout, |r| {
            measured = gen9::Vblank::read(r, self.mode)
                .refresh_since(&first)
                .unwrap_or(0);
            matches_refresh(timing, measured)
        })?;
        let updated = Pipeline(Link {
            active: timing,
            ..link
        });
        if !updated.validate(
            regs,
            Mode {
                refresh_millihz: measured,
                ..self.mode
            },
            output,
            surface,
        ) {
            return Err(RequestError::Transport);
        }
        Ok(measured)
    }
}

fn write(
    regs: &mut impl Registers,
    offset: Word,
    value: u32,
    mask: u32,
) -> Result<(), RequestError> {
    regs.write(offset, value);
    if (regs.read(offset) ^ value) & mask == 0 {
        Ok(())
    } else {
        Err(RequestError::Transport)
    }
}

fn wait<R: Registers>(
    regs: &mut R,
    sleep: &mut impl FnMut(&mut R) -> Result<(), RequestError>,
    timeout: u32,
    mut done: impl FnMut(&R) -> bool,
) -> Result<(), RequestError> {
    for _ in 0..timeout {
        if done(regs) {
            return Ok(());
        }
        sleep(regs)?;
    }
    if done(regs) {
        Ok(())
    } else {
        Err(RequestError::Transport)
    }
}

#[cfg(test)]
#[path = "modeset/tests.rs"]
mod tests;
