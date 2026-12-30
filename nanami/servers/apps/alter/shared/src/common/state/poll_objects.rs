//! Open-file-description state shared by dup and fork, allocated only on use.
use super::{LinuxFile, Word};
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::cell::RefCell;

#[path = "dma_resv.rs"]
pub mod dma_resv;
#[path = "drm.rs"]
pub mod drm;
#[path = "syncobj.rs"]
pub mod syncobj;
#[path = "virtgpu.rs"]
pub mod virtgpu;

pub const OBJECT_LIMIT: usize = 2048;
pub const WATCH_LIMIT: usize = super::LINUX_FD_MAX;
pub const EPOLL_EDGE: u32 = 1 << 31;
const EPOLL_ERROR: u32 = 8;
const EPOLL_HANGUP: u32 = 16;
const TIMER_WORDS: usize = OBJECT_LIMIT.div_ceil(64);

#[cfg(test)]
std::thread_local! {
    static TIMER_INSPECTIONS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    static EPOLL_INSPECTIONS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    static RING_INSPECTIONS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}
#[cfg(test)]
pub fn take_ring_inspections() -> usize {
    RING_INSPECTIONS.replace(0)
}
#[cfg(test)]
pub fn take_epoll_inspections() -> usize {
    EPOLL_INSPECTIONS.replace(0)
}
#[cfg(test)]
pub fn take_timer_inspections() -> usize {
    TIMER_INSPECTIONS.replace(0)
}

#[derive(Clone, Copy)]
pub struct EventCounter {
    pub value: u64,
    pub semaphore: bool,
    // Sticky only for this open description. A removed edge watch can
    // cause an extra lookup, but an unwatched counter never scans epolls.
    pub edge_registered: bool,
    pub nonblocking: bool,
}

#[derive(Clone, Copy)]
pub struct Timer {
    pub clock: Word,
    pub deadline: Option<Word>,
    pub interval: Word,
    pub expirations: u64,
    pub nonblocking: bool,
}

impl Timer {
    pub fn expire(&mut self, now: Word) {
        let Some(deadline) = self.deadline.filter(|deadline| *deadline <= now) else {
            return;
        };
        let count = if self.interval == 0 {
            1
        } else {
            (now - deadline) / self.interval + 1
        };
        self.expirations = self.expirations.saturating_add(count as u64);
        self.deadline = if self.interval == 0 {
            None
        } else {
            deadline
                .checked_add(count.saturating_mul(self.interval))
                .filter(|next| *next > now)
        };
    }
}

pub struct SignalFd {
    pub mask: u64,
    pub nonblocking: bool,
}

#[derive(Clone, Copy)]
pub struct MemoryMapping {
    pub pid: Word,
    pub base: Word,
    pub bytes: Word,
    pub offset: Word,
    pub prot: Word,
    pub shared: bool,
    /// This mapping tracks shared aliases individually as they become resident.
    pub on_demand: bool,
    /// Original shmat base; preserved when munmap splits an attachment.
    pub attachment: Option<Word>,
    pub readonly_attachment: bool,
}

