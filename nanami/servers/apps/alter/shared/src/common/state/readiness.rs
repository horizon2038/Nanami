use alloc::vec::Vec;
use super::{LinuxFileKind, LinuxSyscallContext, Runtime, Word, LINUX_FD_MAX};

pub const READY_INPUT: Word = 1;
pub const READY_TERMINAL: Word = 2;
pub const READY_NETWORK: Word = 4;
pub const READY_PIPE: Word = 8;
pub const READY_TIMER: Word = 16;
pub const READY_OBJECT: Word = 32;
pub const READY_UNIX: Word = 64;
pub const READY_FLOCK: Word = 128;
pub const READY_RECORD_LOCK: Word = 16384;
pub const READY_DRM_SYNC: Word = 32768;
pub const READY_PTY: Word = 256;
// READY_UNIX remains the general state-change source (close, shutdown, etc.).
// Data arrival and capacity release need only wake matching I/O interests.
pub const READY_UNIX_READ: Word = 512;
pub const READY_UNIX_WRITE: Word = 1024;
// READY_PIPE remains the EOF/EPIPE/description state-change source.
pub const READY_PIPE_READ: Word = 2048;
pub const READY_PIPE_WRITE: Word = 4096;
// Internal deferred cleanup, never a provider subscription or wire notification.
pub const READY_UNIX_COLLECT: Word = 8192;

/// A scheduling hint only. An isolated wake does not justify moving a task.
/// Latch the first request, including a failed attempt, so a hot event loop
/// never adds one supervisor RPC per completion.
#[derive(Clone, Copy)]
pub struct PollLocality(u8);

impl PollLocality {
    pub const fn new() -> Self { Self(0) }

    pub fn note(&mut self, sources: Word, expired: bool, ready: isize) -> bool {
        const SAMPLE: u8 = 16;
        if self.0 >= SAMPLE || expired || ready != 1 || sources & READY_UNIX_READ == 0 {
            return false;
        }
        self.0 += 1;
        self.0 == SAMPLE
    }
}

// Reserve the low 16 bits for general sources. A counter update can only
// wake readers or free space for writers of that open description. Aliases
// share its object ID. A bucket collision merely causes an extra live scan.
const COUNTER_BASE: u32 = 16;
const COUNTER_BUCKETS: u32 = (Word::BITS - COUNTER_BASE) / 2;
pub const READY_COUNTERS: Word = Word::MAX << COUNTER_BASE;

pub fn counter_readable(id: Word) -> Word {
    1 << (COUNTER_BASE + (id % COUNTER_BUCKETS as Word) as u32)
}

pub fn counter_writable(id: Word) -> Word {
    counter_readable(id) << COUNTER_BUCKETS
}

#[path = "wait_slots.rs"]
mod wait_slots;
pub(crate) use wait_slots::WaitSlots;

// An FD replacement can change the counter a waiter observes. Include
// general object waiters for the live FD generation check in poll_wait.
const OBJECT_SOURCES: Word = READY_OBJECT | READY_COUNTERS;
const INDEXED_SOURCES: [Word; 5] = [
    READY_TIMER, READY_UNIX_READ, READY_PIPE_READ, READY_PIPE_WRITE, OBJECT_SOURCES,
];

/// Sparse hints for the common task-slot prefix. The unindexed tail is always
/// scanned, so this is neither a task limit nor an allocation requirement.
/// Cancellation may leave a bit set; the wake walker prunes stale records.
pub struct WaiterSlots {
    // Recheck the last memfd reference after cancellation or completion.
    pub retired_imports: Vec<Word>,
    pub gpu: alloc::collections::BTreeMap<usize, alloc::rc::Rc<super::poll_objects::virtgpu::Pending>>,
    pub drm_sync: alloc::collections::BTreeMap<usize, super::poll_objects::drm::SyncWait>,
    slots: WaitSlots,
    interested: [WaitSlots; INDEXED_SOURCES.len()],
    // Large poll snapshots live only for the duration of a parked wait.
    // ManagedProcess copies never own or retain pointers to these buffers.
    wide: Vec<Vec<PollFd>>,
}

impl WaiterSlots {
    pub const PREFIX: usize = WaitSlots::PREFIX;

