extern crate self as a9n_abi;
extern crate self as nanami_runtime;
pub use nanami_uapi as uapi;
pub type Word = usize;
pub type CapabilityDescriptor = Word;
pub const OS_RESPONSE_OK: Word = 0;
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RequestError { Status(Word), Transport, Unsupported, Protocol }
mod constants { pub use nanami_uapi::vfs::*; pub use nanami_uapi::posix::*; }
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
#[path = "../../nanami/servers/libs/nanami-client/src/posix/directory.rs"]
mod directory;
#[allow(dead_code)]
#[path = "../../nanami/servers/libs/nanami-client/src/posix/service.rs"]
mod posix_service;
pub fn request_exit_with_status(_: Word, _: Word) -> Result<(), RequestError> { panic!() }
pub fn request_heap(_: Word) -> Result<(Word, Word), RequestError> { panic!() }
pub fn request_mapping_release(_: Word, _: Word) -> Result<(), RequestError> { panic!() }

#[test]
fn vfs_provider_negotiation_preserves_transport_legacy_and_zero_pid_errors() {
    REPLY.with(|reply| reply.set(Ok((OS_RESPONSE_OK,42,0))));
    assert_eq!(posix_service::posix_vfs_provider(1), Ok(42));
    CALL.with(|call| assert_eq!(call.get(), (POSIX_REQUEST_CONTROL, POSIX_CONTROL_VFS_PROVIDER, 2)));
    ARGS.with(|args| assert_eq!(args.get(), [POSIX_CONTROL_VFS_PROVIDER,0,0,0]));
    REPLY.with(|reply| reply.set(Ok((OS_RESPONSE_OK,0,0))));
    assert_eq!(posix_service::posix_vfs_provider(1), Err(RequestError::Protocol));
    REPLY.with(|reply| reply.set(Ok((uapi::os::OS_RESPONSE_INVALID_ARGUMENT,0,0))));
    assert_eq!(posix_service::posix_vfs_provider(1), Err(RequestError::Status(uapi::os::OS_RESPONSE_INVALID_ARGUMENT)));
    REPLY.with(|reply| reply.set(Err(RequestError::Transport)));
    assert_eq!(posix_service::posix_vfs_provider(1), Err(RequestError::Transport));
}

#[test]
fn biased_directory_wire_carries_bias_and_returns_raw_vfs_cookie() {
    REPLY.with(|reply| reply.set(Ok((0,7,20))));
    assert_eq!(directory::posix_read_dir_biased(1,9,16,512,3), Ok((7,20)));
    CALL.with(|call| assert_eq!(call.get(),(POSIX_REQUEST_READ_DIR_BIASED,9,5)));
    ARGS.with(|args| assert_eq!(args.get(),[9,16,512,3]));
}

#[test]
fn genuine_biased_directory_errors_are_distinct_from_old_entry_rejection() {
    REPLY.with(|reply| reply.set(Ok((POSIX_READ_DIR_BIASED_ERROR,uapi::os::OS_RESPONSE_INVALID_ARGUMENT,0))));
    assert_eq!(directory::posix_read_dir_biased(1,9,16,512,3), Err(RequestError::Status(uapi::os::OS_RESPONSE_INVALID_ARGUMENT)));
    REPLY.with(|reply| reply.set(Ok((uapi::os::OS_RESPONSE_INVALID_ARGUMENT,0,0))));
    assert_eq!(directory::posix_read_dir_biased(1,9,16,512,3), Err(RequestError::Unsupported));
    REPLY.with(|reply| reply.set(Err(RequestError::Transport)));
    assert_eq!(directory::posix_read_dir_biased(1,9,16,512,3), Err(RequestError::Transport));
    REPLY.with(|reply| reply.set(Ok((POSIX_READ_DIR_BIASED_ERROR,0,0))));
    assert_eq!(directory::posix_read_dir_biased(1,9,16,512,3), Err(RequestError::Protocol));
}

#[test]
fn rooted_open_uses_a_distinct_request_and_retains_the_reply() {
    REPLY.with(|reply| reply.set(Ok((OS_RESPONSE_OK,16,VFS_FILE_TYPE_REGULAR))));
    assert!(matches!(namespace::posix_rooted_open_request(1,64),Ok((16,VFS_FILE_TYPE_REGULAR))));
    CALL.with(|call| assert_eq!(call.get(),(uapi::posix::POSIX_REQUEST_OPEN_ROOTED,64,2)));
}

