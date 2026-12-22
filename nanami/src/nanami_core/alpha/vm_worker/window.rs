//! One shared control page per worker. Each live grant names one address
//! space, one supervisor and an initially empty interval inside a leaf table.
//! Frames remain charged to the worker until the primary takes the grant.
use nanami_uapi::os::{
    VM_PAGE_BACKED, VM_PAGE_EMPTY, VM_PAGE_NEW, VM_PAGE_PRIVATE, VM_PAGE_PROTECT, VM_PAGE_RELEASE,
};
use spin::Mutex;

pub const PAGES: usize = 8;
pub const PAGE: usize = 4096;

/// Keys use the memory owner, not the faulting TID. A different PCB can
/// still address the very same page tables through a different capability.
#[derive(Clone, Copy)]
pub struct Scope {
    pub cpu: usize,
    pub owner: usize,
}

impl Scope {
    pub fn independent(self, next: Self) -> bool {
        self.cpu != next.cpu && self.owner != next.owner
    }
}

#[derive(Clone, Copy, Default)]
pub struct Window {
    pub supervisor: usize,
    pub pid: usize,
    pub base: usize,
    pub count: usize,
    pub rights: [u8; PAGES],
    pub uncertain: u16,
    pub apic: usize,
    pub maps: usize,
    pub unmaps: usize,
    pub protects: usize,
}

/// Contiguous runs of slots needing the same scratch mapping operation.
/// Never bridge a still-live alias or extend past the worker frame pool.
pub fn runs(mask: u16) -> impl Iterator<Item = (usize, usize)> {
    let mut pending = mask & ((1 << PAGES) - 1);
    core::iter::from_fn(move || {
        if pending == 0 {
            return None;
        }
        let first = pending.trailing_zeros() as usize;
        let count = (pending >> first).trailing_ones() as usize;
        pending &= !(((1 << count) - 1) << first);
        Some((first, count))
    })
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
    pub fn apply<L: Leaves>(
        &mut self,
        leaves: &mut L,
        caller: usize,
        pid: usize,
        va: usize,
        op: usize,
        rights: usize,
    ) -> Result<bool, L::Error> {
        if caller == 0
            || caller != self.supervisor
            || pid != self.pid
            || va < self.base
            || va % PAGE != 0
            || self.uncertain != 0
        {
            return Ok(false);
        }
        let i = (va - self.base) / PAGE;
        if i >= self.count {
            return Ok(false);
        }
        let old = self.rights[i] as usize;
        match (op, rights) {
            (VM_PAGE_EMPTY, 0) => return Ok(old == 0),
            (VM_PAGE_PRIVATE, 0) => return Ok(old != 0),
            (VM_PAGE_NEW, 3) if old == 0 => {}
            (VM_PAGE_RELEASE, 0) if old != 0 => {}
            (VM_PAGE_PROTECT, 3) => {}
            (VM_PAGE_PROTECT | VM_PAGE_BACKED, 1 | 3) if old != 0 => {}
            _ => return Ok(false),
        }
        if old == rights {
            return Ok(true);
        }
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
        if old == 0 {
            self.maps += 1;
        } else if rights == 0 {
            self.unmaps += 1;
        } else {
            self.protects += 1;
        }
        Ok(true)
    }
}

#[repr(C, align(64))]
pub struct Shared {
    pub cpu: usize,
    window: Mutex<Window>,
}
const _: () = assert!(core::mem::size_of::<Shared>() <= PAGE);

impl Shared {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::for_cpu(0)
    }

    pub fn for_cpu(cpu: usize) -> Self {
        Self {
            cpu,
            window: Mutex::new(Window::default()),
        }
    }

    // A worker never spins behind a preempted primary. The critical section
    // covers a single leaf and contains no blocking IPC or allocation.
    pub fn try_with<R>(&self, f: impl FnOnce(&mut Window) -> R) -> Option<R> {
        self.window.try_lock().map(|mut state| f(&mut state))
    }

    // The primary moves the grant out before doing any ownership work.
    pub fn exchange(&self, next: Window) -> Window {
        core::mem::replace(&mut *self.window.lock(), next)
    }
}
