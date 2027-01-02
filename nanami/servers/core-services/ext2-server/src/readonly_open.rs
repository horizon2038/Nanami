//! Validate the complete reply before acquiring an owned read-only handle.
use super::path_walk::{Error, Kind};
use nanami_client::vfs::*;
use nanami_runtime::Word;

pub(super) fn reply_size(path_bytes: usize, stat: bool) -> Result<usize, Error> {
    let prefix = core::mem::size_of::<PathOpenResult>()
        + if stat { core::mem::size_of::<PathStat>() } else { 0 };
    prefix.checked_add(path_bytes).ok_or(Error::TooLong)
}

pub(super) fn complete(
    path: &[u8], kind: Option<Kind>, flags: Word, stat: bool, output: &mut [u8],
    acquire: impl FnOnce(Option<&mut PathStat>) -> Result<Option<Word>, Error>,
) -> Result<(Word, Word), Error> {
    if flags & !VFS_OPEN_DIRECTORY != 0 || path.first() != Some(&b'/') || path.contains(&0) {
        return Err(Error::Invalid);
    }
    let total = reply_size(path.len(), stat)?;
    let prefix = total - path.len();
    if output.len() < total {
        return Err(Error::TooLong);
    }
    let file_type = match kind {
        Some(Kind::File) => VFS_FILE_TYPE_REGULAR,
        Some(Kind::Directory) => VFS_FILE_TYPE_DIRECTORY,
        Some(Kind::Symlink) => VFS_FILE_TYPE_SYMLINK,
        Some(Kind::Socket) => VFS_FILE_TYPE_SOCKET,
        None => VFS_FILE_TYPE_UNKNOWN,
    };
    let mut metadata = PathStat::default();
    let descriptor = if matches!(kind, Some(Kind::File | Kind::Directory))
        && (flags & VFS_OPEN_DIRECTORY == 0 || kind == Some(Kind::Directory))
    {
        acquire(stat.then_some(&mut metadata))?.unwrap_or(VFS_PATH_OPEN_NONE)
    } else {
        VFS_PATH_OPEN_NONE
    };
    // All bounds and input checks precede acquisition. A declined open
    // must not expose previous or inaccessible attributes in the window.
    let offset = prefix - core::mem::size_of::<PathOpenResult>();
    if stat {
        if descriptor == VFS_PATH_OPEN_NONE { metadata = PathStat::default(); }
        unsafe { (output.as_mut_ptr() as *mut PathStat).write_unaligned(metadata); }
    }
    output[offset..prefix].copy_from_slice(&descriptor.to_ne_bytes());
    output[prefix..total].copy_from_slice(path);
    Ok((total, file_type))
}
