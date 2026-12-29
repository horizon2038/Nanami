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
    if packed {
        use nanami_runtime::streaming;
        const { assert!(LINUX_PAGE_SIZE == streaming::PAGE_BYTES) };
        let first = offset + top * stride;
        let target = destination + top * stride;
        if streaming::eligible(first, target, end) {
            let resolve = |i, sources: &mut [Word]| {
                pages(first / LINUX_PAGE_SIZE + i, sources.len() * LINUX_PAGE_SIZE, sources)
            };
            return unsafe { streaming::copy_pages::<16, _>(target, end / LINUX_PAGE_SIZE, resolve) };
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
