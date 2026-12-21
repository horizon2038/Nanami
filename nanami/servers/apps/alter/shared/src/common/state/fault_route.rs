//! Per-task routing for a sealed fault receiver. Never inherited through fork.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum FaultRoute {
    #[default]
    Central,
    Counting(u8),
    Local,
    Disabled,
}

/// One controller-wide record, never copied to a child or a VM peer. Only the
/// very next event may return an untouched, private, unbacked reservation.
/// Generation zero still describes cheap work, but cannot authorize a release.
#[derive(Default)]
pub struct Reservation {
    current: bool,
    range: Option<(usize, usize, usize, usize)>,
}

impl Reservation {
    pub fn begin_event(&mut self) {
        if !self.current {
            self.range = None;
        }
        self.current = false;
    }

    pub fn reserved(&mut self, pid: usize, base: usize, bytes: usize, generation: usize) {
        self.current = true;
        self.range = (generation != 0).then_some((pid, base, bytes, generation));
    }

    pub fn take_release(&mut self, pid: usize, base: usize, bytes: usize, generation: usize) -> bool {
        if self.current || self.range.take() != Some((pid, base, bytes, generation)) {
            return false;
        }
        self.current = true;
        true
    }

    /// Placement hint for the operation just completed, not evidence about PTEs.
    pub fn cheap(&self) -> bool {
        self.current
    }
}

impl FaultRoute {
    // Routing changes cost more than a single call. Do not install a receiver
    // on an isolated query or alternate between resolvers for mixed traffic.
    pub fn observe(&mut self, local: bool) -> bool {
        *self = match (*self, local) {
            (Self::Disabled | Self::Local, _) => return false,
            (_, false) => Self::Central,
            (Self::Central, true) => Self::Counting(1),
            (Self::Counting(7), true) => return true,
            (Self::Counting(count), true) => Self::Counting(count + 1),
        };
        false
    }
}

/// Admission uses timestamps from the supervisor only. A gap or an
/// unrelated operation ends the run. Failed hints never fail a syscall.
#[derive(Clone, Copy)]
pub enum Burst {
    Idle,
    Counting { count: u8, last: u64 },
    Local { last: u64 },
    Unavailable,
}

impl Burst {
    const SAMPLE: u8 = 8;
    // Local TSC ticks are a scheduling hint only. Allow short gaps while
    // concurrent workers take turns in the same dispatcher.
    const GAP: u64 = 1 << 23;

    pub const fn new() -> Self { Self::Idle }

    pub fn unavailable(&self) -> bool {
        matches!(self, Self::Unavailable)
    }

    pub fn peer_created(&mut self) {
        if self.unavailable() { *self = Self::Idle; }
    }

    pub fn observe(&mut self, stamp: Option<u64>, request: impl FnOnce(bool) -> Option<bool>) {
        let close = |last| stamp.is_some_and(|t| t.wrapping_sub(last) <= Self::GAP);
        *self = match (*self, stamp) {
            (Self::Unavailable, _) => return,
            (Self::Local { last }, Some(t)) if close(last) => Self::Local { last: t },
            (Self::Local { .. }, _) => {
                // Retain the return destination on a failed transfer.
                if request(false) != Some(false) { return; }
                Self::Idle
            }
            (_, None) => Self::Idle,
            (Self::Counting { count, last }, Some(t)) if close(last) => {
                if count < Self::SAMPLE - 1 {
                    Self::Counting { count: count + 1, last: t }
                } else {
                    match request(true) {
                        Some(true) => Self::Local { last: t },
                        Some(false) => Self::Unavailable,
                        None => Self::Idle,
                    }
                }
            }
            (_, Some(t)) => Self::Counting { count: 1, last: t },
        };
    }
}
