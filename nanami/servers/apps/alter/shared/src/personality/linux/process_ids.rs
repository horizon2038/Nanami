//! Pure transitions of Linux task IDs. This never changes the native
//! session or assigns rights in a Linux user namespace.
use nanami_client::vfs::PathCredentials;
use super::{Word, EINVAL, EPERM};

pub(super) fn exec(
    mut current: PathCredentials, identity: Word, mode: Word, owner: PathCredentials,
) -> PathCredentials {
    // Only honor trusted root-owned regular files. Unversioned snapshots
    // include files with live writable mappings and the legacy open path.
    if identity >> 32 == 0 || mode & 0o170000 != 0o100000
        || owner.uid != 0 || mode & 0o022 != 0
    {
        return current;
    }
    if mode & 0o4000 != 0 {
        current.uid = owner.uid;
    }
    if mode & 0o2010 == 0o2010 && owner.gid != u32::MAX {
        current.gid = owner.gid;
    }
    current
}

/// The number of arguments distinguishes set[id], setre[id] and setres[id].
/// Only the latter two have a "leave unchanged" sentinel.
pub(super) fn change(
    previous: [u32; 3], args: &[Word], privileged: bool,
) -> Result<[u32; 3], i32> {
    let [real, effective, saved] = previous;
    let mut next = previous;
    match args {
        &[id] => {
            let id = id as u32;
            if id == u32::MAX { return Err(EINVAL); }
            if privileged { return Ok([id; 3]); }
            if id != real && id != saved { return Err(EPERM); }
            next[1] = id;
        }
        &[r, e] => {
            let (r, e) = (r as u32, e as u32);
            if r != u32::MAX {
                if !privileged && r != real && r != effective { return Err(EPERM); }
                next[0] = r;
            }
            if e != u32::MAX {
                if !privileged && !previous.contains(&e) { return Err(EPERM); }
                next[1] = e;
            }
            if r != u32::MAX || (e != u32::MAX && e != real) {
                next[2] = next[1];
            }
        }
        [_, _, _] => {
            for (slot, &id) in next.iter_mut().zip(args) {
                let id = id as u32;
                if id == u32::MAX { continue; }
                if !privileged && !previous.contains(&id) { return Err(EPERM); }
                *slot = id;
            }
        }
        _ => return Err(EINVAL),
    }
    Ok(next)
}
