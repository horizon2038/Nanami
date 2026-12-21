use super::{
    map_request_error, Runtime, Word, ALTER_LAUNCH_MAX_ARGS, E2BIG, EFAULT,
    ENOMEM, LINUX_EXEC_STACK_BYTES, LINUX_EXEC_SNAPSHOT_ALLOCATION_BYTES, LINUX_EXEC_SNAPSHOT_BYTES,
    LINUX_EXEC_STRING_MAX, LINUX_PAGE_SIZE,
};

use alloc::vec::Vec;
use core::ops::{Deref, DerefMut};
use core::mem::size_of;

// An empty string still consumes a full aligned word and one table entry.
// The exact limit also includes the auxiliary vector and string payloads.
const MAX_WORDS: usize = LINUX_EXEC_STACK_BYTES / (2 * size_of::<Word>());

pub(super) enum ExecWords {
    Inline([Word; ALTER_LAUNCH_MAX_ARGS]),
    Large(Vec<Word>),
}

impl ExecWords {
    pub(super) fn new() -> Self {
        Self::Inline([0; ALTER_LAUNCH_MAX_ARGS])
    }

    pub(super) fn ensure_len(&mut self, len: usize) -> Result<(), i32> {
        if len > MAX_WORDS { return Err(E2BIG); }
        if len <= self.len() { return Ok(()); }
        let mut words = Vec::new();
        words.try_reserve_exact(len).map_err(|_| ENOMEM)?;
        words.extend_from_slice(self);
        words.resize(len, 0);
        *self = Self::Large(words);
        Ok(())
    }
}

impl Deref for ExecWords {
    type Target = [Word];

    fn deref(&self) -> &[Word] {
        match self {
            Self::Inline(words) => words,
            Self::Large(words) => words,
        }
    }
}

impl DerefMut for ExecWords {
    fn deref_mut(&mut self) -> &mut [Word] {
        match self {
            Self::Inline(words) => words,
            Self::Large(words) => words,
        }
    }
}

pub(super) struct ExecStringSnapshot {
    pub(super) buffer: Word,
    pub(super) used: usize,
    pub(super) argc: usize,
    pub(super) envc: usize,
    pub(super) argv_offsets: ExecWords,
    pub(super) argv_lens: ExecWords,
    pub(super) env_offsets: ExecWords,
    pub(super) env_lens: ExecWords,
}

pub(super) struct ExecGuestPage<'a> {
    pub(super) runtime: &'a Runtime,
    pub(super) buffer: Word,
    pub(super) pid: Word,
    pub(super) page: Word,
    pub(super) valid: bool,
}

impl<'a> ExecGuestPage<'a> {
    fn new(runtime: &'a Runtime, buffer: Word) -> Self {
        Self {
            runtime,
            buffer,
            pid: 0,
            page: 0,
            valid: false,
        }
    }

    fn ensure(&mut self, pid: Word, address: Word) -> Result<usize, i32> {
        let page = address & !(LINUX_PAGE_SIZE - 1);
        if !self.valid || self.pid != pid || self.page != page {
            // The last page of the exec allocation is dedicated scratch,
            // disjoint from the saved strings. Only publish a complete page.
            self.valid = false;
            let output = unsafe {
                core::slice::from_raw_parts_mut(self.buffer as *mut _, LINUX_PAGE_SIZE)
            };
            super::copyin_owned(self.runtime, pid, page, output)?;
            self.pid = pid;
            self.page = page;
            self.valid = true;
        }
        Ok((address - page) as usize)
    }

    fn copy(&mut self, pid: Word, address: Word, out: &mut [u8]) -> Result<(), i32> {
        let mut copied = 0usize;
        while copied < out.len() {
            let source = address.checked_add(copied as Word).ok_or(EFAULT)?;
            let page_offset = self.ensure(pid, source)?;
            let chunk =
                ::core::cmp::min(out.len() - copied, LINUX_PAGE_SIZE as usize - page_offset);
            unsafe {
                ::core::ptr::copy_nonoverlapping(
                    (self.buffer as usize + page_offset) as *const u8,
                    out.as_mut_ptr().add(copied),
                    chunk,
                );
            }
            copied += chunk;
        }
        Ok(())
    }

    fn read_word(&mut self, pid: Word, address: Word) -> Result<Word, i32> {
        let mut bytes = [0u8; ::core::mem::size_of::<Word>()];
        self.copy(pid, address, &mut bytes)?;
        Ok(Word::from_ne_bytes(bytes))
    }
}

