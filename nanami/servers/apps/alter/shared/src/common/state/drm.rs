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

pub enum SyncWait {
    Points {
        points: alloc::vec::Vec<WaitPoint>,
        all: bool,
        available: bool,
        first: Word,
    },
    // Retain the DMA reservation as it was at ioctl entry, even if the
    // GEM handle is closed and its numeric slot is reused while waiting.
    Buffer(super::syncobj::Snapshot),
}

/// A virtual session has one immutable mode. Distinct blob IDs refer
/// to that mode. The active ID is retained independently of its creator.
#[derive(Default)]
pub struct ModeBlobs {
    pub owned: alloc::collections::BTreeSet<u32>,
    pub next: u32,
    pub active: u32,
}

pub struct Device {
    pub universal_planes: bool,
    pub atomic: bool,
    pub modes: Option<alloc::boxed::Box<ModeBlobs>>,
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
            modes: None,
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
            pending: alloc::vec::Vec::new(),
            events: VecDeque::new(),
        }
    }
}
