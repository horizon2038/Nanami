//! DRM syncobj timelines. Only the supervisor mutates these descriptions.
//! A snapshot retains the individual completion cells, never a live reference
//! to another syncobj. Transfer in either direction cannot form a cycle.
use super::virtgpu::{Fence, Signal, MAX_JOBS};
use alloc::{collections::VecDeque, rc::Rc, vec::Vec};

pub struct SyncFile {
    pub name: [u8; 32],
    pub snapshot: Snapshot,
}

impl From<Snapshot> for SyncFile {
    fn from(snapshot: Snapshot) -> Self {
        let mut name = [0; 32];
        let default = b"nanami-drm";
        name[..default.len()].copy_from_slice(default);
        Self { name, snapshot }
    }
}

#[derive(Clone)]
pub enum Snapshot {
    Ready(Signal),
    Single(Fence),
    Group(Rc<[Fence]>, Signal),
}

// A sleep holds an immutable dependency set. Count only transfers
// whose caller is parked. Exporting or polling a sync_file does not
// give the worker a hint to drain a burst on the caller's behalf.
pub struct Waiting<T: AsRef<Snapshot>>(T);

impl<T: AsRef<Snapshot>> Waiting<T> {
    pub fn new(target: T) -> Self {
        for fence in target.as_ref().cells() {
            fence.waiters.set(fence.waiters.get() + 1);
        }
        Self(target)
    }

    pub fn target(&self) -> &T {
        &self.0
    }
}

impl<T: AsRef<Snapshot>> Drop for Waiting<T> {
    fn drop(&mut self) {
        // Also covers interrupted syscalls, process exit and clock
        // registration failure, before a task slot can be reused.
        for fence in self.0.as_ref().cells() {
            fence.waiters.set(fence.waiters.get() - 1);
        }
    }
}

impl AsRef<Snapshot> for Snapshot {
    fn as_ref(&self) -> &Self {
        self
    }
}

impl Snapshot {
    fn cells(&self) -> &[Fence] {
        match self {
            Self::Ready(_) => &[],
            Self::Single(cell) => core::slice::from_ref(cell),
            Self::Group(group, _) => group,
        }
    }

    pub fn get(&self) -> Option<i32> {
        self.signal().map(|signal| signal.status)
    }

    pub fn signal(&self) -> Option<Signal> {
        match self {
            Self::Ready(status) => Some(*status),
            Self::Single(fence) => fence.get(),
            Self::Group(fences, prior) => {
                let mut status = *prior;
                for fence in &**fences {
                    status.include(fence.get()?);
                }
                Some(status)
            }
        }
    }

    // A merged sync_file owns only unsignaled producers. Flatten and
    // coalesce aliases before checking the bound so merging a file with
    // itself never grows an unbounded graph or exhausts the quota.
    pub fn merge(&self, other: &Self) -> Option<Self> {
        let mut cells = Vec::new();
        cells.try_reserve_exact(self.width() + other.width()).ok()?;
        let mut status = Signal::default();
        for snapshot in [self, other] {
            let (sources, prior) = match snapshot {
                Self::Ready(error) => (&[][..], *error),
                Self::Single(cell) => (core::slice::from_ref(cell), Signal::default()),
                Self::Group(group, error) => (&**group, *error),
            };
            status.include(prior);
            for cell in sources {
                match cell.get() {
                    None => cells.push(cell.clone()),
                    Some(signal) => status.include(signal),
                }
            }
        }
        cells.sort_unstable_by_key(Rc::as_ptr);
        cells.dedup_by(|a, b| Rc::ptr_eq(a, b));
        match cells.len() {
            0 => Some(Self::Ready(status)),
            1 if status.status == 0 => Some(Self::Single(cells.pop()?)),
            n if n <= MAX_JOBS => Some(Self::Group(cells.into(), status)),
            _ => None,
        }
    }

