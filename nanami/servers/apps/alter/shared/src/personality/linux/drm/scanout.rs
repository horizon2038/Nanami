//! Copy validated damage into the current Honoka back buffer.
use super::{Word, LINUX_PAGE_SIZE};

/// The caller must validate source offsets and destination rectangles. Each
/// successful lookup must provide a readable page disjoint from the writable
/// destination for the duration of that copy.
#[inline]
pub(super) unsafe fn copy(
    [left, top, right, bottom]: [Word; 4],
    offset: Word,
    pitch: Word,
    destination: Word,
    stride: Word,
    mut page: impl FnMut(Word, Word) -> Result<Word, i32>,
) -> Result<(), i32> {
    // Full rows of a tightly packed image form one span. Walk the source
    // pages in order without splitting copies at each scanline boundary.
    let packed = left == 0 && right * 4 == stride && pitch == stride;
    let rows = if packed { top..top + 1 } else { top..bottom };
    let end = if packed {
        (bottom - top) * stride
    } else {
        right * 4
    };

    #[cfg(target_arch = "x86_64")]
    if packed && end >= 1024 * 1024 && end % LINUX_PAGE_SIZE == 0 {
        let first = offset + top * stride;
        let target = destination + top * stride;
        if first % LINUX_PAGE_SIZE == 0 && target % 64 == 0 {
            // This image is about to be handed to a different process.
            // Avoid allocating its cache lines on the supervisor CPU.
            let result = (0..end / LINUX_PAGE_SIZE).try_for_each(|i| {
                let source = page(first / LINUX_PAGE_SIZE + i, LINUX_PAGE_SIZE)?;
                unsafe { stream_page(source, target + i * LINUX_PAGE_SIZE) };
                Ok(())
            });
            // Order stores before cursor reads, publication and even reuse
            // after an error resolving a later page.
            unsafe { core::arch::asm!("mfence", options(nostack, preserves_flags)) };
            return result;
        }
    }

    for row in rows {
        let mut x = left * 4;
        while x < end {
            let source = offset + row * pitch + x;
            let within = source % LINUX_PAGE_SIZE;
            let bytes = (end - x).min(LINUX_PAGE_SIZE - within);
            let address = page(source / LINUX_PAGE_SIZE, bytes)?;
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (address + within) as *const u8,
                    (destination + row * stride + x) as *mut u8,
                    bytes,
                );
            }
            x += bytes;
        }
    }
    Ok(())
}

// Integer registers only. Each iteration writes one aligned 64-byte line.
// The caller fences the whole span before anything reads the result.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn stream_page(source: Word, destination: Word) {
    const { assert!(LINUX_PAGE_SIZE % 64 == 0) };
    unsafe {
        core::arch::asm!(
            "2:",
            "mov {a}, [{src}]",
            "mov {b}, [{src} + 8]",
            "mov {c}, [{src} + 16]",
            "mov {d}, [{src} + 24]",
            "movnti [{dst}], {a}",
            "movnti [{dst} + 8], {b}",
            "movnti [{dst} + 16], {c}",
            "movnti [{dst} + 24], {d}",
            "mov {a}, [{src} + 32]",
            "mov {b}, [{src} + 40]",
            "mov {c}, [{src} + 48]",
            "mov {d}, [{src} + 56]",
            "movnti [{dst} + 32], {a}",
            "movnti [{dst} + 40], {b}",
            "movnti [{dst} + 48], {c}",
            "movnti [{dst} + 56], {d}",
            "add {src}, 64",
            "add {dst}, 64",
            "cmp {dst}, {end}",
            "jb 2b",
            src = inout(reg) source => _,
            dst = inout(reg) destination => _,
            end = in(reg) destination + LINUX_PAGE_SIZE,
            a = out(reg) _, b = out(reg) _, c = out(reg) _, d = out(reg) _,
            options(nostack),
        );
    }
}
