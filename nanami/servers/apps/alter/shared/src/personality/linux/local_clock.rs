//! Query the same epoch as GuestClock and the vDSO. An uncalibrated TSC
//! or a missing wall clock anchor leaves the fault with Alter.
use super::*;

const NS: Word = 1_000_000_000;

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Clock {
    pub calibration: [Word; 3],
    pub epoch: Word,
    pub anchor: Word,
    pub resolution_ns: Word,
}

#[derive(Clone, Copy)]
pub enum ClockCall {
    Monotonic,
    Realtime,
    Resolution,
    Timeval,
    Seconds { store: bool },
}

impl ClockCall {
    pub fn writes(self) -> bool {
        !matches!(self, Self::Seconds { store: false })
    }

    pub(super) fn page(self, [a, b, _]: [Word; 3]) -> Option<Word> {
        match self {
            Self::Seconds { store: true } => word_page(a, WORD),
            Self::Seconds { store: false } => None,
            Self::Timeval => word_page(a, 2 * WORD),
            _ => word_page(b, 2 * WORD),
        }
    }

    pub(super) fn admits(self, clock: &Clock, result: Word) -> bool {
        if matches!(self, Self::Resolution) {
            return result == 0 && clock.resolution_ns != 0;
        }
        clock.calibration[2] != 0
            && (matches!(self, Self::Monotonic) || clock.epoch != UNKNOWN)
            && (result == 0 || matches!(self, Self::Seconds { .. }))
    }

    #[inline(never)]
    pub(super) fn execute(self, clock: &Clock, [a, b, _]: [Word; 3], memory: &mut impl UserMemory) -> Option<Word> {
        let (seconds, nanos) = if matches!(self, Self::Resolution) {
            let ns = clock.resolution_ns;
            if ns == 0 { return None; }
            (ns / NS, ns % NS)
        } else {
            let [cycles, origin, hz] = clock.calibration;
            // Splitting at whole seconds keeps the remainder product in a
            // word and rounds exactly like the controller's u128 division.
            if hz < 100_000_000 || hz > 10_000_000_000 { return None; }
            let delta = memory.stamp()?.checked_sub(cycles)?;
            let whole = (delta / hz).checked_mul(NS)?;
            let ns = origin.checked_add(whole)?.checked_add(((delta % hz) * NS) / hz)?;
            if matches!(self, Self::Monotonic) {
                (ns / NS, ns % NS)
            } else {
                if clock.epoch == UNKNOWN { return None; }
                let elapsed = ns.saturating_sub(clock.anchor);
                let seconds = clock.epoch.checked_add(elapsed / NS)?;
                if seconds > isize::MAX as Word { return None; }
                (seconds, elapsed % NS)
            }
        };
        match self {
            Self::Seconds { store } => {
                if store { memory.store(a, seconds); }
                return Some(seconds);
            }
            Self::Timeval => {
                memory.store(a, seconds);
                memory.store(a + WORD, nanos / 1000);
            }
            _ => {
                memory.store(b, seconds);
                memory.store(b + WORD, nanos);
            }
        }
        Some(0)
    }
}
