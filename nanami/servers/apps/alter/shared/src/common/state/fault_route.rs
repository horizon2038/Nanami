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

/// Admission uses timestamps from the supervisor only. Brief interruptions
/// may preserve an accepted hint but never count toward a new one.
#[derive(Clone, Copy)]
pub enum Burst {
    Idle,
    FaultSample { count: u8, last: u64 },
    FaultLocal { left: u8, last: u64 },
    Counting { count: u8, last: u64 },
    Local { last: u64, skipped: u8 },
    AwaitParent { left: u8 },
    Loading { left: u8, last: u64 },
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

    // A vfork parent is runnable again after exec. It may start other
    // children. Do not request co-location until it actually waits.
    pub fn after_vfork_exec(&mut self) {
        if matches!(*self, Self::Idle | Self::Counting { .. } | Self::FaultSample { .. }) {
            *self = Self::AwaitParent { left: Self::SAMPLE };
        }
    }

    pub fn starting(&self) -> bool {
        matches!(*self, Self::AwaitParent { .. } | Self::Loading { .. })
    }

    pub fn awaiting_parent(&self) -> bool {
        matches!(*self, Self::AwaitParent { .. })
    }

    // Restarting the eight-reply sample after every change of syscall mix
    // can send a private worker home and straight back. Keep the timestamp
    // of the last qualifying reply. Intervening replies cannot renew it.
    pub fn retain_local(&mut self, stamp: impl FnOnce() -> Option<u64>) -> bool {
        let Self::Local { last, skipped } = self else { return false };
        if *skipped == 4 || !stamp().is_some_and(|t| t.wrapping_sub(*last) <= (1 << 20)) {
            return false;
        }
        *skipped += 1;
        true
    }

    // Bound both the wait observation window and the number of replies
    // before we relinquish the temporary CPU. Never move a running task.
    pub fn startup_reply(
        &mut self, stamp: Option<u64>, waiting: bool, request: impl FnOnce(bool) -> Option<bool>,
    ) {
        *self = match (*self, stamp) {
            (Self::AwaitParent { .. }, Some(t)) if waiting => match request(true) {
                Some(true) => Self::Loading { left: 32, last: t },
                Some(false) => Self::Unavailable,
                None => Self::Idle,
            },
            (Self::AwaitParent { left }, Some(_)) if left > 1 => Self::AwaitParent { left: left - 1 },
            (Self::AwaitParent { .. }, _) => Self::Idle,
            (Self::Loading { left, last }, Some(t))
                if waiting && left > 1 && t.wrapping_sub(last) <= Self::GAP =>
                    Self::Loading { left: left - 1, last: t },
            (Self::Loading { .. }, _) => {
                if request(false) != Some(false) { return; }
                Self::Idle
            }
            _ => return,
        };
    }

    pub fn fault_local(&self) -> bool {
        matches!(self, Self::FaultLocal { .. })
    }

    // Only repaired, blocked faults count. Never mix sparse memory
    // activity into the syscall or exec admission sample. A short lease
    // limits the consecutive replies before returning a worker home.
    pub fn observe_fault(&mut self, stamp: Option<u64>, request: impl FnOnce(bool) -> Option<bool>) {
        const GAP: u64 = 1 << 21;
        *self = match (*self, stamp) {
            (Self::FaultLocal { last, left }, Some(t)) if left > 1 && t.wrapping_sub(last) <= GAP =>
                Self::FaultLocal { last: t, left: left - 1 },
            (Self::FaultLocal { .. }, _) => {
                if request(false) != Some(false) { return; }
                Self::Idle
            }
            (Self::FaultSample { count, last }, Some(t)) if t.wrapping_sub(last) <= GAP => {
                if count < Self::SAMPLE - 1 {
                    Self::FaultSample { count: count + 1, last: t }
                } else {
                    match request(true) {
                        Some(true) => Self::FaultLocal { last: t, left: 64 },
                        Some(false) => Self::Unavailable,
                        None => Self::Idle,
                    }
                }
            }
            (Self::Idle | Self::FaultSample { .. } | Self::Counting { .. }, Some(t)) =>
                Self::FaultSample { count: 1, last: t },
            (Self::FaultSample { .. }, None) => Self::Idle,
            _ => return,
        };
    }

    // Keep placement transitions out of the syscall classification path.
    #[inline(never)]
    pub fn observe(
        &mut self, stamp: Option<u64>, private_setup: bool,
        request: impl FnOnce(bool) -> Option<bool>,
    ) {
        let close = |last| stamp.is_some_and(|t| t.wrapping_sub(last) <= Self::GAP);
        *self = match (*self, stamp) {
            (Self::Unavailable, _) => return,
            (Self::Local { last, .. }, Some(t)) if close(last) => Self::Local { last: t, skipped: 0 },
            (Self::Local { .. } | Self::FaultLocal { .. }, _) => {
                // Retain the return destination on a failed transfer.
                if request(false) != Some(false) { return; }
                Self::Idle
            }
            (_, None) => Self::Idle,
            (Self::Counting { count, last }, Some(t)) if close(last) => {
                // Short setup sequences often end before the eighth reply.
                // A third qualifying reply can justify a move when the task
                // has a private VM and the latest interval is also short.
                let dense = private_setup && count >= 2 && t.wrapping_sub(last) <= (1 << 20);
                if !dense && count < Self::SAMPLE - 1 {
                    Self::Counting { count: count + 1, last: t }
                } else {
                    match request(true) {
                        Some(true) => Self::Local { last: t, skipped: 0 },
                        Some(false) => Self::Unavailable,
                        None => Self::Idle,
                    }
                }
            }
            (_, Some(t)) => Self::Counting { count: 1, last: t },
        };
    }
}
