//! Virtual guest thread CPU time. Alpha reports placement with every
//! operation that can move a task. A9N exposes no execution counters, so
//! native preemption and time spent in other services remain invisible.
use super::{Runtime, Word};

const MAX_CPUS: usize = Word::BITS as usize;
// Match Alpha's initial Linux priority and keep cloned tasks below services.
const PRIORITIES: usize = 4;

// Use the same classes for PCB configuration and accounting. Higher native
// priorities run first. Class zero is the first entry in the clock array.
pub(crate) fn native_priority(nice: i32) -> Word {
    PRIORITIES - nice.clamp(0, 19) as Word * PRIORITIES / 20
}

// A legacy Alpha supplies no placement. Keep those tasks in their own
// shared clock and never report a guessed CPU number through getcpu.
const UNKNOWN: usize = MAX_CPUS;

#[derive(Clone, Copy)]
pub(super) struct ThreadTime {
    charged: Word,
    // CPU time of reaped siblings. Only the process clock includes it.
    retired: Word,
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
        retired: 0,
        since: None,
        cpu: UNKNOWN,
    };

    fn class(self, nice: i32) -> usize {
        // An old Alpha may have placed these tasks on different CPUs.
        if self.cpu == UNKNOWN { 0 } else { PRIORITIES - native_priority(nice) }
    }

    fn total(self, clock: &CoreClock, nice: i32) -> Word {
        self.charged.saturating_add(self.since.map_or(0, |start| {
            clock.share_ns[self.class(nice)].saturating_sub(start)
        }))
    }

    fn join(&mut self, clock: &mut CoreClock, nice: i32) {
        let class = self.class(nice);
        self.since = Some(clock.share_ns[class]);
        clock.runnable[class] += 1;
    }

    fn leave(&mut self, clock: &mut CoreClock, nice: i32) {
        self.charged = self.total(clock, nice);
        self.since = None;
        clock.runnable[self.class(nice)] -= 1;
    }
}

/// Advance only the affected CPU. Round robin applies within the highest
/// runnable priority. A short observed wake chain can refine the split
/// between two peers. No periodic timer or task scan is necessary.
#[derive(Clone, Copy)]
struct CoreClock {
    runnable: [Word; PRIORITIES],
    last_ns: Option<Word>,
    share_ns: [Word; PRIORITIES],
}

impl CoreClock {
    const EMPTY: Self = Self {
        runnable: [0; PRIORITIES],
        last_ns: None,
        share_ns: [0; PRIORITIES],
    };

    fn sample(&mut self, now: Option<Word>) {
        // A missing boundary cannot be reconstructed from the next sample.
        // Never charge a sleep across that gap.
        let last = core::mem::replace(&mut self.last_ns, now);
        if let (Some(last), Some(now)) = (last, now) {
            if let Some(class) = self.runnable.iter().position(|&count| count != 0) {
                let count = self.runnable[class];
                let share = now.saturating_sub(last) / count;
                self.share_ns[class] = self.share_ns[class].saturating_add(share);
                // Frequent reads must not discard sub-nanosecond shares.
                // Only consume the time already credited to every task.
                self.last_ns = Some(last + share * count);
            }
        }
    }

    fn advance(&mut self, now: Option<Word>) {
        self.sample(now);
        // The membership is changing. Do not give newly runnable tasks
        // any remainder from the previous set.
        self.last_ns = now;
    }
}

fn nanoseconds(ticks: Word, hz: Word) -> Option<Word> {
    match hz {
        0 => None,
        1_000_000_000 => Some(ticks),
        _ => Some((ticks as u128 * 1_000_000_000 / hz as u128).min(Word::MAX as u128) as Word),
    }
}

// Only the central Alter PCB records transitions. It has fixed affinity,
// even when Alpha moves one of the guest threads. Local stamps are weights
// between two measured boundaries on that PCB, never a system clock.
const MAX_CHANGES: usize = 16;
// A sparse transition takes a fresh sample even if there is still room.
// The limit controls sampling frequency, never conversion to nanoseconds.
const MAX_LOCAL_TICKS: u64 = 1 << 20;

