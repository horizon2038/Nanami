//! Open-file-description state shared by dup and fork, allocated only on use.
use super::id_slots::{Entry, IdSlots};
use super::{LinuxFile, Word};
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

#[path = "dma_resv.rs"]
pub mod dma_resv;
#[path = "drm.rs"]
pub mod drm;
#[path = "syncobj.rs"]
pub mod syncobj;
#[path = "virtgpu.rs"]
pub mod virtgpu;

struct ObjectId {
    id: Word,
    next: u16,
}

impl Entry for (ObjectId, Object) {
    fn id(&self) -> usize { self.0.id }
    fn next(&self) -> u16 { self.0.next }
    fn set_next(&mut self, link: u16) { self.0.next = link; }
}

pub const OBJECT_LIMIT: usize = 2048;
pub const WATCH_LIMIT: usize = super::LINUX_FD_MAX;
pub const EPOLL_EDGE: u32 = 1 << 31;
const EPOLL_ERROR: u32 = 8;
const EPOLL_HANGUP: u32 = 16;
// Membership for one class of poll objects. Keep a bit for each
// nonempty word so even a high-numbered watch needs just that word.
// A general &mut Object invalidates this index until its next query.
struct Members {
    nonempty: Cell<Option<u32>>,
    words: [Cell<u64>; OBJECT_LIMIT.div_ceil(64)],
}

impl Members {
    const fn new() -> Self {
        const { assert!(OBJECT_LIMIT <= 64 * u32::BITS as usize) };
        Self {
            nonempty: Cell::new(Some(0)),
            words: [const { Cell::new(0) }; OBJECT_LIMIT.div_ceil(64)],
        }
    }

    fn invalidate(&self) {
        self.nonempty.set(None);
    }

    fn set(&self, index: usize, present: bool) {
        let Some(words) = self.nonempty.get() else { return };
        let group = index / 64;
        let word = &self.words[group];
        let bit = 1u64 << (index % 64);
        let old = word.get();
        let next = if present { old | bit } else { old & !bit };
        word.set(next);
        if next == 0 {
            self.nonempty.set(Some(words & !(1 << group)));
        } else if old == 0 {
            self.nonempty.set(Some(words | (1 << group)));
        }
    }

    fn swap_remove(&self, index: usize, last: usize) {
        let Some(words) = self.nonempty.get() else { return };
        if words == 0 { return; }
        let moved = self.words[last / 64].get() & (1 << (last % 64)) != 0;
        if moved { self.set(last, false); }
        if index != last { self.set(index, moved); }
    }

    fn prepare(&self, entries: &[(ObjectId, Object)], includes: impl Fn(&Object) -> bool) {
        if self.nonempty.get().is_some() { return; }
        for word in &self.words { word.set(0); }
        self.nonempty.set(Some(0));
        for (index, (_, object)) in entries.iter().enumerate() {
            if includes(object) { self.set(index, true); }
        }
    }

