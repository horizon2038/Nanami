//! Lazily allocated per-task synchronization state (independent of signal state).
use super::Word;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitQueue {
    Address,
    Mutex,
    Condition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FutexDomain {
    Private,
    SharedAnonymous,
    SharedMemfd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FutexKey {
    pub queue: WaitQueue,
    pub scope: Word,
    pub address: Word,
    pub domain: FutexDomain,
}

#[derive(Clone, Copy)]
pub struct FutexWait {
    pub key: FutexKey,
    pub bitset: u32,
    pub timeout_errno: i32,
    pub deadline: Option<Word>,
    pub result: Option<isize>,
}

#[derive(Default)]
pub struct Task {
    pid: Word,
    pub clear_tid: Word,
    pub robust_list: Word,
    wait: Option<FutexWait>,
}

// Each mask covers one consecutive group of slots, in the same order as
// the task table. Key collisions only select extra rows for the full key
// and bitset check. Timeouts and completions have independent masks so
// that a wake on one address can still deliver unrelated results.
#[derive(Default)]
struct WaitMasks {
    by_key: [u64; 32],
    waiting: u64,
    timed: u64,
    // (deadline, pid), meaningful while timed != 0. The PID lets the
    // supervisor validate just the first timeout when arming an alarm.
    earliest: (Word, Word),
    // All slots tied at the minimum, including the cached PID.
    earliest_slots: u64,
    ready: u64,
}

impl FutexKey {
    fn bucket(self) -> usize {
        // Include page number and word offset. A common layout puts one
        // lock at the same offset on each page.
        let word = self.address >> 2;
        (self.scope ^ word ^ (word >> 5) ^ (word >> 10) ^ (word >> 15)) & 31
    }
}

const SLOTS: usize = u64::BITS as usize;

#[derive(Clone, Copy)]
pub enum WaitSet {
    All,
    Timed,
    Completions { through: Word },
    Key(FutexKey),
}

impl WaitMasks {
    fn include_timeout(&mut self, bit: u64, end: Word, pid: Word) {
        if self.earliest_slots == 0 || end < self.earliest.0 {
            self.earliest = (end, pid);
            self.earliest_slots = bit;
        } else if end == self.earliest.0 {
            self.earliest.1 = self.earliest.1.min(pid);
            self.earliest_slots |= bit;
        }
    }

    fn replace(
        &mut self, entries: &[Task], slot: usize, old: Option<FutexWait>, new: Option<FutexWait>,
    ) {
        let bit = 1u64 << (slot % SLOTS);
        if let Some(wait) = old {
            self.by_key[wait.key.bucket()] &= !bit;
            self.waiting &= !bit;
            self.ready &= !bit;
            if self.timed & bit != 0 {
                self.timed &= !bit;
                self.earliest_slots &= !bit;
                if self.earliest.1 == entries[slot].pid {
                    let base = slot - slot % SLOTS;
                    // A remaining tie covers all later deadlines.
                    let mut rows = if self.earliest_slots != 0 {
                        self.earliest_slots
                    } else {
                        self.timed
                    };
                    self.earliest_slots = 0;
                    while rows != 0 {
                        let index = base + rows.trailing_zeros() as usize;
                        let end = entries[index].wait.unwrap().deadline.unwrap();
                        self.include_timeout(1 << (index % SLOTS), end, entries[index].pid);
                        rows &= rows - 1;
                    }
                }
            }
        }
        if let Some(wait) = new {
            self.by_key[wait.key.bucket()] |= bit;
            self.waiting |= bit;
            if wait.result.is_some() {
                self.ready |= bit;
            } else if let Some(end) = wait.deadline {
                self.include_timeout(bit, end, entries[slot].pid);
                self.timed |= bit;
            }
        }
    }

    fn candidates(&self, set: WaitSet) -> u64 {
        match set {
            WaitSet::All => self.waiting,
            WaitSet::Timed => self.timed,
            WaitSet::Completions { through } if self.earliest.0 > through => self.ready,
            WaitSet::Completions { through } if self.earliest.0 == through => {
                self.earliest_slots | self.ready
            }
            WaitSet::Completions { .. } => self.timed | self.ready,
            WaitSet::Key(key) => self.by_key[key.bucket()],
        }
    }
}

impl Task {
    pub fn wait(&self) -> Option<FutexWait> {
        self.wait
    }
}

pub struct Tasks {
    entries: Vec<Task>,
    index: super::process_index::ProcessIndex,
    masks: Vec<WaitMasks>,
    #[cfg(test)]
    pid_checks: core::cell::Cell<usize>,
}

impl Tasks {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            index: super::process_index::ProcessIndex::new(),
            masks: Vec::new(),
            #[cfg(test)]
            pid_checks: core::cell::Cell::new(0),
        }
    }

    // A wait can be registered many times between task table edits.
    // ProcessIndex validates the PID on every hit, including after
    // swap_remove moves the last row or a PID gets recycled.
    fn find(&self, pid: Word) -> Option<usize> {
        self.index.find(&self.entries, pid, |task| {
            #[cfg(test)]
            self.pid_checks.set(self.pid_checks.get() + 1);
            Some(task.pid)
        })
    }

    pub fn get(&self, pid: Word) -> Option<&Task> {
        self.entries.get(self.find(pid)?)
    }

    fn slot(&mut self, pid: Word) -> Option<usize> {
        if let Some(index) = self.find(pid) {
            return Some(index);
        }
        self.entries.try_reserve(1).ok()?;
        let index = self.entries.len();
        if index % SLOTS == 0 {
            self.masks.try_reserve(1).ok()?;
            self.masks.push(WaitMasks::default());
        }
        self.entries.push(Task { pid, ..Task::default() });
        Some(index)
    }

    pub fn ensure(&mut self, pid: Word) -> Option<&mut Task> {
        let index = self.slot(pid)?;
        self.entries.get_mut(index)
    }

    #[cfg(test)]
    pub fn take_pid_checks(&self) -> usize {
        self.pid_checks.replace(0)
    }

    fn check_slot(&self, index: usize, pid: Word) -> bool {
        self.entries.get(index).is_some_and(|task| {
            #[cfg(test)]
            self.pid_checks.set(self.pid_checks.get() + 1);
            task.pid == pid
        })
    }

    fn replace(&mut self, index: usize, wait: Option<FutexWait>) -> Option<FutexWait> {
        let old = core::mem::replace(&mut self.entries[index].wait, wait);
        self.masks[index / SLOTS].replace(&self.entries, index, old, wait);
        old
    }

    pub fn replace_wait(
        &mut self, pid: Word, wait: Option<FutexWait>,
    ) -> Result<Option<FutexWait>, ()> {
        let index = self.slot(pid).ok_or(())?;
        Ok(self.replace(index, wait))
    }

    /// Reuse a slot only if its PID still matches. A stale hint falls
    /// back to the normal lookup, including after a swap removal.
    pub fn set_wait_at(&mut self, index: usize, pid: Word, wait: Option<FutexWait>) -> bool {
        if !self.check_slot(index, pid) {
            return self.replace_wait(pid, wait).is_ok();
        }
        self.replace(index, wait);
        true
    }

    // Signal delivery can interrupt a wait without removing the task.
    // Preserve its robust list and clear_tid. Other signal waiters may
    // have no task row, so cancellation must never allocate one.
    pub fn cancel_wait(&mut self, pid: Word) {
        if let Some(index) = self.entries.iter().position(|task| task.pid == pid) {
            self.replace(index, None);
        }
    }

    pub fn remove(&mut self, pid: Word) {
        if let Some(index) = self.entries.iter().position(|task| task.pid == pid) {
            let last = self.entries.len() - 1;
            self.replace(index, None);
            if index != last {
                let moved = self.replace(last, None);
                self.entries.swap_remove(index);
                self.replace(index, moved);
            } else {
                self.entries.pop();
            }
            if last % SLOTS == 0 {
                self.masks.pop();
            }
        }
    }

    #[cfg(test)]
    pub fn waiters(&self) -> impl Iterator<Item = (Word, FutexWait)> + '_ {
        self.candidates(WaitSet::All)
    }

    /// The minimum queued timeout may belong to an interrupted task.
    /// Check its live signal context before using this hint.
    pub fn first_timeout(&self) -> Option<(Word, Word)> {
        self.masks.iter().filter(|m| m.timed != 0).map(|m| m.earliest).min()
    }

    /// Check for any candidate outside the slot already selected by a wake.
    pub fn has_other_candidate(&self, set: WaitSet, slot: usize) -> bool {
        self.masks.iter().enumerate().any(|(group, masks)| {
            let mut bits = masks.candidates(set);
            if group == slot / SLOTS {
                bits &= !(1 << (slot % SLOTS));
            }
            bits != 0
        })
    }

    /// A key bucket is a filter. Always compare the complete futex key
    /// and, where applicable, the bitset before taking action.
    pub fn candidates(&self, set: WaitSet) -> impl Iterator<Item = (Word, FutexWait)> + '_ {
        let mut cursor = 0;
        core::iter::from_fn(move || self.next_waiter(&mut cursor, set))
    }

    /// Return candidates in slot order. The caller may replace waits
    /// between items, but must not insert or remove task rows.
    pub fn next_waiter(&self, cursor: &mut usize, set: WaitSet) -> Option<(Word, FutexWait)> {
        while let Some(group) = self.masks.get(*cursor / SLOTS) {
            let mask = group.candidates(set) >> (*cursor % SLOTS);
            if mask == 0 {
                *cursor += SLOTS - (*cursor % SLOTS);
                continue;
            }
            *cursor += mask.trailing_zeros() as usize;
            let task = &self.entries[*cursor];
            *cursor += 1;
            if let Some(wait) = task.wait {
                return Some((task.pid, wait));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_slots_fall_back_after_reuse_mismatch_and_out_of_range() {
        let mut tasks = Tasks::new();
        for (pid, value) in [(0, 1), (7, 2), (Word::MAX, 3)] {
            tasks.ensure(pid).unwrap().clear_tid = value;
        }
        tasks.ensure(7).unwrap().robust_list = 70;
        tasks.remove(0);
        let wait = FutexWait {
            key: FutexKey { queue: WaitQueue::Address, scope: 1, address: 4, domain: FutexDomain::Private },
            bitset: 1, timeout_errno: 110, deadline: None, result: None,
        };
        assert!(tasks.set_wait_at(0, 7, Some(wait)));
        assert!(tasks.get(Word::MAX).unwrap().wait.is_none());
        assert_eq!(tasks.get(7).unwrap().wait.unwrap().key, wait.key);
        assert_eq!(tasks.get(Word::MAX).unwrap().clear_tid, 3);
        assert_eq!((tasks.get(7).unwrap().clear_tid, tasks.get(7).unwrap().robust_list), (2, 70));
        assert!(tasks.set_wait_at(usize::MAX, Word::MAX, Some(wait)));
        assert!(tasks.set_wait_at(0, 99, Some(wait)));
        assert_eq!(tasks.entries.len(), 3);
        tasks.remove(7);
        assert!(tasks.set_wait_at(1, Word::MAX, None));
        assert!(tasks.get(99).unwrap().wait.is_some());
        assert!(tasks.get(Word::MAX).unwrap().wait.is_none());
    }

    #[test]
    fn repeated_task_registration_checks_only_the_validated_slot() {
        let mut tasks = Tasks::new();
        for pid in 1..=256 {
            tasks.ensure(pid).unwrap().clear_tid = pid * 16;
        }
        // Learn the current locations after growth.
        for pid in 1..=256 {
            assert_eq!(tasks.ensure(pid).unwrap().clear_tid, pid * 16);
        }
        tasks.take_pid_checks();
        for pid in (1..=256).rev() {
            assert_eq!(tasks.ensure(pid).unwrap().clear_tid, pid * 16);
        }
        assert_eq!(tasks.take_pid_checks(), 256);

        tasks.remove(17); // moves 256 into 17's former slot
        assert!(tasks.get(17).is_none());
        assert_eq!(tasks.ensure(256).unwrap().clear_tid, 4096);
        let collision = 256 + (1 << 16);
        tasks.ensure(collision).unwrap().clear_tid = 8;
        for _ in 0..3 {
            assert_eq!(tasks.get(collision).unwrap().clear_tid, 8);
            assert_eq!(tasks.get(256).unwrap().clear_tid, 4096);
        }
        assert_eq!(tasks.ensure(17).unwrap().clear_tid, 0);
        assert_eq!(tasks.entries.len(), 257);
    }

    #[test]
    fn cancellation_removes_the_wait_without_creating_or_losing_task_state() {
        let mut tasks = Tasks::new();
        tasks.cancel_wait(3);
        assert!(tasks.get(3).is_none());
        let wait = FutexWait {
            key: FutexKey { queue: WaitQueue::Address, scope: 1, address: 4, domain: FutexDomain::Private },
            bitset: 1, timeout_errno: 110, deadline: None, result: None,
        };
        tasks.ensure(7).unwrap().clear_tid = 24;
        tasks.ensure(7).unwrap().robust_list = 72;
        for waiter in [wait, FutexWait { deadline: Some(99), ..wait }, FutexWait { result: Some(0), ..wait }] {
            tasks.replace_wait(7, Some(waiter)).unwrap();
            tasks.cancel_wait(7);
            let row = tasks.get(7).unwrap();
            assert_eq!((row.clear_tid, row.robust_list), (24, 72));
            assert!(row.wait.is_none());
            assert_eq!(tasks.masks[0].waiting, 0);
            assert_eq!(tasks.masks[0].timed | tasks.masks[0].ready, 0);
            assert_eq!(tasks.masks[0].candidates(WaitSet::Key(waiter.key)), 0);
        }
    }

    #[test]
    fn candidates_follow_wait_changes_and_cross_word_slot_moves() {
        let mut tasks = Tasks::new();
        let key = FutexKey {
            queue: WaitQueue::Address,
            scope: 1,
            address: 4096,
            domain: FutexDomain::Private,
        };
        let collision = FutexKey { address: key.address + (1 << 24), ..key };
        assert_eq!(collision.bucket(), key.bucket());
        let wait = FutexWait {
            key, bitset: 1, deadline: None, result: None, timeout_errno: 110,
        };
        let check = |tasks: &Tasks| {
            let mut first = None;
            for (rows, masks) in tasks.entries.chunks(SLOTS).zip(&tasks.masks) {
                let earliest = rows.iter().filter_map(|task| {
                    let wait = task.wait?;
                    wait.result.is_none().then_some((wait.deadline?, task.pid))
                }).min();
                assert_eq!(earliest, (masks.timed != 0).then_some(masks.earliest));
                if let Some((end, pid)) = earliest {
                    first = Some(first.map_or((end, pid), |old| (end, pid).min(old)));
                    assert_eq!(masks.candidates(WaitSet::Completions { through: end - 1 }), masks.ready);
                    let due = rows.iter().enumerate().fold(0u64, |bits, (slot, task)| {
                        match task.wait {
                            Some(w) if w.result.is_some() || w.deadline == Some(end) => bits | (1 << slot),
                            _ => bits,
                        }
                    });
                    assert_eq!(masks.candidates(WaitSet::Completions { through: end }), due);
                }
            }
            assert_eq!(tasks.first_timeout(), first);
            for set in [WaitSet::All, WaitSet::Key(key), WaitSet::Timed, WaitSet::Completions { through: Word::MAX }] {
                let expected: Vec<_> = tasks.entries.iter().filter_map(|task| {
                    let row = task.wait?;
                    let present = match set {
                        WaitSet::All => true,
                        WaitSet::Key(k) => row.key.bucket() == k.bucket(),
                        WaitSet::Timed => row.deadline.is_some() && row.result.is_none(),
                        WaitSet::Completions { .. } => row.result.is_some() || row.deadline.is_some(),
                    };
                    present.then_some(task.pid)
                }).collect();
                let actual: Vec<_> = tasks.candidates(set).map(|(pid, _)| pid).collect();
                assert_eq!(actual, expected);
                for (slot, task) in tasks.entries.iter().enumerate() {
                    assert_eq!(tasks.has_other_candidate(set, slot), expected.iter().any(|&pid| pid != task.pid));
                }
            }
        };
        for pid in 0..=192 {
            let row = match pid % 5 {
                0 => None,
                1 => Some(wait),
                2 => Some(FutexWait { key: collision, deadline: Some(50 + pid % 13), ..wait }),
                3 => Some(FutexWait { result: Some(0), ..wait }),
                _ => Some(FutexWait { key: FutexKey { address: 0, ..key }, ..wait }),
            };
            tasks.replace_wait(pid, row).unwrap();
        }
        check(&tasks);
        for pid in [63, 64, 1, 128, 192, 0, 127] {
            tasks.remove(pid);
            check(&tasks);
        }
        for pid in (0..=192).rev() {
            tasks.remove(pid);
            check(&tasks);
        }
        assert!(tasks.masks.is_empty());
        tasks.replace_wait(17, Some(wait)).unwrap();
        check(&tasks);
    }

    #[test]
    fn completion_cursor_checks_earliest_ties_and_ready_slots_in_order() {
        let mut tasks = Tasks::new();
        for slot in 0..2 * SLOTS + 1 {
            let wait = FutexWait {
                key: FutexKey {
                    queue: WaitQueue::Address, scope: 1, address: 4096,
                    domain: FutexDomain::Private,
                },
                bitset: 1, timeout_errno: 110,
                deadline: Some(if slot % 19 == 0 { 42 } else { 99 }),
                result: (slot % 23 == 0).then_some(0),
            };
            tasks.replace_wait(slot, Some(wait)).unwrap();
        }
        let select = WaitSet::Completions { through: 42 };
        let want: Vec<_> = (0..=2 * SLOTS)
            .filter(|i| i % 19 == 0 || i % 23 == 0).collect();
        let mut seen = Vec::new();
        let mut cursor = 0;
        while let Some((pid, _)) = tasks.next_waiter(&mut cursor, select) {
            seen.push(pid);
            tasks.set_wait_at(cursor - 1, pid, None);
        }
        assert_eq!(seen, want);
        assert_eq!(tasks.first_timeout(), Some((99, 1)));
        let later = WaitSet::Completions { through: 99 };
        assert_eq!(tasks.candidates(later).count(), 2 * SLOTS + 1 - want.len());
    }

    #[test]
    fn first_timeout_handles_ties_extreme_values_and_moving_the_last_row() {
        let mut tasks = Tasks::new();
        let wait = FutexWait {
            key: FutexKey { queue: WaitQueue::Address, scope: 1, address: 4096,
                domain: FutexDomain::Private },
            bitset: 1, deadline: Some(Word::MAX), result: None, timeout_errno: 110,
        };
        for pid in 0..SLOTS { tasks.ensure(pid).unwrap(); }
        tasks.replace_wait(Word::MAX, Some(wait)).unwrap();
        assert_eq!(tasks.first_timeout(), Some((Word::MAX, Word::MAX)));
        tasks.replace_wait(0, Some(wait)).unwrap();
        tasks.replace_wait(1, Some(wait)).unwrap();
        assert_eq!(tasks.first_timeout(), Some((Word::MAX, 0)));
        tasks.remove(0);
        assert_eq!(tasks.first_timeout(), Some((Word::MAX, 1)));
        tasks.cancel_wait(1);
        assert_eq!(tasks.first_timeout(), Some((Word::MAX, Word::MAX)));
        tasks.replace_wait(1, Some(FutexWait { deadline: Some(0), ..wait })).unwrap();
        assert_eq!(tasks.first_timeout(), Some((0, 1)));
        tasks.replace_wait(1, Some(FutexWait { result: Some(0), ..wait })).unwrap();
        assert_eq!(tasks.first_timeout(), Some((Word::MAX, Word::MAX)));
        tasks.remove(Word::MAX);
        assert_eq!(tasks.first_timeout(), None);
    }

    #[test]
    fn cursor_preserves_snapshot_order_after_removal_while_clearing_current_waits() {
        let mut tasks = Tasks::new();
        for pid in 1..=40 {
            let task = tasks.ensure(pid).unwrap();
            task.clear_tid = pid * 8;
            task.robust_list = pid * 16;
            if pid % 3 != 0 {
                tasks.replace_wait(pid, Some(FutexWait {
                    timeout_errno: 110,
                    key: FutexKey {
                        queue: WaitQueue::Address, scope: pid % 4, address: pid * 4096,
                        domain: if pid % 2 == 0 { FutexDomain::SharedMemfd } else { FutexDomain::Private },
                    },
                    bitset: 1u32 << (pid % 32), deadline: (pid % 2 == 0).then_some(pid * 100),
                    result: (pid % 5 == 0).then_some(0),
                })).unwrap();
            }
        }
        for pid in [1, 13, 40] { tasks.remove(pid); }
        let expected: Vec<_> = tasks.waiters().collect();
        let mut cursor = 0;
        let mut visited = 0;
        while let Some((pid, wait)) = tasks.next_waiter(&mut cursor, WaitSet::All) {
            let (old_pid, old_wait) = expected[visited];
            assert_eq!((pid, wait.key, wait.bitset, wait.deadline, wait.result),
                (old_pid, old_wait.key, old_wait.bitset, old_wait.deadline, old_wait.result));
            let task = tasks.ensure(pid).unwrap();
            assert_eq!((task.clear_tid, task.robust_list), (pid * 8, pid * 16));
            tasks.set_wait_at(cursor - 1, pid, None);
            visited += 1;
        }
        assert_eq!(visited, expected.len());
        assert!(tasks.waiters().next().is_none());
    }
}
