//! Check the actual parent in the same serialized dispatch that publishes
//! the directory entry. Ownership is part of the initial inode write.
use super::path_walk::Error;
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
