//! One shared control page per worker. Each live grant names one address
//! space, one supervisor and an initially empty interval inside a leaf table.
//! Frames remain charged to the worker until the primary takes the grant.
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};
use nanami_uapi::os::{VM_PAGE_BACKED, VM_PAGE_NEW, VM_PAGE_PROTECT, VM_PAGE_RELEASE};

pub const PAGES: usize = 8;
pub const PAGE: usize = 4096;

#[derive(Clone, Copy, Default)]
pub struct Window {
    pub supervisor: usize,
    pub pid: usize,
    pub base: usize,
    pub count: usize,
    pub rights: [u8; PAGES],
    pub uncertain: u16,
    pub maps: usize,
    pub unmaps: usize,
    pub protects: usize,
}

pub trait Leaves {
    type Error;
    fn zero(&mut self, index: usize);
    fn map(&mut self, index: usize, va: usize, rights: usize) -> Result<(), Self::Error>;
    fn unmap(&mut self, index: usize, va: usize) -> Result<(), Self::Error>;
}

impl Window {
    pub fn capacity(va: usize) -> usize {
        if !(0x1_0000_0000..(1usize << 47)).contains(&va) || va % PAGE != 0 {
            return 0;
        }
        PAGES.min(512 - (va / PAGE) % 512)
    }

    /// False always means no effect. Exceptions from an invocation can
    /// include an unacknowledged shootdown. Never reuse that frame locally.
    pub fn apply<L: Leaves>(&mut self, leaves: &mut L, caller: usize, pid: usize, va: usize,
        op: usize, rights: usize) -> Result<bool, L::Error>
    {
        if caller == 0 || caller != self.supervisor || pid != self.pid || va < self.base
            || va % PAGE != 0 || self.uncertain != 0
        {
            return Ok(false);
        }
        let i = (va - self.base) / PAGE;
        if i >= self.count { return Ok(false); }
        let old = self.rights[i] as usize;
        match (op, rights) {
            (VM_PAGE_NEW, 3) if old == 0 => {}
            (VM_PAGE_RELEASE, 0) if old != 0 => {}
            (VM_PAGE_PROTECT, 3) => {}
            (VM_PAGE_PROTECT | VM_PAGE_BACKED, 1 | 3) if old != 0 => {}
            _ => return Ok(false),
        }
        if old == rights { return Ok(true); }
        self.uncertain |= 1 << i;
        if old != 0 {
            leaves.unmap(i, va)?;
        } else {
            leaves.zero(i);
        }
        if rights != 0 {
            leaves.map(i, va, rights)?;
        }
        self.uncertain &= !(1 << i);
        self.rights[i] = rights as u8;
        if old == 0 { self.maps += 1; }
        else if rights == 0 { self.unmaps += 1; }
        else { self.protects += 1; }
        Ok(true)
    }
}

#[repr(C, align(64))]
pub struct Shared {
    locked: AtomicBool,
    window: UnsafeCell<Window>,
}
const _: () = assert!(core::mem::size_of::<Shared>() <= PAGE);

// Shared is mapped only by two trusted Alpha PCBs on distinct cores. The
// critical section never waits for an IPC peer. A worker never spins behind
// a preempted primary, and the primary takes only a copy under this lock.
unsafe impl Sync for Shared {}

impl Shared {
    pub fn new() -> Self {
        Self { locked: AtomicBool::new(false), window: UnsafeCell::new(Window::default()) }
    }

    pub fn try_with<R>(&self, f: impl FnOnce(&mut Window) -> R) -> Option<R> {
        self.locked.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).ok()?;
        struct Unlock<'a>(&'a AtomicBool);
        impl Drop for Unlock<'_> {
            fn drop(&mut self) { self.0.store(false, Ordering::Release); }
        }
        let _unlock = Unlock(&self.locked);
        Some(f(unsafe { &mut *self.window.get() }))
    }

    pub fn exchange(&self, next: Window) -> Window {
        loop {
            if let Some(prev) = self.try_with(|w| core::mem::replace(w, next)) { return prev; }
            core::hint::spin_loop();
        }
    }
}
