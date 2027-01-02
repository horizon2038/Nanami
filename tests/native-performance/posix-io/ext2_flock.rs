use super::*;
use vfs::{VFS_FLOCK_EXCLUSIVE as EX, VFS_FLOCK_SHARED as SH, VFS_FLOCK_UNLOCK as UN};

fn peers() -> Ext2Runtime {
    let mut v = runtime(&[]);
    for (handle, pid) in [(9, 16), (10, 16), (11, 17), (12, 18)] {
        v.handles[handle] = FileHandle {
            owner_pid: pid,
            ..v.handles[0]
        };
        v.sessions[pid - 16].active = true;
        v.sessions[pid - 16].pid = pid;
    }
    v
}

fn call(
    v: &mut Ext2Runtime,
    owner: Word,
    handle: Word,
    op: Word,
    wake: Word,
) -> (Word, Word, Word) {
    flock::handle(
        ServiceRequest {
            identifier: owner,
            code: vfs::VFS_REQUEST_FLOCK,
            arg0: handle,
            arg1: op,
            arg2: wake,
            arg3: 0,
        },
        v,
    )
}

thread_local! {
    static PEERS: RefCell<Option<Box<Ext2Runtime>>> = const { RefCell::new(None) };
}

pub(crate) fn reset_flocks() {
    PEERS.with_borrow_mut(|v| *v = Some(Box::new(peers())));
}

pub(crate) fn flock_wire(
    handle: Word,
    op: Word,
    wake: Word,
) -> Result<(Word, Word, Word), RequestError> {
    PEERS.with_borrow_mut(|v| {
        let result = call(v.as_deref_mut().unwrap(), 16, handle, op, wake);
        BACKEND.with_borrow(|backend| backend.result.unwrap_or(Ok(0)).map(|_| result))
    })
}

pub(crate) fn flock_closed(handle: Word) {
    PEERS.with_borrow_mut(|v| {
        if let Some(v) = v {
            file_io::close(v, 16, handle);
        }
    });
}

const HELD: (Word, Word, Word) = (OS_RESPONSE_OK, 1, 0);
const BUSY: (Word, Word, Word) = (OS_RESPONSE_OK, 0, 0);

fn notified() -> Vec<Word> {
    ipc::NOTIFIED.with_borrow_mut(std::mem::take)
}

#[test]
fn separate_controllers_wait_on_the_same_inode_and_retry_after_each_blocker() {
    let mut v = peers();
    assert_eq!(call(&mut v, 16, 9, SH, 1), HELD);
    assert_eq!(call(&mut v, 17, 11, SH, 1), HELD);
    assert_eq!(call(&mut v, 18, 12, EX, 1), BUSY);
    assert_eq!(call(&mut v, 18, 12, EX, 1), BUSY);
    assert!(notified().is_empty());
    assert_eq!(call(&mut v, 16, 9, UN, 1), HELD);
    assert_eq!(notified(), [50]);
    assert_eq!(call(&mut v, 18, 12, EX, 1), BUSY);
    v.frozen_by = Some(16);
    assert_eq!(file_io::close(&mut v, 17, 11).0, OS_RESPONSE_OK);
    assert_eq!(notified(), [50]);
    assert_eq!(call(&mut v, 18, 12, EX, 1), HELD);
    assert_eq!(call(&mut v, 16, 9, EX, 0), BUSY);
    assert_eq!(call(&mut v, 18, 12, UN, 1), HELD);
    assert!(notified().is_empty());
}

#[test]
fn lock_conversion_wakes_other_processes_but_never_a_recycled_peer() {
    let mut v = peers();
    assert_eq!(call(&mut v, 16, 9, EX, 1), HELD);
    assert_eq!(call(&mut v, 17, 11, SH, 1), BUSY);
    assert_eq!(call(&mut v, 18, 12, SH, 1), BUSY);
    v.flocks.detach(1);
    assert_eq!(call(&mut v, 16, 9, SH, 1), HELD);
    assert_eq!(notified(), [50]);
    assert_eq!(call(&mut v, 18, 12, SH, 1), HELD);
    assert_eq!(call(&mut v, 18, 12, EX, 1), BUSY);
    assert_eq!(call(&mut v, 16, 9, EX, 1), HELD);
    assert_eq!(notified(), [50]);
}

#[test]
fn advisory_locks_reject_bad_requests_and_recover_from_dead_owners() {
    let mut v = peers();
    assert_eq!(call(&mut v, 17, 9, EX, 0).0, OS_RESPONSE_INVALID_DESCRIPTOR);
    assert_eq!(call(&mut v, 16, 9, 9, 0).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(call(&mut v, 16, 9, EX, 2).0, OS_RESPONSE_INVALID_ARGUMENT);
    v.handles[10].mode = EXT2_S_IFSOCK;
    assert_eq!(call(&mut v, 16, 10, EX, 1).0, OS_RESPONSE_ILLEGAL_OPERATION);
    assert_eq!(call(&mut v, 16, 9, EX, 0), HELD);
    channel_effects::EFFECTS.with_borrow_mut(|e| e.alive = Err(RequestError::Transport));
    assert_eq!(call(&mut v, 17, 11, SH, 0), BUSY);
    channel_effects::EFFECTS.with_borrow_mut(|e| e.alive = Ok(false));
    assert_eq!(call(&mut v, 17, 11, SH, 0), HELD);
    assert!(notified().is_empty());
}
