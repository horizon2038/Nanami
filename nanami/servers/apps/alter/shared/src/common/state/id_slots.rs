//! Exact-ID lookup for compact tables that append and swap-remove entries.
//! A long-lived description can share its low bits with many generations of
//! short-lived ones. Only entries with the same low bits need an ID check.
use alloc::vec::Vec;

pub(super) trait Entry {
    fn id(&self) -> usize;
    fn next(&self) -> u16;
    fn set_next(&mut self, link: u16);
}

// A link is a zero-based slot. u16::MAX always lies outside the slice.
// Only the owner changes IDs and order, including during socket collection.
pub(super) struct IdSlots<const N: usize>([u16; N]);

impl<const N: usize> IdSlots<N> {
    pub(super) const fn new() -> Self {
        assert!(N <= u16::MAX as usize);
        Self([u16::MAX; N])
    }

    #[inline]
    pub(super) fn find(&self, entries: &[impl Entry], id: usize) -> Option<usize> {
        self.find_entry(entries, id).map(|(index, _)| index)
    }

    #[inline]
    pub(super) fn find_entry<'a, T: Entry>(
        &self, entries: &'a [T], id: usize,
    ) -> Option<(usize, &'a T)> {
        if N == 0 {
            return entries.iter().enumerate().find(|(_, entry)| entry.id() == id);
        }
        let index = usize::from(self.0[id % N]);
        let entry = entries.get(index)?;
        if entry.id() == id {
            return Some((index, entry));
        }
        Self::find_older(entries, id, entry.next())
    }

    #[cold]
    fn find_older<T: Entry>(entries: &[T], id: usize, mut link: u16) -> Option<(usize, &T)> {
        while let Some(entry) = entries.get(usize::from(link)) {
            if entry.id() == id {
                return Some((usize::from(link), entry));
            }
            link = entry.next();
        }
        None
    }

    pub(super) fn register_last(&mut self, entries: &mut [impl Entry]) {
        if N != 0 {
            debug_assert!(entries.len() <= N);
            let index = entries.len() - 1;
            let entry = &mut entries[index];
            let head = &mut self.0[entry.id() % N];
            entry.set_next(*head);
            *head = index as u16;
        }
    }

    // Redirect the unique incoming link to a live entry.
    fn relink(&mut self, entries: &mut [impl Entry], index: usize, to: u16) {
        let from = index as u16;
        let head = &mut self.0[entries[index].id() % N];
        if *head == from {
            *head = to;
            return;
        }
        let mut link = *head;
        loop {
            let prev = &mut entries[usize::from(link)];
            if prev.next() == from {
                prev.set_next(to);
                return;
            }
            link = prev.next();
        }
    }

    pub(super) fn swap_remove<T: Entry>(&mut self, entries: &mut Vec<T>, index: usize) -> T {
        if N != 0 {
            // Unlink first. The moved tail can precede or follow the
            // removed member in the same chain.
            let next = entries[index].next();
            self.relink(entries, index, next);
            let last = entries.len() - 1;
            if index != last {
                self.relink(entries, last, index as u16);
            }
        }
        entries.swap_remove(index)
    }
}
