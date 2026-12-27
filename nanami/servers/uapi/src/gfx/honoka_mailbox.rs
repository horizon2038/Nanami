//! Single-producer, single-consumer mailbox. Slot numbers are one-based.
//! Initially the reader owns 1 (not visible yet), the writer 2 and the
//! exchange holds 3. Each swap releases one image and acquires another.
//! Only the reader publishes a clean slot. Only the writer sets READY.
use super::{Word, HONOKA_IMAGE_DAMAGE_BYTES, HONOKA_IMAGE_DAMAGE_LIMIT};
use core::sync::atomic::{AtomicUsize, Ordering};

pub const SLOTS: Word = 3;
pub const READER: Word = 1;
pub const WRITER: Word = 2;
const READY: Word = 4;

#[repr(C)]
pub struct Damage {
    pub count: AtomicUsize,
    pub rects: [AtomicUsize; HONOKA_IMAGE_DAMAGE_LIMIT],
}

#[repr(C)]
pub struct Exchange {
    middle: AtomicUsize,
    _padding: [Word; 7],
    // The consumer might still be reading either older image. A list
    // relative to each one avoids full damage when it skips frames.
    damage: [[Damage; SLOTS - 1]; SLOTS],
}
const _: () = assert!(core::mem::size_of::<Exchange>() <= HONOKA_IMAGE_DAMAGE_BYTES);

impl Exchange {
    pub fn init(&self) {
        self.middle.store(SLOTS, Ordering::Release);
    }

    pub fn damage(&self, new: Word, old: Word) -> Option<&Damage> {
        if !(1..=SLOTS).contains(&old) || !(1..=SLOTS).contains(&new) || new == old {
            return None;
        }
        Some(&self.damage[new - 1][old - 1 - Word::from(old > new)])
    }

    /// Return the next writable slot and whether the reader needs waking.
    pub fn publish(&self, back: Word) -> Option<(Word, bool)> {
        if !(1..=SLOTS).contains(&back) {
            return None;
        }
        let previous = self.middle.swap(back | READY, Ordering::AcqRel);
        let next = previous & !READY;
        ((1..=SLOTS).contains(&next) && next != back).then_some((next, previous & READY == 0))
    }

    /// A producer racing this load can only replace one ready image
    /// with another. Never exchange the reader's slot on an idle hint.
    pub fn acquire(&self, front: Word) -> Result<Option<Word>, ()> {
        if !(1..=SLOTS).contains(&front) {
            return Err(());
        }
        if self.middle.load(Ordering::Acquire) & READY == 0 {
            return Ok(None);
        }
        let previous = self.middle.swap(front, Ordering::AcqRel);
        let slot = previous & !READY;
        if previous & READY == 0 || !(1..=SLOTS).contains(&slot) || slot == front {
            return Err(());
        }
        Ok(Some(slot))
    }
}
