//! Production cache and Linux getter adapter; POSIX transport is modeled.
extern crate self as nanami_client;
extern crate self as nanami_runtime;

pub type Word = usize;
#[cfg(target_arch = "x86_64")]
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/arch/x86_64.rs"]
#[allow(dead_code)]
mod syscalls;
#[cfg(target_arch = "aarch64")]
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/arch/aarch64.rs"]
#[allow(dead_code)]
mod syscalls;
use syscalls::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestError {
    InvalidArgument,
    Io,
}

#[path = "../../nanami/servers/apps/alter/shared/src/common/state/identity_cache.rs"]
mod identity_cache;

pub mod vfs { pub use nanami_uapi::vfs::PathCredentials; }
#[path = "../../nanami/servers/apps/alter/shared/src/common/user_ids.rs"]
#[allow(dead_code)]
mod user_ids;
pub mod state {
    #[derive(Clone, Copy, Default)]
    pub struct Rootfs {
        pub user_ids: crate::user_ids::UserIds,
        pub credentials: super::vfs::PathCredentials,
        pub real_credentials: super::vfs::PathCredentials,
        pub root_len: usize,
    }
    #[derive(Clone, Copy, Default)]
    pub struct Process { pub rootfs: Rootfs }
    pub use super::identity_cache::{IdentityCache, IdentityField};
    use super::Word;

    pub struct Runtime {
        pub processes: [Process; 2],
        pub posix_port: Word,
        pub identity_cache: IdentityCache,
    }
    impl Runtime {
        pub fn managed_process(&self, pid: Word) -> Option<&Process> { self.processes.get(pid) }
        pub fn new(port: Word) -> Self {
            Self {
                processes: [Process::default(); 2],
                posix_port: port,
                identity_cache: IdentityCache::new(),
            }
        }
    }
}

pub mod posix {
    use super::{RequestError, Word};
    use std::cell::RefCell;
    #[derive(Default)]
    pub struct Mock {
        pub calls: Vec<(Word, usize)>,
        pub failures: usize,
        pub generation: Word,
    }
    thread_local! {
        pub static MOCK: RefCell<Mock> = RefCell::new(Mock::default());
    }
    fn query(port: Word, field: usize) -> Result<Word, RequestError> {
        MOCK.with(|mock| {
            let mut mock = mock.borrow_mut();
            mock.calls.push((port, field));
            if mock.failures != 0 {
                mock.failures -= 1;
                return Err(RequestError::Io);
            }
            Ok(port * 100 + field + mock.generation)
        })
    }
    pub fn posix_getuid(port: Word) -> Result<Word, RequestError> {
        query(port, 0)
    }
    pub fn posix_geteuid(port: Word) -> Result<Word, RequestError> {
        query(port, 1)
    }
    pub fn posix_getgid(port: Word) -> Result<Word, RequestError> {
        query(port, 2)
    }
    pub fn posix_getegid(port: Word) -> Result<Word, RequestError> {
        query(port, 3)
    }
}

#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/identity.rs"]
mod identity;
use state::{IdentityCache, IdentityField, Runtime};

fn fields() -> [IdentityField; 4] {
    [
        IdentityField::RealUser,
        IdentityField::EffectiveUser,
        IdentityField::RealGroup,
        IdentityField::EffectiveGroup,
    ]
}

#[test]
fn cold_fields_query_their_exact_identity_once_and_warm_reads_are_local() {
    let mut runtime = Runtime::new(7);
    for _ in 0..10_000 {
        for (index, field) in fields().into_iter().enumerate() {
            assert_eq!(identity::read(&mut runtime, field), Ok(700 + index));
        }
    }
    posix::MOCK.with(|mock| assert_eq!(mock.borrow().calls, [(7, 0), (7, 1), (7, 2), (7, 3)]));
}

#[test]
fn a_failed_field_is_retried_without_discarding_other_valid_fields() {
    let mut runtime = Runtime::new(4);
    assert_eq!(
        identity::read(&mut runtime, IdentityField::RealUser),
        Ok(400)
    );
    posix::MOCK.with(|mock| mock.borrow_mut().failures = 1);
    assert_eq!(
        identity::read(&mut runtime, IdentityField::EffectiveUser),
        Err(RequestError::Io)
    );
    assert_eq!(
        identity::read(&mut runtime, IdentityField::RealUser),
        Ok(400)
    );
    assert_eq!(
        identity::read(&mut runtime, IdentityField::EffectiveUser),
        Ok(401)
    );
    assert_eq!(
        identity::read(&mut runtime, IdentityField::EffectiveUser),
        Ok(401)
    );
    posix::MOCK.with(|mock| assert_eq!(mock.borrow().calls, [(4, 0), (4, 1), (4, 1)]));
}

