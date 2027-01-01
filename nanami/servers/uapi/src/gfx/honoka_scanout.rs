//! Single writer and one display reader. Unlike a three-slot mailbox the
//! reader can retain *both* a latched and a queued image until vblank.
//! Only indices, damage and publication order cross the shared mapping.
use super::{mailbox::Damage, Word, HONOKA_IMAGE_DAMAGE_BYTES};
use core::sync::atomic::{AtomicUsize, Ordering};

pub const SLOTS: Word = 4;
pub const READER: Word = 0;
pub const SPARE: Word = 1;
pub const WRITER: Word = 2;
const READY: Word = 4;

#[repr(C)]
pub struct Frame {
    pub sequence: AtomicUsize,
    cursor: AtomicUsize,
    /// Relative to the immediately preceding publication. A reader that
    /// skipped that publication must repaint the entire window.
    pub damage: Damage,
}

impl Frame {
    const READ: Word = 0;
    const AVAILABLE: Word = 1;
    const OVERLAID: Word = 2;

    /// Offer only complete repaints. A subsequent partial update that
    /// needs this slot as a repair source can withdraw the offer first.
    pub fn offer_cursor(&self, allow: bool) {
        self.cursor.store(
            if allow { Self::AVAILABLE } else { Self::READ },
            Ordering::Relaxed,
        );
    }

    pub fn try_overlay(&self) -> bool {
        self.cursor
            .compare_exchange(
                Self::AVAILABLE,
                Self::OVERLAID,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    /// False requires a synchronous, clean snapshot. Do not spin waiting
    /// for the compositor, which may still be drawing the pointer.
    pub fn protect_for_read(&self) -> bool {
        matches!(
            self.cursor.compare_exchange(
                Self::AVAILABLE,
                Self::READ,
                Ordering::AcqRel,
                Ordering::Acquire,
            ),
            Ok(_) | Err(Self::READ)
        )
    }

    pub fn overlaid(&self) -> bool {
        self.cursor.load(Ordering::Acquire) == Self::OVERLAID
    }
}

#[repr(C)]
pub struct Exchange {
    middle: AtomicUsize,
    _padding: [Word; 7],
    pub frames: [Frame; SLOTS],
}
const _: () = assert!(core::mem::size_of::<Exchange>() <= HONOKA_IMAGE_DAMAGE_BYTES);

impl Exchange {
    pub fn init(&self) {
        self.middle.store(SLOTS - 1, Ordering::Release);
    }

    pub fn publish(&self, back: Word) -> Option<(Word, bool)> {
        if back >= SLOTS {
            return None;
        }
        let previous = self.middle.swap(back | READY, Ordering::AcqRel);
        let next = previous & !READY;
        (next < SLOTS && next != back).then_some((next, previous & READY == 0))
    }

    /// Give the writer exactly one unpinned image. A concurrent publish
    /// between the load and swap can only replace a ready frame with a
    /// newer ready frame. Reject invalid indices before indexing a plane.
    pub fn acquire(&self, release: Word, keep: Word) -> Result<Option<Word>, ()> {
        if release >= SLOTS || keep >= SLOTS || release == keep {
            return Err(());
        }
        if self.middle.load(Ordering::Acquire) & READY == 0 {
            return Ok(None);
        }
        let previous = self.middle.swap(release, Ordering::AcqRel);
        let next = previous & !READY;
        if previous & READY == 0 || next >= SLOTS || next == release || next == keep {
            return Err(());
        }
        Ok(Some(next))
    }
}