// Bound any attribution to one nominal 250 Hz tick. This is an estimate
// of a short handoff, independent of the actual native scheduling quantum.
const MAX_HANDOFF_NS: Word = 4_000_000;

#[derive(Clone, Copy)]
enum Transition {
    Pause,
    Resume { waker: Option<Word> },
}

impl Transition {
    fn runnable(self) -> bool {
        matches!(self, Self::Resume { .. })
    }
}

#[derive(Clone, Copy)]
struct Change {
    stamp: u64,
    index: usize,
    transition: Transition,
}

// Both ends are stable managed slots. Removal settles pending changes
// before either index can name another task.
struct Wake {
    from: usize,
    to: usize,
    ns: Word,
}

pub(super) struct Accounting {
    cores: [CoreClock; MAX_CPUS + 1],
    anchor: Option<(u64, Word)>,
    changes: [Change; MAX_CHANGES],
    len: usize,
    wake: Option<Wake>,
    supervisor: usize,
    #[cfg(target_arch = "x86_64")]
    next_balance_ns: Word,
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
            anchor: None,
            changes: [Change { stamp: 0, index: 0, transition: Transition::Pause }; MAX_CHANGES],
            len: 0,
            wake: None,
            supervisor: UNKNOWN,
            #[cfg(target_arch = "x86_64")]
            next_balance_ns: 0,
        }
    }

    fn pending(&self, index: usize) -> Option<bool> {
        self.changes[..self.len]
            .iter()
            .rev()
            .find(|c| c.index == index)
            .map(|c| c.transition.runnable())
    }

    fn defer(&mut self, change: Change) -> bool {
        let Some((start, _)) = self.anchor else {
            return false;
        };
        let last = self.changes[..self.len].last().map_or(start, |c| c.stamp);
        if self.len == MAX_CHANGES
            || change.stamp <= last
            || change.stamp - start > MAX_LOCAL_TICKS
        {
            return false;
        }
        self.changes[self.len] = change;
        self.len += 1;
        true
    }
}

impl Runtime {
    fn cpu_stamp(&self) -> Option<u64> {
        #[cfg(target_arch = "x86_64")]
        if self.clock_reader.continuous_tick_hz(self.timer_port).is_some() {
            return nanami_runtime::diagnostics::local_stamp();
        }
        None
    }

    fn cpu_sample(&mut self) -> Option<Word> {
        let now = self.read_cpu_sample();
        self.settle_cpu_time(now);
        now
    }

    fn read_cpu_sample(&mut self) -> Option<Word> {
        if self.timer_port == 0 {
            return None;
        }
        let (ticks, hz) = self.clock_reader.sample_query(self.timer_port).ok()?;
        nanoseconds(ticks, hz)
    }

    // Replay in service order before any clock observation or change to a
    // referenced slot, CPU or priority. A missing boundary invalidates all
    // pending intervals. Still apply membership changes exactly once.
    fn settle_cpu_time(&mut self, now: Option<Word>) {
        // A calibrated TSC already gives the local time in nanoseconds.
        // Keep a closing boundary for transitions queued before calibration.
        let end = if self.clock_reader.uses_tsc() && self.cpu_accounting.len == 0 {
            None
        } else {
            self.cpu_stamp().zip(now)
        };
        let accounting = &mut self.cpu_accounting;
        let start = core::mem::replace(&mut accounting.anchor, end);
        let len = core::mem::take(&mut accounting.len);
        if len == 0 {
            return;
        }
        let last = accounting.changes[len - 1].stamp;
        let window = start
            .zip(end)
            .filter(|&((_, from), (stop, to))| stop >= last && to >= from);
        for i in 0..len {
            let change = self.cpu_accounting.changes[i];
            let at = window.map(|((start, from), (stop, to))| {
                // defer() requires start < change.stamp <= last <= stop.
                let elapsed = (to - from) as u128 * (change.stamp - start) as u128;
                from + (elapsed / (stop - start) as u128) as Word
            });
            self.apply_runnable(change.index, change.transition, at);
        }
    }

