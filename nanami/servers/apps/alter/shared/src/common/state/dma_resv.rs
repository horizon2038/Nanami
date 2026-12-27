//! DMA-BUF execution fences. PRIME aliases describe the same RAM window
//! even when the descriptor's write permission differs. Keep independent
//! windows on a common memfd separate. Only the supervisor modifies them.
use super::{syncobj::Snapshot, virtgpu::MAX_JOBS, DmaBuf, Word};
use alloc::{collections::BTreeMap, rc::Rc};
use core::cell::RefCell;

#[derive(Clone)]
struct Reservation {
    writers: Snapshot,
    all: Snapshot,
}

impl Reservation {
    fn empty() -> Self {
        Self {
            writers: Snapshot::Ready(Default::default()),
            all: Snapshot::Ready(Default::default()),
        }
    }

    fn snapshot(&self, write: bool) -> &Snapshot {
        if write {
            &self.all
        } else {
            &self.writers
        }
    }

    fn append(previous: &Snapshot, next: &Snapshot) -> Option<Snapshot> {
        if previous.get().is_some() {
            Some(next.clone())
        } else {
            previous.merge(next)
        }
    }

    fn add(&self, write: bool, fence: &Snapshot) -> Option<Self> {
        let writers = if write {
            Self::append(&self.writers, fence)?
        } else {
            self.writers.clone()
        };
        Some(Self {
            writers,
            all: Self::append(&self.all, fence)?,
        })
    }
}

type Slot = Rc<RefCell<Reservation>>;
type Windows = BTreeMap<(Word, Word), Slot>;

pub struct Reservations(BTreeMap<Word, Windows>);

// Hold prepared changes outside the live reservations until output
// descriptors have been copied back and every handle was validated.
pub struct Update(Slot, Reservation);

impl Update {
    pub fn publish(self) {
        *self.0.borrow_mut() = self.1;
    }
}

impl Reservations {
    pub const fn new() -> Self {
        Self(BTreeMap::new())
    }

    pub fn forget(&mut self, memory: Word) {
        self.0.remove(&memory);
    }

    pub fn snapshot(&self, view: DmaBuf, write: bool) -> Snapshot {
        self.0
            .get(&view.memory)
            .and_then(|windows| windows.get(&(view.offset, view.bytes)))
            .map(|slot| slot.borrow().snapshot(write).clone())
            .unwrap_or(Snapshot::Ready(Default::default()))
    }

    pub fn prepare(&mut self, view: DmaBuf, write: bool, fence: &Snapshot) -> Option<Update> {
        let windows = self.0.entry(view.memory).or_default();
        let range = (view.offset, view.bytes);
        if windows.len() >= MAX_JOBS && !windows.contains_key(&range) {
            // An update in the current batch may hold an otherwise idle slot.
            windows
                .retain(|_, slot| Rc::strong_count(slot) > 1 || slot.borrow().all.get().is_none());
            if windows.len() >= MAX_JOBS {
                return None;
            }
        }
        let slot = windows
            .entry(range)
            .or_insert_with(|| Rc::new(RefCell::new(Reservation::empty())));
        let next = slot.borrow().add(write, fence)?;
        Some(Update(slot.clone(), next))
    }
}
