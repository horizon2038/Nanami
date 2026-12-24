//! The real runtime transport with modeled replies and explicit call ordering.
use nanami_uapi::{os::*, RequestError, Word};
use std::sync::Mutex;

#[path = "../../nanami/servers/libs/nanami-runtime/src/vm_worker.rs"]
mod vm_worker;

const PID: Word = 42;
const BASE: Word = 1 << 32;
const SLOT: Word = 38;
const PORT: Word = 271;
type Response = Result<(Word, Word, Word), RequestError>;
static CALLS: Mutex<Vec<Word>> = Mutex::new(Vec::new());
static RESPONSE: Mutex<Response> = Mutex::new(Ok((OS_RESPONSE_OK, 1, 0)));
static BIND_VERSION: Mutex<Word> = Mutex::new(VM_WORKER_VERSION);

mod ipc {
    pub fn process_slot_descriptor(slot: usize) -> usize {
        assert_eq!(slot, super::SLOT);
        super::PORT
    }
}

fn call_os_port(code: Word, a: Word, b: Word, c: Word, d: Word, words: u8) -> Response {
    CALLS.lock().unwrap().push(code);
    assert_eq!((c, d, words), (0, 0, 3));
    match code {
        OS_REQUEST_VM_WORKER_BIND => {
            assert_eq!((a, b), (SLOT, VM_WORKER_VERSION));
            if b != *BIND_VERSION.lock().unwrap() {
                return Ok((OS_RESPONSE_INVALID_ARGUMENT, 0, 0));
            }
            Ok((OS_RESPONSE_OK, VM_WORKER_VERSION, 1))
        }
        OS_REQUEST_VM_WORKER_GRANT => {
            assert_eq!((a, b), (PID, BASE));
            Ok((OS_RESPONSE_OK, 1, 0))
        }
        _ => panic!("unexpected primary operation"),
    }
}

fn call_port(
    port: Word,
    code: Word,
    pid: Word,
    va: Word,
    op: Word,
    window: Word,
    words: u8,
) -> Response {
    if code == OS_REQUEST_VM_WORKER_GRANT {
        assert_eq!((port, pid, va, op, window, words), (PORT, PID, BASE, 0, 0, 3));
        CALLS.lock().unwrap().push(code);
        return RESPONSE.lock().unwrap().clone();
    }
    if matches!(code, OS_REQUEST_PROCESS_MAP_INITIALIZED_PROTECTED | OS_REQUEST_PROCESS_MAPPING_PROTECT) {
        assert_eq!((port, pid, words), (PORT, PID, 5));
        if code == OS_REQUEST_PROCESS_MAPPING_PROTECT {
            assert_eq!((va, op, window), (BASE, 8192, OS_MAPPING_PROTECT_BACKED_ONLY | 1));
        } else {
            assert_eq!((va, op, window), (8192, BASE, BASE + 4096));
        }
        CALLS.lock().unwrap().push(code);
        return RESPONSE.lock().unwrap().clone();
    }
    if code == OS_REQUEST_MAPPING_RELEASE {
        assert_eq!((port, pid, va, op, window, words),
                   (PORT, BASE, 8192, PID, OS_MAPPING_RELEASE_ALLOW_HOLES, 5));
        CALLS.lock().unwrap().push(code);
        return RESPONSE.lock().unwrap().clone();
    }
    if code == OS_REQUEST_PROCESS_POPULATE_SNAPSHOT {
        assert_eq!((port, pid, va, op), (PORT, PID, BASE, 4));
        assert_eq!(words, if window == 0 { 4 } else { 5 });
        CALLS.lock().unwrap().push(code);
        return RESPONSE.lock().unwrap().clone();
    }
    if code == OS_REQUEST_PROCESS_FORK {
        assert_eq!((port, pid, va, op, words), (PORT, PID, SLOT, 4, 5));
        CALLS.lock().unwrap().push(code);
        return RESPONSE.lock().unwrap().clone();
    }
    if code == OS_REQUEST_MAPPING_RELEASE_VIEWS {
        assert_eq!((port, pid, va, op, words), (PORT, BASE, 3, 0, 5));
        CALLS.lock().unwrap().push(code);
        return RESPONSE.lock().unwrap().clone();
    }
    assert_eq!(
        (port, code, pid, va, words),
        (PORT, OS_REQUEST_VM_WORKER_PAGE, PID, BASE, 5)
    );
    CALLS.lock().unwrap().push(op);
    RESPONSE.lock().unwrap().clone()
}