    /// Alpha fixes the supervisor's placement at startup. Older seal replies
    /// leave it unspecified, so they never enable idle CPU hints.
    pub(crate) fn note_supervisor_cpu(&mut self, cpu: Option<Word>) {
        self.cpu_accounting.supervisor = cpu.filter(|&cpu| cpu < MAX_CPUS).unwrap_or(UNKNOWN);
    }

    /// A wake on the supervisor CPU may sit behind a compute-bound peer.
    /// Only consider stopped workers outside a guest fault. The current
    /// receiver, guest affinity and actual PCB state are rechecked in Alpha.
    #[cfg(target_arch = "x86_64")]
    fn balance_local_worker(&mut self, pid: Word) {
        // Don't move workers on brief overlaps or consecutive wakes.
        const BUSY_NS: Word = 1_000_000;
        const BALANCE_INTERVAL_NS: Word = 100_000_000;

        let local = self.cpu_accounting.supervisor;
        let count = self.online_cores;
        if self.current_fault_pid != 0 || local >= count || !(2..=MAX_CPUS).contains(&count)
            || !self.clock_reader.uses_tsc()
        {
            return;
        }
        let Some(index) = self.managed_slot(pid) else { return };
        let task = &self.managed[index];
        if task.cpu_time.cpu != local || task.tgid == pid || task.exited
            || task.personality != super::OsPersonality::Linux
            || task.cpu_mask != Word::MAX >> (MAX_CPUS - count)
            || self.fault_routes[index].get() == super::FaultRoute::Local
        {
            return;
        }

        // Settle deferred joins and leaves before inspecting any run set.
        let Some(now) = self.cpu_sample() else { return };
        if self.managed[index].cpu_time.since.is_some() {
            return;
        }
        let accounting = &mut self.cpu_accounting;
        let source = &accounting.cores[local];
        let Some(since) = source.last_ns else { return };
        if now < accounting.next_balance_ns || now.saturating_sub(since) < BUSY_NS
            || source.runnable == [0; PRIORITIES]
        {
            return;
        }
        let mut idle = 0;
        for (cpu, clock) in accounting.cores[..count].iter().enumerate() {
            if clock.runnable == [0; PRIORITIES] {
                idle |= 1 << cpu;
            }
        }
        if idle == 0 {
            return;
        }
        accounting.next_balance_ns = now.saturating_add(BALANCE_INTERVAL_NS);
        use nanami_runtime::RequestError;
        match nanami_runtime::supervised::balance_local_worker(pid, idle) {
            Ok(cpu) => self.note_guest_cpu(pid, cpu),
            // A lost reply can conceal a successful move. Leave affinity
            // discovery to sched_getaffinity instead of guessing a CPU.
            Err(RequestError::Transport | RequestError::Protocol) => self.note_guest_cpu(pid, None),
            Err(_) => {}
        }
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
        // Alpha inherits the calling task's mask across fork and clone.
        // Discard an inherited hint if a legacy or fixed placement cannot
        // confirm it. The first sched_getaffinity will query Alpha again.
        if cpu == UNKNOWN || self.managed[index].cpu_mask & (1 << cpu) == 0 {
            self.managed[index].cpu_mask = 0;
        }
        let task = self.managed[index].cpu_time;
        if task.cpu == cpu {
            return;
        }
        let sample = self.before_cpu_change(index);
        if self.managed[index].cpu_time.since.is_none() {
            self.managed[index].cpu_time.cpu = cpu;
            return;
        }
        let nice = self.managed[index].job.nice;
        let task = &mut self.managed[index].cpu_time;
        let cores = &mut self.cpu_accounting.cores;
        cores[task.cpu].advance(sample);
        task.leave(&mut cores[task.cpu], nice);
        task.cpu = cpu;
        cores[cpu].advance(sample);
        task.join(&mut cores[cpu], nice);
    }

