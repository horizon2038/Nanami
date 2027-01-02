//! Local calls use the caller's descriptor table. Only mapping and file
//! operations reach VFS. The scratch buffer belongs to the same caller.
use super::*;
use io::ReadAt;
use namespace::Open;
use vfs::{FilePage, PathCredentials, PathError};

use state::Stat;

pub fn posix_getcwd(posix: &Posix, out_offset: Word, max_len: Word) -> Result<Word, RequestError> {
    filesystem::getcwd(&posix.state.borrow(), out_offset, max_len)
}

pub fn posix_chdir(posix: &Posix, path_offset: Word, path_len: Word) -> Result<(), RequestError> {
    filesystem::chdir(&mut posix.state.borrow_mut(), path_offset, path_len)
}

pub fn posix_open(
    posix: &Posix,
    path_offset: Word,
    path_len: Word,
    flags: Word,
) -> Result<Word, RequestError> {
    filesystem::open(
        &mut posix.state.borrow_mut(),
        path_offset,
        path_len,
        flags,
        0,
    )
}

pub fn posix_open_mode(
    posix: &Posix,
    path_offset: Word,
    path_len: Word,
    flags: Word,
    mode: Word,
) -> Result<Word, RequestError> {
    filesystem::open(
        &mut posix.state.borrow_mut(),
        path_offset,
        path_len,
        flags,
        mode,
    )
}

pub fn posix_mkdir(posix: &Posix, path_offset: Word, path_len: Word) -> Result<(), RequestError> {
    filesystem::mkdir(&mut posix.state.borrow_mut(), path_offset, path_len, 0)
}

pub fn posix_mkdir_mode(
    posix: &Posix,
    path_offset: Word,
    path_len: Word,
    mode: Word,
) -> Result<(), RequestError> {
    filesystem::mkdir(&mut posix.state.borrow_mut(), path_offset, path_len, mode)
}

pub fn posix_rmdir(posix: &Posix, path_offset: Word, path_len: Word) -> Result<(), RequestError> {
    filesystem::remove(&mut posix.state.borrow_mut(), path_offset, path_len, true)
}

pub fn posix_unlink(posix: &Posix, path_offset: Word, path_len: Word) -> Result<(), RequestError> {
    filesystem::remove(&mut posix.state.borrow_mut(), path_offset, path_len, false)
}

pub fn posix_rename(
    posix: &Posix,
    old_path_offset: Word,
    old_path_len: Word,
    new_path_offset: Word,
    new_path_len: Word,
) -> Result<(), RequestError> {
    filesystem::two_paths(
        &mut posix.state.borrow_mut(),
        old_path_offset,
        old_path_len,
        new_path_offset,
        new_path_len,
        vfs::vfs_rename,
    )
}

pub fn posix_link(
    posix: &Posix,
    old_path_offset: Word,
    old_path_len: Word,
    new_path_offset: Word,
    new_path_len: Word,
) -> Result<(), RequestError> {
    filesystem::two_paths(
        &mut posix.state.borrow_mut(),
        old_path_offset,
        old_path_len,
        new_path_offset,
        new_path_len,
        vfs::vfs_link,
    )
}

pub fn posix_create_socket_node(
    posix: &Posix,
    offset: Word,
    len: Word,
) -> Result<(Word, Word), RequestError> {
    filesystem::create_socket_node(&mut posix.state.borrow_mut(), offset, len, 0)
}

pub fn posix_create_socket_node_mode(
    posix: &Posix,
    offset: Word,
    len: Word,
    mode: Word,
) -> Result<(Word, Word), RequestError> {
    filesystem::create_socket_node(&mut posix.state.borrow_mut(), offset, len, mode)
}

pub fn posix_stat(posix: &Posix, path_offset: Word, path_len: Word) -> Result<Stat, RequestError> {
    filesystem::stat(&mut posix.state.borrow_mut(), path_offset, path_len, 0)
}

pub fn posix_stat_flags(
    posix: &Posix,
    path_offset: Word,
    path_len: Word,
    flags: Word,
) -> Result<Stat, RequestError> {
    filesystem::stat(&mut posix.state.borrow_mut(), path_offset, path_len, flags)
}