pub struct SysvSegment {
    pub scope: Word,
    pub key: u32,
    pub mode: u16,
    // Backing IDs outlive the creating task. IPC_SET only changes mode.
    pub uid: u32,
    pub gid: u32,
    pub creator: Word,
    pub last_pid: Word,
    pub created: Word,
    pub attached: Word,
    pub detached: Word,
    pub removed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilePageState { Pending, Resident }

pub struct MemoryFile {
    pub sysv: Option<SysvSegment>,
    pub anonymous: bool,
    /// An unacknowledged owned-page release may have recycled its VA. Keep
    /// diagnostic metadata, but never retry/dereference those stale addresses.
    pub retirement_uncertain: bool,
    /// A retained POSIX FD for VFS-owned, read-only shared file pages. The FD
    /// outlives every guest alias; normal memfd/anonymous RAM has no backing.
    pub backing: Option<Word>,
    /// A render lease supplies the complete directory in page order. Some(empty)
    /// is a device-only resource. These mappings are retired by the provider.
    pub granted: Option<Vec<Word>>,
    /// Sparse owned or VFS mappings. Always empty for a render lease.
    pub pages: RefCell<BTreeMap<Word, Word>>,
    /// On-demand aliases, keyed by VM group and guest page address.
    pub resident: RefCell<BTreeMap<(Word, Word), FilePageState>>,
    pub size: Word,
    pub offset: Word,
    pub status_flags: Word,
    pub seals: Word,
    pub maps: Vec<MemoryMapping>,
}

#[derive(Clone, Copy)]
pub struct Watch {
    pub fd: Word,
    pub file: LinuxFile,
    pub terminal: Word,
    pub events: u32,
    pub data: u64,
    pub armed: bool,
    pub pending: u32,
}

pub struct Epoll {
    pub watches: Vec<Watch>,
    pub cursor: usize,
    // Derived only from armed watch kinds/events, never from live readiness.
    pub source_mask: core::cell::Cell<Option<EpollSources>>,
}

/// Registration-derived hints, invalidated together on MOD/DEL/ONESHOT/close.
/// Never cache live readiness or descriptor-number ownership here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EpollSources {
    pub sources: Word,
    // Pipe and UNIX socket interests share read/write buckets. Collisions
    // only admit another live watch query. Keep this cache at three words.
    pub endpoints: (Word, Word),
}

pub struct IoUring {
    pub memory: Word,
    pub sqes: Word,
    pub entries: u32,
    pub cq_entries: u32,
    pub cq_offset: Word,
    pub ring_bytes: Word,
    pub sqe_bytes: Word,
    pub array: bool,
    pub head: u32,
    pub tail: u32,
    pub cancel_next: bool,
    pub overflow: alloc::collections::VecDeque<(u64, i32)>,
}

pub struct Inotify {
    pub nonblocking: bool,
    pub next_watch: u32,
    pub watches: alloc::collections::BTreeSet<u32>,
    pub events: alloc::collections::VecDeque<Vec<u8>>,
}
#[derive(Clone, Copy)]
pub struct PidFd {
    pub pid: Word,
    pub exited: bool,
    pub reaped: bool,
    pub nonblocking: bool,
}

/// A fixed page-aligned range of coherent RAM with an access ceiling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DmaBuf {
    pub writable: bool,
    pub memory: Word,
    pub offset: Word,
    pub bytes: Word,
}

pub enum Object {
    DmaBuf(DmaBuf),
    Counter(EventCounter),
    Timer(Timer),
    Signals(SignalFd),
    Inotify(Inotify),
    PidFd(PidFd),
    Memory(MemoryFile),
    Epoll(Epoll),
    Ring(IoUring),
    Drm(drm::Device),
    DrmSync(drm::SyncObject),
    DrmFence(syncobj::SyncFile),
}

impl Object {
    fn deadline(&self) -> Option<Word> {
        match self {
            Self::Timer(timer) => timer.deadline,
            Self::Drm(device) => device.deadline(),
            _ => None,
        }
    }

    fn timed(&self) -> bool {
        matches!(self, Self::Timer(_))
            || matches!(self, Self::Drm(device) if device.deadline().is_some())
    }
}

#[derive(Default)]
pub struct TimerEvents {
    pub timerfd: bool,
    pub drm: bool,
}

