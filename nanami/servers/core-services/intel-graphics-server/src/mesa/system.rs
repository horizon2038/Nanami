//! Runtime of the statically linked Intel driver. See native/runtime.h.
//! Never export this API to clients of the display or rendering service.
use super::alloc::alloc::{alloc, dealloc, realloc, Layout};
use core::{mem, ptr};

/// Matches native/probe.h. This is an execution result, never a
/// capability until the expected device and the whole image match.
#[derive(Debug, Default)]
#[repr(C)]
pub struct Report {
    pub phase: u32,
    pub vendor: u32,
    pub pci: u32,
    pub kind: u32,
    pub checked: u32,
    pub bad_index: u32,
    pub expected: u32,
    pub actual: u32,
}

const _: () = assert!(mem::size_of::<Report>() == 32);

impl Report {
    pub fn verified(&self, result: i32, device: u16) -> bool {
        result == 0
            && self.phase == 10
            && self.vendor == 0x8086
            && self.pci == u32::from(device)
            && self.kind == 1 // VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU
            && self.checked == 256 * 256
            && self.expected == 0
            && self.actual == 0
    }
}

#[repr(C)]
pub struct System {
    version: u32,
    bytes: u32,
    resize: unsafe extern "C" fn(*mut u8, usize, usize, usize) -> *mut u8,
    now_ns: extern "C" fn() -> u64,
    write: unsafe extern "C" fn(*const u8, usize),
    fatal: extern "C" fn(isize) -> !,
    unsupported: Option<extern "C" fn(isize)>,
}

const _: () = assert!(mem::size_of::<System>() == 48);

impl System {
    pub const fn new(
        now_ns: extern "C" fn() -> u64,
        write: unsafe extern "C" fn(*const u8, usize),
        fatal: extern "C" fn(isize) -> !,
        unsupported: Option<extern "C" fn(isize)>,
    ) -> Self {
        Self {
            version: 1,
            bytes: mem::size_of::<Self>() as u32,
            resize,
            now_ns,
            write,
            fatal,
            unsupported,
        }
    }
}

// The C allocation header preserves the original padded size and alignment.
// Invalid layouts leave live storage unchanged, as required by realloc().
unsafe extern "C" fn resize(p: *mut u8, old: usize, align: usize, new: usize) -> *mut u8 {
    let Ok(before) = Layout::from_size_align(old, align) else {
        return ptr::null_mut();
    };
    let Ok(after) = Layout::from_size_align(new, align) else {
        return ptr::null_mut();
    };
    if p.is_null() != (old == 0) {
        return ptr::null_mut();
    }
    if new == 0 {
        if !p.is_null() {
            dealloc(p, before);
        }
        ptr::null_mut()
    } else if p.is_null() {
        alloc(after)
    } else {
        realloc(p, before, new)
    }
}