    pub const fn new() -> Self {
        Self {
            retired_imports: Vec::new(),
            slots: WaitSlots::new(),
            interested: [const { WaitSlots::new() }; INDEXED_SOURCES.len()],
            wide: Vec::new(),
            drm_sync: alloc::collections::BTreeMap::new(),
            gpu: alloc::collections::BTreeMap::new(),
        }
    }

    pub fn store_entries(&mut self, slot: usize, entries: Vec<PollFd>) -> bool {
        if entries.is_empty() { return true; }
        if slot >= self.wide.len() {
            if self.wide.try_reserve(slot + 1 - self.wide.len()).is_err() { return false; }
            self.wide.resize_with(slot + 1, Vec::new);
        }
        self.wide[slot] = entries;
        true
    }

    /// Borrow a parked snapshot before the wake path takes its wide entries.
    /// A missing or incomplete snapshot cannot certify a negative wake hint.
    pub fn parked_entries<'a>(&'a self, slot: usize, wait: &'a ReadinessWait) -> Option<&'a [PollFd]> {
        if wait.count <= PollFd::INLINE {
            return Some(&wait.entries[..wait.count]);
        }
        let entries = self.wide.get(slot)?;
        (entries.len() == wait.count).then_some(entries.as_slice())
    }

    pub fn take_entries(&mut self, slot: usize) -> Vec<PollFd> {
        self.wide.get_mut(slot).map(core::mem::take).unwrap_or_default()
    }

    pub fn insert(&mut self, slot: usize, sources: Word) {
        self.slots.insert(slot);
        for (slots, source) in self.interested.iter_mut().zip(INDEXED_SOURCES) {
            if sources & source != 0 {
                slots.insert(slot);
            } else {
                slots.remove(slot);
            }
        }
    }

    pub fn remove(&mut self, slot: usize) {
        drop(self.take_entries(slot));
        self.drm_sync.remove(&slot);
        if let Some(view) = self.gpu.remove(&slot).and_then(|pending| pending.import) {
            self.retired_imports.push(view.memory);
        }
        self.slots.remove(slot);
        for slots in &mut self.interested {
            slots.remove(slot);
        }
    }

    pub fn next_for(&self, from: usize, limit: usize, sources: Word) -> Option<usize> {
        if option_env!("NANAMI_SPARSE_READINESS") != Some("0") {
            // A mixed source can also wake tasks outside this index.
            let key = if sources != 0 && sources & !OBJECT_SOURCES == 0 {
                OBJECT_SOURCES
            } else {
                sources
            };
            if let Some(index) = INDEXED_SOURCES.iter().position(|&source| source == key) {
                return self.interested[index].next(from, limit);
            }
        }
        self.next(from, limit)
    }

    /// Read live bits rather than snapshotting them: a provider may install a
    /// later-slot waiter during this pass. Earlier slots wait for the next pass,
    /// preserving the existing ascending process-table traversal semantics.
    pub fn next(&self, from: usize, limit: usize) -> Option<usize> {
        if option_env!("NANAMI_SPARSE_READINESS") == Some("0") {
            return (from < limit).then_some(from);
        }
        self.slots.next(from, limit)
    }
}

impl Runtime {
    /// All new readiness parks register here before returning control to the
    /// event loop. Replacing a wait also retires its old description hold.
    pub fn park_readiness_wait(&mut self, pid: Word, wait: ReadinessWait) -> bool {
        self.park_with_entries(pid, wait, Vec::new())
    }

    pub fn park_with_entries(&mut self, pid: Word, wait: ReadinessWait, wide: Vec<PollFd>) -> bool {
        let Some(slot) = self.managed_slot(pid) else { return false; };
        self.clear_readiness_wait_at(slot);
        if !self.readiness_waiters.store_entries(slot, wide) { return false; }
        self.managed[slot].readiness_wait = Some(wait);
        self.readiness_waiters.insert(slot, wait.wake_sources());
        true
    }

    pub fn clear_readiness_wait(&mut self, pid: Word) -> Option<Word> {
        let slot = self.managed_slot(pid)?;
        self.clear_readiness_wait_at(slot)
    }

