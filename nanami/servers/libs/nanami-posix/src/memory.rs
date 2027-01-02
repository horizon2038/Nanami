use super::{constants::*, RequestError, Word};
use nanami_runtime::{request_exit_with_status, request_heap};

pub fn posix_exit(status: Word) -> ! {
    let is_ok = if status == 0 { 1 } else { 0 };
    let _ = request_exit_with_status(is_ok, status);
    loop {
        core::hint::spin_loop();
    }
}

pub fn posix_mmap_anonymous(size_bytes: Word) -> Result<(Word, Word), RequestError> {
    request_heap(size_bytes)
}

pub fn posix_getpagesize() -> Word {
    POSIX_PAGE_SIZE
}

pub fn posix_mmap(
    size_bytes: Word,
    protection: Word,
    flags: Word,
) -> Result<(Word, Word), RequestError> {
    let supported_protection = protection & !(POSIX_PROT_READ | POSIX_PROT_WRITE);
    if supported_protection != 0 || (flags & POSIX_MAP_ANONYMOUS) == 0 {
        return Err(RequestError::Unsupported);
    }
    request_heap(size_bytes)
}

pub fn posix_sbrk(increment_bytes: Word) -> Result<(Word, Word), RequestError> {
    request_heap(increment_bytes)
}

pub fn posix_brk(_address: Word) -> Result<(), RequestError> {
    Err(RequestError::Unsupported)
}

pub fn posix_munmap(base: Word, size_bytes: Word) -> Result<(), RequestError> {
    nanami_runtime::request_mapping_release(base, size_bytes)
}

pub fn posix_mprotect(
    _base: Word,
    _size_bytes: Word,
    _protection: Word,
) -> Result<(), RequestError> {
    Err(RequestError::Unsupported)
}