pub struct Objects {
    entries: Vec<(Word, Object)>,
    next_id: Word,
    pub sync_events: Vec<syncobj::Event>,
    pub drm_commits: VecDeque<Word>,
    pub dma_reservations: dma_resv::Reservations,
    // (service port descriptor, provider PID) from a single registry lookup.
    pub render_port: core::cell::Cell<(Word, Word)>,
    pub render_adapter: core::cell::OnceCell<virtgpu::Adapter>,
    pub render_release_deadline: Option<Word>,
    pub render_blob: Option<virtgpu::BlobFlight>,
    pub render_providers: BTreeMap<Word, virtgpu::Provider>,
    pub render_leases: BTreeMap<Word, alloc::rc::Rc<dyn virtgpu::Lease>>,
    pub render_waiters: Vec<alloc::rc::Weak<virtgpu::Broker>>,
    pub render_timelines: Vec<virtgpu::Timeline>,
    pub fence_profile: virtgpu::FenceProfile,
    // Slot hints never establish identity. IDs are monotonic and collisions
    // fall back to the authoritative entries without changing their order.
    slots: [u16; OBJECT_LIMIT],
    // Derived membership only. Generic mutable access may replace any variant,
    // so invalidate before handing out &mut Object; rebuild on the next query.
    timer_slots: core::cell::Cell<Option<[u64; TIMER_WORDS]>>,
    epoll_slots: core::cell::Cell<Option<[u64; TIMER_WORDS]>>,
    #[cfg(test)]
    pub edge_watch_visits: usize,
    ring_slots: core::cell::Cell<Option<[u64; TIMER_WORDS]>>,
    // Share the exact minimum between timer expiry and alarm rearming.
    // The outer None requires a scan. Some(None) means no armed deadlines.
    next_expiry: core::cell::Cell<Option<Option<Word>>>,
}

impl Objects {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            next_id: 1,
            sync_events: Vec::new(),
            drm_commits: VecDeque::new(),
            dma_reservations: dma_resv::Reservations::new(),
            render_port: core::cell::Cell::new((0, 0)),
            render_adapter: core::cell::OnceCell::new(),
            render_release_deadline: None,
            render_blob: None,
            render_providers: BTreeMap::new(),
            render_leases: BTreeMap::new(),
            render_waiters: Vec::new(),
            render_timelines: Vec::new(),
            fence_profile: virtgpu::FenceProfile { queries: 0, wakes: 0, ns: Vec::new() },
            slots: [u16::MAX; OBJECT_LIMIT],
            timer_slots: core::cell::Cell::new(Some([0; TIMER_WORDS])),
            epoll_slots: core::cell::Cell::new(Some([0; TIMER_WORDS])),
            #[cfg(test)]
            edge_watch_visits: 0,
            ring_slots: core::cell::Cell::new(Some([0; TIMER_WORDS])),
            next_expiry: core::cell::Cell::new(Some(None)),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn timer_slots(&self) -> [u64; TIMER_WORDS] {
        if let Some(slots) = self.timer_slots.get() {
            return slots;
        }
        let mut slots = [0; TIMER_WORDS];
        for (index, (_, object)) in self.entries.iter().enumerate() {
            #[cfg(test)]
            TIMER_INSPECTIONS.set(TIMER_INSPECTIONS.get() + 1);
            if object.timed() {
                slots[index / 64] |= 1u64 << (index % 64);
            }
        }
        self.timer_slots.set(Some(slots));
        slots
    }

    fn epoll_slots(&self) -> [u64; TIMER_WORDS] {
        if let Some(slots) = self.epoll_slots.get() { return slots; }
        let mut slots = [0u64; TIMER_WORDS];
        for (index, (_, object)) in self.entries.iter().enumerate() {
            #[cfg(test)]
            EPOLL_INSPECTIONS.set(EPOLL_INSPECTIONS.get() + 1);
            if matches!(object, Object::Epoll(_)) { slots[index / 64] |= 1u64 << (index % 64); }
        }
        self.epoll_slots.set(Some(slots));
        slots
    }

    fn ring_slots(&self) -> [u64; TIMER_WORDS] {
        if let Some(slots) = self.ring_slots.get() { return slots; }
        let mut slots = [0u64; TIMER_WORDS];
        for (index, (_, object)) in self.entries.iter().enumerate() {
            #[cfg(test)]
            RING_INSPECTIONS.set(RING_INSPECTIONS.get() + 1);
            if matches!(object, Object::Ring(_)) { slots[index / 64] |= 1u64 << (index % 64); }
        }
        self.ring_slots.set(Some(slots));
        slots
    }

    pub fn ring_references_memory(&self, id: Word) -> bool {
        Self::slot_indices(self.ring_slots()).any(|index| {
            #[cfg(test)]
            RING_INSPECTIONS.set(RING_INSPECTIONS.get() + 1);
            matches!(self.entries.get(index), Some((_, Object::Ring(ring)))
                if ring.memory == id || ring.sqes == id)
        })
    }

