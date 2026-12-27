//! Guest thread CPU clock. A9N does not export scheduler execution counters.
//! Charge each runnable guest an equal share of the available cores, capped
//! at one core per thread. Native work and preemption inside a runnable span
//! are invisible here. This is a virtual clock, unsuitable for quota enforcement.
use super::{Runtime, Word};

#[derive(Clone, Copy, Default)]
pub(super) struct ThreadTime {
    charged: Word,
    since: Option<Word>,
}

impl ThreadTime {
    pub(super) const EMPTY: Self = Self {
        charged: 0,
        since: None,
    };

    fn total(self, share: Word) -> Word {
        self.charged
            .saturating_add(self.since.map_or(0, |start| share.saturating_sub(start)))
    }
}

/// A single advancing clock lets a transition settle every runnable task
/// without scanning them or scheduling an extra periodic timer.
#[derive(Default)]
pub(super) struct Accounting {
    cores: Word,
    runnable: Word,
    last_ns: Option<Word>,
    share_ns: Word,
}

impl Accounting {
    pub(super) const fn new() -> Self {
        Self {
            cores: 0,
            runnable: 0,
            last_ns: None,
            share_ns: 0,
        }
    }

    fn advance(&mut self, sample: Option<(Word, Word)>) {
        let now = match sample {
            Some((ticks, 1_000_000_000)) => ticks,
            Some((ticks, hz)) if hz != 0 => {
                (ticks as u128 * 1_000_000_000 / hz as u128).min(Word::MAX as u128) as Word
            }
            _ => {
                // A missing boundary cannot be reconstructed from the next
                // successful sample. Never charge a sleep across that gap.
                self.last_ns = None;
                return;
            }
        };
        let Some(last) = self.last_ns.replace(now) else {
            return;
        };
        if self.runnable == 0 {
            return;
        }
        let elapsed = now.saturating_sub(last);
        let per_thread = if self.runnable <= self.cores {
            elapsed
        } else {
            (elapsed as u128 * self.cores as u128 / self.runnable as u128) as Word
        };
        self.share_ns = self.share_ns.saturating_add(per_thread);
    }
}

impl Runtime {
    // Only transitions into/out of a guest wait change the accounting set.
    // Transient suspends to inspect a peer or repair a mapping do not.
    fn set_runnable(&mut self, pid: Word, runnable: bool) {
        let Some(index) = self.managed_slot(pid) else {
            return;
        };
        let process = &self.managed[index];
        if process.cpu_time.since.is_some() == runnable || (runnable && process.exited) {
            return;
        }
        if self.cpu_accounting.cores == 0 {
            self.cpu_accounting.cores = nanami_runtime::request_nanami_info_smp()
                .map_or(1, |info| info.online_cores.max(1));
        }
        let sample = (self.timer_port != 0)
            .then(|| self.clock_reader.sample_query(self.timer_port).ok())
            .flatten();
        let clock = &mut self.cpu_accounting;
        clock.advance(sample);
        let task = &mut self.managed[index].cpu_time;
        if runnable {
            task.since = Some(clock.share_ns);
            clock.runnable += 1;
        } else {
            task.charged = task.total(clock.share_ns);
            task.since = None;
            clock.runnable -= 1;
        }
    }

    pub fn pause_guest(&mut self, pid: Word) {
        self.set_runnable(pid, false);
    }

    pub fn resume_guest(&mut self, pid: Word, pcb: Word) -> a9n_abi::CapabilityResult {
        let result = a9n_abi::arch::process_control_block::resume(pcb);
        if result.is_ok() {
            self.set_runnable(pid, true);
        }
        result
    }

    /// The caller supplies a fresh validated monotonic sample.
    pub fn thread_cpu_ns(&mut self, pid: Word, ticks: Word, hz: Word) -> Option<Word> {
        let index = self.managed_slot(pid)?;
        self.cpu_accounting.advance(Some((ticks, hz)));
        Some(
            self.managed[index]
                .cpu_time
                .total(self.cpu_accounting.share_ns),
        )
    }
}