#[test]
fn a_different_connection_invalidates_every_cached_field() {
    let mut runtime = Runtime::new(3);
    for field in fields() {
        identity::read(&mut runtime, field).unwrap();
    }
    runtime.posix_port = 9;
    for (index, field) in fields().into_iter().enumerate() {
        assert_eq!(identity::read(&mut runtime, field), Ok(900 + index));
    }
    posix::MOCK.with(|mock| assert_eq!(mock.borrow().calls.len(), 8));
}

#[test]
fn same_descriptor_rebinding_explicitly_clears_the_old_session_snapshot() {
    let mut runtime = Runtime::new(3);
    assert_eq!(
        identity::read(&mut runtime, IdentityField::RealUser),
        Ok(300)
    );
    posix::MOCK.with(|mock| mock.borrow_mut().generation = 40);
    runtime.identity_cache.clear();
    assert_eq!(
        identity::read(&mut runtime, IdentityField::RealUser),
        Ok(340)
    );
    posix::MOCK.with(|mock| assert_eq!(mock.borrow().calls.len(), 2));
}

#[test]
fn independent_runtimes_do_not_share_cached_identity_state() {
    let mut a = Runtime::new(8);
    let mut b = Runtime::new(8);
    identity::read(&mut a, IdentityField::RealUser).unwrap();
    identity::read(&mut b, IdentityField::RealUser).unwrap();
    posix::MOCK.with(|mock| assert_eq!(mock.borrow().calls, [(8, 0), (8, 0)]));
}

#[test]
fn zero_identity_is_a_value_not_an_empty_cache_sentinel() {
    let mut cache = IdentityCache::new();
    assert_eq!(
        cache.get_or_query::<()>(1, IdentityField::RealUser, || Ok(0)),
        Ok(0)
    );
    assert_eq!(
        cache.get_or_query::<()>(1, IdentityField::RealUser, || panic!("warm query")),
        Ok(0)
    );
    assert!(std::mem::size_of::<IdentityCache>() <= 6 * std::mem::size_of::<Word>());
}

#[test]
fn peer_only_snapshots_resolved_fields_of_the_current_session() {
    let mut cache = state::IdentityCache::new();
    for (number, field) in identity::GETTERS {
        assert_eq!(cache.cached(5, field), None);
        cache.get_or_query(5, field, || Ok::<_, ()>(number)).unwrap();
        assert_eq!(cache.cached(5, field), Some(number));
        assert_eq!(cache.cached(9, field), None);
    }
    cache.clear();
    assert!(identity::GETTERS.iter().all(|(_, field)| cache.cached(5, *field).is_none()));
}

#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/priority_bound.rs"]
mod bounds;
use bounds::priority_bound;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/fixed_abi.rs"]
mod fixed_abi;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/local_calls.rs"]
mod local;

impl<F: FnMut(Word) -> Word> local::UserMemory for F {
    fn load(&mut self, address: Word) -> Word { self(address) }
    fn store_byte(&mut self, _: Word, _: u8) { panic!("input wrote guest memory") }
    fn store(&mut self, _: Word, _: Word) { panic!("input wrote guest memory") }
}

#[derive(Default)]
struct Guest {
    cpu_mask: Word,
    shared_files: bool,
    groups: Vec<u32>,
    ids: Option<[Word; 3]>,
    settings: local::Settings,
    clock: local::Clock,
}

impl local::View for Guest {
    fn pid(&self) -> Word { 42 }
    fn session(&self) -> Word { 15 }
    fn groups(&self) -> &[u32] { &self.groups }
    fn settings(&self) -> local::Settings { self.settings }
    fn clock(&self) -> local::Clock { self.clock }
    fn res_ids(&self, number: Word) -> Option<[Word; 3]> {
        Some(self.ids.unwrap_or([self.identity(number)?; 3]))
    }
    fn cpu_mask(&self) -> Word { self.cpu_mask }
    fn program_break(&self) -> Word { 0x40000 }
    fn identity(&self, number: Word) -> Option<Word> {
        match number {
            SYS_GETPPID => Some(21),
            SYS_GETPGRP => Some(19),
            SYS_GETUID => Some(0),
            SYS_GETEGID => Some(1337),
            _ => None,
        }
    }
    fn descriptor(&self, fd: Word) -> Option<local::Descriptor> {
        if self.shared_files { return None; }
        match fd {
            5 => Some(local::Descriptor::new(true, true, true)),
            6 => Some(local::Descriptor::new(false, false, true).with_zero_reads()),
            7 => Some(local::Descriptor::new(false, false, false)),
            _ => None,
        }
    }
}

