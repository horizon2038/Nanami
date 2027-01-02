extern crate self as a9n_abi;
extern crate self as nanami_runtime;
pub use nanami_uapi as uapi;
pub type Word = usize;
pub type CapabilityDescriptor = Word;
pub const OS_RESPONSE_OK: Word = 0;
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RequestError { Status(Word), Transport, Unsupported, Protocol }
mod constants { pub use nanami_uapi::vfs::*; }
use constants::*;
#[test]
fn descriptor_owner_requests_do_not_select_file_sync() {
    assert!(!matches!(VFS_REQUEST_FSETATTR_AS, VFS_REQUEST_FILE_SYNC_NOTIFY
        | VFS_REQUEST_FILE_SYNC_SUBMIT | VFS_REQUEST_FILE_SYNC_COLLECT));
}

thread_local! {
    static REPLY: std::cell::Cell<Result<(Word,Word,Word),RequestError>> = const { std::cell::Cell::new(Ok((0,16,1))) };
    static CALL: std::cell::Cell<(Word,Word,Word)> = const { std::cell::Cell::new((0,0,0)) };
    static ARGS: std::cell::Cell<[Word;4]> = const { std::cell::Cell::new([0;4]) };
}
fn call_port(_: Word, code: Word, arg0: Word, arg1: Word, arg2: Word, arg3: Word, words: Word)
    -> Result<(Word,Word,Word),RequestError> {
    CALL.with(|call| call.set((code,arg0,words)));
    ARGS.with(|args| args.set([arg0,arg1,arg2,arg3]));
    REPLY.with(|reply| reply.get())
}
#[path = "../../nanami/servers/libs/nanami-client/src/vfs/namespace.rs"]
mod namespace;

#[test]
fn granted_open_entries_keep_token_bits_and_only_legacy_dispatch_rejection_is_unsupported() {
    for code in [VFS_REQUEST_OPEN_ROOTED_GRANTED,
        VFS_REQUEST_OPEN_ROOTED_CURSOR_GRANTED] {
        let call=| | match code {
            VFS_REQUEST_OPEN_ROOTED_GRANTED => namespace::vfs_rooted_open_granted_request(1,64),
            _ => namespace::vfs_rooted_open_cursor_granted_request(1,64),
        };
        let cursor=matches!(code,VFS_REQUEST_OPEN_ROOTED_CURSOR_GRANTED);
        let kind=VFS_FILE_TYPE_REGULAR | (71 << VFS_OPEN_GRANT_TYPE_BITS) | if cursor {VFS_OPEN_CURSOR_TYPE_FLAG} else {0};
        REPLY.with(|r|r.set(Ok((0,19,kind))));assert!(matches!(call(),Ok((19,value)) if value==kind));
        CALL.with(|c|assert_eq!(c.get(),(code,64,2)));
        REPLY.with(|r|r.set(Ok((uapi::os::OS_RESPONSE_INVALID_ARGUMENT,0,0))));
        assert!(matches!(call(),Err(namespace::PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED))));
        REPLY.with(|r|r.set(Ok((VFS_PATH_RESPONSE_ERROR,VFS_PATH_ERROR_IO,0))));
        assert!(matches!(call(),Err(namespace::PathError::Filesystem(VFS_PATH_ERROR_IO))));
    }
}

#[test]
fn transport_and_filesystem_errors_are_not_fallback_signals() {
    REPLY.with(|reply| reply.set(Err(RequestError::Transport)));
    assert!(matches!(namespace::vfs_path_request(1,64),Err(namespace::PathError::Transport(RequestError::Transport))));
    REPLY.with(|reply| reply.set(Ok((VFS_PATH_RESPONSE_ERROR,VFS_PATH_ERROR_IO,0))));
    assert!(matches!(namespace::vfs_path_request(1,64),Err(namespace::PathError::Filesystem(VFS_PATH_ERROR_IO))));
}

#[test]
fn descriptor_attributes_distinguish_caller_from_requested_owner() {
    let caller = PathCredentials { uid: 70001, gid: 0x8765_4321 };
    let value = PathCredentials { uid: u32::MAX, gid: 0x1234_5678 }.pack();
    assert_eq!(PathCredentials::unpack(caller.pack()), caller);
    REPLY.with(|r| r.set(Ok((OS_RESPONSE_OK,0,0))));
    namespace::vfs_fsetattr_as(1, 5, VFS_PATH_CHOWN, value, caller).unwrap();
    CALL.with(|c| assert_eq!(c.get(), (VFS_REQUEST_FSETATTR_AS, 5, 5)));
    ARGS.with(|a| assert_eq!(a.get(), [5, VFS_PATH_CHOWN, value, caller.pack()]));
    REPLY.with(|r| r.set(Ok((VFS_PATH_RESPONSE_ERROR,VFS_PATH_ERROR_PERMISSION,0))));
    assert!(matches!(namespace::vfs_fsetattr_as(2, 13, VFS_PATH_CHMOD, 0o777, caller),
        Err(namespace::PathError::Filesystem(VFS_PATH_ERROR_PERMISSION))));
    CALL.with(|c| assert_eq!(c.get(), (VFS_REQUEST_FSETATTR_AS, 13, 5)));
    ARGS.with(|a| assert_eq!(a.get(), [13, VFS_PATH_CHMOD, 0o777, caller.pack()]));
}
