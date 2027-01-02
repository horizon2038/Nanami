use super::{Runtime, Word, EFAULT, ENAMETOOLONG, LINUX_PAGE_SIZE};

pub(super) fn read_c_string(runtime: &mut Runtime, pid: Word, user_ptr: Word) -> Result<Word, i32> {
    read_bounded(runtime, pid, user_ptr, 4096)
}

pub(super) fn read_bounded(runtime: &mut Runtime, pid: Word, user_ptr: Word, limit: usize)
    -> Result<Word, i32>
{
    if user_ptr == 0 {
        return Err(EFAULT);
    }
    let max = ::core::cmp::min(runtime.posix_scratch_size as usize, limit);
    let mut copied = 0usize;
    while copied < max {
        let source = user_ptr.checked_add(copied as Word).ok_or(EFAULT)?;
        let page_remaining = (LINUX_PAGE_SIZE - (source & (LINUX_PAGE_SIZE - 1))) as usize;
        // Most paths terminate near the start: avoid copying an entire page.
        let chunk = ::core::cmp::min(max - copied, page_remaining).min(128.max(copied));
        let output = runtime.posix_scratch + copied;
        let cached = super::guest_views::inspect_cached(runtime, pid, source, chunk, |local| {
            if !runtime.memory_access_allowed(pid, source, chunk, 1) {
                return Err(EFAULT);
            }
            // The page lease is borrowed for this call. Output is the
            // controller's bounded POSIX request window, never guest RAM.
            Ok(unsafe { sample_string(local, output, chunk) })
        });
        let end = match cached {
            Some(result) => result?,
            None => {
                super::guest_memory::copyin_into(runtime, pid, source, output, chunk)?;
                let bytes = unsafe { core::slice::from_raw_parts(output as *const u8, chunk) };
                crate::common::nul_scan::find_nul(bytes)
            }
        };
        if let Some(index) = end {
            let len = copied + index;
            #[cfg(feature = "wait-shape")]
            super::wait_shape::path(runtime, pid, len);
            return Ok(len as Word);
        }
        copied += chunk;
    }
    Err(ENAMETOOLONG)
}

/// Sample the live guest bytes once, without creating a shared reference
/// or rereading a terminator that another thread might change. Never publish
/// padding past the terminator into the service window.
unsafe fn sample_string(source: Word, output: Word, bytes: usize) -> Option<usize> {
    use core::ptr;
    const WIDTH: usize = core::mem::size_of::<Word>();
    let mut i = 0;
    while i < bytes {
        if (source + i) % WIDTH == 0 && bytes - i >= WIDTH {
            let value = unsafe { ptr::read_volatile((source + i) as *const Word) };
            if let Some(n) = crate::common::nul_scan::first_zero(value.to_le()) {
                unsafe { ptr::copy_nonoverlapping(value.to_ne_bytes().as_ptr(), (output + i) as *mut u8, n + 1); }
                return Some(i + n);
            }
            unsafe { ptr::write_unaligned((output + i) as *mut Word, value); }
            i += WIDTH;
        } else {
            let value = unsafe { ptr::read_volatile((source + i) as *const u8) };
            unsafe { ptr::write((output + i) as *mut u8, value); }
            if value == 0 { return Some(i); }
            i += 1;
        }
    }
    None
}