#[test]
fn live_and_embedded_views_agree_on_scalar_results_and_handback() {
    let live = Guest::default();
    let snapshot = local::Snapshot::capture(&live);
    assert!(local::IMAGE_OFFSET + core::mem::size_of_val(&snapshot) <= nanami_uapi::os::FAULT_RECEIVER_PRIVATE_IMAGE_BYTES);
    for (nr, args, expected) in [
        (SYS_GETPID, [0; 3], Some(42)),
        (SYS_GETTID, [0; 3], Some(42)),
        (SYS_GETUID, [0; 3], Some(0)),
        (SYS_GETEGID, [0; 3], Some(1337)),
        (SYS_GETGID, [0; 3], None),
        (SYS_GETGROUPS, [Word::MAX, 0, 0], None),
        (SYS_GETGROUPS, [0; 3], Some(0)),
        (SYS_GETPPID, [0; 3], Some(21)),
        (SYS_GETPGRP, [0; 3], Some(19)),
        (SYS_GETPGID, [0; 3], Some(19)),
        (SYS_GETPGID, [42, 0, 0], Some(19)),
        (SYS_GETPGID, [41, 0, 0], None),
        (SYS_GETSID, [0; 3], Some(15)),
        (SYS_GETSID, [42, 0, 0], Some(15)),
        (SYS_GETSID, [41, 0, 0], None),
        (SYS_SCHED_YIELD, [0; 3], Some(0)),
        (SYS_BRK, [0; 3], Some(0x40000)),
        (SYS_BRK, [0x40001, 0, 0], None),
        (SYS_SCHED_GETSCHEDULER, [0; 3], Some(0)),
        (SYS_SCHED_GETSCHEDULER, [2, 0, 0], None),
        (SYS_SCHED_GET_PRIORITY_MIN, [1, 0, 0], Some(1)),
        (SYS_SCHED_GET_PRIORITY_MAX, [2, 0, 0], Some(99)),
        (SYS_SCHED_GET_PRIORITY_MIN, [10, 0, 0], None),
        (SYS_FCNTL, [5, 1, 0], Some(1)),
        (SYS_FCNTL, [7, 1, 0], Some(0)),
        (SYS_FCNTL, [5, 2, 0], None),
        (SYS_FCNTL, [5, 3, 0], None),
        (SYS_READ, [5, 0, 0], Some(0)),
        (SYS_READ, [5, 1, 256], Some(0)),
        (SYS_READ, [6, 1, 256], None),
        (SYS_WRITE, [6, 1, 256], Some(256)),
        (SYS_WRITE, [5, 0, 1], None),
        (SYS_WRITE, [5, 1, Word::MAX], None),
        (SYS_WRITE, [7, 1, 256], None),
        (SYS_READ, [Word::MAX, 1, 1], None),
        (SYS_DUP2, [5, 6, 0], None),
        (SYS_MUNMAP, [0; 3], None),
        (Word::MAX, [0; 3], None),
    ] {
        let call = local::Call::decode_for(42, nr, [args[0], args[1], args[2], 0, 0]);
        assert_eq!(call.and_then(|c| c.resolve(&live)), expected);
        assert_eq!(call.and_then(|c| c.resolve(&snapshot)), expected);
        assert_eq!(snapshot.execute(nr, args, |_| panic!("register call read guest memory")), expected);
    }
}

#[test]
fn shared_descriptor_tables_never_contribute_local_results() {
    let snapshot = local::Snapshot::capture(&Guest { shared_files: true, ..Guest::default() });
    for nr in [SYS_FCNTL, SYS_READ, SYS_WRITE] {
        let call = local::Call::decode(nr, [5, 1, 64]).unwrap();
        assert_eq!(call.resolve(&snapshot), None);
    }
}

#[test]
fn local_vector_input_requires_a_private_descriptor_and_a_complete_resident_page() {
    let mut state = local::Snapshot::capture(&Guest::default());
    let page = 0x20_000;
    let address = page + local::PAGE - 32;
    let args = [5, address, 2];
    let read = local::Call::decode(SYS_READV, args).unwrap();
    assert_eq!(read.input_page(), Some(page));
    assert!(read.admits(&state, 0));
    assert!(!read.admits(&state, 1));
    assert!(local::Call::decode(SYS_WRITEV, args).unwrap().admits(&state, 7));
    let reject = |_| panic!("unexpected guest read");
    assert_eq!(state.execute(SYS_WRITEV, args, reject), None);
    state.authorize_input(page);
    assert_eq!(state.execute(SYS_WRITEV, [5, page, local::IOV_MAX], |_| 1), Some(local::IOV_MAX));
    for (fd, pointer, count) in [
        (7, address, 2), (5, address + 8, 2), (5, address - 1, 2),
        (5, page - 16, 1), (5, page, local::IOV_MAX + 1), (5, 0, 1), (5, page, Word::MAX),
        (5, Word::MAX - 15, 1), (5, page + local::PAGE, 1),
    ] {
        assert_eq!(state.execute(SYS_WRITEV, [fd, pointer, count], reject), None);
    }
    for len in [1, 19, 0, 70] {
        let words = [0x101, len, 0x202, 3];
        let sample = |p: Word| words[(p - address) / 8];
        assert_eq!(state.execute(SYS_WRITEV, args, sample), Some(len + 3));
        assert_eq!(state.execute(SYS_READV, args, sample), Some(0));
        assert_eq!(state.execute(SYS_READV, [6, address, 2], reject), None);
    }
    for words in [[0, 1, 2, 3], [1, isize::MAX as Word, 2, 1], [1, Word::MAX, 2, 1]] {
        assert_eq!(state.execute(SYS_WRITEV, args, |p| words[(p - address) / 8]), None);
    }
    let mut shared = local::Snapshot::capture(&Guest { shared_files: true, ..Guest::default() });
    shared.authorize_input(page);
    assert_eq!(shared.execute(SYS_WRITEV, args, reject), None);
}