    // Ascending order, including if the caller clears the current member.
    fn indices(&self) -> impl Iterator<Item = usize> + '_ {
        let mut groups = self.nonempty.get().unwrap();
        let mut base = 0;
        let mut bits = 0u64;
        core::iter::from_fn(move || {
            while bits == 0 {
                if groups == 0 { return None; }
                let group = groups.trailing_zeros() as usize;
                groups &= groups - 1;
                base = group * 64;
                bits = self.words[group].get();
            }
            let index = base + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            Some(index)
        })
    }
}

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
    entries: Vec<(ObjectId, Object)>,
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
    slots: IdSlots<OBJECT_LIMIT>,
    // Derived membership only. Generic mutable access may replace any variant,
    // so invalidate before handing out &mut Object; rebuild on the next query.
    timer_slots: Members,
    epoll_slots: Members,
    #[cfg(test)]
    pub edge_watch_visits: usize,
    ring_slots: Members,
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
            slots: IdSlots::new(),
            timer_slots: Members::new(),
            epoll_slots: Members::new(),
            #[cfg(test)]
            edge_watch_visits: 0,
            ring_slots: Members::new(),
            next_expiry: core::cell::Cell::new(Some(None)),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn prepare_timers(&self) {
        self.timer_slots.prepare(&self.entries, |object| {
            #[cfg(test)]
            TIMER_INSPECTIONS.set(TIMER_INSPECTIONS.get() + 1);
            object.timed()
        });
    }

    fn prepare_epolls(&self) {
        self.epoll_slots.prepare(&self.entries, |object| {
            #[cfg(test)]
            EPOLL_INSPECTIONS.set(EPOLL_INSPECTIONS.get() + 1);
            matches!(object, Object::Epoll(_))
        });
    }

    pub fn ring_references_memory(&self, id: Word) -> bool {
        self.ring_slots.prepare(&self.entries, |object| {
            #[cfg(test)]
            RING_INSPECTIONS.set(RING_INSPECTIONS.get() + 1);
            matches!(object, Object::Ring(_))
        });
        self.ring_slots.indices().any(|index| {
            #[cfg(test)]
            RING_INSPECTIONS.set(RING_INSPECTIONS.get() + 1);
            matches!(self.entries.get(index), Some((_, Object::Ring(ring)))
                if ring.memory == id || ring.sqes == id)
        })
    }

    pub fn timer_deadline(&self) -> Option<Word> {
        if let Some(deadline) = self.next_expiry.get() {
            return deadline;
        }
        self.prepare_timers();
        let next = self.timer_slots.indices()
            .filter_map(|index| {
                #[cfg(test)]
                TIMER_INSPECTIONS.set(TIMER_INSPECTIONS.get() + 1);
                self.entries[index].1.deadline()
            })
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
        self.prepare_timers();
        for index in self.timer_slots.indices() {
            #[cfg(test)]
            TIMER_INSPECTIONS.set(TIMER_INSPECTIONS.get() + 1);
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
                        self.timer_slots.set(index, false);
                    }
                    deadline
                }
                _ => None,
            };
            if let Some(deadline) = deadline {
                next = Some(next.map_or(deadline, |previous| previous.min(deadline)));
            }
        }
        self.next_expiry.set(Some(next));
        fired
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
        self.timer_slots.set(index, true);
        self.include_deadline(deadline);
        Some(pos)
    }

    // Only for immediate rollback within the same syscall.
    pub fn cancel_drm_event(&mut self, id: Word, pos: usize) {
        let Some(index) = self.index(id) else { return };
        let Object::Drm(device) = &mut self.entries[index].1 else { return };
        let (deadline, _) = device.pending.remove(pos);
        let armed = !device.pending.is_empty();
        self.timer_slots.set(index, armed);
        self.forget_deadline(deadline);
    }

    pub fn insert(&mut self, object: Object) -> Option<Word> {
        if self.entries.len() == OBJECT_LIMIT || self.next_id == Word::MAX {
            return None;
        }
        self.entries.try_reserve(1).ok()?;
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push((ObjectId { id, next: u16::MAX }, object));
        self.slots.register_last(&mut self.entries);
        let index = self.entries.len() - 1;
        #[cfg(test)]
        TIMER_INSPECTIONS.set(TIMER_INSPECTIONS.get() + 1);
        let object = &self.entries[index].1;
        if let Some(deadline) = object.deadline() {
            self.include_deadline(deadline);
        }
        // The former tail was cleared on removal, so an append only
        // needs to set the matching membership bit.
        match object {
            Object::Ring(_) => self.ring_slots.set(index, true),
            Object::Epoll(_) => self.epoll_slots.set(index, true),
            _ if object.timed() => self.timer_slots.set(index, true),
            _ => {}
        }
        Some(id)
    }

    fn index(&self, id: Word) -> Option<usize> {
        self.slots.find(&self.entries, id)
    }

    pub fn get(&self, id: Word) -> Option<&Object> {
        self.slots.find_entry(&self.entries, id).map(|(_, entry)| &entry.1)
    }

    pub fn iter(&self) -> impl Iterator<Item = (Word, &Object)> {
        self.entries.iter().map(|(key, object)| (key.id, object))
    }
    pub fn inotify_mut(&mut self) -> impl Iterator<Item = (Word, &mut Inotify)> {
        self.entries.iter_mut().filter_map(|(key, object)| match object {
            Object::Inotify(inotify) => Some((key.id, inotify)),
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
        self.timer_slots.invalidate();
        self.epoll_slots.invalidate();
        self.ring_slots.invalidate();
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
            self.slots.swap_remove(&mut self.entries, index);
            self.ring_slots.swap_remove(index, last);
            self.epoll_slots.swap_remove(index, last);
            self.timer_slots.swap_remove(index, last);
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
        self.prepare_epolls();
        self.epoll_slots.indices().any(|index| {
            #[cfg(test)]
            EPOLL_INSPECTIONS.set(EPOLL_INSPECTIONS.get() + 1);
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
        self.prepare_epolls();
        for index in self.epoll_slots.indices() {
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
        self.prepare_epolls();
        for index in self.epoll_slots.indices() {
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
