//! Clock-free caller/outcome counts for the opt-in syscall scope.
//! No fixed process limit, guest argument capture or CPU-time attribution.
use alloc::vec::Vec;
use super::syscall_scope::{Error, Total, OUTSIDE, SYSCALLS};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Identity {
    pub pid: usize,
    pub tgid: usize,
    pub comm: [u8; 16],
    pub image: [u8; 24],
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Outcome {
    Positive, Zero, Again, Interrupted, Error, Park, Resume, SignalReturn, Exit, Unsupported,
}
pub(crate) const OUTCOME_NAMES: [&str; 10] = [
    "positive", "zero", "again", "interrupted", "error", "park", "resume", "signal-return", "exit", "unsupported",
];

// Diagnostic monotonic scopes already measure the inclusive dispatch
// interval in nanoseconds. Do not introduce an additional clock read.
pub(crate) const SLOW_NS: u64 = 1_000_000;

#[derive(Clone, Copy, Default)]
pub(crate) struct Tail {
    pub calls: u64,
    pub elapsed: u64,
    pub maximum: u64,
}

impl Tail {
    fn observe(&mut self, ns: u64) {
        if ns >= SLOW_NS {
            // The caller first checks the sum of all durations. Every
            // admitted tail interval contributes at least SLOW_NS to it.
            self.calls += 1;
            self.elapsed += ns;
            self.maximum = self.maximum.max(ns);
        }
    }
}

pub(crate) struct Row {
    pub identity: Identity,
    pub number: usize,
    pub counts: [u64; OUTCOME_NAMES.len()],
    pub elapsed: u64,
    pub tail: Tail,
}

pub(crate) struct Callers {
    rows: Vec<Row>,
    pub failed: bool,
    observed: bool,
}

impl Callers {
    pub(crate) const fn new() -> Self {
        Self { rows: Vec::new(), failed: false, observed: false }
    }

    pub(crate) fn reset(&mut self) {
        self.rows.clear();
        self.failed = false;
        self.observed = false;
    }

    pub(crate) fn rows(&self) -> &[Row] { &self.rows }

    pub(crate) fn missing_identity(&mut self) {
        self.observed = true;
        self.failed = true;
    }

    pub(crate) fn record(&mut self, identity: Identity, number: usize, outcome: Outcome, elapsed: u64) -> Result<(), Error> {
        self.record_reserving(identity, number, outcome, elapsed,
            |rows| rows.try_reserve(1).map_err(|_| Error::NoMemory))
    }

    fn record_reserving(&mut self, identity: Identity, number: usize, outcome: Outcome, elapsed: u64,
        reserve: impl FnOnce(&mut Vec<Row>) -> Result<(), Error>) -> Result<(), Error>
    {
        self.observed = true;
        let result = match self.rows.binary_search_by(|row|
            row.identity.cmp(&identity).then_with(|| row.number.cmp(&number)))
        {
            Ok(index) => {
                let row = &mut self.rows[index];
                match (row.counts[outcome as usize].checked_add(1), row.elapsed.checked_add(elapsed)) {
                    (Some(count), Some(ticks)) => {
                        row.counts[outcome as usize] = count;
                        row.elapsed = ticks;
                        row.tail.observe(elapsed);
                        Ok(())
                    }
                    _ => Err(Error::Overflow),
                }
            }
            Err(index) => reserve(&mut self.rows).map(|()| {
                let mut counts = [0; OUTCOME_NAMES.len()];
                counts[outcome as usize] = 1;
                let mut tail = Tail::default();
                tail.observe(elapsed);
                self.rows.insert(index, Row { identity, number, counts, elapsed, tail });
            }),
        };
        self.failed |= result.is_err();
        result
    }

    /// Models can use the dispatch ledger without caller attribution. Once
    /// an attributed dispatch is observed, every admitted call must roll up.
    pub(crate) fn matches(&self, totals: &[Total; SYSCALLS + 1]) -> bool {
        if self.failed { return false; }
        if !self.observed { return true; }
        let mut counts = [Total { calls: 0, ticks: 0 }; SYSCALLS + 1];
        for row in &self.rows {
            let total = &mut counts[row.number.min(OUTSIDE)];
            for &count in &row.counts {
                let Some(next) = total.calls.checked_add(count) else { return false; };
                total.calls = next;
            }
            let Some(next) = total.ticks.checked_add(row.elapsed) else { return false; };
            total.ticks = next;
        }
        counts.iter().zip(totals).all(|(count, total)| count == total)
    }
}

/// Fixed byte metadata is hex encoded, not interpreted as format/serial text.
pub(crate) struct Hex<'a>(pub &'a [u8]);
impl core::fmt::Display for Hex<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for byte in self.0 { write!(f, "{:02x}", byte)?; }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn identity(pid: usize) -> Identity {
        Identity { pid, tgid: pid, comm: [0; 16], image: [0; 24] }
    }

    #[test]
    fn isolate_long_dispatches_including_the_threshold_and_preserve_totals() {
        let mut callers = Callers::new();
        for ns in [SLOW_NS, SLOW_NS - 1, SLOW_NS * 17, 1, SLOW_NS * 2] {
            callers.record(identity(2), 21, Outcome::Zero, ns).unwrap();
        }
        let row = &callers.rows()[0];
        assert_eq!((row.elapsed, row.counts[Outcome::Zero as usize]), (21 * SLOW_NS, 5));
        assert_eq!((row.tail.calls, row.tail.elapsed, row.tail.maximum), (3, 20 * SLOW_NS, 17 * SLOW_NS));
        callers.reset();
        callers.record(identity(2), 21, Outcome::Error, 0).unwrap();
        assert_eq!(callers.rows()[0].tail.calls, 0);
    }

    #[test]
    fn ordered_rows_preserve_process_and_exec_name_identity_and_full_width_numbers() {
        let mut callers = Callers::new();
        let mut renamed = identity(2);
        renamed.comm[0] = b'X';
        for (who, number) in [(identity(2), 47), (identity(1), 7), (renamed, 47),
            (identity(2), usize::MAX), (identity(2), 47)] {
            callers.record(who, number, Outcome::Again, 2).unwrap();
        }
        assert_eq!(callers.rows().len(), 4);
        assert!(callers.rows().windows(2).all(|rows|
            (rows[0].identity, rows[0].number) < (rows[1].identity, rows[1].number)));
        let mut totals = [Total::default(); SYSCALLS + 1];
        totals[47].calls = 3;
        totals[7].calls = 1;
        totals[OUTSIDE].calls = 1;
        totals[47].ticks = 6;
        totals[7].ticks = 2;
        totals[OUTSIDE].ticks = 2;
        assert!(callers.matches(&totals));
        totals[47].calls += 1;
        assert!(!callers.matches(&totals));
        callers.reset();
        assert!(callers.rows().is_empty());
        assert!(!callers.failed);
    }

    #[test]
    fn failed_growth_or_overflow_never_silently_drops_an_admitted_call() {
        let mut callers = Callers::new();
        callers.record(identity(1), 47, Outcome::Zero, 2).unwrap();
        assert_eq!(callers.record_reserving(identity(2), 47, Outcome::Again, 2,
            |_| Err(Error::NoMemory)), Err(Error::NoMemory));
        assert_eq!(callers.rows().len(), 1);
        assert!(callers.failed);
        callers.reset();
        callers.record(identity(1), 47, Outcome::Zero, 2).unwrap();
        callers.rows[0].counts[Outcome::Zero as usize] = u64::MAX;
        assert_eq!(callers.record_reserving(identity(1), 47, Outcome::Zero, 2,
            |_| panic!("existing rows must not allocate")), Err(Error::Overflow));
        assert_eq!(callers.rows[0].counts[Outcome::Zero as usize], u64::MAX);
        assert_eq!(callers.rows[0].elapsed, 2);
        assert!(callers.failed);
        assert!(!callers.matches(&[Total::default(); SYSCALLS + 1]));
        callers.reset();
        callers.record(identity(1), 47, Outcome::Zero, u64::MAX).unwrap();
        assert_eq!(callers.record(identity(1), 47, Outcome::Zero, 1), Err(Error::Overflow));
        assert_eq!(callers.rows[0].counts[Outcome::Zero as usize], 1);
        assert_eq!(callers.rows[0].elapsed, u64::MAX);
    }
}