pub(super) fn snapshot_exec_strings(
    runtime: &mut Runtime,
    pid: Word,
    argv_ptr: Word,
    envp_ptr: Word,
) -> Result<ExecStringSnapshot, i32> {
    if runtime.exec_snapshot_buffer == 0
        || runtime.exec_snapshot_buffer_size < LINUX_EXEC_SNAPSHOT_ALLOCATION_BYTES as Word
    {
        let (buffer, mapped) =
            nanami_runtime::request_heap(LINUX_EXEC_SNAPSHOT_ALLOCATION_BYTES as Word)
                .map_err(map_request_error)?;
        if mapped < LINUX_EXEC_SNAPSHOT_ALLOCATION_BYTES as Word {
            return Err(ENOMEM);
        }
        runtime.exec_snapshot_buffer = buffer;
        runtime.exec_snapshot_buffer_size = mapped;
    }

    let mut guest_page =
        ExecGuestPage::new(runtime, runtime.exec_snapshot_buffer + LINUX_EXEC_SNAPSHOT_BYTES as Word);
    let (argv_offsets, argc) = read_vector(&mut guest_page, pid, argv_ptr)?;
    let (env_offsets, envc) = read_vector(&mut guest_page, pid, envp_ptr)?;
    if argc.max(1) + envc > MAX_WORDS { return Err(E2BIG); }
    let mut snapshot = ExecStringSnapshot {
        buffer: runtime.exec_snapshot_buffer,
        used: 0,
        argc,
        envc,
        argv_offsets,
        argv_lens: ExecWords::new(),
        env_offsets,
        env_lens: ExecWords::new(),
    };
    // Decode pointers once, then reuse those slots for private byte offsets.
    for (count, offsets, lengths) in [
        (argc, &mut snapshot.argv_offsets, &mut snapshot.argv_lens),
        (envc, &mut snapshot.env_offsets, &mut snapshot.env_lens),
    ] {
        lengths.ensure_len(count)?;
        for (address, len) in offsets[..count].iter_mut().zip(lengths.iter_mut()) {
            (*address, *len) = snapshot_guest_string(
                &mut guest_page, pid, snapshot.buffer, snapshot.used, *address,
            )?;
            snapshot.used += *len;
        }
    }
    Ok(snapshot)
}

pub(super) fn snapshot_guest_string(
    guest_page: &mut ExecGuestPage,
    pid: Word,
    buffer: Word,
    offset: usize,
    user_ptr: Word,
) -> Result<(usize, usize), i32> {
    if user_ptr == 0 {
        return Err(EFAULT);
    }
    let mut copied = 0usize;
    while copied < LINUX_EXEC_STRING_MAX {
        let source = user_ptr.checked_add(copied as Word).ok_or(EFAULT)?;
        let page_offset = guest_page.ensure(pid, source)?;
        let page_bytes = ::core::cmp::min(
            LINUX_EXEC_STRING_MAX - copied,
            LINUX_PAGE_SIZE as usize - page_offset,
        );
        let page = unsafe {
            ::core::slice::from_raw_parts(
                (guest_page.buffer as usize + page_offset) as *const u8,
                page_bytes,
            )
        };
        let chunk = crate::common::nul_scan::find_nul(page).unwrap_or(page_bytes);
        let end = offset
            .checked_add(copied)
            .and_then(|value| value.checked_add(chunk))
            .filter(|end| *end <= LINUX_EXEC_SNAPSHOT_BYTES)
            .ok_or(E2BIG)?;
        unsafe {
            ::core::ptr::copy_nonoverlapping(
                page.as_ptr(),
                (buffer as usize + offset + copied) as *mut u8,
                chunk,
            );
        }
        copied += chunk;
        if chunk < page_bytes {
            return Ok((offset, end - offset));
        }
    }
    Err(E2BIG)
}

pub(super) fn read_vector(
    page: &mut ExecGuestPage, pid: Word, base: Word,
) -> Result<(ExecWords, usize), i32> {
    let mut out = ExecWords::new();
    let mut count = 0;
    loop {
        let address = base.checked_add(count * size_of::<Word>()).ok_or(EFAULT)?;
        count += read_guest_pointer_array(page, pid, address, &mut out[count..])?;
        if count < out.len() { return Ok((out, count)); }
        // A full batch is not a terminator. The next word must be readable,
        // even if it starts in a new page. MAX_WORDS cannot fit with auxv.
        if count == MAX_WORDS { return Err(E2BIG); }
        out.ensure_len((count * 2).min(MAX_WORDS))?;
    }
}

pub(super) fn read_guest_pointer_array(
    guest_page: &mut ExecGuestPage,
    pid: Word,
    array_ptr: Word,
    out: &mut [Word],
) -> Result<usize, i32> {
    if array_ptr == 0 {
        return Ok(0);
    }
    let mut count = 0usize;
    while count < out.len() {
        let source = array_ptr
            .checked_add((count as Word).checked_mul(8).ok_or(EFAULT)?)
            .ok_or(EFAULT)?;
        let page_offset = guest_page.ensure(pid, source)?;
        let words = ((LINUX_PAGE_SIZE as usize - page_offset) / core::mem::size_of::<Word>())
            .min(out.len() - count);
        if words == 0 {
            // Unaligned words spanning two pages retain the checked split copy.
            let value = guest_page.read_word(pid, source)?;
            if value == 0 {
                return Ok(count);
            }
            out[count] = value;
            count += 1;
            continue;
        }
        // This page is already an owned snapshot, unchanged until ensure() on
        // the next page. No guest reread or additional lookahead is needed.
        let words_start = (guest_page.buffer + page_offset) as *const Word;
        for index in 0..words {
            let value = unsafe { words_start.add(index).read_unaligned() };
            if value == 0 {
                return Ok(count);
            }
            out[count] = value;
            count += 1;
        }
    }
    Ok(count)
}
