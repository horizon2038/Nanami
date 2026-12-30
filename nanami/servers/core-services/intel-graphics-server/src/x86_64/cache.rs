use core::arch::asm;
use core::sync::atomic::{AtomicBool, Ordering};
use nanami_runtime::Word;

static OPTIMIZED: AtomicBool = AtomicBool::new(false);

/// Select the writeback instruction once, before publishing DMA pages.
/// Broadwell can use the same service without CLFLUSHOPT.
pub fn initialize() {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    let supported = __cpuid(0).eax >= 7 && __cpuid_count(7, 0).ebx & (1 << 23) != 0;
    OPTIMIZED.store(supported, Ordering::Relaxed);
}

pub fn flush(address: Word, bytes: Word) {
    flush_lines(address, bytes);
    finish_flush();
}

pub fn flush_lines(address: Word, bytes: Word) {
    // Gen9 scanout buffers are ordinary DMA RAM. Clean WB CPU lines before
    // exposing them to display hardware, without creating WB/WC aliases.
    let end = address + bytes;
    let mut line = address & !63;
    if OPTIMIZED.load(Ordering::Relaxed) {
        // Each instruction is ordered after prior writes to its line.
        // Different lines can complete in parallel. The caller issues
        // finish_flush() before CPU access or device ownership changes.
        while line < end {
            unsafe {
                asm!("clflushopt [{line}]", line = in(reg) line, options(nostack, preserves_flags));
            }
            line += 64;
        }
    } else {
        while line < end {
            unsafe {
                asm!("clflush [{line}]", line = in(reg) line, options(nostack, preserves_flags));
            }
            line += 64;
        }
    }
}

pub fn finish_flush() {
    unsafe {
        asm!("mfence", options(nostack, preserves_flags));
    }
}

pub fn flush_rect(address: Word, stride: Word, rect: nanami_uapi::gpu::Rect) {
    flush_rect_lines(address, stride, rect);
    finish_flush();
}

/// Complete the batch with finish_flush() before accessing any of its
/// lines again or making the buffer visible to a display engine.
pub fn flush_rect_lines(address: Word, stride: Word, rect: nanami_uapi::gpu::Rect) {
    let width = rect.width * 4;
    for row in rect.y..rect.y + rect.height {
        flush_lines(address + row * stride + rect.x * 4, width);
    }
}
