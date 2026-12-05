//! Per-open DRM descriptions. GEM backing uses the existing shared RAM files.
use super::Word;
use alloc::collections::{BTreeMap, VecDeque};

pub const BUFFER_LIMIT: usize = 64;
pub const EVENT_LIMIT: usize = 64;
pub const EVENT_BYTES: usize = 32;

#[derive(Clone, Copy)]
pub struct Buffer {
    pub memory: Word,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub bytes: Word,
    pub open: bool,
}

pub struct Device {
    pub session: Word,
    pub master: bool,
    pub next_handle: u32,
    pub next_framebuffer: u32,
    pub buffers: BTreeMap<u32, Buffer>,
    pub framebuffers: BTreeMap<u32, u32>,
    pub current: u32,
    pub sequence: u32,
    pub events: VecDeque<[u8; EVENT_BYTES]>,
}

impl Device {
    pub fn new(session: Word, master: bool) -> Self {
        Self {
            session,
            master,
            next_handle: 1,
            next_framebuffer: 1,
            buffers: BTreeMap::new(),
            framebuffers: BTreeMap::new(),
            current: 0,
            sequence: 0,
            events: VecDeque::new(),
        }
    }
}
