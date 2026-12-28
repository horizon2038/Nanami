//! Per-open DRM descriptions. GEM backing uses the existing shared RAM files.
use super::Word;
use alloc::collections::{BTreeMap, VecDeque};

pub const BUFFER_LIMIT: usize = 64;
pub const EVENT_LIMIT: usize = 64;
pub const EVENT_BYTES: usize = 32;

#[derive(Clone, Copy)]
pub struct Buffer {
    pub view: super::DmaBuf,
    pub open: bool,
}

#[derive(Clone, Copy)]
pub struct Framebuffer {
    pub handle: u32,
    pub offset: Word,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
}

// Shared only by the Alter supervisor. Imported handles, opaque file
// descriptions and pending waits each own a reference.
pub type SyncObject = alloc::rc::Rc<core::cell::RefCell<SyncState>>;

pub use super::syncobj::SyncState;

pub struct WaitPoint {
    pub sync: SyncObject,
    pub target: u64,
    pub pinned: Option<super::syncobj::Snapshot>,
}

/// All property arrays and the input fence are snapshotted before parking.
/// The open-description id and epoch prevent a stale commit being applied
/// to a replacement fd or a later modeset.
#[derive(Clone)]
pub struct AtomicCommit {
    pub device: Word,
    pub epoch: u64,
    pub input: super::syncobj::Snapshot,
    pub output: Word,
    pub fb: u32,
    pub mode: u32,
    pub damage: Option<(u32, alloc::rc::Rc<[u8]>)>,
    pub partial: bool,
    pub cookie: Option<Word>,
}

// One pending update per fixed virtual CRTC. No borrowed user pointer
// or caller identity survives the return of a nonblocking ioctl.
pub struct QueuedCommit {
    pub plan: AtomicCommit,
    pub fence: super::virtgpu::Fence,
}

#[derive(Clone, Copy)]
pub enum LegacyUpdate {
    SetCrtc,
    Flip(Option<Word>),
    Dirty,
    Cursor,
}

// The packet is returned unchanged for DRM_IOWR. Only a sleeping
// caller needs owned copies of its control and optional clip bytes.
#[derive(Clone)]
pub struct LegacyCommit {
    pub device: Word,
    pub epoch: u64,
    pub input: super::syncobj::Snapshot,
    pub update: LegacyUpdate,
    pub fb: u32,
    pub address: Word,
    pub packet: alloc::rc::Rc<[u8]>,
    pub clips: Option<alloc::rc::Rc<[u8]>>,
}

#[derive(Clone)]
pub enum DisplayCommit {
    Atomic(AtomicCommit),
    Legacy(LegacyCommit),
}

impl DisplayCommit {
    pub fn input(&self) -> &super::syncobj::Snapshot {
        match self {
            Self::Atomic(plan) => &plan.input,
            Self::Legacy(plan) => &plan.input,
        }
    }
}

impl AsRef<super::syncobj::Snapshot> for DisplayCommit {
    fn as_ref(&self) -> &super::syncobj::Snapshot {
        self.input()
    }
}

pub enum SyncWait {
    // A full queue has accepted no command or fence. Wait for the
    // outstanding device unmap before asking a blocking caller to retry.
    RenderQueueFull,
    // The dispatcher may be waiting before the launcher attaches.
    // Never let a reused file descriptor redirect the pending receive.
    NativeReceive {
        broker: alloc::rc::Weak<super::virtgpu::Broker>,
        output: Word,
    },
    Commit(alloc::boxed::Box<super::syncobj::Waiting<DisplayCommit>>),
    Points {
        points: alloc::vec::Vec<WaitPoint>,
        all: bool,
        available: bool,
        first: Word,
    },
    // Retain the DMA reservation as it was at ioctl entry, even if the
    // GEM handle is closed and its numeric slot is reused while waiting.
    Buffer(super::syncobj::Waiting<super::syncobj::Snapshot>),
}

/// Each open has one fixed mode. Damage arrays are immutable snapshots
/// retained by the active plane even after userspace drops the blob ID.
pub enum PropertyBlob {
    Mode,
    Damage(alloc::rc::Rc<[u8]>),
}

#[derive(Default)]
pub struct PropertyBlobs {
    pub owned: BTreeMap<u32, PropertyBlob>,
    pub next: u32,
    pub active: u32,
    pub damage: Option<(u32, alloc::rc::Rc<[u8]>)>,
}

#[derive(Clone, Copy)]
pub enum CursorMode {
    /// KMS position and pixels both belong to the guest.
    Framebuffer,
    /// Honoka owns the pointer but has no image staging area.
    Native,
    /// Honoka accepts shape uploads at this supervisor-only address.
    Window(Word),
}

// Legacy Linux cursor state is local to a display master. Positions
// survive hide/show. Only a visible image needs pixel storage.
#[derive(Default)]
pub struct Cursor {
    pub x: i32,
    pub y: i32,
    pub ink: [Word; 4],
    pub image: alloc::vec::Vec<u32>,
    pub saved: alloc::vec::Vec<u32>,
}

pub struct Device {
    pub universal_planes: bool,
    pub atomic: bool,
    pub blobs: Option<alloc::boxed::Box<PropertyBlobs>>,
    pub broker: Option<alloc::rc::Rc<super::virtgpu::Broker>>,
    pub render: Option<alloc::boxed::Box<super::virtgpu::Render>>,
    pub syncs: BTreeMap<u32, SyncObject>,
    pub next_sync: u32,
    pub session: Word,
    pub master: bool,
    pub next_handle: u32,
    pub next_framebuffer: u32,
    pub buffers: BTreeMap<u32, Buffer>,
    pub framebuffers: BTreeMap<u32, Framebuffer>,
    pub current: u32,
    pub cursor: Option<alloc::boxed::Box<Cursor>>,
    // A failed transfer or loss of master invalidates accumulated damage.
    pub full_update: bool,
    pub scanout_epoch: u64,
    pub commit: Option<alloc::boxed::Box<QueuedCommit>>,
    // Reverse deadline order. An expired event moves into the readable
    // FIFO without allocation. Only Objects changes timer membership.
    pub(super) pending: alloc::vec::Vec<(Word, [u8; EVENT_BYTES])>,
    pub events: VecDeque<[u8; EVENT_BYTES]>,
}

impl Device {
    pub fn pending_events(&self) -> usize {
        self.pending.len()
    }

    pub(super) fn deadline(&self) -> Option<Word> {
        self.pending.last().map(|&(deadline, _)| deadline)
    }

    pub(super) fn expire(&mut self, now: Word) -> bool {
        let before = self.pending.len();
        while self.deadline().is_some_and(|deadline| deadline <= now) {
            self.events.push_back(self.pending.pop().unwrap().1);
        }
        before != self.pending.len()
    }

    pub fn new(session: Word, master: bool) -> Self {
        Self {
            session,
            universal_planes: false,
            atomic: false,
            blobs: None,
            broker: None,
            render: None,
            syncs: BTreeMap::new(),
            next_sync: 1,
            master,
            next_handle: 1,
            next_framebuffer: 1,
            buffers: BTreeMap::new(),
            framebuffers: BTreeMap::new(),
            current: 0,
            cursor: None,
            full_update: true,
            scanout_epoch: 0,
            commit: None,
            pending: alloc::vec::Vec::new(),
            events: VecDeque::new(),
        }
    }
}
