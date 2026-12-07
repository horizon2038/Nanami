//! Per-process POSIX timers, shared only by CLONE_THREAD. Pending notifications
//! suppress periodic wakeups; overruns are accumulated lazily when inspected.
use super::Info;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notify {
    None,
    Signal {
        signal: usize,
        value: usize,
        tid: Option<usize>,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Timer {
    pub id: i32,
    pub clock: usize,
    pub notify: Notify,
    pub deadline: Option<usize>,
    pub interval: usize,
    pending: bool,
    overruns: usize,
    pub last_overrun: i32,
    previous_overrun: i32,
}

impl Timer {
    pub fn advance(&mut self, now: usize) -> Option<Info> {
        let deadline = self.deadline.filter(|deadline| *deadline <= now)?;
        let count = if self.interval == 0 {
            1
        } else {
            (now - deadline) as u128 / self.interval as u128 + 1
        };
        self.deadline = if self.interval == 0 {
            None
        } else {
            let next = deadline as u128 + count * self.interval as u128;
            usize::try_from(next).ok().filter(|next| *next > now)
        };
        let Notify::Signal { signal, value, .. } = self.notify else {
            return None;
        };
        if self.pending {
            self.overruns = (self.overruns as u128 + count).min(i32::MAX as u128) as usize;
            return None;
        }
        self.pending = true;
        self.overruns = (count - 1).min(i32::MAX as u128) as usize;
        let mut info = Info::new(signal, -2, 0); // SI_TIMER
        info.bytes[16..20].copy_from_slice(&self.id.to_le_bytes());
        info.bytes[24..32].copy_from_slice(&(value as u64).to_le_bytes());
        Some(info)
    }

    pub fn next_deadline(self) -> Option<usize> {
        if self.pending || self.notify == Notify::None {
            return None;
        }
        self.deadline
    }

    pub fn arm(&mut self, deadline: Option<usize>, interval: usize) {
        self.deadline = deadline;
        self.interval = interval;
        // A notification already queued before rearming/disarming remains
        // pending until consumed, but new expirations use the new interval.
    }
}

#[derive(Default)]
pub struct Timers {
    next_id: usize,
    pub entries: Vec<Timer>,
}

impl Timers {
    pub fn create(&mut self, clock: usize, notify: Option<Notify>) -> Option<i32> {
        let id = i32::try_from(self.next_id).ok()?;
        self.entries.try_reserve(1).ok()?;
        self.next_id += 1;
        self.entries.push(Timer {
            id,
            clock,
            notify: notify.unwrap_or(Notify::Signal {
                signal: 14,
                value: id as usize,
                tid: None,
            }),
            deadline: None,
            interval: 0,
            pending: false,
            overruns: 0,
            last_overrun: 0,
            previous_overrun: 0,
        });
        Some(id)
    }

    pub fn get(&self, id: i32) -> Option<&Timer> {
        self.entries.iter().find(|timer| timer.id == id)
    }

    pub fn get_mut(&mut self, id: i32) -> Option<&mut Timer> {
        self.entries.iter_mut().find(|timer| timer.id == id)
    }

    pub fn delete(&mut self, id: i32) -> bool {
        let Some(index) = self.entries.iter().position(|timer| timer.id == id) else {
            return false;
        };
        self.entries.swap_remove(index);
        true
    }

    pub fn has_pending(&self) -> bool {
        self.entries.iter().any(|timer| timer.pending)
    }

    pub fn complete(&mut self, mut info: Info) -> Info {
        if let Some(timer) = info.timer_id().and_then(|id| self.get_mut(id)) {
            if timer.pending {
                timer.previous_overrun = timer.last_overrun;
                timer.last_overrun = timer.overruns as i32;
                info.bytes[20..24].copy_from_slice(&timer.last_overrun.to_le_bytes());
                timer.pending = false;
                timer.overruns = 0;
            }
        }
        info
    }

    pub fn restore(&mut self, info: Info) {
        if let Some(timer) = info.timer_id().and_then(|id| self.get_mut(id)) {
            timer.pending = true;
            timer.overruns = u32::from_le_bytes(info.bytes[20..24].try_into().unwrap()) as usize;
            timer.last_overrun = timer.previous_overrun;
        }
    }
}
