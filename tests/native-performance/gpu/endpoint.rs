//! Exercise the real shared provider state machine, with instrumented
//! resource callbacks and host aliases. No hardware claims use these tests.
use super::mock::{self, provider::endpoint::*};
use crate::{RequestError, Word};
use nanami_uapi::{alter::venus as codec, gpu::venus::*};

const P: usize = codec::PAGE;
const OWNER: Word = 3;
const PEER: Word = 4;
const CAP_LEN: usize = 32 + codec::EXTENSION_BYTES;

pub(super) fn caps() -> [u8; CAP_LEN] {
    let mut bytes = [0; CAP_LEN];
    for (i, value) in [1u32, 1 << 22, 1, 2, 1, 0x43].into_iter().enumerate() {
        bytes[i * 4..][..4].copy_from_slice(&value.to_le_bytes());
    }
    bytes[20 + codec::EXTENSION_BYTES] = 1;
    bytes
}

#[derive(Default)]
struct Backend {
    command: Vec<u32>,
    invalid_stream: bool,
    partial_import: bool,
    fail_owner: bool,
    fail_peer: bool,
    closes: Vec<u32>,
}

#[derive(Default)]
struct State {
    id: u32,
    owner: bool,
    peer: bool,
    pages: [Word; 2],
}

impl Driver for Backend {
    type Context = State;
    fn usage(&self, c: &State) -> Option<nanami_uapi::gpu::renderer::ClientUsage> {
        Some(nanami_uapi::gpu::renderer::ClientUsage { completed: c.id, ..Default::default() })
    }
    fn open(
        &mut self,
        c: &mut State,
        _: usize,
        id: u32,
        owner: Word,
    ) -> Result<Stream, RequestError> {
        assert_eq!(c.id, 0, "reused a pinned slot");
        assert_ne!(owner, 0);
        c.id = id;
        c.owner = true;
        Ok(Stream {
            resource: id,
            ring: P,
            reply: if self.invalid_stream { P } else { 2 * P },
        })
    }
    fn submit(&mut self, c: &mut State, command: &[u32]) -> Result<(), RequestError> {
        assert!(c.owner);
        self.command.extend_from_slice(command);
        Ok(())
    }
    fn export(&mut self, c: &mut State, blob: u64, bytes: Word) -> Result<(), RequestError> {
        assert!(c.owner);
        assert_eq!((blob, bytes), (21, 2 * P));
        c.pages = [11 * P, 13 * P];
        Ok(())
    }
    fn lend<'a>(
        &mut self,
        c: &'a mut State,
        role: Role,
        peer: Word,
        bytes: Word,
    ) -> Result<Pages<'a>, RequestError> {
        assert_eq!(bytes, 2 * P);
        assert!(c.owner);
        match role {
            Role::Owner => Ok(Pages::Linear(4 * P)),
            Role::Consumer => {
                assert!(!c.peer);
                c.peer = true;
                assert_eq!(peer, PEER);
                if self.partial_import {
                    return Err(RequestError::Transport);
                }
                Ok(Pages::Scatter(&c.pages))
            }
        }
    }
    fn revoke(&mut self, c: &mut State, role: Role) -> Result<(), RequestError> {
        match role {
            Role::Owner if self.fail_owner => return Err(RequestError::Transport),
            Role::Consumer if self.fail_peer => return Err(RequestError::Transport),
            Role::Owner => c.owner = false,
            Role::Consumer => c.peer = false,
        }
        Ok(())
    }
    fn close(&mut self, c: &mut State) -> Result<(), RequestError> {
        assert!(!c.peer && !c.owner);
        assert_ne!(c.id, 0);
        self.closes.push(c.id);
        *c = State::default();
        Ok(())
    }
}

fn setup() -> (Server<State>, Backend) {
    mock::reset();
    (Server::new(&caps(), 1), Backend::default())
}

fn exported() -> (Server<State>, Backend, Word) {
    let (mut s, mut d) = setup();
    let (id, control) = s.request(&mut d, OWNER, [OPEN, 0, 0, 0]).unwrap();
    s.request(&mut d, OWNER, [EXPORT, id, 21, 2 * P]).unwrap();
    unsafe {
        let pages = core::slice::from_raw_parts((control + CONTROL) as *const Word, 2);
        assert_eq!(pages, &[4 * P, 5 * P]);
        // A publisher cannot forge the consumer's scatter list.
        core::ptr::write_bytes((control + CONTROL) as *mut u8, 0xff, 16);
    }
    assert!(mock::release_if_owned(control, P));
    s.request(&mut d, OWNER, [GRANT, id, PEER, 2 * P]).unwrap();
    (s, d, id)
}

#[test]
fn a_staging_loan_does_not_share_native_engine_accounting() {
    let (mut s, mut d, id) = exported();
    let request = [USAGE, id, 0, 0];
    assert_eq!(s.request(&mut d, OWNER, request), Ok((id, 0)));
    assert!(s.request(&mut d, PEER, request).is_err());
    assert!(s.request(&mut d, OWNER, [USAGE, id, PEER, 0]).is_err());
    s.request(&mut d, OWNER, [CLOSE, id, 0, 0]).unwrap();
    assert!(s.request(&mut d, OWNER, request).is_err());
}

