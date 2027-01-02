//! One publication per VFS event that modifies metadata. Only VFS writes
//! these words. A client cannot affect another client or the revision counter.
use core::sync::atomic::{AtomicUsize, Ordering::Release};

pub(super) struct Publisher<const N: usize> {
    revision: usize,
    published: bool,
    slots: [usize; N],
}

impl<const N: usize> Publisher<N> {
    pub(super) const fn new() -> Self {
        Self { revision: 1, published: false, slots: [0; N] }
    }

    /// Install the local address of the trailer or zero for an ordinary
    /// attachment. Returns whether the old mapping included a trailer.
    ///
    /// # Safety
    /// A nonzero address is an aligned, writable VFS mapping that stays
    /// live through its replacement, including the final zero store.
    pub(super) unsafe fn replace(&mut self, index: usize, address: usize) -> bool {
        let previous = core::mem::replace(&mut self.slots[index], address);
        if previous != 0 {
            unsafe { Self::publish(previous, 0); }
        }
        if address != 0 {
            unsafe { Self::publish(address, self.revision); }
        }
        previous != 0
    }

    /// The dispatcher does not interleave events. No lookup can acquire
    /// a value for this new revision until the current event has ended.
    pub(super) fn begin_event(&mut self) {
        self.published = false;
    }

    pub(super) fn changing(&mut self) {
        if self.published { return; }
        self.published = true;
        // Never issue a revision twice. Exhaustion disables caching.
        if self.revision == 0 { return; }
        self.revision = self.revision.checked_add(1).unwrap_or(0);
        for &address in &self.slots {
            if address != 0 {
                // SAFETY: replace retires a slot before the mapping is freed.
                unsafe { Self::publish(address, self.revision); }
            }
        }
    }

    unsafe fn publish(address: usize, value: usize) {
        unsafe { AtomicUsize::from_ptr(address as *mut usize) }.store(value, Release);
    }
}