    fn before_cpu_change(&mut self, index: usize) -> Option<Word> {
        if self.managed[index].cpu_time.since.is_some()
            || self.cpu_accounting.pending(index).is_some()
        {
            let now = self.cpu_sample();
            self.cpu_accounting.wake = None;
            return now;
        }
        None
    }

    /// Commit the nice value only after the PCB update has succeeded.
    pub(crate) fn note_guest_nice(&mut self, pid: Word, nice: i32) {
        let Some(index) = self.managed_slot(pid) else {
            return;
        };
        let process = &self.managed[index];
        let old = process.job.nice;
        let task = process.cpu_time;
        if task.class(old) != task.class(nice) {
            let sample = self.before_cpu_change(index);
            let task = &mut self.managed[index].cpu_time;
            if task.since.is_some() {
                let clock = &mut self.cpu_accounting.cores[task.cpu];
                clock.advance(sample);
                task.leave(clock, old);
                task.join(clock, nice);
            }
        }
        self.managed[index].job.nice = nice;
    }

    // Transient suspends to inspect a peer or repair a mapping do not
    // change the accounting set.
    fn change_runnable(&mut self, pid: Word, transition: Transition) {
        let Some(index) = self.managed_slot(pid) else {
            return;
        };
        let process = &self.managed[index];
        let current = self.cpu_accounting.pending(index).unwrap_or(process.cpu_time.since.is_some());
        let runnable = transition.runnable();
        if current == runnable || (runnable && process.exited) {
            return;
        }
        // Batch expensive provider reads. With an already calibrated
        // clock the transition itself costs one local stamp, and a later
        // observation need not reconstruct the interval from two samples.
        if !self.clock_reader.uses_tsc() && self.cpu_stamp().is_some_and(|stamp| {
            self.cpu_accounting.defer(Change { stamp, index, transition })
        }) {
            return;
        }
        let sample = self.cpu_sample();
        self.apply_runnable(index, transition, sample);
    }

    fn apply_runnable(&mut self, index: usize, transition: Transition, sample: Option<Word>) {
        let nice = self.managed[index].job.nice;
        let task = &mut self.managed[index].cpu_time;
        let clock = &mut self.cpu_accounting.cores[task.cpu];
        clock.advance(sample);
        if let Transition::Resume { waker } = transition {
            task.join(clock, nice);
            self.account_wake(index, waker, sample);
        } else {
            task.leave(clock, nice);
            let pair = self.cpu_accounting.wake.as_ref();
            if sample.is_none() || pair.is_some_and(|p| p.from == index || p.to == index) {
                self.cpu_accounting.wake = None;
            }
        }
    }

    // A single private wake enqueues B before Alter returns to A. If B
    // in turn wakes C while A is still ready on the same CPU, count the
    // shared part of this short interval towards B. No other ready task
    // loses time. Never revise an interval observed through either clock.
    fn account_wake(&mut self, to: usize, waker: Option<Word>, now: Option<Word>) {
        let previous = self.cpu_accounting.wake.take();
        let Some((from, ns)) = waker.and_then(|pid| self.managed_slot(pid)).zip(now) else {
            return;
        };
        let sender = &self.managed[from];
        let target = &self.managed[to];
        let cpu = sender.cpu_time.cpu;
        let class = sender.cpu_time.class(sender.job.nice);
        let Some(since) = sender.cpu_time.since else {
            return;
        };
        if from == to
            || cpu == UNKNOWN
            || cpu != target.cpu_time.cpu
            || sender.tgid != target.tgid
            || class != target.cpu_time.class(target.job.nice)
        {
            return;
        }
        self.cpu_accounting.wake = Some(Wake { from, to, ns });
        let Some(pair) = previous else {
            return;
        };
        // C has just joined. A and B must be its only active peers in
        // this class. Any other resume cancels the previous observation.
        let clock = &self.cpu_accounting.cores[cpu];
        if from != pair.to
            || clock.runnable[class] != 3
            || ns.checked_sub(pair.ns).is_none_or(|age| age > MAX_HANDOFF_NS)
        {
            return;
        }
        let Some(start) = &mut self.managed[pair.from].cpu_time.since else {
            return;
        };
        // Debit only A's unreported share since both joined. The same
        // amount goes to B, keeping the group total unchanged.
        let overlap = clock.share_ns[class].saturating_sub(since.max(*start));
        *start += overlap;
        let charged = &mut self.managed[from].cpu_time.charged;
        *charged = charged.saturating_add(overlap);
    }

