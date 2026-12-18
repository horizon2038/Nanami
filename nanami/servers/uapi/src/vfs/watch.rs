//! VFS change stream. One producer and one consumer share this bounded queue.
//! Cookies are opaque to VFS; names are relative to the watched directory.
use crate::Word;
use core::sync::atomic::{AtomicUsize, Ordering};

/// Maximum registrations in the filesystem service, shared across clients.
/// Replacing an existing registration does not consume a slot.
pub const WATCH_LIMIT: usize = 4096;

pub const ATTACH: Word = 0x9125;
pub const ADD: Word = 0x9126;
pub const REMOVE: Word = 0x9127;
pub const NOTIFICATION: Word = 1 << 46;
pub const CAPACITY: usize = 64;
pub const BYTES: Word = 32 * 1024;
pub const ACCESS: u32 = 1;
pub const MODIFY: u32 = 2;
pub const ATTRIB: u32 = 4;
pub const CLOSE_WRITE: u32 = 8;
pub const CLOSE_READ: u32 = 16;
pub const OPEN: u32 = 32;
pub const MOVED_FROM: u32 = 64;
pub const MOVED_TO: u32 = 128;
pub const CREATE: u32 = 256;
pub const DELETE: u32 = 512;
pub const DELETE_SELF: u32 = 1024;
pub const MOVE_SELF: u32 = 2048;
pub const OVERFLOW: u32 = 0x4000;
pub const IGNORED: u32 = 0x8000;
pub const ONLYDIR: u32 = 1 << 24;
pub const DONT_FOLLOW: u32 = 1 << 25;
pub const EXCL_UNLINK: u32 = 1 << 26;
pub const MASK_CREATE: u32 = 1 << 28;
pub const MASK_ADD: u32 = 1 << 29;
pub const ISDIR: u32 = 1 << 30;
pub const ONESHOT: u32 = 1 << 31;
pub const EVENTS: u32 = 0xfff;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub watch: u64,
    pub mask: u32,
    pub cookie: u32,
    pub name_len: Word,
    pub name: [u8; 256],
}
impl Event {
    pub const EMPTY: Self = Self {
        watch: 0,
        mask: 0,
        cookie: 0,
        name_len: 0,
        name: [0; 256],
    };
}

#[repr(C)]
struct Header {
    head: AtomicUsize,
    tail: AtomicUsize,
    overflow: AtomicUsize,
}
const _: () =
    assert!(core::mem::size_of::<Header>() + CAPACITY * core::mem::size_of::<Event>() <= BYTES);

#[derive(Clone, Copy)]
pub struct Queue {
    base: Word,
}
impl Queue {
    /// The complete BYTES mapping must remain valid for this queue's lifetime.
    pub unsafe fn new(base: Word) -> Self {
        Self { base }
    }
    pub unsafe fn init(self) {
        core::ptr::write(
            self.base as *mut Header,
            Header {
                head: AtomicUsize::new(0),
                tail: AtomicUsize::new(0),
                overflow: AtomicUsize::new(0),
            },
        );
    }
    fn header(self) -> &'static Header {
        unsafe { &*(self.base as *const Header) }
    }
    fn entry(self, index: usize) -> *mut Event {
        (self.base + core::mem::size_of::<Header>() + index * core::mem::size_of::<Event>())
            as *mut Event
    }
    /// Only the producer may call push. Full queues report an overflow event.
    pub fn push(self, event: Event) {
        let header = self.header();
        let head = header.head.load(Ordering::Acquire) % CAPACITY;
        let tail = header.tail.load(Ordering::Relaxed) % CAPACITY;
        let next = (tail + 1) % CAPACITY;
        if next == head {
            header.overflow.store(1, Ordering::Release);
            return;
        }
        unsafe {
            self.entry(tail).write(event);
        }
        header.tail.store(next, Ordering::Release);
    }
    /// Only the consumer may call pop. Never advances before owning the data.
    pub fn pop(self) -> Option<Event> {
        let header = self.header();
        let head = header.head.load(Ordering::Relaxed) % CAPACITY;
        if head != header.tail.load(Ordering::Acquire) % CAPACITY {
            let event = unsafe { self.entry(head).read() };
            header.head.store((head + 1) % CAPACITY, Ordering::Release);
            return Some(event);
        }
        if header.overflow.swap(0, Ordering::AcqRel) != 0 {
            return Some(Event {
                mask: OVERFLOW,
                ..Event::EMPTY
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_events_and_reports_overflow_after_the_prefix() {
        let mut storage = [0usize; BYTES / core::mem::size_of::<usize>()];
        let queue = unsafe { Queue::new(storage.as_mut_ptr() as Word) };
        unsafe {
            queue.init();
        }
        let event = Event {
            watch: 1,
            mask: CREATE,
            ..Event::EMPTY
        };
        queue.push(event);
        queue.push(event);
        assert_eq!(queue.pop(), Some(event));
        assert_eq!(queue.pop(), Some(event));
        assert_eq!(queue.pop(), None);
        for watch in 1..=CAPACITY as u64 {
            queue.push(Event { watch, ..event });
        }
        for watch in 1..CAPACITY as u64 {
            assert_eq!(queue.pop().unwrap().watch, watch);
        }
        assert_eq!(queue.pop().unwrap().mask, OVERFLOW);
        assert_eq!(queue.pop(), None);
    }
}
