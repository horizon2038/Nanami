//! Optional userland boot console. No allocation, firmware call or Kernel trace.
#[path = "boot_display/bootstrap.rs"]
pub mod bootstrap;
#[path = "boot_display/console.rs"]
mod console;

use core::{
    cell::UnsafeCell,
    fmt,
    sync::atomic::{AtomicBool, Ordering},
};
use nanami_uapi::alpha::FramebufferInformation;

pub const ADDRESS: usize = 0x7c00_0000;
pub const PAGE_BITS: usize = 12;
pub const PAGE_SIZE: usize = 1 << PAGE_BITS;
pub const HEIGHT: usize = 240;
const FRAME_RADIX: usize = 10;
pub const MAX_PAGES: usize = 1 << FRAME_RADIX;

pub fn enabled() -> bool {
    option_env!("NANAMI_BOOT_TRACE") == Some("1")
}

struct Display {
    busy: AtomicBool,
    console: UnsafeCell<Option<console::Console>>,
}

// Only the boot thread uses the mapping. The guard also drops recursive logs.
unsafe impl Sync for Display {}
static DISPLAY: Display = Display {
    busy: AtomicBool::new(false),
    console: UnsafeCell::new(None),
};

fn with_console(action: impl FnOnce(&mut Option<console::Console>)) {
    if !enabled() || DISPLAY.busy.swap(true, Ordering::Acquire) {
        return;
    }
    action(unsafe { &mut *DISPLAY.console.get() });
    DISPLAY.busy.store(false, Ordering::Release);
}

/// Called only after all pages have been mapped with uncached attributes.
pub fn attach(framebuffer: FramebufferInformation) {
    with_console(|target| {
        *target = console::Console::new(framebuffer, ADDRESS);
    });
    write(format_args!(
        "Nanami userland boot trace (latest rows wrap)"
    ));
}

pub fn write(arguments: fmt::Arguments<'_>) {
    with_console(|target| {
        if let Some(console) = target {
            console.line(arguments);
        }
    });
}

/// Disable writes before any mapping is removed or a display driver takes over.
pub fn detach() -> bool {
    let mut active = false;
    with_console(|target| active = target.take().is_some());
    active
}

pub fn fail(context: &str, error: nun::CapabilityError) -> ! {
    write(format_args!("FAILED: {context}: {error:?}"));
    panic!("{context}: {error:?}");
}

pub fn pages(framebuffer: FramebufferInformation) -> Option<usize> {
    console::layout(framebuffer)?;
    let offset = framebuffer.address & (PAGE_SIZE - 1);
    let bytes = stride_bytes(framebuffer)?.checked_mul(HEIGHT)?;
    let pages = offset.checked_add(bytes)?.checked_add(PAGE_SIZE - 1)? / PAGE_SIZE;
    (pages <= MAX_PAGES).then_some(pages)
}

pub fn stride_bytes(framebuffer: FramebufferInformation) -> Option<usize> {
    let row = framebuffer.width.checked_mul(4)?;
    if framebuffer.stride >= row {
        Some(framebuffer.stride)
    } else {
        framebuffer.stride.checked_mul(4)
    }
}