#[test]
fn compatible_caps_and_typed_controls_only() {
    let mut c = caps();
    assert_eq!(Server::<State>::new(&c, SLOTS + 1).count(), SLOTS);
    for i in [0, 6, 8, 12, 16, 20 + codec::EXTENSION_BYTES, CAP_LEN - 4] {
        c[i] ^= match i {
            6 => 64,
            12 => 2,
            _ => 1,
        };
        assert_eq!(Server::<State>::new(&c, 1).count(), 0);
        c = caps();
    }
    for size in 0..24 + codec::EXTENSION_BYTES {
        assert!(!compatible(&c[..size]));
    }
    let (mut s, mut d) = setup();
    assert_eq!(
        s.request(&mut d, OWNER, [QUERY, 0, 0, 0]).unwrap(),
        (VERSION, codec::MAX_CONTROL)
    );
    for a in [
        [0, 0, 0, 0],
        [QUERY, 1, 0, 0],
        [OPEN, 0, 0, 1],
        [OPEN ^ (1 << 32), 0, 0, 0],
    ] {
        assert!(s.request(&mut d, OWNER, a).is_err());
    }
    assert!(s.request(&mut d, 0, [OPEN, 0, 0, 0]).is_err());
    let (id, addr) = s.request(&mut d, OWNER, [OPEN, 0, 0, 0]).unwrap();
    let control = (addr + CONTROL) as *mut u32;
    unsafe {
        assert_eq!(control.read(), 0x43);
        control.write(41);
        control.add(1).write(42);
    }
    for a in [
        [SUBMIT, id, 0, 3],
        [SUBMIT, id, 0, 0],
        [SUBMIT, id, 0, codec::MAX_CONTROL + 4],
        [SUBMIT, id, 7, 4],
        [EXPORT, id, 0, P],
        [EXPORT, id, 21, P - 1],
        [EXPORT, id, 21, STAGING + P],
        [GRANT, id, PEER, P],
    ] {
        assert!(s.request(&mut d, OWNER, a).is_err());
    }
    assert!(s.request(&mut d, PEER, [SUBMIT, id, 0, 8]).is_err());
    s.request(&mut d, OWNER, [SUBMIT, id, 0, 8]).unwrap();
    assert_eq!(d.command, [41, 42]);
    s.request(&mut d, OWNER, [CLOSE, id, 0, 0]).unwrap();
    assert!(s.idle());
    assert!(mock::release_if_owned(addr, P));
}

#[test]
fn grant_is_single_use_and_owner_death_pins_only_the_accepted_loan() {
    let (mut s, mut d, id) = exported();
    for (peer, a) in [
        (PEER + 1, [IMPORT, id, OWNER, 2 * P]),
        (PEER, [IMPORT, id, OWNER + 7, 2 * P]),
        (PEER, [IMPORT, id, OWNER, P]),
        (OWNER, [GRANT, id, PEER + 1, 2 * P]),
        (OWNER, [EXPORT, id, 21, 2 * P]),
        (PEER, [RELEASE, id, 0, 0]),
    ] {
        assert!(s.request(&mut d, peer, a).is_err());
    }
    let (addr, count) = s.request(&mut d, PEER, [IMPORT, id, OWNER, 2 * P]).unwrap();
    assert_eq!(count, 2);
    assert_eq!(
        unsafe { core::slice::from_raw_parts(addr as *const Word, 2) },
        &[11 * P, 13 * P]
    );
    assert!(mock::release_if_owned(addr, P));
    assert!(s.request(&mut d, PEER, [IMPORT, id, OWNER, 2 * P]).is_err());
    assert!(s.request(&mut d, PEER + 1, [RELEASE, id, 0, 0]).is_err());
    mock::FAKE.with_borrow_mut(|m| m.dead_owners.insert(OWNER));
    assert!(s.request(&mut d, 9, [OPEN, 0, 0, 0]).is_err());
    assert!(d.closes.is_empty());
    assert!(s.request(&mut d, OWNER, [SUBMIT, id, 0, 4]).is_err());
    s.request(&mut d, PEER, [RELEASE, id, 0, 0]).unwrap();
    assert_eq!(d.closes, [id as u32]);
    assert!(s.idle());
    let (next, _) = s.request(&mut d, 9, [OPEN, 0, 0, 0]).unwrap();
    assert_ne!(next, id);
    assert!(s.request(&mut d, PEER, [RELEASE, id, 0, 0]).is_err());
    s.request(&mut d, 9, [CLOSE, next, 0, 0]).unwrap();
}

#[test]
fn incomplete_import_can_retry_revoke_without_a_peer_acknowledgement() {
    let (mut s, mut d, id) = exported();
    d.partial_import = true;
    d.fail_peer = true;
    assert!(s.request(&mut d, PEER, [IMPORT, id, OWNER, 2 * P]).is_err());
    assert!(s.request(&mut d, OWNER, [OPEN, 0, 0, 0]).is_err());
    assert!(d.closes.is_empty());
    d.fail_peer = false;
    let (next, _) = s.request(&mut d, OWNER, [OPEN, 0, 0, 0]).unwrap();
    assert_eq!(d.closes, [id as u32]);
    s.request(&mut d, OWNER, [CLOSE, next, 0, 0]).unwrap();
}

#[test]
fn consumer_death_and_partial_owner_revoke_do_not_allow_premature_reuse() {
    let (mut s, mut d, id) = exported();
    s.request(&mut d, PEER, [IMPORT, id, OWNER, 2 * P]).unwrap();
    mock::FAKE.with_borrow_mut(|m| m.dead_owners.insert(PEER));
    d.fail_owner = true;
    assert!(s.request(&mut d, OWNER, [CLOSE, id, 0, 0]).is_err());
    assert!(s.request(&mut d, OWNER, [OPEN, 0, 0, 0]).is_err());
    assert!(d.closes.is_empty());
    d.fail_owner = false;
    d.invalid_stream = true;
    assert!(s.request(&mut d, OWNER, [OPEN, 0, 0, 0]).is_err());
    assert_eq!(d.closes, [id as u32, id as u32 + 1]);
    assert!(s.idle());
}
