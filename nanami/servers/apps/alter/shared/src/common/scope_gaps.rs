//! Bounded opt-in gap distributions; endpoints are observations, not authority.
use super::syscall_scope::{Error, OUTSIDE};
pub(crate) const LIMITS_NS: [u64; 9] = [10_000, 50_000, 100_000, 250_000,
    1_000_000, 10_000_000, 100_000_000, 1_000_000_000, u64::MAX];
pub(crate) const GAP_NAMES: [&str; 3] = [
    "fault-continue-receive", "service-reply-receive", "receive-without-reply",
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GapKind { FaultContinue, ServiceReply, NoReply }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Endpoint {
    // 0 unknown, 1 syscall fault, 2 other fault, 3 service, 4 notification.
    pub kind: usize,
    pub identifier: usize,
    pub detail: usize,
}
impl Endpoint {
    pub const EMPTY: Self = Self { kind: 0, identifier: 0, detail: 0 };
}
// Only compare nonzero fault identifiers on this same service port. The raw
// identifier zero requires a separate lookup, so never guess its owner here.
pub(crate) const TURN_NAMES: [&str; 5] = [
    "same-syscall", "other-syscall", "same-fault", "other-fault", "unpaired",
];
fn turn(from: Endpoint, to: Endpoint) -> usize {
    if from.identifier == 0 || to.identifier == 0
        || !matches!(from.kind, 1 | 2) || !matches!(to.kind, 1 | 2)
    {
        return 4;
    }
    let different = usize::from(from.identifier != to.identifier);
    if from.kind == 1 && to.kind == 1 { different } else { 2 + different }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bin { pub calls: u64, pub ns: u64 }
impl Bin { const EMPTY: Self = Self { calls: 0, ns: 0 }; }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Gap {
    pub kind: GapKind,
    pub ns: u64,
    pub from: Endpoint,
    pub to: Endpoint,
}
impl Gap {
    const EMPTY: Self = Self { kind: GapKind::NoReply, ns: 0,
        from: Endpoint::EMPTY, to: Endpoint::EMPTY };
}
/// Snapshot of an Alter-managed task at the end of a long receive.
/// The same interval can be visible to multiple tasks and descriptors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Wait {
    pub pid: usize,
    pub parent: usize,
    pub number: Option<usize>,
    pub deadline: bool,
    pub count: usize,
    pub fd: Option<i32>,
    pub events: i16,
    // 0 other, 1 pipe reader, 2 pipe writer. Never retain a guest pointer.
    pub pipe_end: u8,
    // The peer port identifies the service without retaining IP addresses
    // or packet contents. A zero transport denotes a non-Internet FD.
    pub transport: u8,
    pub peer_port: u16,
    pub pipe_id: usize,
    pub readers: usize,
    pub writers: usize,
    pub bytes: usize,
}

pub(crate) const LONG_GAP_NS: u64 = 10_000_000;
const MAX_WAITS: usize = 128;

pub(crate) struct Gaps {
    pub bins: [[Bin; LIMITS_NS.len()]; GAP_NAMES.len()],
    pub turns: [[Bin; LIMITS_NS.len()]; TURN_NAMES.len()],
    // Outgoing syscall number, then same / different next caller.
    pub syscall_pairs: alloc::vec::Vec<[Bin; 2]>,
    pub maximum_ns: [u64; GAP_NAMES.len()],
    pub valid: bool,
    pub waits: alloc::vec::Vec<(Wait, Bin)>,
    pub truncated: bool,
    top: [Gap; 16],
    used: usize,
}
impl Gaps {
    pub const fn new() -> Self {
        Self { bins: [[Bin::EMPTY; LIMITS_NS.len()]; GAP_NAMES.len()],
            turns: [[Bin::EMPTY; LIMITS_NS.len()]; TURN_NAMES.len()],
            syscall_pairs: alloc::vec::Vec::new(),
            maximum_ns: [0; GAP_NAMES.len()], valid: true,
            waits: alloc::vec::Vec::new(), truncated: false,
            top: [Gap::EMPTY; 16], used: 0 }
    }
    pub fn reserve_pairs(&mut self) -> Result<(), Error> {
        let missing = (OUTSIDE + 1).saturating_sub(self.syscall_pairs.len());
        self.syscall_pairs.try_reserve_exact(missing).map_err(|_| Error::NoMemory)
    }

    pub fn reset(&mut self, timed: bool) {
        let mut pairs = core::mem::take(&mut self.syscall_pairs);
        pairs.clear();
        if timed {
            // Reserved before the start timestamp. No per-turn allocation.
            pairs.resize(OUTSIDE + 1, [Bin::EMPTY; 2]);
        }
        *self = Self { syscall_pairs: pairs, ..Self::new() };
    }

    pub fn record(&mut self, kind: GapKind, ns: u64, from: Endpoint, to: Endpoint) {
        if !self.valid { return; }
        let bucket = LIMITS_NS.iter().position(|&limit| ns <= limit).unwrap();
        let old = self.bins[kind as usize][bucket];
        let (Some(calls), Some(total)) = (old.calls.checked_add(1), old.ns.checked_add(ns)) else {
            self.valid = false;
            return;
        };
        self.bins[kind as usize][bucket] = Bin { calls, ns: total };
        if kind == GapKind::FaultContinue {
            // A subset of the same checked bucket cannot overflow.
            let class = turn(from, to);
            let bin = &mut self.turns[class][bucket];
            bin.calls += 1;
            bin.ns += ns;
            if class < 2 && !self.syscall_pairs.is_empty() {
                let pair = &mut self.syscall_pairs[from.detail.min(OUTSIDE)][class];
                let (Some(calls), Some(total)) = (pair.calls.checked_add(1), pair.ns.checked_add(ns)) else {
                    self.valid = false;
                    return;
                };
                *pair = Bin { calls, ns: total };
            }
        }
        self.maximum_ns[kind as usize] = self.maximum_ns[kind as usize].max(ns);
        // Most samples are shorter than the retained minimum; no shifting.
        if self.used == self.top.len() && ns <= self.top[self.used - 1].ns { return; }
        let position = self.top[..self.used].iter().position(|gap| ns > gap.ns).unwrap_or(self.used);
        let last = self.used.min(self.top.len() - 1);
        self.top.copy_within(position..last, position + 1);
        self.top[position] = Gap { kind, ns, from, to };
        self.used = (self.used + 1).min(self.top.len());
    }
    pub fn observe_wait(&mut self, key: Wait, ns: u64) {
        if ns < LONG_GAP_NS {
            return;
        }
        if let Some((_, bin)) = self.waits.iter_mut().find(|(k, _)| *k == key) {
            if let (Some(calls), Some(total)) = (bin.calls.checked_add(1), bin.ns.checked_add(ns)) {
                *bin = Bin { calls, ns: total };
            } else {
                self.truncated = true;
            }
        } else if self.waits.len() == MAX_WAITS || self.waits.try_reserve(1).is_err() {
            self.truncated = true;
        } else {
            self.waits.push((key, Bin { calls: 1, ns }));
        }
    }

    pub fn top(&self) -> &[Gap] { &self.top[..self.used] }
}

#[test]
fn assign_only_syscall_pairs_to_the_previous_number_and_clear_between_epochs() {
    let mut g = Gaps::new();
    g.reserve_pairs().unwrap();
    g.reset(true);
    let storage = g.syscall_pairs.as_ptr();
    let from = Endpoint { kind: 1, identifier: 1, detail: 8 };
    let next = Endpoint { detail: 0, ..from };
    let other = Endpoint { identifier: 7, detail: usize::MAX, ..from };
    g.record(GapKind::FaultContinue, 3, from, next);
    g.record(GapKind::FaultContinue, 4, other, next);
    g.record(GapKind::FaultContinue, 5, from, Endpoint { kind: 2, ..next });
    g.record(GapKind::FaultContinue, 6, from, Endpoint { identifier: 0, ..next });
    g.record(GapKind::NoReply, 7, from, next);
    assert_eq!(g.syscall_pairs[8], [Bin { calls: 1, ns: 3 }, Bin::EMPTY]);
    assert_eq!(g.syscall_pairs[OUTSIDE], [Bin::EMPTY, Bin { calls: 1, ns: 4 }]);
    assert_eq!(g.syscall_pairs.iter().flatten().map(|b| b.calls).sum::<u64>(), 2);
    g.reset(false);
    assert!(g.syscall_pairs.is_empty());
    g.reserve_pairs().unwrap();
    g.reset(true);
    assert_eq!(storage, g.syscall_pairs.as_ptr());
    assert!(g.syscall_pairs.iter().flatten().all(|b| *b == Bin::EMPTY));
}

#[test]
fn classify_consecutive_faults_without_guessing_the_zero_identifier() {
    let mut g = Gaps::new();
    let a = Endpoint { kind: 1, identifier: 7, detail: 42 };
    let b = Endpoint { identifier: 8, ..a };
    let page = Endpoint { kind: 2, ..a };
    let zero = Endpoint { identifier: 0, ..a };
    for (i,(from,to)) in [(a,a), (a,b), (page,a), (b,page), (zero,zero)].into_iter().enumerate() {
        for n in [10_000, 10_001, 100_000, 100_001] {
            g.record(GapKind::FaultContinue, n, from, to);
        }
        assert_eq!(g.turns[i][..4], [Bin { calls: 1, ns: 10_000 },
            Bin { calls: 1, ns: 10_001 }, Bin { calls: 1, ns: 100_000 },
            Bin { calls: 1, ns: 100_001 }]);
        assert!(g.turns[i][4..].iter().all(|bin| *bin == Bin::EMPTY));
    }
    let prior = g.turns;
    g.record(GapKind::ServiceReply, 1, a, b);
    g.record(GapKind::NoReply, 2, b, a);
    assert_eq!(g.turns, prior);
    assert_eq!(turn(a, Endpoint { kind: 4, ..b }), 4);
    assert_eq!(turn(Endpoint { kind: 3, ..b }, a), 4);
    assert_eq!(turn(a, zero), 4);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn buckets_include_exact_endpoints_and_account_every_sample_without_allocating() {
        let mut gaps = Gaps::new();
        for (index, &limit) in LIMITS_NS.iter().enumerate() {
            gaps.record(GapKind::FaultContinue, limit, Endpoint::EMPTY, Endpoint::EMPTY);
            assert_eq!(gaps.bins[0][index], Bin { calls: 1, ns: limit });
        }
        assert_eq!(gaps.maximum_ns[0], u64::MAX);
        assert!(gaps.valid);
        assert_eq!(gaps.bins[1], [Bin::EMPTY; LIMITS_NS.len()]);
    }
    #[test]
    fn top_sixteen_are_exact_stable_longest_observations_with_full_width_endpoints() {
        let mut gaps = Gaps::new();
        for ns in 0..100 {
            let from = Endpoint { kind: 3, identifier: usize::MAX, detail: usize::MAX - ns as usize };
            gaps.record(GapKind::ServiceReply, ns, from, Endpoint::EMPTY);
        }
        assert_eq!(gaps.top().len(), 16);
        for (index, gap) in gaps.top().iter().enumerate() {
            assert_eq!(gap.ns, 99 - index as u64);
            assert_eq!(gap.from.identifier, usize::MAX);
            assert_eq!(gap.from.detail, usize::MAX - gap.ns as usize);
        }
        let first = gaps.top()[0];
        gaps.record(GapKind::NoReply, 99, Endpoint::EMPTY, Endpoint::EMPTY);
        assert_eq!(gaps.top()[0], first);
        assert_eq!(gaps.top()[1].kind, GapKind::NoReply);
        gaps.record(GapKind::NoReply, 1, Endpoint::EMPTY, Endpoint::EMPTY);
        assert_eq!(gaps.top()[0], first);
    }
    #[test]
    fn overflow_invalidates_without_partially_updating_histogram_or_top() {
        let mut gaps = Gaps::new();
        gaps.record(GapKind::NoReply, u64::MAX, Endpoint::EMPTY, Endpoint::EMPTY);
        let before = gaps.bins;
        let top = gaps.top()[0];
        gaps.record(GapKind::NoReply, u64::MAX, Endpoint::EMPTY, Endpoint::EMPTY);
        assert!(!gaps.valid);
        assert_eq!(gaps.bins, before);
        assert_eq!(gaps.top(), &[top]);
        gaps = Gaps::new();
        gaps.bins[0][0].calls = u64::MAX;
        gaps.record(GapKind::FaultContinue, 1, Endpoint::EMPTY, Endpoint::EMPTY);
        assert!(!gaps.valid);
        assert_eq!(gaps.bins[0][0], Bin { calls: u64::MAX, ns: 0 });
        assert!(gaps.top().is_empty());
    }
}
