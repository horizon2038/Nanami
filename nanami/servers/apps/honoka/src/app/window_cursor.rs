//! Window owners may supply a shape over their content. Only Honoka
//! selects the visible shape and moves the pointer.
use super::{contains_rect, Compositor};
use crate::framebuffer::CursorImage;
use alloc::{collections::BTreeMap, vec::Vec};
use core::sync::atomic::{fence, AtomicU32, Ordering};
use nanami_client::gfx::honoka::{
    HONOKA_CURSOR_BYTES, HONOKA_CURSOR_SIDE, HONOKA_REQUEST_ATTACH_WINDOW_CURSOR,
    HONOKA_REQUEST_SET_WINDOW_CURSOR,
};
use nanami_runtime::{RequestError, Word};

const _: () = assert!(HONOKA_CURSOR_SIDE == nanami_client::gpu::display::CURSOR_SIDE);
const INVALID: RequestError = RequestError::InvalidArgument;

struct Buffer {
    address: Word,
    image: Option<CursorImage>,
}

impl Buffer {
    fn snapshot(&self, hotspot: [Word; 2]) -> Result<Option<CursorImage>, RequestError> {
        if hotspot.iter().any(|&v| v >= HONOKA_CURSOR_SIDE) {
            return Err(INVALID);
        }
        let count = HONOKA_CURSOR_BYTES / 4;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(count)
            .map_err(|_| RequestError::Transport)?;
        fence(Ordering::Acquire);
        for offset in 0..count {
            // SAFETY: ATTACH maps the entire page-aligned area until window
            // removal. No client data is used as a pointer, offset or size.
            let word = unsafe { &*(self.address as *const AtomicU32).add(offset) };
            pixels.push(word.load(Ordering::Relaxed));
        }
        Ok(CursorImage::new(pixels, hotspot))
    }
}

#[derive(Default)]
pub(super) struct Cursors {
    // Full window ids survive restacking and distinguish reused slots.
    buffers: BTreeMap<Word, Buffer>,
    selected: Option<Word>,
    changed: bool,
}

impl Cursors {
    pub(super) fn current(&self) -> Option<&CursorImage> {
        self.buffers.get(&self.selected?)?.image.as_ref()
    }
}

impl Compositor {
    pub fn cursor_request(
        &mut self,
        owner: Word,
        code: Word,
        [window, enabled, hot_x, hot_y]: [Word; 4],
    ) -> Result<(Word, Word), RequestError> {
        self.find_owned_window(owner, window)?;
        if code == HONOKA_REQUEST_ATTACH_WINDOW_CURSOR {
            if [enabled, hot_x, hot_y] != [0; 3] || self.cursors.buffers.contains_key(&window) {
                return Err(INVALID);
            }
            // Keep a working native plane on old providers that can
            // position only the upper-left pixel of their fixed arrow.
            if !self.cursor_plane.accepts_window_images(&self.framebuffer) {
                return Err(RequestError::Unsupported);
            }
            let (address, peer) =
                nanami_runtime::request_shared_memory(owner, HONOKA_CURSOR_BYTES)?;
            self.cursors.buffers.insert(
                window,
                Buffer {
                    address,
                    image: None,
                },
            );
            return Ok((peer, HONOKA_CURSOR_BYTES));
        }
        if code != HONOKA_REQUEST_SET_WINDOW_CURSOR {
            return Err(INVALID);
        }
        let before = self.cursor_rect();
        let buffer = self.cursors.buffers.get_mut(&window).ok_or(INVALID)?;
        let image = match enabled {
            0 if hot_x == 0 && hot_y == 0 => None,
            1 => buffer.snapshot([hot_x, hot_y])?,
            _ => return Err(INVALID),
        };
        if image != buffer.image {
            buffer.image = image;
            if self.cursors.selected == Some(window) {
                self.cursors.changed = true;
            }
            if self.cursors.changed || self.cursor_target() == Some(window) {
                self.cursor_damage.update(before, self.cursor_rect());
            }
        }
        Ok((0, 0))
    }

    pub(super) fn remove_cursor(&mut self, window: Word) {
        let before = self.cursor_rect();
        if let Some(buffer) = self.cursors.buffers.remove(&window) {
            let _ = nanami_runtime::request_mapping_release(buffer.address, HONOKA_CURSOR_BYTES);
            if self.cursors.selected == Some(window) {
                self.cursor_damage.update(before, self.cursor_rect());
            }
        }
    }

    fn cursor_target(&self) -> Option<Word> {
        if self.cursors.buffers.is_empty()
            || self.dragging_window.is_some()
            || self.title_button_pressed
        {
            return None;
        }
        let (x, y) = (self.cursor_x, self.cursor_y);
        // A title bar or border occludes windows below it.
        let window = self.windows[self.find_window_at(x, y)?];
        if window.opacity == 0 || !contains_rect(window.content_rect(), x, y) {
            return None;
        }
        self.cursors.buffers.get(&window.id)?.image.as_ref()?;
        Some(window.id)
    }

    pub(super) fn select_cursor(&mut self) -> bool {
        let target = self.cursor_target();
        let changed = self.cursors.changed || self.cursors.selected != target;
        self.cursors.selected = target;
        self.cursors.changed = false;
        changed
    }
}
