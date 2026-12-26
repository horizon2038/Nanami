use core::arch::asm;
use nanami_runtime::Word;

pub fn flush(address: Word, bytes: Word) {
    flush_lines(address, bytes);
    finish_flush();
}

pub fn flush_lines(address: Word, bytes: Word) {
    // Gen9 scanout buffers are ordinary DMA RAM. Clean WB CPU lines before
    // exposing them to display hardware, without creating WB/WC aliases.
    let end = address + bytes;
    let mut line = address & !63;
    while line < end {
        unsafe {
            asm!("clflush [{line}]", line = in(reg) line, options(nostack, preserves_flags));
        }
        line += 64;
    }
}

pub fn finish_flush() {
    unsafe {
        asm!("mfence", options(nostack, preserves_flags));
    }
}

pub fn flush_rect(address: Word, stride: Word, rect: nanami_uapi::gpu::Rect) {
    let width = rect.width * 4;
    for row in rect.y..rect.y + rect.height {
        flush_lines(address + row * stride + rect.x * 4, width);
    }
    finish_flush();
}