    fn slot_indices(slots: [u64; TIMER_WORDS]) -> impl Iterator<Item = usize> {
        slots.into_iter().enumerate().flat_map(|(word, mut bits)| {
            core::iter::from_fn(move || {
                if bits == 0 {
                    return None;
                }
                let index = word * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                Some(index)
            })
        })
    }

    fn timer_indices(slots: [u64; TIMER_WORDS]) -> impl Iterator<Item = usize> {
        Self::slot_indices(slots).map(|index| {
            #[cfg(test)]
            TIMER_INSPECTIONS.set(TIMER_INSPECTIONS.get() + 1);
            index
        })
    }

    fn epoll_indices(&self) -> impl Iterator<Item = usize> {
        Self::slot_indices(self.epoll_slots()).map(|index| {
            #[cfg(test)]
            EPOLL_INSPECTIONS.set(EPOLL_INSPECTIONS.get() + 1);
            index
        })
    }

    pub fn timer_deadline(&self) -> Option<Word> {
        if let Some(deadline) = self.next_expiry.get() {
            return deadline;
        }
        let next = Self::timer_indices(self.timer_slots())
            .filter_map(|index| self.entries[index].1.deadline())
            .min();
        self.next_expiry.set(Some(next));
        next
    }

    fn include_deadline(&self, deadline: Word) {
        if let Some(current) = self.next_expiry.get() {
            if current.is_none_or(|end| deadline < end) {
                self.next_expiry.set(Some(Some(deadline)));
            }
        }
    }

    fn forget_deadline(&self, deadline: Word) {
        if self.next_expiry.get() == Some(Some(deadline)) {
            // A tie may remain. Recompute at the next query or expiry.
            self.next_expiry.set(None);
        }
    }

    /// Report new timerfd readiness and queued DRM completions separately.
    pub fn expire_timers(&mut self, now: Word) -> TimerEvents {
        let mut fired = TimerEvents::default();
        if self.next_expiry.get().is_some_and(|bound| bound.is_none_or(|deadline| now < deadline)) {
            return fired;
        }
        let mut next: Option<Word> = None;
        let mut slots = self.timer_slots();
        for index in Self::timer_indices(slots) {
            let deadline = match &mut self.entries[index].1 {
                Object::Timer(timer) => {
                    let unread = timer.expirations != 0;
                    timer.expire(now);
                    fired.timerfd |= !unread && timer.expirations != 0;
                    timer.deadline
                }
                Object::Drm(device) => {
                    fired.drm |= device.expire(now);
                    let deadline = device.deadline();
                    if deadline.is_none() {
                        slots[index / 64] &= !(1u64 << (index % 64));
                    }
                    deadline
                }
                _ => None,
            };
            if let Some(deadline) = deadline {
                next = Some(next.map_or(deadline, |previous| previous.min(deadline)));
            }
        }
        if fired.drm {
            self.timer_slots.set(Some(slots));
        }
        self.next_expiry.set(Some(next));
        fired
    }

    fn set_drm_timer(&mut self, index: usize, armed: bool) {
        if let Some(mut slots) = self.timer_slots.get() {
            let bit = 1u64 << (index % 64);
            if armed {
                slots[index / 64] |= bit;
            } else {
                slots[index / 64] &= !bit;
            }
            self.timer_slots.set(Some(slots));
        }
    }

    // Equal deadlines retire in submission order. The caller reserves
    // space in the readable FIFO before publishing a future event.
    pub fn schedule_drm_event(
        &mut self, id: Word, deadline: Word, event: [u8; drm::EVENT_BYTES],
    ) -> Option<usize> {
        let index = self.index(id)?;
        let Object::Drm(device) = &mut self.entries[index].1 else { return None };
        device.pending.try_reserve(1).ok()?;
        let pos = device.pending.partition_point(|&(tick, _)| tick > deadline);
        device.pending.insert(pos, (deadline, event));
        self.set_drm_timer(index, true);
        self.include_deadline(deadline);
        Some(pos)
    }

