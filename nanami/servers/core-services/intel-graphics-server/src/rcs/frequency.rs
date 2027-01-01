//! Read-only Gen9 Core clock samples. Keep the registers on the active
//! queue path. A diagnostic IPC can arrive long after we lose the GT.
use super::Registers;
use nanami_uapi::gpu::renderer::QueueFrequency;

pub(super) const RP_STATE_CAP: usize = 0x145998;
pub(super) const RPNSWREQ: usize = 0xa008;
const RPSTAT1: usize = 0xa01c;

#[derive(Clone, Copy, Default)]
pub(super) struct Sampler {
    stats: QueueFrequency,
    sum_mhz: u64,
}

impl Sampler {
    pub(super) fn start(regs: &impl Registers, broadwell: bool) -> Self {
        let mut sampler = Self::default();
        if !broadwell {
            // Linux i915 __gen6_rps_get_freq_caps, Gen9 big core only.
            // RPn and RP0 are in 50 MHz steps. Gen9 LP reverses the
            // fields and isn't in the driver's platform inventory.
            let caps = regs.read(RP_STATE_CAP);
            let low = (caps >> 16) & 0xff;
            let high = caps & 0xff;
            if low != 0 && low <= high && high * 3 <= 0x1ff {
                sampler.stats.minimum = low as u16 * 50;
                sampler.stats.rated = high as u16 * 50;
            }
        }
        sampler
    }

    pub(super) fn record(&mut self, regs: &impl Registers) {
        if self.stats.minimum == 0 || self.stats.samples == u32::MAX {
            return;
        }
        // CAGF and the unslice request are in 50/3 MHz steps.
        let actual = regs.read(RPSTAT1);
        let request = regs.read(RPNSWREQ);
        if actual == u32::MAX || request == u32::MAX || actual >> 23 == 0 {
            return;
        }
        let mhz = |value: u32| (((value >> 23) * 50 + 1) / 3) as u16;
        self.stats.last = mhz(actual);
        self.stats.requested = mhz(request);
        self.stats.peak = self.stats.peak.max(self.stats.last);
        self.stats.samples += 1;
        self.sum_mhz += u64::from(self.stats.last);
    }

    pub(super) fn snapshot(self) -> Option<QueueFrequency> {
        let mut stats = self.stats;
        let count = u64::from(stats.samples);
        stats.mean = (self.sum_mhz + count / 2).checked_div(count)? as u16;
        Some(stats)
    }
}