#[test]
fn granted_open_entries_keep_token_bits_and_only_legacy_dispatch_rejection_is_unsupported() {
    for code in [POSIX_REQUEST_OPEN_ROOTED_GRANTED,VFS_REQUEST_OPEN_ROOTED_GRANTED,
        POSIX_REQUEST_OPEN_ROOTED_CURSOR_GRANTED,VFS_REQUEST_OPEN_ROOTED_CURSOR_GRANTED] {
        let call=| | match code {
            POSIX_REQUEST_OPEN_ROOTED_GRANTED => namespace::posix_rooted_open_granted_request(1,64),
            VFS_REQUEST_OPEN_ROOTED_GRANTED => namespace::vfs_rooted_open_granted_request(1,64),
            POSIX_REQUEST_OPEN_ROOTED_CURSOR_GRANTED => namespace::posix_rooted_open_cursor_granted_request(1,64),
            _ => namespace::vfs_rooted_open_cursor_granted_request(1,64),
        };
        let cursor=matches!(code,POSIX_REQUEST_OPEN_ROOTED_CURSOR_GRANTED|VFS_REQUEST_OPEN_ROOTED_CURSOR_GRANTED);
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
fn only_legacy_rejection_of_the_new_entry_is_mapped_to_unsupported() {
    REPLY.with(|reply| reply.set(Ok((uapi::os::OS_RESPONSE_INVALID_ARGUMENT,0,0))));
    assert!(matches!(namespace::posix_rooted_open_request(1,64),
        Err(namespace::PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED))));
    assert!(matches!(namespace::posix_path_request(1,64),
        Err(namespace::PathError::Transport(RequestError::Status(uapi::os::OS_RESPONSE_INVALID_ARGUMENT)))));
    CALL.with(|call| assert_eq!(call.get().0,uapi::posix::POSIX_REQUEST_PATH));
}

#[test]
fn transport_and_filesystem_errors_are_not_fallback_signals() {
    REPLY.with(|reply| reply.set(Err(RequestError::Transport)));
    assert!(matches!(namespace::posix_rooted_open_request(1,64),Err(namespace::PathError::Transport(RequestError::Transport))));
    REPLY.with(|reply| reply.set(Ok((VFS_PATH_RESPONSE_ERROR,VFS_PATH_ERROR_IO,0))));
    assert!(matches!(namespace::posix_rooted_open_request(1,64),Err(namespace::PathError::Filesystem(VFS_PATH_ERROR_IO))));
}

#[test]
fn descriptor_attributes_distinguish_caller_from_requested_owner() {
    let caller = PathCredentials { uid: 70001, gid: 0x8765_4321 };
    let value = PathCredentials { uid: u32::MAX, gid: 0x1234_5678 }.pack();
    assert_eq!(PathCredentials::unpack(caller.pack()), caller);
    REPLY.with(|r| r.set(Ok((OS_RESPONSE_OK,0,0))));
    namespace::posix_fsetattr_as(1, 5, VFS_PATH_CHOWN, value, caller).unwrap();
    CALL.with(|c| assert_eq!(c.get(), (POSIX_REQUEST_FSETATTR_AS, 5, 5)));
    ARGS.with(|a| assert_eq!(a.get(), [5, VFS_PATH_CHOWN, value, caller.pack()]));
    REPLY.with(|r| r.set(Ok((VFS_PATH_RESPONSE_ERROR,VFS_PATH_ERROR_PERMISSION,0))));
    assert!(matches!(namespace::vfs_fsetattr_as(2, 13, VFS_PATH_CHMOD, 0o777, caller),
        Err(namespace::PathError::Filesystem(VFS_PATH_ERROR_PERMISSION))));
    CALL.with(|c| assert_eq!(c.get(), (VFS_REQUEST_FSETATTR_AS, 13, 5)));
    ARGS.with(|a| assert_eq!(a.get(), [13, VFS_PATH_CHMOD, 0o777, caller.pack()]));
}