pub fn posix_fstat(posix: &Posix, fd: Word) -> Result<Stat, RequestError> {
    filesystem::fstat(&posix.state.borrow(), fd, 0)
}

pub fn posix_fstat_flags(posix: &Posix, fd: Word, flags: Word) -> Result<Stat, RequestError> {
    filesystem::fstat(&posix.state.borrow(), fd, flags)
}

/// Return the attributes from the same lookup without staging them in
/// caller scratch or an asynchronous transfer window.
pub fn posix_fstat_attributes(
    posix: &Posix, fd: Word,
) -> Result<(Stat, vfs::StatAttributes), RequestError> {
    filesystem::fstat_with_attributes(
        &posix.state.borrow(), fd,
        POSIX_STAT_INCLUDE_MODE | POSIX_STAT_INCLUDE_LINKS | POSIX_STAT_INCLUDE_ATTRIBUTES,
    )
}

pub fn posix_getenv(
    posix: &Posix,
    name_offset: Word,
    name_len: Word,
    out_offset: Word,
    max_len: Word,
) -> Result<Word, RequestError> {
    environment::getenv(
        &mut posix.state.borrow_mut(),
        name_offset,
        name_len,
        out_offset,
        max_len,
    )
}

pub fn posix_setenv(
    posix: &Posix,
    name_offset: Word,
    name_len: Word,
    value_offset: Word,
    value_len: Word,
) -> Result<(), RequestError> {
    environment::setenv(
        &mut posix.state.borrow_mut(),
        name_offset,
        name_len,
        value_offset,
        value_len,
    )
}

pub fn posix_unsetenv(
    posix: &Posix,
    name_offset: Word,
    name_len: Word,
) -> Result<(), RequestError> {
    environment::unsetenv(&mut posix.state.borrow_mut(), name_offset, name_len)
}

pub fn posix_env_count(posix: &Posix) -> Word {
    environment::env_count(&posix.state.borrow())
}

pub fn posix_env_at(
    posix: &Posix,
    index: Word,
    out_offset: Word,
    max_len: Word,
) -> Result<(Word, Word), RequestError> {
    environment::env_at(&mut posix.state.borrow_mut(), index, out_offset, max_len)
}

pub fn posix_dup(posix: &Posix, old_fd: Word) -> Result<Word, RequestError> {
    fd::duplicate(&mut posix.state.borrow_mut(), old_fd, None)
}

pub fn posix_dup2(posix: &Posix, old_fd: Word, new_fd: Word) -> Result<Word, RequestError> {
    fd::duplicate(&mut posix.state.borrow_mut(), old_fd, Some(new_fd))
}

/// Identity shared by all aliases in this context. Valid until the last
/// descriptor is closed. The caller must retire its state before reuse.
pub fn posix_description(posix: &Posix, fd: Word) -> Result<Word, RequestError> {
    fd::description(&posix.state.borrow(), fd)
}

/// Close and report an identity only on its last descriptor. Personalities
/// can release description-owned state without shadowing dup and close.
pub fn posix_close_description(posix: &Posix, fd: Word) -> Result<Option<Word>, RequestError> {
    fd::close(&mut posix.state.borrow_mut(), fd)
}

pub fn posix_close(posix: &Posix, fd: Word) -> Result<(), RequestError> {
    posix_close_description(posix, fd).map(|_| ())
}

pub fn posix_fcntl_getfd(posix: &Posix, fd: Word) -> Result<Word, RequestError> {
    fd::descriptor_flags(&posix.state.borrow(), fd)
}

pub fn posix_fcntl_setfd(posix: &Posix, fd: Word, flags: Word) -> Result<(), RequestError> {
    fd::set_descriptor_flags(&mut posix.state.borrow_mut(), fd, flags)
}

/// Stable while the sole descriptor owner is stopped. A VFS cursor can
/// still supply status flags, but only a local cursor supplies a position.
pub fn posix_private_file(posix: &Posix, fd: Word) -> Option<(Word, Option<Word>)> {
    fd::private_file(&posix.state.borrow(), fd)
}

pub fn posix_fcntl_status_flags(
    posix: &Posix,
    fd: Word,
    flags: Option<Word>,
) -> Result<Word, RequestError> {
    fd::status_flags(&mut posix.state.borrow_mut(), fd, flags)
}