    pub fn pause_guest(&mut self, pid: Word) {
        self.change_runnable(pid, Transition::Pause);
    }

    pub fn resume_guest(&mut self, pid: Word, pcb: Word) -> a9n_abi::CapabilityResult {
        self.resume_guest_by(pid, pcb, None)
    }

    pub(crate) fn resume_guest_by(
        &mut self,
        pid: Word,
        pcb: Word,
        waker: Option<Word>,
    ) -> a9n_abi::CapabilityResult {
        #[cfg(target_arch = "x86_64")]
        if waker.is_none() {
            self.balance_local_worker(pid);
        }
        let result = a9n_abi::arch::process_control_block::resume(pcb);
        if result.is_ok() {
            self.change_runnable(pid, Transition::Resume { waker });
        }
        result
    }

    /// The caller supplies a fresh validated monotonic sample.
    pub fn thread_cpu_ns(&mut self, pid: Word, ticks: Word, hz: Word) -> Option<Word> {
        let now = nanoseconds(ticks, hz);
        self.settle_cpu_time(now);
        self.cpu_accounting.wake = None;
        let process = &self.managed[self.managed_slot(pid)?];
        let task = process.cpu_time;
        let clock = &mut self.cpu_accounting.cores[task.cpu];
        clock.sample(now);
        Some(task.total(clock, process.job.nice))
    }

    /// Called after the last pause and immediately before clearing a slot.
    /// A reaped thread's work belongs to its process, never to wait's parent.
    pub(super) fn retire_cpu_time(&mut self, index: usize) {
        if self.cpu_accounting.pending(index).is_some() {
            self.cpu_sample();
        }
        self.cpu_accounting.wake = None;
        let retiring = &self.managed[index];
        let total = retiring
            .cpu_time
            .charged
            .saturating_add(retiring.cpu_time.retired);
        if total == 0 {
            return;
        }
        let group = retiring.tgid;
        let recipient = self
            .managed_slot(group)
            .filter(|&i| i != index && self.managed[i].tgid == group)
            .or_else(|| {
                self.vm_member_indices(retiring.pid).find(|&i| {
                    i != index && self.managed[i].pid != 0 && self.managed[i].tgid == group
                })
            });
        if let Some(other) = recipient {
            let balance = &mut self.managed[other].cpu_time.retired;
            *balance = balance.saturating_add(total);
        }
    }

    /// Sample the entire thread group at one instant. A CLONE_VM peer
    /// outside this group owns an independent process clock.
    pub fn process_cpu_ns(&mut self, pid: Word, ticks: Word, hz: Word) -> Option<Word> {
        let group = self.managed[self.managed_slot(pid)?].tgid;
        let now = nanoseconds(ticks, hz);
        self.settle_cpu_time(now);
        self.cpu_accounting.wake = None;
        let mut total: Word = 0;
        for index in self.vm_member_indices(pid) {
            let member = &self.managed[index];
            if member.pid == 0 || member.tgid != group {
                continue;
            }
            let task = member.cpu_time;
            let clock = &mut self.cpu_accounting.cores[task.cpu];
            clock.sample(now);
            total = total
                .saturating_add(task.total(clock, member.job.nice))
                .saturating_add(task.retired);
        }
        Some(total)
    }
}
