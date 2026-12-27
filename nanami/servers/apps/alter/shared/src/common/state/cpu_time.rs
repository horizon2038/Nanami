//! Virtual guest thread CPU time. Alpha reports placement with every
//! operation that can move a task. A9N exposes no execution counters, so
//! native preemption and time spent in other services remain invisible.
use super::{Runtime, Word};

const MAX_CPUS: usize = Word::BITS as usize;
// A legacy Alpha supplies no placement. Keep those tasks in their own
// shared clock and never report a guessed CPU number through getcpu.
const UNKNOWN: usize = MAX_CPUS;

#[derive(Clone, Copy)]
pub(super) struct ThreadTime {
    charged: Word,
    since: Option<Word>,
    cpu: usize,
}

impl Default for ThreadTime {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl ThreadTime {
    pub(super) const EMPTY: Self = Self {
        charged: 0,
        since: None,
        cpu: UNKNOWN,
    };

    fn total(self, share: Word) -> Word {
        self.charged
            .saturating_add(self.since.map_or(0, |start| share.saturating_sub(start)))
    }

    fn join(&mut self, clock: &mut CoreClock) {
        self.since = Some(clock.share_ns);
        clock.runnable += 1;
    }

    fn leave(&mut self, clock: &mut CoreClock) {
        self.charged = self.total(clock.share_ns);
        self.since = None;
        clock.runnable -= 1;
    }
}

/// Advance only the affected CPU at each transition. Each of its runnable
/// guests gets an equal share. This requires no periodic timer or task scan.
#[derive(Clone, Copy)]
struct CoreClock {
    runnable: Word,
    last_ns: Option<Word>,
    share_ns: Word,
}

impl CoreClock {
    const EMPTY: Self = Self {
        runnable: 0,
        last_ns: None,
        share_ns: 0,
    };

    fn advance(&mut self, now: Option<Word>) {
        // A missing boundary cannot be reconstructed from the next sample.
        // Never charge a sleep across that gap.
        let last = core::mem::replace(&mut self.last_ns, now);
        if let (Some(last), Some(now)) = (last, now) {
            if self.runnable != 0 {
                let elapsed = now.saturating_sub(last);
                self.share_ns = self.share_ns.saturating_add(elapsed / self.runnable);
            }
        }
    }
}

fn nanoseconds(ticks: Word, hz: Word) -> Option<Word> {
    match hz {
        0 => None,
        1_000_000_000 => Some(ticks),
        _ => Some((ticks as u128 * 1_000_000_000 / hz as u128).min(Word::MAX as u128) as Word),
    }
}

pub(super) struct Accounting {
    cores: [CoreClock; MAX_CPUS + 1],
}

impl Default for Accounting {
    fn default() -> Self {
        Self::new()
    }
}

impl Accounting {
    pub(super) const fn new() -> Self {
        Self {
            cores: [CoreClock::EMPTY; MAX_CPUS + 1],
        }
    }
}

impl Runtime {
    fn cpu_sample(&mut self) -> Option<Word> {
        if self.timer_port == 0 {
            return None;
        }
        let (ticks, hz) = self.clock_reader.sample_query(self.timer_port).ok()?;
        nanoseconds(ticks, hz)
    }

    pub fn guest_cpu(&self, pid: Word) -> Option<Word> {
        let cpu = self.managed[self.managed_slot(pid)?].cpu_time.cpu;
        (cpu != UNKNOWN).then_some(cpu)
    }

    /// Change placement once Alpha has committed a move. For a running
    /// task the old and new CPU clocks share exactly one sample boundary.
    pub fn note_guest_cpu(&mut self, pid: Word, cpu: Option<Word>) {
        let Some(index) = self.managed_slot(pid) else {
            return;
        };
        let cpu = cpu.filter(|&id| id < MAX_CPUS).unwrap_or(UNKNOWN);
        let task = &mut self.managed[index].cpu_time;
        if task.cpu == cpu {
            return;
        }
        if task.since.is_none() {
            task.cpu = cpu;
            return;
        }
        let sample = self.cpu_sample();
        let task = &mut self.managed[index].cpu_time;
        let cores = &mut self.cpu_accounting.cores;
        cores[task.cpu].advance(sample);
        task.leave(&mut cores[task.cpu]);
        task.cpu = cpu;
        cores[cpu].advance(sample);
        task.join(&mut cores[cpu]);
    }

    // Transient suspends to inspect a peer or repair a mapping do not
    // change the accounting set.
    fn set_runnable(&mut self, pid: Word, runnable: bool) {
        let Some(index) = self.managed_slot(pid) else {
            return;
        };
        let process = &self.managed[index];
        if process.cpu_time.since.is_some() == runnable || (runnable && process.exited) {
            return;
        }
        let sample = self.cpu_sample();
        let task = &mut self.managed[index].cpu_time;
        let clock = &mut self.cpu_accounting.cores[task.cpu];
        clock.advance(sample);
        if runnable {
            task.join(clock);
        } else {
            task.leave(clock);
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
        let task = self.managed[self.managed_slot(pid)?].cpu_time;
        let clock = &mut self.cpu_accounting.cores[task.cpu];
        clock.advance(nanoseconds(ticks, hz));
        Some(task.total(clock.share_ns))
    }
}
