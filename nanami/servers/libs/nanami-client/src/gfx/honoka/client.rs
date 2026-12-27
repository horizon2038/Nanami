use super::*;
use core::sync::atomic::{AtomicUsize, Ordering};

// A coalescing mailbox after the ordinary input ring, within its 16-KiB
// allocation. A full mouse/key queue must never discard the final resize.
const RESIZE_WORD: usize =
    crate::input::INPUT_EVENT_QUEUE_HEADER_WORDS + crate::input::INPUT_EVENT_QUEUE_CAPACITY;
const POSITION_WORD: usize = RESIZE_WORD + 1;
const _: () = assert!((POSITION_WORD + 1) * core::mem::size_of::<Word>()
    <= crate::input::INPUT_EVENT_QUEUE_BYTES);

// The low half is a generation with bit 0 set while a position is pending.
// Even returning to exactly the same coordinates after a click must invalidate
// a consumer's earlier snapshot. The high half contains the two i16 axes.
fn position_event(sample: Word) -> Word {
    crate::input::pack_input_event(
        crate::input::INPUT_EVENT_KIND_MOUSE_MOVE,
        0,
        (sample >> 32) as i16,
        (sample >> 48) as i16,
        HONOKA_INPUT_FLAG_ABSOLUTE,
    )
}

pub fn publish_resize(base: Word, width: Word, height: Word) {
    if base == 0 {
        return;
    }
    let event = crate::input::pack_input_event(
        crate::input::INPUT_EVENT_KIND_WINDOW_RESIZE,
        0,
        width as i16,
        height as i16,
        0,
    );
    unsafe {
        (&*((base as *const AtomicUsize).add(RESIZE_WORD))).store(event, Ordering::Release);
    }
}

pub struct WindowEventQueue {
    base: Word,
    input: crate::input::InputEventQueue,
}

impl WindowEventQueue {
    pub fn new(base: Word) -> Self {
        Self {
            base,
            input: crate::input::InputEventQueue::new(base),
        }
    }
    fn position(&self) -> &AtomicUsize {
        // The queue and both mailboxes share the same 16-KiB allocation.
        unsafe { &*((self.base as *const AtomicUsize).add(POSITION_WORD)) }
    }

    /// Single Honoka producer. Only framebuffer windows may replace a
    /// pending absolute position. Relative input always uses the FIFO.
    /// Returns false when the previous wake already covers this update.
    pub fn publish(&mut self, packed: Word, framebuffer: bool) -> bool {
        if !self.input.is_valid() {
            return false;
        }
        let (kind, code, x, y, flags) = crate::input::unpack_input_event(packed);
        if framebuffer {
            let position = self.position();
            let old = position.load(Ordering::Relaxed);
            if kind == crate::input::INPUT_EVENT_KIND_MOUSE_MOVE && code == 0
                && flags == HONOKA_INPUT_FLAG_ABSOLUTE
            {
                let generation = (old as u32).wrapping_add(2) | 1;
                let sample = ((y as u16 as Word) << 48) | ((x as u16 as Word) << 32)
                    | generation as Word;
                return position.swap(sample, Ordering::AcqRel) & 1 == 0;
            }
            // Commit the preceding point to the FIFO before its button,
            // wheel, key or close. Never rewrite a published ring entry.
            if old & 1 != 0 && position.fetch_and(!1, Ordering::AcqRel) & 1 != 0 {
                self.input.push_with_event_kind(
                    crate::input::INPUT_EVENT_KIND_MOUSE_MOVE, position_event(old),
                );
            }
        }
        self.input.push_with_event_kind(kind, packed);
        true
    }

    pub fn pop(&mut self) -> Option<Word> {
        if !self.input.is_valid() {
            return None;
        }
        let mailbox = unsafe { &*((self.base as *const AtomicUsize).add(RESIZE_WORD)) };
        if mailbox.load(Ordering::Acquire) != 0 {
            let event = mailbox.swap(0, Ordering::AcqRel);
            if event != 0 {
                return Some(event);
            }
        }
        loop {
            // Observe the pending generation *before* looking for older
            // events. A producer flushing it to the FIFO forces a retry.
            let sample = self.position().load(Ordering::Acquire);
            if let Some(event) = self.input.pop() {
                return Some(event);
            }
            if sample & 1 == 0 {
                return None;
            }
            if self.position().compare_exchange(
                sample, sample & !1, Ordering::AcqRel, Ordering::Acquire,
            ).is_ok() {
                return Some(position_event(sample));
            }
        }
    }
    pub fn is_empty(&self) -> bool {
        !self.input.is_valid()
            || (unsafe {
                (&*((self.base as *const AtomicUsize).add(RESIZE_WORD))).load(Ordering::Acquire) == 0
            } && self.position().load(Ordering::Acquire) & 1 == 0 && self.input.is_empty())
    }
}

/// Client-owned surface. Resize is synchronous: callers must stop drawing
/// before the call and use only the returned mapping/stride afterward.
pub struct WindowSurface {
    pub base: Word,
    pub bytes: Word,
    pub width: usize,
    pub height: usize,
    retired: Option<(Word, Word)>,
}

impl WindowSurface {
    pub fn attach(port: Word, window: Word) -> Result<Self, RequestError> {
        let (width, height) = honoka_get_window_content_size(port, window)?;
        let (base, bytes) = honoka_attach_logical_framebuffer(port, window)?;
        Ok(Self {
            base,
            bytes,
            width,
            height,
            retired: None,
        })
    }
    pub fn pixels(&self) -> Word {
        self.base + HONOKA_DAMAGE_QUEUE_BYTES
    }
    pub fn pixel_bytes(&self) -> Word {
        self.bytes - HONOKA_DAMAGE_QUEUE_BYTES
    }

    pub fn resize(
        &mut self,
        port: Word,
        window: Word,
        width: usize,
        height: usize,
    ) -> Result<bool, RequestError> {
        self.resize_with(port, window, width, height, |_, _| {})
    }

    pub fn resize_with(
        &mut self,
        port: Word,
        window: Word,
        width: usize,
        height: usize,
        paint: impl FnOnce(&Self, &Self),
    ) -> Result<bool, RequestError> {
        if width == self.width && height == self.height {
            return Ok(false);
        }
        if let Some((base, bytes)) = self.retired {
            nanami_runtime::request_mapping_release(base, bytes)?;
            self.retired = None;
        }
        let (status, base, bytes) = call_port(
            port,
            HONOKA_REQUEST_RESIZE_LOGICAL_FRAMEBUFFER,
            window,
            width,
            height,
            0,
            4,
        )?;
        if status != OS_RESPONSE_OK {
            return Err(RequestError::Status(status));
        }
        // The server commits exactly the requested dimensions, or rejects.
        let old = (self.base, self.bytes);
        let next = Self {
            base,
            bytes,
            width,
            height,
            retired: None,
        };
        paint(self, &next);
        *self = next;
        if nanami_runtime::request_mapping_release(old.0, old.1).is_err() {
            // Retain cleanup ownership, but never expose the old drawing pointer
            // after the server has committed the new surface.
            self.retired = Some(old);
        }
        Ok(true)
    }
}