    /// Return only the retired hold ID, not a copy of the entire poll set.
    pub fn clear_readiness_wait_at(&mut self, slot: usize) -> Option<Word> {
        self.readiness_waiters.remove(slot);
        let wait = self.managed.get(slot)?.readiness_wait.as_ref()?;
        let (resource, descriptor) = (wait.unix_io_resource, wait.context.args[0]);
        if wait.sources == READY_RECORD_LOCK {
            self.record_locks.cancel(self.managed[slot].pid);
        }
        self.managed[slot].readiness_wait = None;
        if resource != 0 {
            // The usual completion still has its FD, so it needs no GC walk.
            // Only a closed/replaced FD may leave the parked call as last root.
            let retained = self.linux_files_at(slot).is_some_and(|(files, _)| {
                files.get(descriptor).is_some_and(|file| {
                    file.kind == LinuxFileKind::SocketUnix && file.resource == resource
                })
            });
            if !retained {
                self.readiness_changes |= READY_UNIX_COLLECT;
            }
        }
        Some(resource)
    }
}

/// Bounded hints for data/capacity notifications, never socket identities.
/// Colliding IDs and unqualified notifications may cause extra scans only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnixWakeTargets {
    read: Word,
    write: Word,
}

impl UnixWakeTargets {
    pub const EMPTY: Self = Self { read: 0, write: 0 };
    pub const ALL: Self = Self { read: Word::MAX, write: Word::MAX };

    fn bit(id: Word) -> Word { 1 << (id % Word::BITS as Word) }

    pub fn note_read(&mut self, id: Word) { self.read |= Self::bit(id); }

    pub fn note_write(&mut self, id: Option<Word>) {
        self.write |= id.map_or(Word::MAX, Self::bit);
    }

    pub fn qualified(self, sources: Word) -> bool {
        (sources & READY_UNIX_READ != 0 && self.read != 0 && self.read != Word::MAX)
            || (sources & READY_UNIX_WRITE != 0 && self.write != 0 && self.write != Word::MAX)
    }

    pub fn matches(self, sources: Word, id: Word, read: bool, write: bool) -> bool {
        // Zero also supports producers that only set the old source flags.
        (read && sources & READY_UNIX_READ != 0
            && (self.read == 0 || self.read & Self::bit(id) != 0))
            || (write && sources & READY_UNIX_WRITE != 0
                && (self.write == 0 || self.write & Self::bit(id) != 0))
    }

    /// Intersect producer hints with a snapshot of registered interests.
    /// Zero producer hints mean broadcast; zero interests mean no subscriber.
    /// Hash collisions can only cause an extra scan, never omit a matching ID.
    pub fn masks(self) -> (Word, Word) { (self.read, self.write) }

    pub fn intersects(self, sources: Word, interests: (Word, Word)) -> bool {
        (sources & READY_UNIX_READ != 0 && interests.0 != 0
            && (self.read == 0 || self.read & interests.0 != 0))
            || (sources & READY_UNIX_WRITE != 0 && interests.1 != 0
                && (self.write == 0 || self.write & interests.1 != 0))
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PollFd {
    pub fd: i32,
    pub events: i16,
    pub revents: i16,
}

impl PollFd {
    // Keep one mask's worth of entries beside each task. Larger snapshots
    // use WaiterSlots storage only for calls that actually need it.
    pub const INLINE: usize = if LINUX_FD_MAX < Word::BITS as usize {
        LINUX_FD_MAX
    } else {
        Word::BITS as usize
    };
    pub const EMPTY: Self = Self {
        fd: -1,
        events: 0,
        revents: 0,
    };
}

#[derive(Clone, Copy)]
pub struct ReadinessWait {
    pub context: LinuxSyscallContext,
    // Nonzero only for an authorized blocked UNIX I/O call. This is a strong
    // description root, independent of later close/dup2/CLONE_FILES changes.
    pub unix_io_resource: Word,
    // Snapshot the interest set once: another process can modify shared guest
    // memory while this process is blocked. Never retain the IPC scratch buffer.
    pub entries: [PollFd; PollFd::INLINE],
    pub count: usize,
    pub sources: Word,
    // Only a successful full scan certifies the descriptions used to compute
    // sources. A shared FD mutation/replacement makes this optional proof stale.
    pub files_generation: Word,
    // A negative filter for direct UNIX sockets in a stable poll/select set.
    // Sets with an epoll FD must consult its live registrations on every wake.
    pub unix_interests: UnixWakeTargets,
    pub deadline: Option<Word>,
    pub select: bool,
}

impl ReadinessWait {
    // Timeouts also wake waits with no timer-backed descriptor.
    pub fn wake_sources(&self) -> Word {
        if self.deadline.is_some() { self.sources | READY_TIMER } else { self.sources }
    }
}
