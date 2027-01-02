//! Test double for the Alter routing tests. The library tests load the
//! production implementations and stub only the VFS/driver boundary.
use super::{record, Call, RequestError, Word, BACKEND};
#[path = "../../../nanami/servers/libs/nanami-posix/src/constants.rs"]
pub mod constants;
pub use constants::*;

pub struct Posix {
    pub port: Word,
    pub tracked: bool,
    pub lookups: std::cell::Cell<usize>,
}

impl Posix {
    pub fn new() -> Self { Self { port: 22, tracked: false, lookups: Default::default() } }
    pub fn reusable_read(&self, _: Word, bytes: Word) -> bool {
        self.tracked && bytes <= super::vfs::VFS_REUSABLE_READ_BYTES
    }
    pub fn vfs_endpoint(&self) -> (Word, Word) {
        self.lookups.set(self.lookups.get() + 1);
        (self.port, 1)
    }
}

// Local operation labels for the test log. They are never sent over IPC.
pub const READ: Word = Word::MAX - 0;
pub const READ_DIRECT: Word = Word::MAX - 1;
pub const PREAD: Word = Word::MAX - 2;
pub const PREAD_DIRECT: Word = Word::MAX - 3;
pub const WRITE: Word = Word::MAX - 4;
pub const WRITE_DIRECT: Word = Word::MAX - 5;
pub const PWRITE: Word = Word::MAX - 6;
pub const PWRITE_DIRECT: Word = Word::MAX - 7;
pub const SEEK: Word = Word::MAX - 8;
pub const FTRUNCATE: Word = Word::MAX - 9;
pub const FALLOCATE: Word = Word::MAX - 10;
pub const SYNC_RANGE: Word = Word::MAX - 11;
pub const FSYNC: Word = Word::MAX - 12;
pub const SYNC: Word = Word::MAX - 13;
pub const FSTAT: Word = Word::MAX - 14;
pub const PREAD_VERSIONED: Word = Word::MAX - 15;

fn local(code: Word, handle: Word, buffer: Word, len: Word, offset: Word) -> Result<Word, RequestError> {
    record(Call { code, handle, buffer, len, offset, delegate: 0 })
}

pub fn posix_read(_: &Posix, fd: Word, buffer: Word, len: Word) -> Result<Word, RequestError> {
    local(READ, fd, buffer, len, 0)
}

pub fn posix_read_direct(_: &Posix, fd: Word, buffer: Word, len: Word) -> Result<Word, RequestError> {
    local(READ_DIRECT, fd, buffer, len, 0)
}

pub fn posix_pread(_: &Posix, fd: Word, buffer: Word, len: Word, offset: Word) -> Result<Word, RequestError> {
    local(PREAD, fd, buffer, len, offset)
}

pub fn posix_pread_direct(_: &Posix, fd: Word, buffer: Word, len: Word, offset: Word) -> Result<Word, RequestError> {
    local(PREAD_DIRECT, fd, buffer, len, offset)
}

pub fn posix_write(_: &Posix, fd: Word, buffer: Word, len: Word) -> Result<Word, RequestError> {
    local(WRITE, fd, buffer, len, 0)
}

pub fn posix_write_direct(_: &Posix, fd: Word, buffer: Word, len: Word) -> Result<Word, RequestError> {
    local(WRITE_DIRECT, fd, buffer, len, 0)
}

pub fn posix_pwrite(_: &Posix, fd: Word, buffer: Word, len: Word, offset: Word) -> Result<Word, RequestError> {
    local(PWRITE, fd, buffer, len, offset)
}

pub fn posix_pwrite_direct(_: &Posix, fd: Word, buffer: Word, len: Word, offset: Word) -> Result<Word, RequestError> {
    local(PWRITE_DIRECT, fd, buffer, len, offset)
}

pub fn posix_seek(_: &Posix, fd: Word, offset: Word, whence: Word) -> Result<Word, RequestError> {
    local(SEEK, fd, 0, whence, offset)
}

pub fn posix_ftruncate(_: &Posix, fd: Word, length: Word) -> Result<(), RequestError> {
    local(FTRUNCATE, fd, length, 0, 0).map(|_| ())
}

pub fn posix_fallocate(_: &Posix, fd: Word, offset: Word, length: Word, flags: Word) -> Result<(), RequestError> {
    local(FALLOCATE, fd, offset, length, flags).map(|_| ())
}

pub fn posix_sync_range(_: &Posix, fd: Word, offset: Word, length: Word, flags: Word) -> Result<(), RequestError> {
    local(SYNC_RANGE, fd, offset, length, flags).map(|_| ())
}

pub fn posix_fsync(_: &Posix, fd: Word) -> Result<(), RequestError> {
    local(FSYNC, fd, 0, 0, 0).map(|_| ())
}

pub fn posix_sync(_: &Posix) -> Result<(), RequestError> {
    local(SYNC, 0, 0, 0, 0).map(|_| ())
}

pub fn posix_fstat_flags(_: &Posix, fd: Word, flags: Word)
    -> Result<(Word, Word, Word, Word, Word), RequestError> {
    local(FSTAT, fd, flags, 0, 0)?;
    Ok((91, 13, POSIX_FILE_TYPE_REGULAR, 0, 0))
}

pub fn posix_pread_versioned(_: &Posix, fd: Word, len: Word, identity: Word)
    -> Result<(Word, Word), RequestError> {
    let result = local(PREAD_VERSIONED, fd, 0, len, identity);
    BACKEND.with_borrow(|b| b.verified_reply).unwrap_or(result.map(|n| (n, 0)))
}
