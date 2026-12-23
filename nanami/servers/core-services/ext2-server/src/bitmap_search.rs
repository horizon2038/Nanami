//! Retain first-fit order across large, mostly occupied block groups.
use super::*;

pub(super) fn alloc_block_bit(
    runtime: &mut Ext2Runtime,
    bitmap: usize,
    limit: usize,
) -> Result<Option<usize>, RequestError> {
    block_io::validate_run(runtime, bitmap, 1)?;
    if limit > runtime.block_size.saturating_mul(8) {
        return Err(RequestError::InvalidArgument);
    }
    let start = runtime.block_cache.allocated_prefix(bitmap);
    if start >= limit && limit != 0 {
        return Ok(None);
    }

    // A successful first-fit claim proves all earlier bits are set. The
    // single ext2 owner cannot service another mutation between the scan,
    // the cached bitmap write and the new summary. A failure proves nothing.
    let bit = bitmap_alloc::alloc_bitmap_bit(runtime, bitmap, start, limit)?;
    runtime.block_cache.record_allocated_prefix(bitmap, bit.map_or(limit, |i| i + 1));
    Ok(bit)
}
