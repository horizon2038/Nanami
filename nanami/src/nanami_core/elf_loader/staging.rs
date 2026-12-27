//! Sparse, request-local ELF staging. Unloaded bytes must never be consumed.
use super::{CapabilityError, ElfImage, ElfReader};
extern crate alloc;
use self::alloc::vec::Vec;

pub struct StagedImage<'a, F> {
    buffer: &'a mut [u8],
    loaded: [u64; 64],
    extra_loaded: Vec<u64>,
    page_size: usize,
    copy: F,
}

impl<'a, F> StagedImage<'a, F>
where F: FnMut(usize, &mut [u8]) -> Result<(), CapabilityError> {
    pub fn new(buffer: &'a mut [u8], page_size: usize, copy: F) -> Result<Self, CapabilityError> {
        if page_size == 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        let extra = buffer.len().div_ceil(page_size).div_ceil(64).saturating_sub(64);
        let mut extra_loaded = Vec::new();
        extra_loaded.try_reserve_exact(extra).map_err(|_| CapabilityError::InvalidArgument)?;
        extra_loaded.resize(extra, 0);
        Ok(Self { buffer, loaded: [0; 64], extra_loaded, page_size, copy })
    }

    /// Populate every byte used by the ordinary ordered LOAD overlay. Complete
    /// readonly pages will be installed from the immutable source, not buffer.
    pub fn stage_private_pages(&mut self, elf: &ElfImage) -> Result<(), CapabilityError> {
        for segment in &elf.segments[..elf.segment_count] {
            let mut page = segment.virtual_address / self.page_size * self.page_size;
            let end = segment.virtual_address.checked_add(segment.file_size)
                .ok_or(CapabilityError::InvalidArgument)?;
            while page < end {
                let page_end = page.checked_add(self.page_size)
                    .ok_or(CapabilityError::InvalidArgument)?;
                if elf.snapshot_page(page, self.page_size).is_none() {
                    let first = page.max(segment.virtual_address);
                    let last = page_end.min(end);
                    let offset = segment.offset.checked_add(first - segment.virtual_address)
                        .ok_or(CapabilityError::InvalidArgument)?;
                    self.read(offset, last - first)?;
                }
                page = page_end;
            }
        }
        Ok(())
    }

    pub fn finish(self) -> &'a [u8] { self.buffer }
}

impl<F> ElfReader for StagedImage<'_, F>
where F: FnMut(usize, &mut [u8]) -> Result<(), CapabilityError> {
    fn len(&self) -> usize { self.buffer.len() }

    fn read(&mut self, offset: usize, length: usize) -> Result<&[u8], CapabilityError> {
        self.read_cached(offset, length, 0)
    }
}

impl<F> StagedImage<'_, F>
where F: FnMut(usize, &mut [u8]) -> Result<(), CapabilityError> {
    // Each cached page must have one fixed source offset for the entire
    // image. Window's low and high ranges never share a page.
    fn read_cached(&mut self, offset: usize, length: usize, bias: usize)
        -> Result<&[u8], CapabilityError>
    {
        let end = offset.checked_add(length).ok_or(CapabilityError::InvalidArgument)?;
        if end > self.buffer.len() { return Err(CapabilityError::InvalidArgument); }
        if length != 0 {
            let first = offset / self.page_size;
            let last = (end - 1) / self.page_size;
            for page in first..=last {
                let mask = 1u64 << (page % 64);
                let word = page / 64;
                let loaded = if word < self.loaded.len() {
                    self.loaded[word]
                } else {
                    self.extra_loaded[word - self.loaded.len()]
                };
                if loaded & mask != 0 { continue; }
                let start = page * self.page_size;
                let limit = (start + self.page_size).min(self.buffer.len());
                let source = start.checked_add(bias).ok_or(CapabilityError::InvalidArgument)?;
                (self.copy)(source, &mut self.buffer[start..limit])?;
                // Publish only a successful complete page. A failed request
                // cannot leak stale bytes from this or the preceding image.
                if word < self.loaded.len() {
                    self.loaded[word] |= mask;
                } else {
                    self.extra_loaded[word - self.loaded.len()] |= mask;
                }
            }
        }
        Ok(&self.buffer[offset..end])
    }
}

/// A parser view of a validated, immutable source. Only ELF metadata passes
/// through this window. LOAD contents remain owned by the supervisor.
/// ELF usually places dynamic tables near the start and the full symbol
/// and string tables near the end. Cache both ends lazily in the existing
/// scratch. Reads between or across the ranges use a sliding window.
pub struct Window<'a, F> {
    storage: &'a mut [u8],
    bytes: usize,
    start: usize,
    valid: usize,
    cached: StagedImage<'a, F>,
    low_end: usize,
    gap: usize,
}

impl<'a, F> Window<'a, F>
where F: FnMut(usize, &mut [u8]) -> Result<(), CapabilityError> {
    pub fn new(storage: &'a mut [u8], bytes: usize, scratch: &'a mut [u8], copy: F)
        -> Result<Self, CapabilityError>
    {
        let page = storage.len();
        if page == 0 { return Err(CapabilityError::InvalidArgument); }
        let limit = scratch.len().min(bytes);
        let (low_end, gap, capacity) = if limit < bytes && limit / page >= 2 {
            // Align both ends of the uncached gap to source page boundaries.
            // The page containing the last file byte can be partial.
            let gap = (bytes - limit).checked_next_multiple_of(page)
                .ok_or(CapabilityError::InvalidArgument)?;
            let low_end = (limit / page / 2) * page;
            (low_end, gap, bytes - gap)
        } else {
            (limit, 0, limit)
        };
        let cached = StagedImage::new(&mut scratch[..capacity], page, copy)?;
        Ok(Self { storage, bytes, start: 0, valid: 0, cached, low_end, gap })
    }
}

impl<F> ElfReader for Window<'_, F>
where F: FnMut(usize, &mut [u8]) -> Result<(), CapabilityError> {
    fn len(&self) -> usize { self.bytes }

    fn read(&mut self, offset: usize, length: usize) -> Result<&[u8], CapabilityError> {
        let end = offset.checked_add(length).filter(|&end| end <= self.bytes)
            .ok_or(CapabilityError::InvalidArgument)?;
        if length > self.storage.len() { return Err(CapabilityError::InvalidArgument); }
        if length == 0 { return Ok(&[]); }
        if end <= self.low_end {
            return self.cached.read(offset, length);
        }
        if self.gap != 0 && offset >= self.low_end + self.gap {
            return self.cached.read_cached(offset - self.gap, length, self.gap);
        }
        if offset < self.start || end > self.start + self.valid {
            self.valid = 0;
            let count = (self.bytes - offset).min(self.storage.len());
            (self.cached.copy)(offset, &mut self.storage[..count])?;
            self.start = offset;
            self.valid = count;
        }
        Ok(&self.storage[offset - self.start..end - self.start])
    }
}
