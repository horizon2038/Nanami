//! Collect one piece of clock-source evidence while each new worker and
//! the primary still have their control page to themselves. Nothing here
//! sets a clock, writes an MSR or makes worker startup depend on the test.
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub(super) fn frequency(cpuid: impl Fn(u32) -> [u32; 4]) -> Option<u64> {
    let [max, b, c, d] = cpuid(0);
    if max < 1 || [b, d, c] != [0x756e6547, 0x49656e69, 0x6c65746e] {
        return None;
    }
    let [signature, _, flags, features] = cpuid(1);
    if features & (1 << 4) == 0
        || cpuid(0x8000_0000)[0] < 0x8000_0007
        || cpuid(0x8000_0007)[3] & (1 << 8) == 0
    {
        return None;
    }
    let hz = if flags & (1 << 31) != 0 {
        // Use only an explicit KVM virtual rate, never host topology or
        // a CPU model / brand string. A bare "host" may lack invtsc.
        let [last, b, c, d] = cpuid(0x4000_0000);
        if last < 0x4000_0010 || [b, c, d] != [0x4b4d564b, 0x564b4d56, 0x4d] {
            return None;
        }
        u64::from(cpuid(0x4000_0010)[0]) * 1000
    } else {
        if max < 0x15 {
            return None;
        }
        let [divisor, multiplier, crystal, _] = cpuid(0x15);
        if divisor == 0 || multiplier == 0 {
            return None;
        }
        // Some client parts omit the crystal but still supply the ratio.
        // Leaf 16H can round away several MHz. Use the client crystal
        // only for known models (Intel SDM Vol. 3B, Table 22-95). The
        // reader must still verify the candidate against continuous HPET.
        let family = (signature >> 8) & 15;
        let model = ((signature >> 12) & 0xf0) | ((signature >> 4) & 15);
        let crystal = if crystal == 0 && family == 6 && matches!(model, 0x4e | 0x5e | 0x8e | 0x9e) {
            24_000_000
        } else {
            crystal
        };
        if crystal == 0 {
            if max < 0x16 {
                return None;
            }
            u64::from(cpuid(0x16)[0] & 0xffff) * 1_000_000
        } else {
            let scaled = u64::from(crystal) * u64::from(multiplier);
            if scaled % u64::from(divisor) != 0 {
                return None;
            }
            scaled / u64::from(divisor)
        }
    };
    (100_000_000..=10_000_000_000).contains(&hz).then_some(hz)
}

pub(super) fn local_hz() -> Option<u64> {
    if option_env!("NANAMI_GUEST_TSC") == Some("0") {
        return None;
    }
    frequency(|leaf| {
        let r = core::arch::x86_64::__cpuid_count(leaf, 0);
        [r.eax, r.ebx, r.ecx, r.edx]
    })
}

#[inline]
fn stamp() -> u64 {
    let low: u32;
    let high: u32;
    unsafe {
        core::arch::asm!("lfence", "rdtsc", "lfence", out("eax") low, out("edx") high,
            options(nostack, preserves_flags));
    }
    (u64::from(high) << 32) | u64::from(low)
}

const ROUNDS: u32 = 128;
const STOP: u32 = u32::MAX;
const BUDGET: usize = 250_000;

// Round trips must be ordered even when interrupted. Also require a
// minimum number of tight brackets so descheduling cannot mask large
// offsets. This is a sanity check in addition to invariant TSC and a
// common advertised rate, not a mechanism for correcting skew.
#[derive(Default)]
pub(super) struct Samples {
    fast: u32,
}

impl Samples {
    pub(super) fn observe(&mut self, before: u64, other: u64, after: u64, hz: u64) -> bool {
        if other <= before || other >= after {
            return false;
        }
        self.fast += u32::from(after - before <= hz / 500_000);
        true
    }

    pub(super) fn sufficient(&self) -> bool {
        self.fast >= ROUNDS / 4
    }
}

#[derive(Default)]
pub(super) struct Probe {
    sequence: AtomicU32,
    value: AtomicU64,
}

impl Probe {
    // Never depend on a working TSC for timeout. Each endpoint has a
    // single finite spin budget for the entire rendezvous.
    fn wait(&self, expected: u32, left: &mut usize) -> bool {
        while *left > 0 {
            let seq = self.sequence.load(Ordering::Acquire);
            if seq == expected {
                return true;
            }
            if seq == STOP {
                return false;
            }
            *left -= 1;
            core::hint::spin_loop();
        }
        false
    }

    pub(super) fn secondary(&self) {
        let hz = local_hz().unwrap_or(0);
        self.value.store(hz, Ordering::Relaxed);
        if self
            .sequence
            .compare_exchange(0, 1, Ordering::Release, Ordering::Relaxed)
            .is_err()
            || hz == 0
        {
            return;
        }
        let mut left = BUDGET;
        for i in 1..=ROUNDS {
            if !self.wait(i * 2, &mut left) {
                return;
            }
            self.value.store(stamp(), Ordering::Relaxed);
            if self
                .sequence
                .compare_exchange(i * 2, i * 2 + 1, Ordering::Release, Ordering::Relaxed)
                .is_err()
            {
                return;
            }
        }
    }

    pub(super) fn primary(&self) -> Option<u64> {
        let hz = local_hz().filter(|&hz| self.check(hz));
        self.sequence.store(STOP, Ordering::Release);
        hz
    }

    fn check(&self, hz: u64) -> bool {
        let mut left = BUDGET;
        if !self.wait(1, &mut left) || self.value.load(Ordering::Relaxed) != hz {
            return false;
        }
        let mut samples = Samples::default();
        let mut before = stamp();
        for i in 1..=ROUNDS {
            self.sequence.store(i * 2, Ordering::Release);
            if !self.wait(i * 2 + 1, &mut left) {
                return false;
            }
            let after = stamp();
            if !samples.observe(before, self.value.load(Ordering::Relaxed), after, hz) {
                return false;
            }
            before = after;
        }
        samples.sufficient()
    }
}

pub(super) fn common_rate(
    cores: usize,
    local: Option<u64>,
    workers: impl Iterator<Item = Option<u64>>,
) -> Option<u64> {
    let hz = local?;
    let mut checked = 1;
    for rate in workers {
        if rate != Some(hz) {
            return None;
        }
        checked += 1;
    }
    (checked == cores).then_some(hz)
}
