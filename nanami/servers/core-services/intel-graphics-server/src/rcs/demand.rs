//! Request a performance level for bursts of work on a verified Coffee Lake RCS.
//! Leave RP control, interrupts, thermal and package power limits to firmware.
use super::{
    frequency::{RPNSWREQ, RP_STATE_CAP},
    Registers, RenderEngine,
};
use nanami_runtime::{RequestError, Word};
use nanami_uapi::{
    gpu::renderer::{Activity, QueueFault},
    intel_graphics::{Generation, Platform},
};

// Use one alarm for an active interval, never one per submit. Keep the
// request across adjacent frames, release it when the stream goes idle.
const WINDOW_NS: Word = 40_000_000;
const RATIO_SHIFT: u32 = 23;

pub(crate) struct Demand {
    initial: u32,
    requested: u32,
    completed: u32,
    last: Option<Word>,
    deadline: Option<Word>,
}

impl Demand {
    fn start(regs: &impl Registers, platform: Platform, completed: u32) -> Option<Self> {
        if platform != Platform::Gen9(Generation::CoffeeLake) {
            return None;
        }
        let caps = regs.read(RP_STATE_CAP);
        let min = (caps >> 16) & 0xff;
        let base = (caps >> 8) & 0xff;
        let max = caps & 0xff;
        // Gen9 Core caps use 50 MHz units, the request uses 50/3 MHz.
        // Only ask for the fused RP0 ratio. Refuse malformed fuses and
        // any inherited configuration beyond a plain software request.
        if min == 0 || min > base || base > max || min == max || max * 3 > u8::MAX as u32 {
            return None;
        }
        let initial = regs.read(RPNSWREQ);
        let requested = (max * 3) << RATIO_SHIFT;
        if initial & ((1 << RATIO_SHIFT) - 1) != 0
            || initial >= requested
            || (initial != 0 && initial >> RATIO_SHIFT < min * 3)
        {
            return None;
        }
        Some(Self {
            initial,
            requested,
            completed,
            last: None,
            deadline: None,
        })
    }

    fn release(&mut self, regs: &mut impl Registers) -> bool {
        if self.deadline.take().is_none() {
            return true;
        }
        if regs.read(RPNSWREQ) != self.requested {
            return false;
        }
        regs.write(RPNSWREQ, self.initial);
        regs.read(RPNSWREQ) == self.initial
    }

    // Called immediately before the server blocks. Clock failure, loss
    // of the engine or unexpected register ownership disables the policy.
    fn update(
        &mut self,
        regs: &mut impl Registers,
        activity: Activity,
        clock: impl FnOnce() -> Option<Word>,
        alarm: impl FnOnce(Word) -> Result<(), RequestError>,
    ) -> bool {
        if activity.fault != QueueFault::None || activity.completed != activity.submitted {
            self.release(regs);
            return false;
        }
        let jobs = activity.completed.saturating_sub(self.completed);
        if jobs == 0 && self.deadline.is_none() {
            return true;
        }
        let Some(now) = clock() else {
            self.release(regs);
            return false;
        };
        let burst = jobs > 1 || self.last.is_some_and(|t| now.saturating_sub(t) < WINDOW_NS);
        if jobs != 0 {
            self.last = Some(now);
            self.completed = activity.completed;
        }
        if let Some(deadline) = self.deadline {
            if now < deadline {
                return true;
            }
            if !burst {
                return self.release(regs);
            }
        } else if !burst {
            return true;
        }
        let Some(until) = self.last.and_then(|t| t.checked_add(WINDOW_NS)) else {
            self.release(regs);
            return false;
        };
        // Arm before raising the ratio. No periodic wakeups at idle.
        if alarm(until).is_err() {
            self.release(regs);
            return false;
        }
        if self.deadline.is_none() {
            if regs.read(RPNSWREQ) != self.initial {
                return false;
            }
            regs.write(RPNSWREQ, self.requested);
        }
        self.deadline = Some(until);
        regs.read(RPNSWREQ) == self.requested
    }
}

impl<R: Registers> RenderEngine<'_, '_, R> {
    pub(crate) fn demand(&mut self, platform: Platform) -> Option<Demand> {
        self.queue.completion_time()?;
        let request = Demand::start(self.regs, platform, self.counters.activity.get().completed)?;
        nanami_runtime::println!(
            "[intel-graphics] RCS demand frequency RP0={}MHz idle={}ms",
            (request.requested >> RATIO_SHIFT) / 3 * 50,
            WINDOW_NS / 1_000_000
        );
        Some(request)
    }

    pub(crate) fn update_demand(
        &mut self,
        state: &mut Option<Demand>,
        arm: impl FnOnce(Word) -> Result<(), RequestError>,
    ) {
        if let Some(request) = state {
            let stats = self.counters.activity.get();
            if !request.update(self.regs, stats, || self.queue.completion_time(), arm) {
                nanami_runtime::println!("[intel-graphics] RCS frequency requests disabled");
                *state = None;
            }
        }
    }

    pub(crate) fn stop_demand(&mut self, state: Option<Demand>) {
        if let Some(mut request) = state {
            request.release(self.regs);
        }
    }
}
