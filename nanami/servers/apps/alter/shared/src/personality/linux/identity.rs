//! Prepared process trees can use different IDs on one POSIX connection.
//! Only the session identity belongs in the connection-wide cache.
use crate::state::{IdentityField, Runtime};
use nanami_client::posix;
use nanami_runtime::{RequestError, Word};

/// Only no-argument getters of the immutable POSIX session belong here.
/// The central handler and the read-only fault peer use the same field order.
pub(super) const GETTERS: [(Word, IdentityField); 4] = [
    (super::SYS_GETUID, IdentityField::RealUser),
    (super::SYS_GETEUID, IdentityField::EffectiveUser),
    (super::SYS_GETGID, IdentityField::RealGroup),
    (super::SYS_GETEGID, IdentityField::EffectiveGroup),
];

pub(super) fn local(ids: nanami_client::vfs::PathCredentials, field: IdentityField) -> Option<Word> {
    if ids == Default::default() { return None; }
    Some(match field {
        IdentityField::RealUser | IdentityField::EffectiveUser => ids.uid as Word,
        IdentityField::RealGroup | IdentityField::EffectiveGroup => ids.gid as Word,
    })
}

/// Translate at the Linux ABI boundary. Permission checks and requests to
/// the filesystem must always use the unchanged backing identity.
pub(super) fn visible_for(runtime: &mut Runtime, pid: Word, field: IdentityField) -> Result<Word, RequestError> {
    let process = runtime.managed_process(pid).ok_or(RequestError::InvalidArgument)?;
    let ns = process.rootfs.user_ids;
    let owner = process.rootfs.credentials;
    let id = read_for(runtime, pid, field)?;
    if ns.serial == 0 { return Ok(id); }
    Ok(match field {
        IdentityField::RealUser | IdentityField::EffectiveUser => ns.user(owner.uid, id as u32),
        IdentityField::RealGroup | IdentityField::EffectiveGroup => ns.group(owner.gid, id as u32),
    } as Word)
}

pub(super) fn read_for(runtime: &mut Runtime, pid: Word, field: IdentityField) -> Result<Word, RequestError> {
    let root = &runtime.managed_process(pid).ok_or(RequestError::InvalidArgument)?.rootfs;
    if root.root_len != 0 {
        // A zero ID is a real guest ID, even on a non-root POSIX connection.
        return Ok(match field {
            IdentityField::RealUser => root.real_credentials.uid,
            IdentityField::EffectiveUser => root.credentials.uid,
            IdentityField::RealGroup => root.real_credentials.gid,
            IdentityField::EffectiveGroup => root.credentials.gid,
        } as Word);
    }
    match local(root.credentials, field) {
        Some(id) => Ok(id),
        None => read(runtime, field),
    }
}

pub(super) fn read(runtime: &mut Runtime, field: IdentityField) -> Result<Word, RequestError> {
    let port = runtime.posix_port;
    runtime
        .identity_cache
        .get_or_query(port, field, || match field {
            IdentityField::RealUser => posix::posix_getuid(port),
            IdentityField::EffectiveUser => posix::posix_geteuid(port),
            IdentityField::RealGroup => posix::posix_getgid(port),
            IdentityField::EffectiveGroup => posix::posix_getegid(port),
        })
}