pub fn posix_read(
    posix: &Posix,
    fd: Word,
    out_offset: Word,
    len: Word,
) -> Result<Word, RequestError> {
    io::read(
        &mut posix.state.borrow_mut(),
        fd,
        out_offset,
        len,
        ReadAt::Cursor,
        false,
    )
    .map(|(bytes, _)| bytes)
}

pub fn posix_read_direct(
    posix: &Posix,
    fd: Word,
    out_offset: Word,
    len: Word,
) -> Result<Word, RequestError> {
    io::read(
        &mut posix.state.borrow_mut(),
        fd,
        out_offset,
        len,
        ReadAt::Cursor,
        true,
    )
    .map(|(bytes, _)| bytes)
}

pub fn posix_pread(
    posix: &Posix,
    fd: Word,
    out: Word,
    len: Word,
    offset: Word,
) -> Result<Word, RequestError> {
    io::read(
        &mut posix.state.borrow_mut(),
        fd,
        out,
        len,
        ReadAt::Offset(offset),
        false,
    )
    .map(|(bytes, _)| bytes)
}

pub fn posix_pread_direct(
    posix: &Posix,
    fd: Word,
    out: Word,
    len: Word,
    offset: Word,
) -> Result<Word, RequestError> {
    io::read(
        &mut posix.state.borrow_mut(),
        fd,
        out,
        len,
        ReadAt::Offset(offset),
        true,
    )
    .map(|(bytes, _)| bytes)
}

pub fn posix_pread_versioned(
    posix: &Posix,
    fd: Word,
    size: Word,
    identity: Word,
) -> Result<(Word, Word), RequestError> {
    io::read(
        &mut posix.state.borrow_mut(),
        fd,
        0,
        size,
        ReadAt::Version(identity),
        true,
    )
}

pub fn posix_write(
    posix: &Posix,
    fd: Word,
    input_offset: Word,
    len: Word,
) -> Result<Word, RequestError> {
    io::write(
        &mut posix.state.borrow_mut(),
        fd,
        input_offset,
        len,
        None,
        false,
    )
}

pub fn posix_write_direct(
    posix: &Posix,
    fd: Word,
    input_offset: Word,
    len: Word,
) -> Result<Word, RequestError> {
    io::write(
        &mut posix.state.borrow_mut(),
        fd,
        input_offset,
        len,
        None,
        true,
    )
}

pub fn posix_pwrite(
    posix: &Posix,
    fd: Word,
    input: Word,
    len: Word,
    offset: Word,
) -> Result<Word, RequestError> {
    io::write(
        &mut posix.state.borrow_mut(),
        fd,
        input,
        len,
        Some(offset),
        false,
    )
}

pub fn posix_pwrite_direct(
    posix: &Posix,
    fd: Word,
    input: Word,
    len: Word,
    offset: Word,
) -> Result<Word, RequestError> {
    io::write(
        &mut posix.state.borrow_mut(),
        fd,
        input,
        len,
        Some(offset),
        true,
    )
}

pub fn posix_seek(
    posix: &Posix,
    fd: Word,
    offset: Word,
    whence: Word,
) -> Result<Word, RequestError> {
    io::seek(&mut posix.state.borrow_mut(), fd, offset, whence)
}

pub fn posix_read_dir(
    posix: &Posix,
    fd: Word,
    max_entries: Word,
    out_offset: Word,
) -> Result<(Word, Word), RequestError> {
    io::read_dir(
        &mut posix.state.borrow_mut(),
        fd,
        max_entries,
        out_offset,
        0,
    )
}

pub fn posix_read_dir_biased(
    posix: &Posix,
    fd: Word,
    max_entries: Word,
    out_offset: Word,
    bias: Word,
) -> Result<(Word, Word), RequestError> {
    io::read_dir(
        &mut posix.state.borrow_mut(),
        fd,
        max_entries,
        out_offset,
        bias,
    )
}

pub fn posix_map_read_page(posix: &Posix, fd: Word, offset: Word) -> Result<Word, RequestError> {
    mapping::map_page(&posix.state.borrow(), fd, offset, FilePage::Read)
}

