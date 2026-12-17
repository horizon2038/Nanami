//! Check the parent in the same serialized dispatch that creates or removes
//! an entry. Ownership is part of the initial inode write.
use super::path_walk::{Error, Kind};
use nanami_client::vfs::PathCredentials;

pub(super) fn permissions(
    caller: PathCredentials,
    parent_mode: u16,
    parent_owner: PathCredentials,
    requested: u16,
    directory: bool,
) -> Result<(PathCredentials, u16), Error> {
    const SETGID: u16 = 0o2000;
    if !caller.allows(parent_mode, parent_owner.uid, parent_owner.gid, 3) {
        return Err(Error::Access);
    }
    let mut owner = caller;
    let mut mode = requested & 0o7777;
    if parent_mode & SETGID != 0 {
        owner.gid = parent_owner.gid;
        if directory {
            mode |= SETGID;
        } else if caller.uid != 0 && owner.gid != caller.gid {
            mode &= !SETGID;
        }
    }
    Ok((owner, mode))
}

/// The parent controls entry removal. In a sticky directory the owner of
/// the parent or of the entry can remove it, subject to write and search.
pub(super) fn check_removal(
    caller: PathCredentials, parent_mode: u16, parent: PathCredentials,
    child_uid: u32, kind: Kind, directory: bool,
) -> Result<(), Error> {
    if !caller.allows(parent_mode, parent.uid, parent.gid, 3) {
        return Err(Error::Access);
    }
    if parent_mode & 0o1000 != 0 && caller.uid != 0
        && caller.uid != parent.uid && caller.uid != child_uid
    {
        return Err(Error::Permission);
    }
    match (directory, kind) {
        (true, Kind::Directory) => Ok(()),
        (true, _) => Err(Error::NotDirectory),
        (false, Kind::Directory) => Err(Error::IsDirectory),
        (false, _) => Ok(()),
    }
}
