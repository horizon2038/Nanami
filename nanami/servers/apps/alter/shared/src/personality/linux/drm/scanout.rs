//! Copy validated damage into the current Honoka back buffer.
use super::{Word, LINUX_PAGE_SIZE};

/// The caller must validate source offsets and destination rectangles.
/// Each lookup fills the slice in source page order. All returned pages
/// must stay readable and disjoint from the destination until the next
/// lookup. The byte count describes the total damage in this lookup.
#[inline]
pub(super) unsafe fn copy(
    [left, top, right, bottom]: [Word; 4],
    offset: Word,
    pitch: Word,
    destination: Word,
    stride: Word,
    mut pages: impl FnMut(Word, Word, &mut [Word]) -> Result<(), i32>,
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
            let count = end / LINUX_PAGE_SIZE;
            let mut addresses = [0; GROUP];
            let result = (0..count).step_by(GROUP).try_for_each(|i| {
                let n = GROUP.min(count - i);
                let sources = &mut addresses[..n];
                pages(first / LINUX_PAGE_SIZE + i, n * LINUX_PAGE_SIZE, sources)?;
                unsafe { stream(sources, target + i * LINUX_PAGE_SIZE) };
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
            let mut address = 0;
            pages(source / LINUX_PAGE_SIZE, bytes, core::slice::from_mut(&mut address))?;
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

// A full image can span thousands of unrelated physical pages. Start a
// handful of reads together and rotate through them in pairs of cache
// lines so a cold page does not hold up the entire stream.
#[cfg(target_arch = "x86_64")]
const GROUP: usize = 16;

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn stream(sources: &[Word], destination: Word) {
    const { assert!(GROUP < Word::BITS as usize && LINUX_PAGE_SIZE % 128 == 0 && LINUX_PAGE_SIZE >= 256) };
    for &source in sources {
        unsafe {
            core::arch::asm!(
                "prefetcht0 [{src}]",
                "prefetcht0 [{src} + 64]",
                "prefetcht0 [{src} + 128]",
                "prefetcht0 [{src} + 192]",
                src = in(reg) source, options(nostack, readonly, preserves_flags),
            );
        }
    }
    for offset in (0..LINUX_PAGE_SIZE).step_by(128) {
        for (i, &source) in sources.iter().enumerate() {
            unsafe { stream_pair(source + offset, destination + i * LINUX_PAGE_SIZE + offset) };
        }
    }
}

// Integer registers only. Each iteration writes one aligned 64-byte line.
// The caller fences the whole span before anything reads the result.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn stream_pair(source: Word, destination: Word) {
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
            end = in(reg) destination + 128,
            a = out(reg) _, b = out(reg) _, c = out(reg) _, d = out(reg) _,
            options(nostack),
        );
    }
}
