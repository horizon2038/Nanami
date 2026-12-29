//! Non-temporal writes for large, packed framebuffer updates on x86-64.
//! Use only for a complete span about to pass to another CPU or device.

pub const PAGE_BYTES: usize = 4096;

pub fn eligible(source: usize, destination: usize, bytes: usize) -> bool {
    bytes >= 1024 * 1024 && bytes % PAGE_BYTES == 0
        && source % PAGE_BYTES == 0 && destination % 64 == 0
}

/// Copy a contiguous packed frame using eight source pages at a time.
///
/// # Safety
/// Both spans must be valid for `bytes` and disjoint. The source must
/// be readable, the destination writable, and `eligible` must hold.
#[inline]
pub unsafe fn copy_contiguous(source: usize, destination: usize, bytes: usize) {
    debug_assert!(eligible(source, destination, bytes));
    let resolve = |first: usize, pages: &mut [usize]| {
        for (i, address) in pages.iter_mut().enumerate() {
            *address = source + (first + i) * PAGE_BYTES;
        }
        Ok::<_, core::convert::Infallible>(())
    };
    let Ok(()) = unsafe { copy_pages::<8, _>(destination, bytes / PAGE_BYTES, resolve) };
}

/// Copy groups of source pages to one contiguous buffer. The final group
/// may be short. An error leaves earlier groups written and fenced.
///
/// # Safety
/// The destination must be 64-byte aligned and writable for `count` pages.
/// Each successful lookup must supply a readable address for each page in
/// order, valid until the next lookup and disjoint from the destination.
/// The callback must not access the destination, including via aliases.
#[inline]
pub unsafe fn copy_pages<const GROUP: usize, E>(
    destination: usize,
    count: usize,
    mut resolve: impl FnMut(usize, &mut [usize]) -> Result<(), E>,
) -> Result<(), E> {
    const { assert!(GROUP > 0 && GROUP <= 16) };
    let mut addresses = [0; GROUP];
    let result = (0..count).step_by(GROUP).try_for_each(|i| {
        let sources = &mut addresses[..GROUP.min(count - i)];
        resolve(i, sources)?;
        unsafe { stream(sources, destination + i * PAGE_BYTES) };
        Ok(())
    });
    // Order stores before cursor reads, publication and even reuse
    // after an error resolving a later page.
    unsafe { core::arch::asm!("mfence", options(nostack, preserves_flags)) };
    result
}

// A full image can span thousands of unrelated physical pages. Start a
// handful of reads together and rotate through them in pairs of cache
// lines so a cold page does not hold up the entire stream.
#[inline(always)]
unsafe fn stream(sources: &[usize], destination: usize) {
    const { assert!(PAGE_BYTES % 128 == 0 && PAGE_BYTES >= 256) };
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
    for offset in (0..PAGE_BYTES).step_by(128) {
        for (i, &source) in sources.iter().enumerate() {
            unsafe { stream_pair(source + offset, destination + i * PAGE_BYTES + offset) };
        }
    }
}

// Integer registers only. Each iteration writes one aligned 64-byte line.
// The caller fences the whole span before anything reads the result.
#[inline(always)]
unsafe fn stream_pair(source: usize, destination: usize) {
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
