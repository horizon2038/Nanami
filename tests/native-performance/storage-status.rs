//! The actual storage SDK decoder and on-screen formatter; only IPC is modeled.
extern crate self as nanami_client;
extern crate self as nanami_runtime;
use std::cell::RefCell;
pub type Word = usize;
pub const OS_RESPONSE_OK: Word = 0;
pub use nanami_uapi::vfs::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestError {
    Status(Word),
    Protocol,
    Transport,
}
struct State {
    report: StorageStatus,
    reply: Result<(Word, Word, Word), RequestError>,
    calls: Vec<(Word, Word, Word)>,
}
thread_local! { static STATE: RefCell<State> = RefCell::new(State {
    report: StorageStatus::default(),
    reply: Ok((0, std::mem::size_of::<StorageStatus>(), 0)), calls: vec![],
}); }
fn call_port(
    port: Word,
    code: Word,
    control: Word,
    a: Word,
    b: Word,
    c: Word,
    words: Word,
) -> Result<(Word, Word, Word), RequestError> {
    assert_eq!((port, a, b, c), (23, 0, 0, 0));
    STATE.with_borrow_mut(|state| {
        state.calls.push((code, control, words));
        state.reply
    })
}
pub mod ipc {
    pub fn process_slot_descriptor(slot: usize) -> usize {
        slot
    }
}
pub mod registry {
    pub fn connect_vfs_service(slot: usize) -> Result<(), super::RequestError> {
        assert_eq!(slot, 23);
        Ok(())
    }
}
#[path = "../../nanami/servers/libs/nanami-client/src/vfs/sync.rs"]
mod sdk;
pub mod vfs {
    pub use super::sdk::{vfs_storage_status, vfs_storage_status_with_owner};
    pub use nanami_uapi::vfs::*;
    pub fn vfs_attach_shared_memory(
        port: usize,
        bytes: usize,
    ) -> Result<(usize, usize), super::RequestError> {
        assert_eq!((port, bytes), (23, 0x1000));
        super::STATE
            .with_borrow(|state| Ok((&state.report as *const StorageStatus as usize, 0x1000)))
    }
}
#[path = "../../nanami/servers/apps/nanami-info/src/storage_info.rs"]
mod output;

#[test]
fn healthy_status_is_a_single_readonly_query_and_does_not_claim_durability() {
    STATE.with_borrow_mut(|state| state.report.dirty_blocks = 7);
    let mut text = String::new();
    output::write(&mut text).unwrap();
    assert!(text.contains("writes enabled: true"));
    assert!(text.contains("dirty blocks retained: 7"));
    assert!(text.contains("writeback failure: none"));
    STATE.with_borrow(|state| {
        assert_eq!(
            state.calls,
            [(VFS_REQUEST_CONTROL, VFS_CONTROL_STORAGE_STATUS, 2)]
        )
    });
}

#[test]
fn each_failure_phase_and_write_extent_are_visible_without_retry() {
    for (operation, label) in [
        (VFS_STORAGE_WRITE_DATA, "data WRITE"),
        (VFS_STORAGE_FLUSH_DATA, "data FLUSH"),
        (VFS_STORAGE_WRITE_METADATA, "metadata WRITE"),
        (VFS_STORAGE_FLUSH_METADATA, "metadata FLUSH"),
    ] {
        STATE.with_borrow_mut(|state| {
            state.report = StorageStatus {
                flags: VFS_STORAGE_WRITEBACK_FAILED,
                operation,
                block: 100,
                blocks: 16,
                status: 5,
                dirty_blocks: 18,
            };
            state.calls.clear();
        });
        let mut text = String::new();
        output::write(&mut text).unwrap();
        assert!(text.contains("writes enabled: false"));
        assert!(text.contains(label));
        assert!(text.contains("status: 0x5"));
        assert!(text.contains("filesystem block: 100 count=16"));
        STATE.with_borrow(|state| assert_eq!(state.calls.len(), 1));
    }
}

#[test]
fn freeze_is_distinct_from_a_latched_writeback_failure() {
    STATE.with_borrow_mut(|state| state.report.flags = VFS_STORAGE_FROZEN);
    let mut text = String::new();
    output::write(&mut text).unwrap();
    assert!(text.contains("writes enabled: false"));
    assert!(text.contains("frozen: true"));
    assert!(text.contains("writeback failure: none"));
}

#[test]
fn sdk_rejects_bad_layout_and_preserves_server_and_transport_errors() {
    for (reply, expected) in [
        (Ok((0, 0, 0)), RequestError::Protocol),
        (
            Ok((0, std::mem::size_of::<StorageStatus>() - 1, 0)),
            RequestError::Protocol,
        ),
        (Ok((1, 0, 0)), RequestError::Status(1)),
        (Err(RequestError::Transport), RequestError::Transport),
    ] {
        STATE.with_borrow_mut(|state| state.reply = reply);
        assert_eq!(sdk::vfs_storage_status(23), Err(expected));
    }
}

#[test]
fn print_the_inode_of_the_failed_write_and_the_sync_report_state() {
    STATE.with_borrow_mut(|state| {
        state.report.flags = VFS_STORAGE_WRITEBACK_FAILED | VFS_STORAGE_SYNC_ERROR_REPORTED;
        state.report.operation = VFS_STORAGE_WRITE_DATA;
        state.reply = Ok((0, std::mem::size_of::<StorageStatus>(), 42));
    });
    let mut text = String::new();
    output::write(&mut text).unwrap();
    assert!(text.contains("failed overwrite inode: 42"));
    assert!(text.contains("sync error reply prepared: true"));
}