pub fn posix_map_write_page(
    posix: &Posix,
    fd: Word,
    offset: Word,
    size: Word,
) -> Result<Word, RequestError> {
    mapping::map_page(
        &posix.state.borrow(),
        fd,
        offset,
        FilePage::Write {
            observed_size: size,
        },
    )
}

pub fn posix_map_scratch_page(posix: &Posix, fd: Word, offset: Word) -> Result<Word, RequestError> {
    mapping::map_page(&posix.state.borrow(), fd, offset, FilePage::Scratch)
}

pub fn posix_unmap_read_page(posix: &Posix, fd: Word, offset: Word) -> Result<(), RequestError> {
    mapping::map_page(&posix.state.borrow(), fd, offset, FilePage::Unmap).map(drop)
}

pub fn posix_ftruncate(posix: &Posix, fd: Word, length: Word) -> Result<(), RequestError> {
    truncate::ftruncate(&posix.state.borrow(), fd, length)
}

pub fn posix_fallocate(
    posix: &Posix,
    fd: Word,
    offset: Word,
    length: Word,
    flags: Word,
) -> Result<(), RequestError> {
    truncate::fallocate(&posix.state.borrow(), fd, offset, length, flags)
}

pub fn posix_fsync(posix: &Posix, fd: Word) -> Result<(), RequestError> {
    sync::sync(&posix.state.borrow(), Some(fd))
}

pub fn posix_sync(posix: &Posix) -> Result<(), RequestError> {
    sync::sync(&posix.state.borrow(), None)
}

pub fn posix_sync_range(
    posix: &Posix,
    fd: Word,
    offset: Word,
    bytes: Word,
    flags: Word,
) -> Result<(), RequestError> {
    sync::sync_range(&posix.state.borrow(), fd, offset, bytes, flags)
}

pub fn posix_fstatfs(posix: &Posix, fd: Word) -> Result<vfs::FilesystemStats, RequestError> {
    mapping::statfs(&posix.state.borrow(), fd)
}

/// On contention, a blocking caller checks local releases with
/// Posix::take_lock_change and external ones via VFS_FLOCK_NOTIFICATION.
pub fn posix_flock(posix: &Posix, fd: Word, op: Word, wake: bool) -> Result<bool, RequestError> {
    flock::flock(&mut posix.state.borrow_mut(), fd, op, wake)
}

pub fn posix_path_request(posix: &Posix, descriptor: Word) -> Result<(Word, Word), PathError> {
    namespace::rooted(&mut posix.state.borrow_mut(), descriptor, Open::Query)
}

pub fn posix_rooted_open_request(
    posix: &Posix,
    descriptor: Word,
) -> Result<(Word, Word), PathError> {
    namespace::rooted(&mut posix.state.borrow_mut(), descriptor, Open::File)
}

pub fn posix_rooted_open_granted_request(
    posix: &Posix,
    descriptor: Word,
) -> Result<(Word, Word), PathError> {
    namespace::rooted(&mut posix.state.borrow_mut(), descriptor, Open::Grant)
}

pub fn posix_rooted_open_cursor_granted_request(
    posix: &Posix,
    descriptor: Word,
) -> Result<(Word, Word), PathError> {
    namespace::rooted(&mut posix.state.borrow_mut(), descriptor, Open::Cursor)
}

pub fn posix_fsetattr_as(
    posix: &Posix,
    fd: Word,
    operation: Word,
    value: Word,
    caller: PathCredentials,
) -> Result<(), PathError> {
    namespace::setattr(
        &mut posix.state.borrow_mut(),
        fd,
        operation,
        value,
        Some(caller),
    )
}

pub fn posix_fchmod(posix: &Posix, fd: Word, mode: Word) -> Result<(), PathError> {
    namespace::setattr(
        &mut posix.state.borrow_mut(),
        fd,
        vfs::VFS_PATH_CHMOD,
        mode,
        None,
    )
}

pub fn posix_fchown(posix: &Posix, fd: Word, owner: Word) -> Result<(), PathError> {
    namespace::setattr(
        &mut posix.state.borrow_mut(),
        fd,
        vfs::VFS_PATH_CHOWN,
        owner,
        None,
    )
}