    // Only for immediate rollback within the same syscall.
    pub fn cancel_drm_event(&mut self, id: Word, pos: usize) {
        let Some(index) = self.index(id) else { return };
        let Object::Drm(device) = &mut self.entries[index].1 else { return };
        let (deadline, _) = device.pending.remove(pos);
        let armed = !device.pending.is_empty();
        self.set_drm_timer(index, armed);
        self.forget_deadline(deadline);
    }

    pub fn insert(&mut self, object: Object) -> Option<Word> {
        if self.entries.len() == OBJECT_LIMIT || self.next_id == Word::MAX {
            return None;
        }
        self.entries.try_reserve(1).ok()?;
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push((id, object));
        let index = self.entries.len() - 1;
        self.slots[id % OBJECT_LIMIT] = index as u16;
        #[cfg(test)]
        TIMER_INSPECTIONS.set(TIMER_INSPECTIONS.get() + 1);
        let is_timer = self.entries[index].1.timed();
        if let Some(mut slots) = self.ring_slots.get() {
            let bit = 1u64 << (index % 64);
            slots[index / 64] &= !bit;
            if matches!(&self.entries[index].1, Object::Ring(_)) { slots[index / 64] |= bit; }
            self.ring_slots.set(Some(slots));
        }
        if let Some(mut slots) = self.epoll_slots.get() {
            let bit = 1u64 << (index % 64);
            slots[index / 64] &= !bit;
            if matches!(&self.entries[index].1, Object::Epoll(_)) { slots[index / 64] |= bit; }
            self.epoll_slots.set(Some(slots));
        }
        if let Some(deadline) = self.entries[index].1.deadline() {
            self.include_deadline(deadline);
        }
        if let Some(mut slots) = self.timer_slots.get() {
            let bit = 1u64 << (index % 64);
            slots[index / 64] &= !bit;
            if is_timer {
                slots[index / 64] |= bit;
            }
            self.timer_slots.set(Some(slots));
        }
        Some(id)
    }

    fn index(&self, id: Word) -> Option<usize> {
        let slot = self.slots[id % OBJECT_LIMIT] as usize;
        if self.entries.get(slot).is_some_and(|(key, _)| *key == id) {
            return Some(slot);
        }
        self.entries.iter().position(|(key, _)| *key == id)
    }

    pub fn get(&self, id: Word) -> Option<&Object> {
        self.index(id).map(|slot| &self.entries[slot].1)
    }

    pub fn iter(&self) -> impl Iterator<Item = (Word, &Object)> {
        self.entries.iter().map(|(id, object)| (*id, object))
    }
    pub fn inotify_mut(&mut self) -> impl Iterator<Item = (Word, &mut Inotify)> {
        self.entries.iter_mut().filter_map(|(id, object)| match object {
            Object::Inotify(inotify) => Some((*id, inotify)),
            _ => None,
        })
    }
    pub fn pidfds_mut(&mut self) -> impl Iterator<Item = &mut PidFd> {
        self.entries.iter_mut().filter_map(|(_, object)| match object {
            Object::PidFd(value) => Some(value),
            _ => None,
        })
    }

    pub fn get_mut(&mut self, id: Word) -> Option<&mut Object> {
        let slot = self.index(id)?;
        // An unrestricted borrow may also change an epoll's watch list.
        // Discard its derived subscriptions before exposing that mutation.
        if let Object::Epoll(epoll) = &self.entries[slot].1 {
            epoll.source_mask.set(None);
        }
        self.timer_slots.set(None);
        self.epoll_slots.set(None);
        self.ring_slots.set(None);
        self.next_expiry.set(None);
        Some(&mut self.entries[slot].1)
    }