    pub fn width(&self) -> usize {
        match self {
            Self::Group(cells, _) => cells.len(),
            _ => 1,
        }
    }
}

// Before submission the syncobj owns the point's lifetime. After it,
// retain the exact fence across reset, handle destruction or replacement.
// The destination is a monotonic open-description ID, never an fd number.
pub struct Event {
    pub counter: super::Word,
    pub source: EventSource,
}

pub enum EventSource {
    Point {
        sync: alloc::rc::Weak<core::cell::RefCell<SyncState>>,
        target: u64,
        available: bool,
    },
    Fence(Snapshot),
}

impl EventSource {
    // None means the last reference disappeared without a submission.
    pub fn ready(&mut self) -> Option<bool> {
        if let Self::Point {
            sync,
            target,
            available,
        } = self
        {
            let sync = sync.upgrade()?;
            let mut state = sync.borrow_mut();
            if *available {
                return Some(state.last().is_some_and(|last| last >= *target));
            }
            let Some(fence) = state.snapshot(*target) else {
                return Some(false);
            };
            *self = Self::Fence(fence);
        }
        Some(matches!(self, Self::Fence(fence) if fence.get().is_some()))
    }
}

#[derive(Default)]
pub struct SyncState {
    completed: Option<(u64, Signal)>,
    pending: VecDeque<(u64, Snapshot)>,
}

impl SyncState {
    pub fn new(signaled: Option<Signal>) -> Self {
        Self {
            completed: signaled.map(|signal| (0, signal)),
            pending: VecDeque::new(),
        }
    }

    pub fn reset(&mut self) {
        self.completed = None;
        self.pending.clear();
    }

    pub fn last(&self) -> Option<u64> {
        self.pending
            .back()
            .map(|(p, _)| *p)
            .or_else(|| self.completed.map(|(p, _)| p))
    }

    pub fn current(&mut self) -> u64 {
        while let Some((point, fence)) = self.pending.front() {
            let Some(status) = fence.signal() else {
                break;
            };
            let mut combined = self.completed.map(|(_, s)| s).unwrap_or_default();
            combined.include(status);
            self.completed = Some((*point, combined));
            self.pending.pop_front();
        }
        self.completed.map_or(0, |(point, _)| point)
    }

    // Reserve before publication so a failed ioctl leaves every timeline
    // and any input RESET unchanged. Limit outstanding cells across imports.
    pub fn reserve(&mut self, point: u64, width: usize) -> bool {
        if point != 0 {
            self.current();
            let used: usize = self.pending.iter().map(|(_, f)| f.width()).sum();
            if used + width > MAX_JOBS {
                return false;
            }
        }
        self.pending.try_reserve(1).is_ok()
    }

    pub fn publish(&mut self, point: u64, fence: Snapshot) {
        if point == 0 {
            self.reset();
        }
        self.pending.push_back((point, fence));
        self.current();
    }

    // Point zero snapshots the most recent fence. For sparse timelines,
    // the first submitted point >= target covers the intervening values.
    pub fn snapshot(&mut self, target: u64) -> Option<Snapshot> {
        let last = self.last()?;
        if last < target {
            return None;
        }
        let target = if target == 0 { last } else { target };
        self.current();
        let mut status = Signal::default();
        if let Some((completed, prior)) = self.completed {
            if completed >= target {
                return Some(Snapshot::Ready(prior));
            }
            status = prior;
        }
        let (point, first) = self.pending.front()?;
        if *point >= target && status.status == 0 {
            return Some(first.clone());
        }
        let mut cells = Vec::new();
        for (point, fence) in &self.pending {
            match fence {
                Snapshot::Ready(s) => status.include(*s),
                Snapshot::Single(cell) => cells.push(cell.clone()),
                Snapshot::Group(group, s) => {
                    status.include(*s);
                    cells.extend_from_slice(group);
                }
            }
            if *point >= target {
                break;
            }
        }
        Some(Snapshot::Group(cells.into(), status))
    }
}