#[test]
fn local_output_checks_the_current_span_before_storing_any_words() {
    use local::STAT_WORDS;
    struct Output<'a>(&'a mut Vec<(Word, Word)>);
    impl local::UserMemory for Output<'_> {
        fn load(&mut self, _: Word) -> Word { panic!("copyout read guest memory") }
        fn store_byte(&mut self, _: Word, _: u8) { panic!("unexpected byte store") }
        fn store(&mut self, p: Word, value: Word) { self.0.push((p, value)); }
    }

    let mut state = local::Snapshot::capture(&Guest::default());
    let mut writes = vec![];
    let page = 0x30000;
    let addr = page + local::PAGE - 8 * STAT_WORDS;
    state.set_stat(5, |words| *words = core::array::from_fn(|i| 100 + i));
    state.authorize_input(page);
    assert_eq!(state.execute(SYS_FSTAT, [5, addr, 0], Output(&mut writes)), None);
    assert_eq!(state.authorize_call(local::Call::Stat(5), [5, addr, 0], 0), Some(page));
    assert_eq!(state.required_page(), Some((page, true)));
    for (nr, args) in [
        (SYS_FSTAT, [6, addr, 0]), (SYS_FSTAT, [5, addr + 8, 0]),
        (SYS_FSTAT, [5, addr - 1, 0]), (SYS_FSTAT, [5, page - 8, 0]),
        (SYS_READ, [7, page, 16]), (SYS_READ, [6, page + 8, local::PAGE]),
        (SYS_READ, [6, page, Word::MAX]), (SYS_READ, [6, Word::MAX - 7, 8]),
        (SYS_READ, [6, page + 1, 8]), (SYS_READ, [6, page, 7]),
    ] {
        assert_eq!(state.execute(nr, args, Output(&mut writes)), None);
    }
    assert!(writes.is_empty());
    assert_eq!(state.execute(SYS_FSTAT, [5, addr, 0], Output(&mut writes)), Some(0));
    assert_eq!(writes, (0..STAT_WORDS).map(|i| (addr + i * 8, 100 + i)).collect::<Vec<_>>());
    writes.clear();
    assert_eq!(state.execute(SYS_READ, [6, page + 8, 16], Output(&mut writes)), Some(16));
    assert_eq!(writes, vec![(page + 8, 0), (page + 16, 0)]);
}

const PAGE: Word = 0x90000;
struct Output([u8; local::PAGE]);
impl local::UserMemory for &mut Output {
    fn load(&mut self, _: Word) -> Word { panic!("unexpected guest load") }
    fn store(&mut self, p: Word, value: Word) {
        self.0[p - PAGE..p - PAGE + 8].copy_from_slice(&value.to_ne_bytes());
    }
    fn store_byte(&mut self, p: Word, value: u8) { self.0[p - PAGE] = value; }
}

#[test]
fn distinct_real_effective_saved_ids_and_groups_use_only_the_proved_page() {
    let mut state = local::Snapshot::capture(&Guest {
        groups: vec![7, 10, 2500], ids: Some([1000, 0, 3000]), ..Guest::default()
    });
    let mut out = Output([0xa5; local::PAGE]);
    let args = [3, PAGE + 1, 0];
    let groups = local::Call::decode(SYS_GETGROUPS, args).unwrap();
    assert!(groups.admits(&state, 3));
    assert!(!groups.admits(&state, 0));
    assert_eq!(state.execute(SYS_GETGROUPS, [0, Word::MAX, 0], &mut out), Some(3));
    assert_eq!(state.execute(SYS_GETGROUPS, args, &mut out), None);
    assert_eq!(state.authorize_call(groups, args, 3), Some(PAGE));
    for invalid in [[2, PAGE, 0], [3, PAGE+local::PAGE-11, 0], [3, 0, 0], [Word::MAX, PAGE, 0]] {
        assert_eq!(state.execute(SYS_GETGROUPS, invalid, &mut out), None);
    }
    assert!(out.0.iter().all(|&v| v == 0xa5));
    for extra in [0, Word::MAX] {
        assert_eq!(state.execute(SYS_GETGROUPS, [24, PAGE + 1, extra], &mut out), Some(3));
    }
    assert_eq!(&out.0[..14], &[0xa5, 7,0,0,0, 10,0,0,0, 196,9,0,0, 0xa5]);
    assert_eq!(state.execute(SYS_GETRESUID, [PAGE + 1, PAGE + 5, PAGE + 9], &mut out), Some(0));
    assert_eq!(&out.0[..14], &[0xa5, 232,3,0,0, 0,0,0,0, 184,11,0,0, 0xa5]);
}