#[test]
fn cold_miss_then_single_grant_and_no_replay_of_uncertain_mutations() {
    let revoke = || vm_worker::supervisor(OS_REQUEST_MAPPING_RELEASE_VIEWS, BASE, 3, 0, 0, 5);
    let populate = |pid, window, words|
        vm_worker::supervisor(OS_REQUEST_PROCESS_POPULATE_SNAPSHOT, pid, BASE, 4, window, words);
    let grant = |words| vm_worker::supervisor(OS_REQUEST_VM_WORKER_GRANT, PID, BASE, 0, 0, words);
    *BIND_VERSION.lock().unwrap() = 6;
    vm_worker::bind_vm_worker(SLOT).unwrap();
    assert!(!vm_worker::vm_worker_bound());
    assert_eq!(grant(3), Ok(None));
    assert_eq!(revoke(), Ok(None));
    assert_eq!(vm_worker::supervisor(OS_REQUEST_PROCESS_MAP_INITIALIZED_PROTECTED,
        PID, 8192, BASE, BASE + 4096, 5), Ok(None));
    assert_eq!(populate(PID, 0, 4), Ok(None));
    assert_eq!(*CALLS.lock().unwrap(), [OS_REQUEST_VM_WORKER_BIND]);
    CALLS.lock().unwrap().clear();
    *BIND_VERSION.lock().unwrap() = VM_WORKER_VERSION;
    let new = || vm_worker::page(PID, BASE, 4096, VM_PAGE_NEW, 3);
    assert_eq!(new(), Ok(false));
    vm_worker::bind_vm_worker(SLOT).unwrap();
    assert!(vm_worker::vm_worker_bound());
    assert_eq!(new(), Ok(false));
    assert_eq!(new(), Ok(true));
    let release = || vm_worker::page(PID, BASE, 4096, VM_PAGE_RELEASE, 0);
    assert_eq!(release(), Ok(true));
    *RESPONSE.lock().unwrap() = Err(RequestError::Protocol);
    assert_eq!(new(), Err(RequestError::Protocol));
    *RESPONSE.lock().unwrap() = Ok((OS_RESPONSE_OK, 2, 0));
    assert_eq!(new(), Err(RequestError::Protocol));
    *RESPONSE.lock().unwrap() = Ok((OS_RESPONSE_OK, 0, 0));
    assert_eq!(release(), Ok(false));
    assert_eq!(vm_worker::page(PID, BASE, 8192, VM_PAGE_NEW, 3), Ok(false));
    assert_eq!(
        vm_worker::page(PID + 1, BASE, 4096, VM_PAGE_RELEASE, 0),
        Ok(false)
    );
    assert_eq!(
        *CALLS.lock().unwrap(),
        [
            OS_REQUEST_VM_WORKER_BIND,
            OS_REQUEST_VM_WORKER_GRANT,
            VM_PAGE_NEW,
            VM_PAGE_RELEASE,
            VM_PAGE_NEW,
            VM_PAGE_NEW,
            VM_PAGE_RELEASE
        ]
    );
    CALLS.lock().unwrap().clear();
    // A grant can reserve frames and capability slots. Only an explicit
    // pre-dispatch refusal lets the caller try the primary.
    assert_eq!(grant(2), Ok(None));
    assert_eq!(grant(4), Ok(None));
    *RESPONSE.lock().unwrap() = Ok((VM_WORKER_DECLINED, 0, 0));
    assert_eq!(grant(3), Ok(None));
    for reply in [(OS_RESPONSE_OK, 1, 0), (OS_RESPONSE_OK, 0, 0),
                  (OS_RESPONSE_PERMISSION_DENIED, 0, 0), (VM_WORKER_DECLINED, 1, 0)] {
        *RESPONSE.lock().unwrap() = Ok(reply);
        assert_eq!(grant(3), Ok(Some(reply)));
    }
    *RESPONSE.lock().unwrap() = Err(RequestError::Protocol);
    assert_eq!(grant(3), Err(RequestError::Protocol));
    assert_eq!(*CALLS.lock().unwrap(), [OS_REQUEST_VM_WORKER_GRANT; 6]);
    CALLS.lock().unwrap().clear();
    assert_eq!(vm_worker::supervisor(OS_REQUEST_PROCESS_POPULATE_SNAPSHOT,
        0, 0, 0, OS_SNAPSHOT_WINDOW, 5), Ok(None));
    assert_eq!(populate(PID, 0, 3), Ok(None));
    assert!(CALLS.lock().unwrap().is_empty());
    let window = snapshot_window(BASE, BASE, BASE + 4096).unwrap();
    *RESPONSE.lock().unwrap() = Ok((VM_WORKER_DECLINED, 0, 0));
    assert_eq!(populate(PID, 0, 4), Ok(None));
    for reply in [(OS_RESPONSE_OK, 1, 0), (OS_RESPONSE_OK, 0, 0),
                  (OS_RESPONSE_PERMISSION_DENIED, 0, 0), (VM_WORKER_DECLINED, 0, 1)] {
        *RESPONSE.lock().unwrap() = Ok(reply);
        assert_eq!(populate(PID, window, 5), Ok(Some(reply)));
    }
    *RESPONSE.lock().unwrap() = Err(RequestError::Protocol);
    assert_eq!(populate(PID, window, 5), Err(RequestError::Protocol));
    assert_eq!(*CALLS.lock().unwrap(), [OS_REQUEST_PROCESS_POPULATE_SNAPSHOT; 6]);
    CALLS.lock().unwrap().clear();
    let release = |target, flags, words|
        vm_worker::supervisor(OS_REQUEST_MAPPING_RELEASE, BASE, 8192, target, flags, words);
    for (target, flags, words) in [(0, 0, 3), (PID, 0, 4), (0, 1, 5), (PID, 0, 5), (PID, 3, 5)] {
        assert_eq!(release(target, flags, words), Ok(None));
    }
    assert!(CALLS.lock().unwrap().is_empty());
    let sparse = || release(PID, OS_MAPPING_RELEASE_ALLOW_HOLES, 5);
    *RESPONSE.lock().unwrap() = Ok((VM_WORKER_DECLINED, 0, 0));
    assert_eq!(sparse(), Ok(None));
    for reply in [(OS_RESPONSE_OK, 0, 0), (OS_RESPONSE_FATAL, 0, 0),
                  (OS_RESPONSE_PERMISSION_DENIED, 0, 0), (VM_WORKER_DECLINED, 1, 0)] {
        *RESPONSE.lock().unwrap() = Ok(reply);
        assert_eq!(sparse(), Ok(Some(reply)));
    }
    *RESPONSE.lock().unwrap() = Err(RequestError::Protocol);
    assert_eq!(sparse(), Err(RequestError::Protocol));
    assert_eq!(*CALLS.lock().unwrap(), [OS_REQUEST_MAPPING_RELEASE; 6]);
    CALLS.lock().unwrap().clear();
    let fork = || vm_worker::supervisor(OS_REQUEST_PROCESS_FORK, PID, SLOT, 4, 0, 5);
    for code in [OS_REQUEST_PROCESS_FORK, OS_REQUEST_PROCESS_PRIVATE_WRITE, OS_REQUEST_EXIT] {
        assert_eq!(vm_worker::supervisor(code, PID, SLOT, 4, 0, 2), Ok(None));
    }
    assert!(CALLS.lock().unwrap().is_empty());
    *RESPONSE.lock().unwrap() = Ok((VM_WORKER_DECLINED, 0, 0));
    assert_eq!(fork(), Ok(None));
    for response in [(OS_RESPONSE_OK, 221, 0), (VM_WORKER_DECLINED, 1, 0),
                     (OS_RESPONSE_PERMISSION_DENIED, 0, 0), (OS_RESPONSE_FATAL, 0, 0)] {
        *RESPONSE.lock().unwrap() = Ok(response);
        assert_eq!(fork(), Ok(Some(response)));
    }
    *RESPONSE.lock().unwrap() = Err(RequestError::Protocol);
    assert_eq!(fork(), Err(RequestError::Protocol));
    assert_eq!(*CALLS.lock().unwrap(), [OS_REQUEST_PROCESS_FORK; 6]);
    CALLS.lock().unwrap().clear();
    assert_eq!(revoke(), Err(RequestError::Protocol));
    *RESPONSE.lock().unwrap() = Ok((VM_WORKER_DECLINED, 0, 0));
    assert_eq!(revoke(), Ok(None));
    for response in [(OS_RESPONSE_OK, 0b101, 3), (OS_RESPONSE_FATAL, 0, 0),
                     (VM_WORKER_DECLINED, 0, 3)] {
        *RESPONSE.lock().unwrap() = Ok(response);
        assert_eq!(revoke(), Ok(Some(response)));
    }
    assert_eq!(*CALLS.lock().unwrap(), [OS_REQUEST_MAPPING_RELEASE_VIEWS; 5]);
    for (code, a, b, c) in [
        (OS_REQUEST_PROCESS_MAP_INITIALIZED_PROTECTED, 8192, BASE, BASE + 4096),
        (OS_REQUEST_PROCESS_MAPPING_PROTECT, BASE, 8192, OS_MAPPING_PROTECT_BACKED_ONLY | 1),
    ] {
        CALLS.lock().unwrap().clear();
        let invoke = |words| vm_worker::supervisor(code, PID, a, b, c, words);
        assert_eq!(invoke(4), Ok(None));
        *RESPONSE.lock().unwrap() = Ok((VM_WORKER_DECLINED, 0, 0));
        assert_eq!(invoke(5), Ok(None));
        for response in [(OS_RESPONSE_OK, BASE, 8192), (OS_RESPONSE_PERMISSION_DENIED, 0, 0),
                         (VM_WORKER_DECLINED, 0, 1)] {
            *RESPONSE.lock().unwrap() = Ok(response);
            assert_eq!(invoke(5), Ok(Some(response)));
        }
        *RESPONSE.lock().unwrap() = Err(RequestError::Protocol);
        assert_eq!(invoke(5), Err(RequestError::Protocol));
        assert_eq!(*CALLS.lock().unwrap(), [code; 5]);
    }
}
