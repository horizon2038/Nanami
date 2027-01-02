//! Per-task routing for a sealed fault receiver. Never inherited through fork.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum FaultRoute {
    #[default]
    Central,
    Counting { count: u8, needs_page: bool },
    Cooling(u8),
    Local,
    Disabled,
}

/// One controller-wide run of unbacked anonymous reservations and exact
/// releases. Only these operations can carry evidence across a VMA edit.
/// A fault, other IPC or a change to the shared backing generation breaks
/// the run. Direct-mapped slots bound the cost of concurrent reservations.
#[derive(Default)]
pub struct Reservation {
    current: bool,
    generation: usize,
    valid: u8,
    ranges: [(usize, usize, usize); 8],
}

impl Reservation {
    pub fn begin_event(&mut self) {
        if !self.current {
            self.generation = 0;
        }
        self.current = false;
    }

    pub fn interrupt(&mut self) {
        self.generation = 0;
    }

    pub fn reserved(&mut self, pid: usize, base: usize, bytes: usize, before: usize, after: usize) {
        if before == 0 || before != self.generation || self.current {
            self.valid = 0;
        }
        let index = pid % self.ranges.len();
        self.ranges[index] = (pid, base, bytes);
        self.valid |= 1 << index;
        self.generation = after;
        self.current = true;
    }

    pub fn take_release(&mut self, pid: usize, base: usize, bytes: usize, generation: usize) -> bool {
        let index = pid % self.ranges.len();
        if self.current || core::mem::take(&mut self.generation) != generation || generation == 0
            || self.valid & (1 << index) == 0 || self.ranges[index] != (pid, base, bytes)
        {
            return false;
        }
        self.valid &= !(1 << index);
        self.current = true;
        true
    }

    // Only a complete, successful logical unmap preserves the other slots.
    pub fn released(&mut self, generation: usize) {
        self.generation = generation;
    }

    /// Placement hint for the operation just completed, not evidence about PTEs.
    pub fn cheap(&self) -> bool {
        self.current
    }
}

impl FaultRoute {
    // Routing changes cost more than a single call. Do not install a receiver
    // on an isolated query or alternate between resolvers for mixed traffic.
    pub fn observe(&mut self, local: bool, page: bool) -> bool {
        *self = match (*self, local) {
            (Self::Disabled | Self::Local, _) => return false,
            (Self::Cooling(0 | 1), _) => Self::Central,
            (Self::Cooling(n), _) => Self::Cooling(n - 1),
            (_, false) => Self::Central,
            (Self::Central, true) => Self::Counting { count: 1, needs_page: page },
            (Self::Counting { count, needs_page }, true) => {
                // The installation can prove only the current call's page.
                // After a mixed run, prefer its next memory access. Fall back
                // to a scalar installation after eight straight scalar calls.
                if count >= 7 && (page || !needs_page || count >= 14) {
                    return true;
                }
                Self::Counting { count: count + 1, needs_page: needs_page || page }
            }
        };
        false
    }

    pub fn handed_back(replies: usize) -> Self {
        // A workload spanning incompatible pages can immediately miss again.
        // Use the count only to delay retries, never to authorize a reply.
        if replies < 4 { Self::Cooling(64) } else { Self::Central }
    }
}

/// Admission uses timestamps from the supervisor only. Brief interruptions
/// may preserve an accepted hint but never count toward a new one.
#[derive(Clone, Copy)]
pub enum Burst {
    Idle,
    FaultSample { count: u8, last: u64 },
    FaultLocal { left: u8, last: u64 },
    Recover { ticks: u32, last: u64 },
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

    pub fn affinity_changed(&mut self) {
        // A cold mask or a failed request can leave an existing temporary
        // placement intact. Keep the pending return until Alpha confirms it.
        if !matches!(self, Self::Local { .. } | Self::Loading { .. } | Self::FaultLocal { .. }) {
            *self = Self::Idle;
        }
    }

    // A vfork parent is runnable again after exec. It may start other
    // children. Do not request co-location until it actually waits.
    pub fn after_vfork_exec(&mut self) {
        if matches!(*self, Self::Idle | Self::Counting { .. } | Self::FaultSample { .. } | Self::Recover { .. }) {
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
            (Self::Idle | Self::FaultSample { .. } | Self::Counting { .. } | Self::Recover { .. }, Some(t)) =>
                Self::FaultSample { count: 1, last: t },
            (Self::FaultSample { .. }, None) => Self::Idle,
            _ => return,
        };
    }

    /// A worker can compute for a long time on the supervisor CPU after
    /// a short burst. After it returns home, require comparable time in
    /// dense replies before another transfer. Never delay a return home.
    pub fn observe_syscall(
        &mut self, stamp: Option<u64>, private_setup: bool,
        shared_return: impl FnOnce() -> Option<u64>,
        request: impl FnOnce(bool) -> Option<bool>,
    ) {
        let previous = *self;
        self.observe(stamp, private_setup, request);
        if let (Self::Local { last, .. }, Self::Idle) = (previous, *self) {
            let Some(gap) = shared_return().and_then(|t| t.checked_sub(last)) else { return };
            if gap > Self::GAP {
                let ticks = gap.min(Self::GAP * u64::from(Self::SAMPLE)) as u32;
                *self = Self::Recover { ticks, last: 0 };
            }
        }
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
            (Self::Recover { ticks, .. }, None) => Self::Recover { ticks, last: 0 },
            (Self::Recover { ticks, last }, Some(t)) if !private_setup => {
                let elapsed = if last != 0 && close(last) { t.wrapping_sub(last) as u32 } else { 0 };
                if elapsed >= ticks {
                    Self::Counting { count: 1, last: t }
                } else {
                    Self::Recover { ticks: ticks - elapsed, last: t }
                }
            }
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