#[test]
fn receiver_proves_all_output_addresses_before_writing_fixed_records() {
    let mut state = local::Snapshot::capture(&Guest { cpu_mask: 0b1011, ..Guest::default() });
    let mut out = Output([0xa5; local::PAGE]);
    let start = PAGE + 1;
    let end = PAGE + local::PAGE;
    let ids = local::Call::decode(SYS_GETRESUID, [start, start + 1, end - 4]).unwrap();
    assert_eq!(state.authorize_call(ids, [start, start + 1, end - 3], 0), None);
    assert_eq!(state.required_page(), None);
    assert_eq!(state.authorize_call(ids, [start, start + 1, end - 4], 0), Some(PAGE));
    for (nr, args) in [
        (SYS_GETRESUID, [start, start + 1, end - 3]),
        (SYS_GETRESUID, [start, end, start]),
        (SYS_GETRESUID, [Word::MAX, start, start]),
        (SYS_GETRESGID, [start; 3]), // No real GID in this snapshot.
        (SYS_UNAME, [end - fixed_abi::UTS.len() + 1, 0, 0]),
        (SYS_SCHED_GETPARAM, [0, end - 3, 0]),
        (SYS_SCHED_GETPARAM, [88, start, 0]),
        (SYS_SCHED_GETAFFINITY, [0, 16, end - 8]),
        (SYS_SCHED_GETAFFINITY, [0, 7, PAGE]),
        (SYS_SCHED_GETAFFINITY, [1, 8, PAGE]),
    ] {
        assert_eq!(state.execute(nr, args, &mut out), None);
    }
    assert!(out.0.iter().all(|&byte| byte == 0xa5));
    assert_eq!(state.execute(SYS_GETRESUID, [start, start + 1, end - 4], &mut out), Some(0));
    assert_eq!(&out.0[..7], &[0xa5, 0, 0, 0, 0, 0, 0xa5]);
    assert_eq!(&out.0[local::PAGE - 4..], &[0; 4]);
    assert_eq!(state.execute(SYS_UNAME, [start, 0, 0], &mut out), Some(0));
    assert_eq!(&out.0[1..1 + fixed_abi::UTS.len()], &fixed_abi::UTS);
    assert_eq!(out.0[1 + fixed_abi::UTS.len()], 0xa5);
    assert_eq!(state.execute(SYS_SCHED_GETPARAM, [0, start, 0], &mut out), Some(0));
    assert_eq!(&out.0[1..5], &[0; 4]);
    out.0.fill(0xa5);
    assert_eq!(state.execute(SYS_SCHED_GETAFFINITY, [0, 16, PAGE], &mut out), Some(8));
    assert_eq!(&out.0[..8], &0b1011usize.to_ne_bytes());
    assert_eq!(&out.0[8..16], &[0xa5; 8]);
    let mut cold = local::Snapshot::capture(&Guest::default());
    assert_eq!(cold.authorize_call(ids, [start, start + 1, end - 4], 0), Some(PAGE));
    assert_eq!(cold.execute(SYS_SCHED_GETAFFINITY, [0, 16, PAGE], &mut out), None);
}