    pub fn remove(&mut self, id: Word) {
        if let Some(index) = self.index(id) {
            let last = self.entries.len() - 1;
            if !self.sync_events.is_empty() && matches!(self.entries[index].1, Object::Counter(_)) {
                self.sync_events.retain(|event| event.counter != id);
            }
            if matches!(self.entries[index].1, Object::Memory(_)) {
                self.dma_reservations.forget(id);
                self.render_leases.remove(&id);
            }
            if !self.drm_commits.is_empty() && matches!(self.entries[index].1, Object::Drm(_)) {
                self.drm_commits.retain(|device| *device != id);
            }
            if let Some(deadline) = self.entries[index].1.deadline() {
                self.forget_deadline(deadline);
            }
            self.entries.swap_remove(index);
            if let Some(mut slots) = self.ring_slots.get() {
                slots[index / 64] &= !(1u64 << (index % 64));
                slots[last / 64] &= !(1u64 << (last % 64));
                if self.entries.get(index).is_some_and(|(_, object)| matches!(object, Object::Ring(_))) {
                    slots[index / 64] |= 1u64 << (index % 64);
                }
                self.ring_slots.set(Some(slots));
            }
            if let Some(mut slots) = self.epoll_slots.get() {
                slots[index / 64] &= !(1u64 << (index % 64));
                slots[last / 64] &= !(1u64 << (last % 64));
                if self.entries.get(index).is_some_and(|(_, object)| matches!(object, Object::Epoll(_))) {
                    slots[index / 64] |= 1u64 << (index % 64);
                }
                self.epoll_slots.set(Some(slots));
            }
            if let Some(mut slots) = self.timer_slots.get() {
                slots[index / 64] &= !(1u64 << (index % 64));
                slots[last / 64] &= !(1u64 << (last % 64));
                if let Some((_, object)) = self.entries.get(index) {
                    #[cfg(test)]
                    TIMER_INSPECTIONS.set(TIMER_INSPECTIONS.get() + 1);
                    if object.timed() {
                        slots[index / 64] |= 1u64 << (index % 64);
                    }
                }
                self.timer_slots.set(Some(slots));
            }
            if let Some((moved, _)) = self.entries.get(index) {
                self.slots[*moved % OBJECT_LIMIT] = index as u16;
            }
        }
    }

    // These references cannot replace the enum variant, so timer membership
    // remains valid even when a Timer's deadline or other fields change.
    pub fn counter_mut(&mut self, id: Word) -> Option<&mut EventCounter> {
        let slot = self.index(id)?;
        match &mut self.entries[slot].1 { Object::Counter(value) => Some(value), _ => None }
    }
    pub fn timer_mut(&mut self, id: Word) -> Option<&mut Timer> {
        let slot = self.index(id)?;
        match &mut self.entries[slot].1 {
            Object::Timer(value) => { self.next_expiry.set(None); Some(value) },
            _ => None,
        }
    }
    pub fn clear_timer_expirations(&mut self, id: Word) -> bool {
        let Some(slot) = self.index(id) else { return false; };
        match &mut self.entries[slot].1 {
            // Reading a count leaves the deadline unchanged.
            Object::Timer(timer) => { timer.expirations = 0; true },
            _ => false,
        }
    }
    pub fn signals_mut(&mut self, id: Word) -> Option<&mut SignalFd> {
        let slot = self.index(id)?;
        match &mut self.entries[slot].1 { Object::Signals(value) => Some(value), _ => None }
    }
    pub fn memory_mut(&mut self, id: Word) -> Option<&mut MemoryFile> {
        let slot = self.index(id)?;
        match &mut self.entries[slot].1 { Object::Memory(value) => Some(value), _ => None }
    }
    pub fn drm_mut(&mut self, id: Word) -> Option<&mut drm::Device> {
        let slot = self.index(id)?;
        match &mut self.entries[slot].1 { Object::Drm(value) => Some(value), _ => None }
    }
    pub fn inotify_by_id_mut(&mut self, id: Word) -> Option<&mut Inotify> {
        let slot = self.index(id)?;
        match &mut self.entries[slot].1 { Object::Inotify(value) => Some(value), _ => None }
    }
    pub fn pidfd_mut(&mut self, id: Word) -> Option<&mut PidFd> {
        let slot = self.index(id)?;
        match &mut self.entries[slot].1 { Object::PidFd(value) => Some(value), _ => None }
    }
    pub fn epoll_mut(&mut self, id: Word) -> Option<&mut Epoll> {
        let slot = self.index(id)?;
        match &mut self.entries[slot].1 { Object::Epoll(value) => Some(value), _ => None }
    }
    pub fn ring_mut(&mut self, id: Word) -> Option<&mut IoUring> {
        let slot = self.index(id)?;
        match &mut self.entries[slot].1 { Object::Ring(value) => Some(value), _ => None }
    }
    pub fn set_nonblocking(&mut self, id: Word, value: bool) -> bool {
        let Some(slot) = self.index(id) else { return false; };
        match &mut self.entries[slot].1 {
            Object::Counter(counter) => counter.nonblocking = value,
            Object::Timer(timer) => timer.nonblocking = value,
            Object::Signals(signals) => signals.nonblocking = value,
            Object::Inotify(inotify) => inotify.nonblocking = value,
            Object::PidFd(pidfd) => pidfd.nonblocking = value,
            _ => return false,
        }
        true
    }

