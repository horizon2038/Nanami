//! Guest MMIO mappings keep their cache attributes for their entire lifetime.
//! A VirtIO resource's cache class becomes known only in the MAP_BLOB reply.
extern crate alloc;

use alloc::collections::BTreeMap;
use nanami_runtime::{RequestError, Word};

#[derive(Default)]
pub(super) struct Window {
    pub(super) local: Word,
    pub(super) cache: Word,
}

impl Window {
    fn attribute(&self) -> Option<Word> {
        // NORMAL may itself be zero.
        (self.local != 0).then_some(self.cache)
    }
}

pub(super) struct Reservation {
    pub(super) offset: Word,
    pub(super) span: Word,
    pub(super) window: Window,
    memory: bool,
}

pub(super) enum Placement {
    Ready,
    /// No pages lent. The device has acknowledged UNMAP_BLOB.
    Vacated(Word),
}

#[derive(Default)]
struct Class {
    recent: Option<Word>,
    free: BTreeMap<(Option<Word>, Word), Window>,
}

impl Class {
    fn take(&mut self, cache: Option<Word>) -> Option<(Word, Window)> {
        let key = *self.free.range((cache, 0)..=(cache, Word::MAX)).next()?.0;
        self.free.remove(&key).map(|window| (key.1, window))
    }
}

pub(super) struct Aperture {
    first: Word,
    limit: Word,
    classes: BTreeMap<(bool, Word), Class>,
}

impl Aperture {
    pub(super) fn new(first: Word, limit: Word) -> Self {
        Self { first, limit, classes: BTreeMap::new() }
    }

    pub(super) fn allocate(&mut self, memory: bool, size: Word) -> Result<Reservation, RequestError> {
        if size == 0 {
            return Err(RequestError::InvalidArgument);
        }
        let span = size.checked_next_power_of_two().ok_or(RequestError::InvalidArgument)?;
        self.reserve(memory, span, None)
    }

    fn reserve(
        &mut self, memory: bool, span: Word, required: Option<Word>,
    ) -> Result<Reservation, RequestError> {
        let class = self.classes.entry((memory, span)).or_default();
        let free = required.or(class.recent).and_then(|cache| class.take(Some(cache)))
            .or_else(|| class.take(None))
            .or_else(|| {
                // Only a first placement can use an unconfirmed cache class.
                if required.is_some() { return None; }
                class.free.pop_first().map(|((_, offset), window)| (offset, window))
            });
        let (offset, window) = match free {
            Some(slot) => slot,
            None => {
                let offset = self.first;
                self.first = offset.checked_add(span).filter(|&end| end <= self.limit)
                    .ok_or(RequestError::Unsupported)?;
                (offset, Window::default())
            }
        };
        Ok(Reservation { offset, span, window, memory })
    }

    /// Keep the currently owned slot in the caller's ledger on every error.
    /// A conflict can cause one relocation, never a second resource create.
    pub(super) fn place(
        &mut self, slot: &mut Reservation,
        mut map: impl FnMut(&mut Reservation) -> Result<Placement, RequestError>,
    ) -> Result<(), RequestError> {
        if let Placement::Vacated(cache) = map(slot)? {
            let next = self.reserve(slot.memory, slot.span, Some(cache))?;
            self.recycle(core::mem::replace(slot, next));
            if !matches!(map(slot)?, Placement::Ready) || slot.window.attribute() != Some(cache) {
                return Err(RequestError::Protocol);
            }
        }
        let cache = slot.window.attribute().ok_or(RequestError::Protocol)?;
        self.classes.entry((slot.memory, slot.span)).or_default().recent = Some(cache);
        Ok(())
    }

    pub(super) fn recycle(&mut self, slot: Reservation) {
        let class = self.classes.entry((slot.memory, slot.span)).or_default();
        class.free.insert((slot.window.attribute(), slot.offset), slot.window);
    }
}
