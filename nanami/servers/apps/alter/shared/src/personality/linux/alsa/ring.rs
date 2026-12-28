//! ALSA mmap data. The guest sees a bounded ring of its own RAM pages.
//! Neither the service IPC window nor the device's DMA pages are mapped.
use core::ptr;

/// Resolve appl_ptr in ALSA boundary space, not modulo the buffer length.
/// A backwards move which is not a real wrap exceeds the available space.
pub(super) fn committed(
    written: usize,
    appl: usize,
    boundary: usize,
    available: usize,
) -> Option<usize> {
    if appl >= boundary {
        return None;
    }
    let previous = written % boundary;
    let frames = if appl >= previous {
        appl - previous
    } else {
        (boundary - previous) + appl
    };
    written.checked_add(frames)?;
    (frames <= available).then_some(frames)
}

/// # Safety
/// Each returned page address must stay mapped for `page_size` bytes until
/// the copy finishes and may not alias the destination. Start and size are
/// computed from the validated stream geometry. No guest metadata is read.
pub(super) unsafe fn read<E>(
    mut pos: usize,
    size: usize,
    page_size: usize,
    mut dst: &mut [u8],
    mut page: impl FnMut(usize) -> Result<usize, E>,
) -> Result<(), E> {
    debug_assert!(pos < size && dst.len() <= size && page_size != 0);
    while !dst.is_empty() {
        let offset = pos % page_size;
        let count = dst.len().min(page_size - offset).min(size - pos);
        let src = (page(pos / page_size)? + offset) as *const u8;
        for (index, slot) in dst[..count].iter_mut().enumerate() {
            *slot = unsafe { ptr::read_volatile(src.add(index)) };
        }
        dst = &mut dst[count..];
        pos += count;
        if pos == size {
            pos = 0;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_wrap_does_not_permit_rewinds_or_overcommit() {
        assert_eq!(committed(97, 1, 96, 0), Some(0));
        assert_eq!(committed(95, 2, 96, 3), Some(3));
        assert_eq!(committed(95, 2, 96, 2), None);
        assert_eq!(committed(53, 50, 96, 8), None);
        assert_eq!(committed(95, 96, 96, 8), None);
        assert_eq!(committed(usize::MAX, 0, 16, 4), None);
        assert_eq!(committed(0, 0, 0, 0), None);
    }

    #[test]
    fn packed_samples_can_cross_page_and_non_page_aligned_ring_boundaries() {
        let pages = [
            [0u8, 1, 2, 3],
            [4, 5, 6, 7],
            [8, 9, 10, 11],
            [12, 13, 14, 255],
        ];
        for start in 0..15 {
            for len in 0..=15 {
                let mut dst = [0u8; 15];
                unsafe {
                    read(start, 15, 4, &mut dst[..len], |p| {
                        Ok::<_, ()>(pages[p].as_ptr() as usize)
                    })
                    .unwrap();
                }
                for i in 0..len {
                    assert_eq!(dst[i] as usize, (start + i) % 15);
                }
            }
        }
        let mut dst = [0u8; 3];
        let result = unsafe {
            read(7, 15, 4, &mut dst, |p| {
                if p == 2 {
                    Err(5)
                } else {
                    Ok(pages[p].as_ptr() as usize)
                }
            })
        };
        assert_eq!(result, Err(5));
    }
}
