//! Linux msync(2) validation and shared file writeback.
use super::{memfd, Runtime, Word, EBUSY, EINVAL, ENOMEM, ESRCH, LINUX_PAGE_SIZE};

const MS_ASYNC: u32 = 1;
const MS_INVALIDATE: u32 = 2;
const MS_SYNC: u32 = 4;

pub(super) struct Request {
    start: Word,
    end: Word,
    flags: u32,
}

impl Request {
    pub(super) fn new(start: Word, len: Word, flags: u32) -> Result<Self, i32> {
        let mask = LINUX_PAGE_SIZE - 1;
        if start & mask != 0
            || flags & !(MS_ASYNC | MS_INVALIDATE | MS_SYNC) != 0
            || flags & (MS_ASYNC | MS_SYNC) == (MS_ASYNC | MS_SYNC)
        {
            return Err(EINVAL);
        }
        let bytes = len.checked_add(mask).ok_or(ENOMEM)? & !mask;
        let end = start.checked_add(bytes).ok_or(ENOMEM)?;
        Ok(Self { start, end, flags })
    }

    pub(super) fn apply(&self, runtime: &Runtime, pid: Word) -> Result<(), i32> {
        let bytes = self.end - self.start;
        if bytes == 0 {
            return Ok(());
        }
        if self.flags & MS_INVALIDATE != 0
            && runtime.managed_process(pid).ok_or(ESRCH)?.mappings.has_page_lock(self.start, self.end)
        {
            return Err(EBUSY);
        }
        // Shared pages are already visible to aliases and file reads. The
        // provider retains writeback responsibility through the last lease.
        // Neither MS_ASYNC nor an omitted mode asks for a durability barrier.
        if self.flags & MS_SYNC != 0 {
            // A hole is reported after synchronizing mapped portions.
            memfd::sync_files(runtime, pid, self.start, bytes)?;
        }
        if runtime.has_mapping(pid, self.start, bytes) { Ok(()) } else { Err(ENOMEM) }
    }
}
