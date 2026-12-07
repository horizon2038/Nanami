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
    runtime: &mut Runtime,
    slot: usize,
    fd: Word,
    size: Word,
    capacity: Word,
) -> Result<ImmutableSnapshot, LoadError> {
    let rounded = size
        .checked_add(PAGE_BYTES - 1)
        .ok_or(LoadError::InvalidArgument)?
        & !(PAGE_BYTES - 1);
    if size == 0 || capacity != rounded || runtime.posix_image_read_buffer_size() == 0 {
        return Err(LoadError::InvalidArgument);
    }
    let mut tail = [core::mem::MaybeUninit::<u8>::uninit(); PAGE_BYTES];
    let mut buffered = 0;
    let mut offset = 0;
    let mut address = 0;
    let mut copied = 0;
    let mut metadata = None;
    while offset < size {
        let chunk = (size - offset).min(runtime.posix_image_read_buffer_size());
        let (read, source) = runtime
            .pread_posix(fd, 0, chunk, offset)
            .map_err(|_| LoadError::Io)?;
        if read == 0 || read > chunk || source == 0 || source.checked_add(read).is_none() {
            return Err(LoadError::Io);
        }
        if offset == 0 {
            let prefix = unsafe { core::slice::from_raw_parts(source as *const u8, read) };
            metadata = crate::elf::parse_elf64_image_prefix(prefix, size).ok();
        }
        let last = offset + read == size;
        let mut consumed = 0;
        if buffered != 0 {
            let count = read.min(PAGE_BYTES - buffered);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    source as *const u8,
                    tail.as_mut_ptr().cast::<u8>().add(buffered),
                    count,
                );
            }
            buffered += count;
            consumed += count;
            if buffered == PAGE_BYTES || (last && consumed == read) {
                publish(
                    runtime,
                    slot,
                    size,
                    capacity,
                    &mut address,
                    &mut copied,
                    tail.as_ptr() as Word,
                    buffered,
                )?;
                buffered = 0;
            }
        }
        if buffered == 0 && consumed < read {
            let bytes = if last {
                read - consumed
            } else {
                (read - consumed) & !(PAGE_BYTES - 1)
            };
            if bytes != 0 {
                publish(
                    runtime,
                    slot,
                    size,
                    capacity,
                    &mut address,
                    &mut copied,
                    source + consumed,
                    bytes,
                )?;
                consumed += bytes;
            }
        }
        if consumed < read {
            let bytes = read - consumed;
            // The nonfinal remainder is smaller than a page; initialized tail
            // bytes alone survive the next provider read. Never clear/copy it all.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (source + consumed) as *const u8,
                    tail.as_mut_ptr().cast::<u8>().add(buffered),
                    bytes,
                );
            }
            buffered += bytes;
        }
        offset += read;
        debug_assert_eq!(copied + buffered, offset);
    }
    if copied != size || buffered != 0 || address == 0 {
        return Err(LoadError::Io);
    }
    Ok(ImmutableSnapshot {
        address,
        capacity,
        copied,
        readonly: true,
        source_only: true,
        metadata,
        version_verified: false,
    })
}

fn publish(
    runtime: &mut Runtime,
    slot: usize,
    size: Word,
    capacity: Word,
    address: &mut Word,
    copied: &mut Word,
    source: Word,
    bytes: Word,
) -> Result<(), LoadError> {
    if *address == 0 {
        *address = nanami_runtime::request_memory_source_begin(size, source, bytes)
            .map_err(|_| LoadError::Io)?;
        // Even a later read/append/version failure retains this exact owner.
        // No content identity or usable cache hit is published until full success.
        runtime
            .image_cache
            .insert(slot, 0, *address, 0, capacity, None);
        runtime.image_cache.mark_source_only(slot);
    } else {
        nanami_runtime::request_memory_source_append(*address, *copied, source, bytes)
            .map_err(|_| LoadError::Io)?;
    }
    *copied += bytes;
    Ok(())
}
