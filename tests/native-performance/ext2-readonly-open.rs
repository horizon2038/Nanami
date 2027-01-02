extern crate self as nanami_client;
extern crate self as nanami_runtime;
extern crate alloc;
type Word = usize;
mod vfs { pub use nanami_uapi::vfs::*; }
use vfs::*;
#[path = "../../nanami/servers/core-services/ext2-server/src/path_walk.rs"]
mod path_walk;
use path_walk::{Error, Kind};
#[path = "../../nanami/servers/core-services/ext2-server/src/readonly_open.rs"]
mod readonly_open;

#[test]
fn normal_readonly_open_acquires_once_after_validating_the_whole_reply() {
    for kind in [Kind::File, Kind::Directory] {
        let mut output = [0xaa; 128]; let mut acquired = 0;
        let result = readonly_open::complete(b"/dir/file", Some(kind), 0, false, &mut output, |_| {
            acquired += 1; Ok(Some(7))
        }).unwrap();
        assert_eq!(acquired, 1);
        assert_eq!(result.0, std::mem::size_of::<PathOpenResult>() + 9);
        assert_eq!(&output[..8], &7usize.to_ne_bytes());
        assert_eq!(&output[8..17], b"/dir/file");
        assert_eq!(output[17], 0xaa);
    }
}

#[test]
fn tracked_open_validates_the_stat_prefix_before_acquiring_and_preserves_the_path() {
    let stat = std::mem::size_of::<PathStat>();
    let bytes = stat + std::mem::size_of::<PathOpenResult>() + 5;
    let mut buffer = vec![0xaa; bytes + 2];
    let output = &mut buffer[1..=bytes];
    assert_eq!(readonly_open::complete(b"/file", Some(Kind::File), 0, true,
        &mut output[..bytes-1], |_| panic!("too short")), Err(Error::TooLong));
    assert!(output.iter().all(|b| *b == 0xaa));
    let result = readonly_open::complete(b"/file", Some(Kind::File), 0, true, output, |value| {
        let value = value.unwrap();
        value.metadata.inode = 47;
        value.attributes.uid = 70001;
        Ok(Some(77))
    });
    assert_eq!(result, Ok((bytes, VFS_FILE_TYPE_REGULAR)));
    let value = unsafe { (output.as_ptr() as *const PathStat).read_unaligned() };
    assert_eq!((value.metadata.inode, value.attributes.uid), (47, 70001));
    assert_eq!(&output[stat..stat+8], &77usize.to_ne_bytes());
    assert_eq!(&output[stat+8..], b"/file");
    readonly_open::complete(b"/file", None, 0, true, output, |_| panic!()).unwrap();
    assert!(output[..stat].iter().all(|b| *b == 0));
    assert_eq!(&output[stat..stat+8], &VFS_PATH_OPEN_NONE.to_ne_bytes());
    assert_eq!(buffer[0], 0xaa);
    assert_eq!(buffer[bytes+1], 0xaa);
}

#[test]
fn short_output_or_invalid_flags_cannot_allocate_a_handle_or_publish_bytes() {
    for (path, flags, bytes) in [(b"/file".as_slice(), 0, 12), (b"file", 0, 128),
        (b"/file", VFS_OPEN_CREATE, 128), (b"/fi\0le", 0, 128)] {
        let mut output = vec![0xaa; bytes];
        assert!(readonly_open::complete(path, Some(Kind::File), flags, false, &mut output,
            |_| panic!("must validate before acquisition")).is_err());
        assert!(output.iter().all(|byte| *byte == 0xaa));
    }
}

#[test]
fn missing_symlink_socket_and_directory_mismatch_decline_without_acquiring() {
    for (kind, flags) in [(None, 0), (Some(Kind::Symlink), 0), (Some(Kind::Socket), 0),
        (Some(Kind::File), VFS_OPEN_DIRECTORY)] {
        let mut output = [0; 128];
        readonly_open::complete(b"/name", kind, flags, false, &mut output,
            |_| panic!("declined kinds must not open")).unwrap();
        assert_eq!(&output[..8], &VFS_PATH_OPEN_NONE.to_ne_bytes());
        assert_eq!(&output[8..13], b"/name");
    }
}

#[test]
fn failed_acquisition_does_not_publish_and_full_table_declines_cleanly() {
    let mut output = [0xaa; 128];
    assert_eq!(readonly_open::complete(b"/name", Some(Kind::File), 0, false, &mut output,
        |_| Err(Error::Io)), Err(Error::Io));
    assert!(output.iter().all(|byte| *byte == 0xaa));
    readonly_open::complete(b"/name", Some(Kind::Directory), VFS_OPEN_DIRECTORY,
        false, &mut output, |_| Ok(None)).unwrap();
    assert_eq!(&output[..8], &VFS_PATH_OPEN_NONE.to_ne_bytes());
}

