//! Copy stable read windows once into an unexported immutable source builder.
use super::*;

pub(super) fn supported() -> Result<bool, LoadError> {
    use core::sync::atomic::{AtomicU8, Ordering};
    // Alpha's service stays fixed for this native Alter process lifetime.
    static SUPPORT: AtomicU8 = AtomicU8::new(0);
    match SUPPORT.load(Ordering::Relaxed) {
        1 => Ok(false),
        2 => Ok(true),
        _ => {
            let supported = nanami_runtime::request_memory_source_stream_supported()
                .map_err(|_| LoadError::Io)?;
            SUPPORT.store(if supported { 2 } else { 1 }, Ordering::Relaxed);
            Ok(supported)
        }
    }
}

pub(super) fn create(
    runtime: &mut Runtime, slot: usize, fd: Word, size: Word, capacity: Word,
) -> Result<ImmutableSnapshot, LoadError> {
    let mut builder = Builder::new(size, capacity, Some(slot))?;
    builder.advance(runtime, fd, size)?;
    builder.snapshot()
}

/// Own an unpublished source across bounded continuation pieces. A piece must
/// consume its complete page-aligned extent; the partial-page buffer remains
/// local and no borrowed POSIX read window survives a return to dispatch.
pub(crate) struct Builder {
    pub(super) address: Word,
    pub(super) capacity: Word,
    pub(super) size: Word,
    pub(super) copied: Word,
    pub(super) metadata: Option<ElfMetadata>,
    cache_slot: Option<usize>,
    failed: bool,
}

impl Builder {
    pub(crate) fn new(size: Word, capacity: Word, cache_slot: Option<usize>)
        -> Result<Self, LoadError>
    {
        let rounded = size.checked_add(PAGE_BYTES - 1)
            .ok_or(LoadError::InvalidArgument)? & !(PAGE_BYTES - 1);
        if size == 0 || capacity != rounded { return Err(LoadError::InvalidArgument); }
        Ok(Self { address: 0, capacity, size, copied: 0, metadata: None, cache_slot, failed: false })
    }

    pub(crate) fn owner(&self) -> Option<(Word, Word)> {
        (self.address != 0).then_some((self.address, self.capacity))
    }

    #[cfg(test)]
    pub(crate) fn copied(&self) -> Word { self.copied }

    pub(crate) fn completed(&self) -> Result<CompletedSource, LoadError> {
        let snapshot = self.snapshot()?;
        Ok(CompletedSource { address: snapshot.address, capacity: snapshot.capacity,
            size: self.size, metadata: snapshot.metadata })
    }

    pub(crate) fn advance(&mut self, runtime: &mut Runtime, fd: Word, budget: Word)
        -> Result<bool, LoadError>
    {
        if self.failed { return Err(LoadError::Io); }
        let result = self.advance_inner(runtime, fd, budget);
        if result.is_err() { self.failed = true; }
        result
    }

    fn advance_inner(&mut self, runtime: &mut Runtime, fd: Word, budget: Word)
        -> Result<bool, LoadError>
    {
        if self.copied == self.size { return Ok(true); }
        let bytes = (self.size - self.copied).min(budget);
        let end = self.copied + bytes;
        if bytes == 0 || (end != self.size && bytes & (PAGE_BYTES - 1) != 0)
            || runtime.posix_image_read_buffer_size() == 0
        { return Err(LoadError::InvalidArgument); }
        let mut tail = [core::mem::MaybeUninit::<u8>::uninit(); PAGE_BYTES];
        let mut buffered = 0;
        let mut offset = self.copied;
        while offset < end {
            let chunk = (end - offset).min(runtime.posix_image_read_buffer_size());
            let (read, source) = runtime.pread_posix(fd, 0, chunk, offset)
                .map_err(|_| LoadError::Io)?;
            if read == 0 || read > chunk || source == 0 || source.checked_add(read).is_none() {
                return Err(LoadError::Io);
            }
            if offset == 0 {
                let prefix = unsafe { core::slice::from_raw_parts(source as *const u8, read) };
                self.metadata = crate::elf::parse_elf64_image_prefix(prefix, self.size).ok();
            }
            let last = offset + read == self.size;
            let mut consumed = 0;
            if buffered != 0 {
                let count = read.min(PAGE_BYTES - buffered);
                unsafe {
                    core::ptr::copy_nonoverlapping(source as *const u8,
                        tail.as_mut_ptr().cast::<u8>().add(buffered), count);
                }
                buffered += count;
                consumed += count;
                if buffered == PAGE_BYTES || (last && consumed == read) {
                    self.publish(runtime, tail.as_ptr() as Word, buffered)?;
                    buffered = 0;
                }
            }
            if buffered == 0 && consumed < read {
                let bytes = if last { read - consumed }
                    else { (read - consumed) & !(PAGE_BYTES - 1) };
                if bytes != 0 {
                    self.publish(runtime, source + consumed, bytes)?;
                    consumed += bytes;
                }
            }
            if consumed < read {
                let bytes = read - consumed;
                unsafe {
                    core::ptr::copy_nonoverlapping((source + consumed) as *const u8,
                        tail.as_mut_ptr().cast::<u8>().add(buffered), bytes);
                }
                buffered += bytes;
            }
            offset += read;
            debug_assert_eq!(self.copied + buffered, offset);
        }
        if self.copied != end || buffered != 0 || self.address == 0 { return Err(LoadError::Io); }
        Ok(self.copied == self.size)
    }

    pub(super) fn snapshot(&self) -> Result<ImmutableSnapshot, LoadError> {
        if self.failed || self.address == 0 || self.copied != self.size { return Err(LoadError::Io); }
        Ok(ImmutableSnapshot { address: self.address, capacity: self.capacity,
            copied: self.copied, readonly: true, source_only: true,
            metadata: self.metadata, version_verified: false })
    }

    fn publish(&mut self, runtime: &mut Runtime, source: Word, bytes: Word)
        -> Result<(), LoadError>
    {
        if self.address == 0 {
            self.address = nanami_runtime::request_memory_source_begin(self.size, source, bytes)
                .map_err(|_| LoadError::Io)?;
            if self.address == 0 { return Err(LoadError::Io); }
            #[cfg(target_os = "none")]
            if option_env!("NANAMI_MAPPING_CACHE_DIAG") == Some("1")
                || option_env!("NANAMI_MAPPING_CACHE_DIAG") == Some("all") {
                nanami_runtime::println!("[loader.source] begin size={} va={:#x}", self.size, self.address);
            }
            if let Some(slot) = self.cache_slot {
                // Synchronous fills retain their existing early failure owner.
                // Standalone continuation builders remain owned by their job.
                runtime.image_cache.insert(slot, 0, self.address, 0, self.capacity, None);
                runtime.image_cache.mark_source_only(slot);
            }
        } else {
            nanami_runtime::request_memory_source_append(self.address, self.copied, source, bytes)
                .map_err(|_| LoadError::Io)?;
        }
        self.copied += bytes;
        Ok(())
    }
}
