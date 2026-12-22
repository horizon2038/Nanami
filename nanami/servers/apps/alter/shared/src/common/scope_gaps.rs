//! Bounded opt-in gap distributions; endpoints are observations, not authority.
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
            maximum_ns: [0; GAP_NAMES.len()], valid: true,
            waits: alloc::vec::Vec::new(), truncated: false,
            top: [Gap::EMPTY; 16], used: 0 }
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
