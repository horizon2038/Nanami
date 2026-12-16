//! Bounded NUL search in owned bytes or a single sampled machine word.
pub fn find_nul(bytes: &[u8]) -> Option<usize> {
    const WIDTH: usize = core::mem::size_of::<usize>();
    let mut offset = 0;
    while bytes.len() - offset >= WIDTH {
        let word = usize::from_le(unsafe {
            (bytes.as_ptr().add(offset) as *const usize).read_unaligned()
        });
        if let Some(index) = first_zero(word) { return Some(offset + index); }
        offset += WIDTH;
    }
    bytes[offset..].iter().position(|b| *b == 0).map(|index| offset + index)
}

/// Little-endian order puts the first zero in the least significant
/// flagged byte. Borrow propagation can flag later bytes but never earlier ones.
#[inline]
pub fn first_zero(word: usize) -> Option<usize> {
    const ONES: usize = usize::MAX / 255;
    const HIGHS: usize = ONES * 128;
    let candidates = word.wrapping_sub(ONES) & !word & HIGHS;
    (candidates != 0).then_some(candidates.trailing_zeros() as usize / 8)
}
