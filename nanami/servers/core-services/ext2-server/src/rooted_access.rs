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

/// The single-group credential model permits setgid only on the caller's
/// own group. A different group can be inherited from a setgid directory.
pub(super) fn chmod(
    caller: PathCredentials, owner: PathCredentials, requested: u16,
) -> Result<u16, Error> {
    if caller.uid != 0 && caller.uid != owner.uid {
        return Err(Error::Permission);
    }
    let mode = requested & 0o7777;
    Ok(if caller.uid != 0 && caller.gid != owner.gid { mode & !0o2000 } else { mode })
}

pub(super) fn chown(
    caller: PathCredentials, owner: PathCredentials, requested: PathCredentials,
) -> Result<PathCredentials, Error> {
    let mut result = owner;
    if requested.uid != u32::MAX {
        if caller.uid != 0 && (caller.uid != owner.uid || requested.uid != owner.uid) {
            return Err(Error::Permission);
        }
        result.uid = requested.uid;
    }
    if requested.gid != u32::MAX {
        if caller.uid != 0 && (caller.uid != owner.uid
            || (requested.gid != owner.gid && requested.gid != caller.gid))
        {
            return Err(Error::Permission);
        }
        result.gid = requested.gid;
    }
    Ok(result)
}

/// Adding a name does not remove the old one. Only the destination
/// parent needs write permission. A caller linking someone else's inode
/// must be able to read and write a regular file without privileged bits.
pub(super) fn check_link(
    caller: PathCredentials, parent_mode: u16, parent: PathCredentials,
    kind: Kind, mode: u16, owner: PathCredentials,
) -> Result<(), Error> {
    if !caller.allows(parent_mode, parent.uid, parent.gid, 3) {
        return Err(Error::Access);
    }
    if kind == Kind::Directory {
        return Err(Error::Permission);
    }
    if caller.uid == 0 || caller.uid == owner.uid {
        return Ok(());
    }
    let privileged = mode & 0o4000 != 0 || mode & 0o2010 == 0o2010;
    if kind == Kind::File && !privileged && caller.allows(mode, owner.uid, owner.gid, 6) {
        Ok(())
    } else {
        Err(Error::Permission)
    }
}