#[path = "../../nanami/servers/core-services/ext2-server/src/rooted_access.rs"]
mod rooted_access;

#[test]
fn create_requires_search_and_write_and_inherits_the_parents_setgid() {
    use rooted_access::permissions;
    let user = PathCredentials { uid: 70_001, gid: 70_002 };
    let parent = PathCredentials { uid: 70_003, gid: 70_004 };
    let inherited = PathCredentials { gid: parent.gid, ..user };
    for mode in [0o776, 0o775, 0o770] {
        assert_eq!(permissions(user, mode, parent, 0o600, false), Err(Error::Access));
    }
    assert_eq!(permissions(user, 0o577, user, 0o600, false), Err(Error::Access));
    assert_eq!(permissions(user, 0o770, PathCredentials { gid: user.gid, ..parent }, 0, false), Ok((user, 0)));
    assert_eq!(permissions(user, 0o2777, parent, 0o700, true), Ok((inherited, 0o2700)));
    assert_eq!(permissions(user, 0o2777, parent, 0o2700, false), Ok((inherited, 0o700)));
    assert_eq!(permissions(user, 0o2770, user, 0o2700, false), Ok((user, 0o2700)));
}

#[test]
fn creation_options_distinguish_mode_zero_from_an_invalid_payload() {
    let file = PathCreate { mode: 0o7777, writable: true, append: true, nonblocking: true, sync: true };
    assert_eq!(PathCreate::decode(file.encode(), false), Some(file));
    assert_eq!(PathCreate::decode(file.encode(), true), None);
    assert_eq!(PathCreate::decode(1 << 16, false), None);
    assert_eq!(PathCreate::decode(0, true), Some(PathCreate::default()));
}

#[test]
fn read_write_flags_cannot_modify_a_different_operation() {
    let options = PathCreate { mode: 0o640, writable: true, ..Default::default() };
    let bits = options.encode();
    for flags in [0, VFS_PATH_TRUNCATE, VFS_PATH_ALLOW_MISSING,
                  VFS_PATH_TRUNCATE | VFS_PATH_ALLOW_MISSING | VFS_PATH_WITH_CREDENTIALS] {
        assert_eq!(PathCreate::from_request(VFS_PATH_OPEN_RDWR, flags, bits), Some(options));
        assert_eq!(PathCreate::from_request(VFS_PATH_OPEN_RDWR, flags, 0), None);
        assert_eq!(PathCreate::from_request(VFS_PATH_OPEN_WRONLY, flags, bits), Some(options));
        assert_eq!(PathCreate::from_request(VFS_PATH_OPEN_WRONLY, flags, 0), None);
    }
    for op in [VFS_PATH_MKDIR, VFS_PATH_CREATE_FILE, VFS_PATH_OPEN_READONLY] {
        assert_eq!(PathCreate::from_request(op, VFS_PATH_TRUNCATE, bits), None);
    }
    assert_eq!(PathCreate::from_request(VFS_PATH_OPEN_RDWR, VFS_PATH_FOLLOW_FINAL, bits), None);
}

#[test]
fn loading_an_image_requires_execute_in_the_callers_class_and_cannot_mutate_it() {
    let op = VFS_PATH_OPEN_EXECUTABLE;
    let caller = PathCredentials { uid: 70_001, gid: 70_002 };
    for flags in [VFS_PATH_FOLLOW_FINAL, VFS_PATH_FOLLOW_FINAL | VFS_PATH_WITH_CREDENTIALS] {
        let access = PathCreate::existing_access(op, flags).unwrap();
        assert_eq!(access, 1);
        assert!(!caller.allows(0o100411, caller.uid, caller.gid, access));
        assert!(caller.allows(0o100100, caller.uid, caller.gid, access));
        assert!(!caller.allows(0o100100, caller.uid, caller.gid, 4));
        assert_eq!(PathCreate::from_request(op, flags, 0), Some(PathCreate::default()));
        assert_eq!(PathCreate::from_request(op, flags | VFS_PATH_ALLOW_MISSING, 0), None);
        assert_eq!(PathCreate::from_request(op, flags | VFS_PATH_TRUNCATE, 0), None);
        assert_eq!(PathCreate::from_request(op, flags, 1 << 12), None);
        assert_eq!(PathCreate::from_request(op, flags, 0o700), None);
    }
}