#[cfg(target_arch = "x86_64")]
#[test]
fn shared_receiver_distinguishes_group_from_thread_and_rejects_uncached_values() {
    let ids = local::ThreadSnapshot::capture(13, &Guest { shared_files: true, ..Guest::default() });
    assert_eq!(ids.private_dispatch, 0);
    assert_eq!(ids.result(SYS_GETPID), Some(13));
    assert_eq!(ids.result(SYS_GETTID), Some(42));
    assert_eq!(ids.result(SYS_GETUID), Some(0));
    assert_eq!(ids.result(SYS_GETPPID), Some(21));
    assert_eq!(ids.result(SYS_GETPGRP), Some(19));
    assert_eq!(ids.result(SYS_SCHED_YIELD), Some(0));
    assert_eq!(ids.result(SYS_GETEGID), Some(1337));
    for nr in [0, SYS_GETGID, SYS_GETEUID, SYS_GETUID+1, SYS_GETUID+3, SYS_GETUID+4,
               SYS_GETEGID+1, SYS_GETPGID, SYS_GETPGRP+1, SYS_BRK, SYS_WRITE, SYS_FCNTL, SYS_UNAME, Word::MAX] {
        assert_eq!(ids.result(nr), None, "nr {nr}");
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn private_register_replies_match_the_admitted_snapshot_and_decline_gaps() {
    let state = local::Snapshot::capture(&Guest::default());
    let ids = local::ThreadSnapshot::private(&state);
    assert_eq!(ids.private_dispatch, 1);
    for nr in [SYS_GETPID, SYS_GETTID].into_iter().chain(SYS_GETUID..=SYS_GETPGRP) {
        let expected = local::Call::decode(nr, [0; 3]).and_then(|call| call.resolve(&state));
        assert_eq!(ids.result(nr), expected, "syscall {nr}");
    }
}

#[test]
fn process_ids_are_independent_of_the_posix_session_cache() {
    let mut runtime = Runtime::new(7);
    let ids = vfs::PathCredentials { uid: 70001, gid: 70002 };
    runtime.processes[1].rootfs.credentials = ids;
    for (i, field) in fields().into_iter().enumerate() {
        assert_eq!(identity::read_for(&mut runtime, 0, field), Ok(700 + i));
        assert_eq!(identity::read_for(&mut runtime, 1, field), Ok(70001 + i / 2));
        assert_eq!(identity::local(ids, field), Some(70001 + i / 2));
        assert_eq!(identity::read_for(&mut runtime, 0, field), Ok(700 + i));
        assert_eq!(identity::read_for(&mut runtime, 2, field), Err(RequestError::InvalidArgument));
    }
    posix::MOCK.with(|m| assert_eq!(m.borrow().calls.len(), 4));
}

#[test]
fn namespace_getters_do_not_change_backing_ids_or_cache_unmapped_ids() {
    let mut runtime = Runtime::new(7);
    let ids = vfs::PathCredentials { uid: 70001, gid: 70002 };
    runtime.processes[1].rootfs.credentials = ids;
    runtime.processes[1].rootfs.user_ids = user_ids::UserIds::INITIAL.child(12, 70001, 70002);
    for (i, field) in fields().into_iter().enumerate() {
        assert_eq!(identity::visible_for(&mut runtime, 1, field), Ok(65534));
        assert_eq!(identity::read_for(&mut runtime, 1, field), Ok(70001 + i / 2));
    }
    runtime.processes[1].rootfs.user_ids.uid = 0;
    runtime.processes[1].rootfs.user_ids.gid = 47;
    for (i, field) in fields().into_iter().enumerate() {
        assert_eq!(identity::visible_for(&mut runtime, 1, field), Ok([0, 47][i / 2]));
        assert_eq!(identity::read_for(&mut runtime, 1, field), Ok(70001 + i / 2));
    }
    assert_eq!(runtime.processes[1].rootfs.user_ids.user(70001, 0), 65534);
}

const EPERM: i32 = 1;
const EINVAL: i32 = 22;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/process_ids.rs"]
mod process_ids;

#[test]
fn setuid_exec_requires_a_versioned_trusted_file_and_keeps_the_real_uid() {
    use vfs::PathCredentials;
    let caller = PathCredentials { uid: 1000, gid: 1000 };
    let owner = PathCredentials { uid: 0, gid: 42 };
    let versioned = 0x1_0000_0008;
    let effective = process_ids::exec(caller, versioned, 0o104755, owner);
    assert_eq!(effective, PathCredentials { uid: 0, gid: 1000 });
    assert_eq!(process_ids::exec(caller, versioned, 0o106755, owner), owner);
    for (identity, mode, ids) in [
        (8, 0o104755, owner), (versioned, 0o104775, owner), (versioned, 0o104757, owner),
        (versioned, 0o044755, owner), (versioned, 0o100755, owner),
        (versioned, 0o106755, PathCredentials { uid: 12, gid: 42 }),
    ] {
        assert_eq!(process_ids::exec(caller, identity, mode, ids), caller);
    }
    let mut runtime = Runtime::new(7);
    let root = &mut runtime.processes[1].rootfs;
    root.root_len = 8;
    root.real_credentials = caller;
    root.credentials = effective;
    for (field, expected) in fields().into_iter().zip([1000, 0, 1000, 1000]) {
        assert_eq!(identity::visible_for(&mut runtime, 1, field), Ok(expected));
        assert_eq!(identity::read_for(&mut runtime, 1, field), Ok(expected));
    }
    posix::MOCK.with(|m| assert!(m.borrow().calls.is_empty()));
}

#[test]
fn saved_ids_support_temporary_and_permanent_privilege_drops() {
    use process_ids::change;
    let keep = Word::MAX;
    assert_eq!(change([1000; 3], &[0], false), Err(EPERM));
    assert_eq!(change([1000; 3], &[keep, 0], false), Err(EPERM));
    assert_eq!(change([1000; 3], &[keep, keep, 0], false), Err(EPERM));
    assert_eq!(change([0; 3], &[keep], true), Err(EINVAL));
    let temporary = change([1000, 0, 0], &[keep, 1000, keep], true).unwrap();
    assert_eq!(temporary, [1000, 1000, 0]);
    assert_eq!(change(temporary, &[keep, 0, keep], false), Ok([1000, 0, 0]));
    assert_eq!(change(temporary, &[0, keep], false), Err(EPERM));
    assert_eq!(change(temporary, &[1000, keep], false), Ok([1000; 3]));
    let dropped = change([1000, 0, 0], &[42], true).unwrap();
    assert_eq!(dropped, [42; 3]);
    assert_eq!(change(dropped, &[0], false), Err(EPERM));
}

#[test]
fn task_queries_read_the_live_argument_registers_and_never_apply_changes() {
    use local::{Call, Settings};
    let settings = Settings {
        priority: 17, policy: fixed_abi::POLICY_RESET_ON_FORK as Word, no_new_privs: 1, cpu: 3,
        blocked: 0x0f, robust: 0x4000, comm: *b"utd-queries-test",
        limits: fixed_abi::Limits { nofile: [33, 44], ..Default::default() },
        ..Default::default()
    };
    let mut snapshot = local::Snapshot::capture(&Guest { settings, ..Guest::default() });
    let mut out = Output([0xa5; local::PAGE]);
    let args = [0, PAGE, PAGE + 4, 0, 0];
    let cpu = Call::decode_for(42, SYS_GETCPU, args).unwrap();
    assert_eq!(snapshot.dispatch(SYS_GETCPU, args, &mut out), None);
    assert_eq!(snapshot.authorize_call(cpu, [PAGE, PAGE+4, 0], 0), Some(PAGE));
    let end = PAGE + local::PAGE;
    for (nr, args) in [
        (SYS_GETCPU, [PAGE, end - 3, 0, 0, 0]),
        (SYS_GET_ROBUST_LIST, [0, PAGE, end - 7, 0, 0]),
        (SYS_GET_ROBUST_LIST, [3, PAGE, PAGE, 0, 0]),
        (SYS_GETPRIORITY, [1, 0, 0, 0, 0]),
        (SYS_GETPRIORITY, [0, 3, 0, 0, 0]),
        (SYS_SCHED_GETSCHEDULER, [3, 0, 0, 0, 0]),
        (SYS_SCHED_GETATTR, [0, PAGE, 56, 1, 0]),
        (SYS_SCHED_GETATTR, [0, PAGE, 47, 0, 0]),
        (SYS_SCHED_GETATTR, [42, PAGE, 4097, 0, 0]),
        (SYS_RT_SIGPROCMASK, [0, PAGE, PAGE, 8, 0]),
        (SYS_RT_SIGPROCMASK, [0, 0, PAGE, 4, 0]),
        (SYS_PRLIMIT64, [0, 7, PAGE, PAGE, 0]),
        (SYS_PRLIMIT64, [0, 7, 0, end - 8, 0]),
        (SYS_PRLIMIT64, [7, 7, 0, PAGE, 0]),
        (SYS_GETRLIMIT, [16, PAGE, 0, 0, 0]),
        (SYS_PRCTL, [39, 0, 0, 0, 1]),
        (SYS_PRCTL, [38, 1, 0, 0, 0]),
        (SYS_PRCTL, [15, PAGE, 0, 0, 0]),
        (SYS_PRCTL, [16, end - 15, 0, 0, 0]),
    ] {
        assert_eq!(snapshot.dispatch(nr, args, &mut out), None, "nr={nr}");
    }
    assert!(out.0.iter().all(|&v| v == 0xa5));
    for (nr, args, value) in [
        (SYS_GETPRIORITY, [0, 42, 0, 0, 0], 17),
        (SYS_SCHED_GETSCHEDULER, [42, 0, 0, 0, 0], 0x40000000),
        (SYS_PRCTL, [39, 0, 0, 0, 0], 1),
        (SYS_GETCPU, [PAGE, PAGE+4, 0, 0, 0], 0),
        (SYS_GET_ROBUST_LIST, [42, PAGE+8, PAGE+16, 0, 0], 0),
        (SYS_RT_SIGPROCMASK, [0, 0, PAGE+24, 8, 0], 0),
        (SYS_PRLIMIT64, [0, 7, 0, PAGE+32, 0], 0),
        (SYS_GETRLIMIT, [7, PAGE+48, 0, 0, 0], 0),
        (SYS_PRCTL, [16, PAGE+64, 0, 0, 0], 0),
        (SYS_SCHED_GETATTR, [0, PAGE+80, 52, 0, 0], 0),
    ] {
        assert_eq!(snapshot.dispatch(nr, args, &mut out), Some(value), "nr={nr}");
    }
    let expected = [3usize, 0x4000, 24, 15, 33, 44, 33, 44];
    for (index, word) in expected.iter().enumerate() {
        assert_eq!(&out.0[index * 8..index * 8 + 8], &word.to_ne_bytes());
    }
    assert_eq!(&out.0[64..80], b"utd-queries-test");
    assert_eq!(&out.0[80..132], &fixed_abi::sched_attr(52, true, 3)[..52]);
    assert_eq!(out.0[132], 0xa5);
}

struct ClockMemory {
    stamp: Option<Word>,
    stores: Vec<(Word, Word)>,
}

impl local::UserMemory for &mut ClockMemory {
    fn stamp(&mut self) -> Option<Word> { self.stamp }
    fn load(&mut self, _: Word) -> Word { panic!("unexpected guest load") }
    fn store_byte(&mut self, _: Word, _: u8) { panic!("unexpected byte store") }
    fn store(&mut self, p: Word, value: Word) { self.stores.push((p, value)); }
}

fn clock_receiver(clock: local::Clock) -> local::Snapshot {
    let mut state = local::Snapshot::capture(&Guest { clock, ..Guest::default() });
    let call = local::Call::decode_for(42, SYS_CLOCK_GETTIME, [1, PAGE, 0, 0, 0]).unwrap();
    assert_eq!(state.authorize_call(call, [1, PAGE, 0], 0), Some(PAGE));
    state
}

#[test]
fn raw_clock_queries_follow_the_controller_epoch_and_rounding() {
    const NS: Word = 1_000_000_000;
    for hz in [100_000_000, 2_399_998_231, 10_000_000_000] {
        let clock = local::Clock {
            calibration: [900, 1_000_333, hz], anchor: 7_655_555, epoch: 1_750_000_001, resolution_ns: 1,
        };
        let state = clock_receiver(clock);
        for delta in [1, hz - 1, hz + 1, hz * 3600 - 1, hz * 86400 * 31 + hz / 3] {
            let mut memory = ClockMemory { stamp: Some(900 + delta), stores: Vec::new() };
            let mono = 1_000_333 + ((delta as u128 * NS as u128) / hz as u128) as Word;
            let elapsed = mono.saturating_sub(clock.anchor);
            let sec = clock.epoch + elapsed / NS;
            for (nr, args, seconds, fraction) in [
                (SYS_CLOCK_GETTIME, [1, PAGE, 0], mono / NS, mono % NS),
                (SYS_CLOCK_GETTIME, [0, PAGE, 0], sec, elapsed % NS),
                (SYS_GETTIMEOFDAY, [PAGE, 0, 0], sec, elapsed % NS / 1000),
                (SYS_CLOCK_GETRES, [3, PAGE, 0], 0, 1),
            ] {
                assert_eq!(state.execute(nr, args, &mut memory), Some(0));
                assert_eq!(memory.stores, [(PAGE, seconds), (PAGE+8, fraction)]);
                memory.stores.clear();
            }
            assert_eq!(state.execute(SYS_TIME, [0; 3], &mut memory), Some(sec));
            assert_eq!(state.execute(SYS_TIME, [PAGE, 0, 0], &mut memory), Some(sec));
            assert_eq!(memory.stores, [(PAGE, sec)]);
        }
    }
}

#[test]
fn clock_handbacks_leave_memory_untouched() {
    let mut memory = ClockMemory { stamp: Some(600), stores: Vec::new() };
    let clock = local::Clock {
        calibration: [500, 1, 1_000_000_000], epoch: local::UNKNOWN, ..Default::default()
    };
    let state = clock_receiver(clock);
    for (nr, args) in [
        (SYS_CLOCK_GETTIME, [2, PAGE, 0]), (SYS_CLOCK_GETTIME, [3, PAGE, 0]),
        (SYS_CLOCK_GETTIME, [Word::MAX - 1, PAGE, 0]), (SYS_CLOCK_GETRES, [Word::MAX, PAGE, 0]),
        (SYS_CLOCK_GETTIME, [0, PAGE, 0]), (SYS_GETTIMEOFDAY, [PAGE, 0, 0]),
        (SYS_TIME, [PAGE, 0, 0]), (SYS_CLOCK_GETRES, [0, PAGE, 0]),
        (SYS_CLOCK_GETTIME, [1, PAGE + 1, 0]), (SYS_CLOCK_GETTIME, [1, PAGE + local::PAGE - 8, 0]),
        (SYS_CLOCK_GETTIME, [1, PAGE + local::PAGE, 0]), (SYS_CLOCK_GETTIME, [1, 0, 0]),
    ] {
        assert_eq!(state.execute(nr, args, &mut memory), None);
    }
    for (stamp, calibration) in [
        (None, clock.calibration), (Some(499), clock.calibration),
        (Some(600), [0; 3]), (Some(600), [500, Word::MAX, 1_000_000_000]),
        (Some(Word::MAX), [500, 0, 100_000_000]), (Some(600), [500, 0, 10_000_000_001]),
    ] {
        memory.stamp = stamp;
        let state = clock_receiver(local::Clock { calibration, ..clock });
        assert_eq!(state.execute(SYS_CLOCK_GETTIME, [1, PAGE, 0], &mut memory), None);
    }
    assert!(memory.stores.is_empty());
}