    pub fn has_file_watch(&self, file: LinuxFile, terminal: Word) -> bool {
        self.epoll_indices().any(|index| {
            matches!(self.entries.get(index), Some((_, Object::Epoll(epoll)))
                if epoll.watches.iter().any(|watch| watch_matches_file(watch, file, terminal)))
        })
    }

    /// Coalesce provider events without consuming level readiness or allocating.
    pub fn notify_file(&mut self, file: LinuxFile, events: u32) -> bool {
        self.notify_file_if(file, events, |_| true)
    }

    /// Skip a watch list only when its current subscriptions exclude this
    /// notification. An unknown mask or possible match needs the exact
    /// open-description check, including for a hash collision.
    pub(crate) fn notify_file_if(
        &mut self,
        file: LinuxFile,
        events: u32,
        interested: impl Fn(EpollSources) -> bool,
    ) -> bool {
        let mut notified = false;
        let slots = self.epoll_slots();
        for index in Self::slot_indices(slots) {
            let Some((_, Object::Epoll(epoll))) = self.entries.get_mut(index) else {
                continue;
            };
            if epoll.source_mask.get().is_some_and(|mask| !interested(mask)) {
                continue;
            }
            #[cfg(test)]
            { self.edge_watch_visits += epoll.watches.len(); }
            for watch in &mut epoll.watches {
                if watch.armed
                    && watch.events & EPOLL_EDGE != 0
                    && watch_matches_file(watch, file, 0)
                {
                    let events = events & (watch.events | EPOLL_ERROR | EPOLL_HANGUP);
                    watch.pending |= events;
                    notified |= events != 0;
                }
            }
        }
        notified
    }

    pub fn forget_file(&mut self, file: LinuxFile, terminal: Word) {
        let slots = self.epoll_slots();
        for index in Self::slot_indices(slots) {
            #[cfg(test)]
            EPOLL_INSPECTIONS.set(EPOLL_INSPECTIONS.get() + 1);
            let Some((_, object)) = self.entries.get_mut(index) else { continue; };
            if let Object::Epoll(epoll) = object {
                let previous = epoll.watches.len();
                epoll.watches.retain(|watch| !watch_matches_file(watch, file, terminal));
                if epoll.watches.len() != previous {
                    epoll.source_mask.set(None);
                }
            }
        }
    }
}

/// TCP connect fills in posix_fd and listen changes the kind. Neither
/// operation replaces the socket held by dup, fork or epoll.
pub fn same_description(left: LinuxFile, right: LinuxFile) -> bool {
    use super::LinuxFileKind::{SocketTcp, SocketTcpListener};
    if left.resource != right.resource {
        return false;
    }
    if left.resource != 0 && matches!(left.kind, SocketTcp | SocketTcpListener) {
        return matches!(right.kind, SocketTcp | SocketTcpListener);
    }
    left.kind == right.kind && left.posix_fd == right.posix_fd
}

fn watch_matches_file(watch: &Watch, file: LinuxFile, terminal: Word) -> bool {
    same_description(watch.file, file)
        && (file.kind != super::LinuxFileKind::Terminal || watch.terminal == terminal)
}