#[test]
fn readonly_creation_does_not_grant_writes_or_allow_unchecked_truncation() {
    let options = PathCreate { mode: 0o600, ..Default::default() };
    for (flags, mask) in [(VFS_PATH_ALLOW_MISSING, 4), (VFS_PATH_TRUNCATE, 6),
                          (VFS_PATH_ALLOW_MISSING | VFS_PATH_TRUNCATE, 6)] {
        let op = VFS_PATH_OPEN_RDONLY;
        assert_eq!(PathCreate::existing_access(op, flags), Some(mask));
        assert_eq!(PathCreate::from_request(op, flags, options.encode()), Some(options));
        let write = PathCreate { writable: true, ..options };
        assert_eq!(PathCreate::from_request(op, flags, write.encode()), None);
    }
    for flags in [0, VFS_PATH_FOLLOW_FINAL, VFS_PATH_WITH_CREDENTIALS] {
        assert_eq!(PathCreate::from_request(VFS_PATH_OPEN_RDONLY, flags, options.encode()), None);
    }
}

#[test]
fn removal_checks_parent_write_search_sticky_ownership_and_leaf_kind() {
    use rooted_access::check_removal;
    let parent = PathCredentials { uid: 70001, gid: 80001 };
    let member = PathCredentials { uid: 70002, gid: 80001 };
    let other = PathCredentials { uid: 70003, gid: 80002 };
    for bits in [0o750, 0o720, 0o747, 0o700] {
        assert_eq!(check_removal(member, bits, parent, member.uid, Kind::File, false), Err(Error::Access));
    }
    assert_eq!(check_removal(member, 0o770, parent, other.uid, Kind::Symlink, false), Ok(()));
    assert_eq!(check_removal(other, 0o1777, parent, member.uid, Kind::File, false), Err(Error::Permission));
    for allowed in [member, parent, PathCredentials { uid: 0, gid: 0 }] {
        assert_eq!(check_removal(allowed, 0o1777, parent, member.uid, Kind::Directory, true), Ok(()));
        assert_eq!(check_removal(allowed, 0o1777, parent, member.uid, Kind::Directory, false), Err(Error::IsDirectory));
        for kind in [Kind::File, Kind::Symlink, Kind::Socket] {
            assert_eq!(check_removal(allowed, 0o1777, parent, member.uid, kind, true), Err(Error::NotDirectory));
        }
    }
}

#[test]
fn attributes_require_current_ownership_and_preserve_full_width_ids() {
    use rooted_access::{chmod, chown};
    let owner = PathCredentials { uid: 70001, gid: 70002 };
    let foreign = PathCredentials { uid: 70003, gid: 70004 };
    let inherited = PathCredentials { gid: foreign.gid, ..owner };
    let keep = PathCredentials { uid: u32::MAX, gid: u32::MAX };
    let root = PathCredentials::default();
    assert_eq!(chmod(foreign, owner, 0o777), Err(Error::Permission));
    assert_eq!(chmod(owner, owner, 0o2750), Ok(0o2750));
    assert_eq!(chmod(owner, inherited, 0o2750), Ok(0o750));
    assert_eq!(chmod(root, inherited, 0o2750), Ok(0o2750));
    assert_eq!(chown(owner, inherited, keep), Ok(inherited));
    assert_eq!(chown(owner, inherited, owner), Ok(owner));
    assert_eq!(chown(owner, owner, inherited), Err(Error::Permission));
    assert_eq!(chown(foreign, owner, owner), Err(Error::Permission));
    assert_eq!(chown(owner, owner, PathCredentials { uid: 0, ..keep }), Err(Error::Permission));
    assert_eq!(chown(root, owner, foreign), Ok(foreign));
}

#[test]
fn hard_links_require_destination_access_and_a_linkable_source() {
    use rooted_access::check_link;
    let owner = PathCredentials { uid: 70001, gid: 70002 };
    let other = PathCredentials { uid: 70003, gid: 70004 };
    let root = PathCredentials::default();
    for caller in [root, owner, other] {
        assert_eq!(check_link(caller, 0o1777, root, Kind::Directory, 0o777, owner), Err(Error::Permission));
    }
    assert_eq!(check_link(owner, 0o1555, other, Kind::File, 0o600, owner), Err(Error::Access));
    assert_eq!(check_link(owner, 0o1777, root, Kind::Symlink, 0o777, owner), Ok(()));
    assert_eq!(check_link(root, 0o500, owner, Kind::File, 0o4000, owner), Ok(()));
    assert_eq!(check_link(other, 0o1777, root, Kind::File, 0o666, owner), Ok(()));
    for (kind, mode) in [(Kind::File, 0o644), (Kind::Symlink, 0o777), (Kind::Socket, 0o777),
                         (Kind::File, 0o4666), (Kind::File, 0o2777)] {
        assert_eq!(check_link(other, 0o1777, root, kind, mode, owner), Err(Error::Permission));
    }
}
