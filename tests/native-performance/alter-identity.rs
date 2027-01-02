//! Production Linux identity, ABI records and UtD receiver snapshots.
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
    #[derive(Clone, Copy)]
    pub enum IdentityField { RealUser, EffectiveUser, RealGroup, EffectiveGroup }
    use super::Word;

    pub struct Runtime {
        pub processes: [Process; 2],
        pub posix: Word,
    }
    impl Runtime {
        pub fn managed_process(&self, pid: Word) -> Option<&Process> { self.processes.get(pid) }
        pub fn new(port: Word) -> Self {
            Self {
                processes: [Process::default(); 2],
                posix: port,
            }
        }
    }
}

pub mod posix {
    use super::Word;
    pub fn posix_getuid(state: &Word) -> Word { state * 100 }
    pub fn posix_geteuid(state: &Word) -> Word { state * 100 + 1 }
    pub fn posix_getgid(state: &Word) -> Word { state * 100 + 2 }
    pub fn posix_getegid(state: &Word) -> Word { state * 100 + 3 }
}

#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/identity.rs"]
mod identity;
use state::{IdentityField, Runtime};

fn fields() -> [IdentityField; 4] {
    [
        IdentityField::RealUser,
        IdentityField::EffectiveUser,
        IdentityField::RealGroup,
        IdentityField::EffectiveGroup,
    ]
}

#[test]
fn identity_follows_the_owned_context_including_zero() {
    let mut a = Runtime::new(0);
    let b = Runtime::new(8);
    for (i, (_, field)) in identity::GETTERS.into_iter().enumerate() {
        assert_eq!(identity::read(&a, field), i);
        assert_eq!(identity::read(&b, field), 800 + i);
    }
    a.posix = 1;
    assert_eq!(identity::read(&a, IdentityField::RealUser), 100);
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
    fn private_file(&self, fd: Word) -> Option<(Word, Option<Word>)> {
        if self.shared_files { return None; }
        match fd {
            7 => Some((0x802, Some(131))),
            513 => Some((0, None)),
            _ => None,
        }
    }
    fn descriptor(&self, fd: Word) -> Option<local::Descriptor> {
        if self.shared_files { return None; }
        match fd {
            5 => Some(local::Descriptor::new(true, true, true)),
            6 => Some(local::Descriptor::new(false, false, true).with_zero_reads()),
            7 => Some(local::Descriptor::new(false, false, false)),
            511 | 512 => Some(local::Descriptor::new(true, false, true).with_zero_reads()),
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
        (SYS_FCNTL, [4, 1, 0], None),
        (SYS_FCNTL, [6, 1, 0], Some(0)),
        (SYS_FCNTL, [510, 1, 0], None),
        (SYS_FCNTL, [511, 1, 0], Some(1)),
        (SYS_FCNTL, [512, 1, 0], None),
        (SYS_FCNTL, [Word::MAX, 1, 0], None),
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
        fn store_byte(&mut self, p: Word, value: u8) { self.0.push((p, value as Word)); }
        fn store(&mut self, p: Word, value: Word) { self.0.push((p, value)); }
    }

    let mut state = local::Snapshot::capture(&Guest::default());
    let mut writes = vec![];
    let page = 0x30000;
    let addr = page + local::PAGE - 8 * STAT_WORDS;
    state.set_stat(5, |bytes| *bytes = core::array::from_fn(|i| i as u8));
    state.authorize_input(page);
    assert_eq!(state.execute(SYS_FSTAT, [5, addr, 0], Output(&mut writes)), None);
    assert_eq!(state.authorize_call(local::Call::Stored(SYS_FSTAT), [5, addr, 0], 0), Some(page));
    assert_eq!(state.required_pages(), Some((page, true, 1)));
    for (nr, args) in [
        (SYS_FSTAT, [6, addr, 0]), (SYS_FSTAT, [5, addr + 8, 0]),
        (SYS_FSTAT, [5, addr + 1, 0]), (SYS_FSTAT, [5, page - 8, 0]),
        (SYS_READ, [7, page, 16]), (SYS_READ, [6, page + 8, local::PAGE]),
        (SYS_READ, [6, page, Word::MAX]), (SYS_READ, [6, Word::MAX - 7, 8]),
        (SYS_READ, [6, page, local::PAGE + 1]), (SYS_READ, [6, page - 1, 7]),
    ] {
        assert_eq!(state.execute(nr, args, Output(&mut writes)), None);
    }
    assert!(writes.is_empty());
    for p in [addr, addr - 1] {
        assert_eq!(state.execute(SYS_FSTAT, [5, p, 0], Output(&mut writes)), Some(0));
        assert_eq!(writes, (0..8 * STAT_WORDS).map(|i| (p + i, i)).collect::<Vec<_>>());
        writes.clear();
    }
    assert_eq!(state.execute(SYS_READ, [6, page + 8, 16], Output(&mut writes)), Some(16));
    assert_eq!(writes, (8..24).map(|i| (page + i, 0)).collect::<Vec<_>>());
    writes.clear();
    assert_eq!(state.execute(SYS_READ, [6, page + 3, 7], Output(&mut writes)), Some(7));
    assert_eq!(writes, (3..10).map(|i| (page + i, 0)).collect::<Vec<_>>());
    let read = [6, page + 3, local::PAGE];
    writes.clear();
    assert_eq!(state.execute(SYS_READ, read, Output(&mut writes)), None);
    assert!(writes.is_empty());
    assert_eq!(state.authorize_call(local::Call::Read(6), read, local::PAGE), Some(page));
    assert_eq!(state.output_page_count(), 2);
    assert_eq!(state.required_pages(), Some((page, true, 2)));
    assert_eq!(state.execute(SYS_READ, [6, page + local::PAGE + 1, local::PAGE], Output(&mut writes)), None);
    assert_eq!(state.execute(SYS_READ, [6, page, local::PAGE + 1], Output(&mut writes)), None);
    assert!(writes.is_empty());
    assert_eq!(state.execute(SYS_READ, read, Output(&mut writes)), Some(local::PAGE));
    assert_eq!(writes, (3..local::PAGE + 3).map(|i| (page + i, 0)).collect::<Vec<_>>());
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
fn stored_signal_queries_check_target_update_pointer_and_output_range() {
    let mut state = local::Snapshot::capture(&Guest::default());
    let mut out = Output([0xa5; local::PAGE]);
    let p = PAGE + local::PAGE - 32;
    let query = [10, 0, p, 8, 0];
    let words: [Word; 4] = [1, 2, 3, 4];
    state.set_signal(SYS_RT_SIGACTION, 10, words);
    let call = local::Call::decode_for(42, SYS_RT_SIGACTION, query).unwrap();
    assert_eq!(state.authorize_call(call, [10, 0, p], 0), Some(PAGE));
    for args in [[9, 0, p, 8, 0], [10, p, p, 8, 0], [10, 0, p, 7, 0],
                 [10, 0, p + 1, 8, 0], [10, 0, PAGE - 8, 8, 0]] {
        assert_eq!(state.dispatch(SYS_RT_SIGACTION, args, &mut out), None);
    }
    for nr in [SYS_GETITIMER, SYS_SIGALTSTACK] {
        assert_eq!(state.execute(nr, [0, p, 0], &mut out), None);
    }
    assert_eq!(state.execute(SYS_GETCWD, [p, 128, 0], &mut out), None);
    assert!(out.0.iter().all(|&b| b == 0xa5));
    assert_eq!(state.dispatch(SYS_RT_SIGACTION, query, &mut out), Some(0));
    assert_eq!(&out.0[p-PAGE..], words.map(Word::to_ne_bytes).as_flattened());
    state.set_signal(SYS_SIGALTSTACK, 0, words);
    out.0.fill(0xa5);
    assert_eq!(state.execute(SYS_SIGALTSTACK, [p, p, 0], &mut out), None);
    assert_eq!(state.dispatch(SYS_RT_SIGACTION, query, &mut out), None);
    assert_eq!(state.execute(SYS_SIGALTSTACK, [0, p + 8, 0], &mut out), Some(0));
    assert_eq!(&out.0[p-PAGE..p-PAGE+8], &[0xa5; 8]);
    assert_eq!(&out.0[p-PAGE+8..], &words.map(Word::to_ne_bytes).as_flattened()[..24]);
    state.set_signal(SYS_GETITIMER, 0, [0; 4]);
    assert_eq!(state.execute(SYS_GETITIMER, [1, p, 0], &mut out), None);
    assert_eq!(state.execute(SYS_GETITIMER, [0, p, 0], &mut out), Some(0));
    assert_eq!(&out.0[p-PAGE..], &[0; 32]);
}

#[test]
fn local_cwd_checks_current_capacity_and_never_confuses_a_stat_record_with_a_path() {
    let mut state = local::Snapshot::capture(&Guest::default());
    let mut out = Output([0xa5; local::PAGE]);
    let p = PAGE + local::PAGE - 5;
    assert!(!state.set_cwd(&[b'/'; 144]));
    assert!(state.set_cwd(b"/tmp"));
    assert_eq!(state.execute(SYS_GETCWD, [p, 5, 0], &mut out), None);
    assert_eq!(state.authorize_call(local::Call::Stored(SYS_GETCWD), [p, 4, 0], 5), None);
    assert_eq!(state.authorize_call(local::Call::Stored(SYS_GETCWD), [p, 5, 0], 5), Some(PAGE));
    for args in [[p, 4, 5], [p, 0, 5], [p + 1, 5, 0], [0, 5, 0], [PAGE - 1, 5, 0]] {
        assert_eq!(state.execute(SYS_GETCWD, args, &mut out), None);
    }
    assert_eq!(state.execute(SYS_FSTAT, [5, PAGE, 0], &mut out), None);
    assert!(out.0.iter().all(|&b| b == 0xa5));
    assert_eq!(state.execute(SYS_GETCWD, [p, 4096, Word::MAX], &mut out), Some(5));
    assert_eq!(&out.0[local::PAGE-6..], b"\xa5/tmp\0");
    state.set_stat(5, |bytes| bytes.fill(0));
    assert_eq!(state.execute(SYS_GETCWD, [p, 5, 5], &mut out), None);
    assert!(state.set_cwd(&[b'/'; 143]));
    assert_eq!(state.execute(SYS_GETCWD, [PAGE, 144, 0], &mut out), Some(144));
    assert_eq!(out.0[143], 0);
    assert_eq!(state.execute(SYS_FSTAT, [5, PAGE, 0], &mut out), None);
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
    assert_eq!(state.required_pages(), None);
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
fn process_ids_are_independent_of_the_local_posix_credentials() {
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

#[test]
fn only_the_selected_exclusive_description_serves_status_and_position_queries() {
    let guest = Guest::default();
    let mut state = local::Snapshot::capture(&guest);
    let call = local::Call::decode(SYS_FCNTL, [7, local::GETFL, 0]).unwrap();
    assert_eq!(call.resolve(&guest), Some(0x802));
    assert_eq!(call.resolve(&state), None);
    state.select_file(call, &guest);
    assert_eq!(call.resolve(&state), Some(0x802));
    for (number, args, expected) in [
        (SYS_LSEEK, [7, 0, 1], Some(131)),
        (SYS_LSEEK, [7, 1, 1], None),
        (SYS_LSEEK, [7, 0, 0], None),
        (SYS_LSEEK, [8, 0, 1], None),
        (SYS_FCNTL, [7, 4, 0], None),
        (SYS_FCNTL, [513, 3, 0], None),
        (SYS_FCNTL, [Word::MAX, 3, 0], None),
    ] {
        assert_eq!(state.execute(number, args, |_| unreachable!()), expected);
    }
    let cursor = local::Call::decode(SYS_FCNTL, [513, local::GETFL, 0]).unwrap();
    state.select_file(cursor, &guest);
    assert_eq!(cursor.resolve(&state), Some(0));
    assert_eq!(state.execute(SYS_LSEEK, [513, 0, 1], |_| unreachable!()), None);
    assert_eq!(call.resolve(&state), None);
    state.select_file(call, &Guest { shared_files: true, ..Guest::default() });
    assert_eq!(call.resolve(&state), None);
    assert_eq!(cursor.resolve(&state), None);
}

#[test]
fn private_futex_wait_rechecks_the_word_and_only_returns_again() {
    let guest = Guest::default();
    let mut state = local::Snapshot::capture(&guest);
    let p = PAGE + local::PAGE - 4;
    let args = [p, 128, 7, 0, 0];
    let reject = |_| unreachable!("unexpected memory access");
    let wait = local::Call::decode_for(42, SYS_FUTEX, args).unwrap();
    assert_eq!(wait.input_page(), Some(PAGE));
    assert!(wait.admits(&guest, local::AGAIN));
    assert!(!wait.admits(&guest, 0));
    assert!(!wait.admits(&guest, (-14isize) as Word));
    assert_eq!(state.dispatch(SYS_FUTEX, args, reject), None);
    state.authorize_input(PAGE);
    assert_eq!(state.dispatch(SYS_FUTEX, args, |address| {
        assert_eq!(address, p - 4);
        8 << 32 | 7
    }), Some(local::AGAIN));
    assert_eq!(state.dispatch(SYS_FUTEX, args, |_| 7 << 32), None);
    assert_eq!(state.execute(SYS_FUTEX, [p - 4, 128, 7], |_| 7), None);
    assert_eq!(state.execute(SYS_FUTEX, [p, 129, 1], reject), Some(0));
    for request in [
        [p + 4, 128, 7, 0, 0], [p + 1, 128, 7, 0, 0], [p + 1, 129, 1, 0, 0],
        [0, 128, 7, 0, 0], [p, 128, 7, PAGE, 0], [p, 128 | 256, 7, 0, 0],
        [p, 0, 7, 0, 0], [p, 1, 1, 0, 0], [p, 137, 7, 0, 0], [p, 138, 1, 0, 0],
    ] {
        assert_eq!(state.dispatch(SYS_FUTEX, request, reject), None);
    }
}

#[test]
fn local_poll_checks_the_live_fd_and_interest_bits_before_modifying_revents() {
    struct Entry([u8; 8]);
    impl local::UserMemory for &mut Entry {
        fn load(&mut self, _: Word) -> Word { unreachable!() }
        fn load_u32(&mut self, p: Word) -> u32 {
            let i = p - PAGE - 4;
            u32::from_ne_bytes(self.0[i..i+4].try_into().unwrap())
        }
        fn store(&mut self, _: Word, _: Word) { unreachable!() }
        fn store_byte(&mut self, p: Word, value: u8) {
            assert!(matches!(p - PAGE, 10 | 11));
            self.0[p - PAGE - 4] = value;
        }
    }
    let mut state = local::Snapshot::capture(&Guest::default());
    let args = [PAGE + 4, 1, 0];
    let reject = |_| unreachable!("unexpected read");
    assert_eq!(state.execute(SYS_POLL, [0, 0, 0], reject), Some(0));
    let call = local::Call::decode_for(42, SYS_POLL, [args[0], 1, 0, 0, 0]).unwrap();
    assert_eq!(state.authorize_call(call, args, 0), Some(PAGE));
    assert_eq!(state.execute(SYS_POLL, args, reject), None);
    state.set_poll(7, 4);
    let mut entry = Entry([7, 0, 0, 0, 1, 0, 0xff, 0xff]);
    assert_eq!(state.execute(SYS_POLL, args, &mut entry), Some(0));
    assert_eq!(entry.0, [7, 0, 0, 0, 1, 0, 0, 0]);
    entry.0[4] = 5;
    assert_eq!(state.execute(SYS_POLL, args, &mut entry), Some(1));
    assert_eq!(entry.0, [7, 0, 0, 0, 5, 0, 4, 0]);
    state.set_poll(7, 0x38);
    assert_eq!(state.execute(SYS_POLL, args, &mut entry), Some(1));
    assert_eq!(entry.0[6], 0x38);
    entry.0[0] = 8;
    assert_eq!(state.execute(SYS_POLL, args, &mut entry), None);
    assert_eq!(entry.0[6], 0x38);
    for arg in [[PAGE, 1, 1], [PAGE, 2, 0], [PAGE + 1, 1, 0],
        [PAGE + 4092, 1, 0], [PAGE * 2, 1, 0], [0, 1, 0]] {
        assert_eq!(state.execute(SYS_POLL, arg, reject), None);
    }
}

#[test]
fn empty_epoll_requires_a_proven_object_zero_timeout_and_no_signal_mask() {
    let mut state = local::Snapshot::capture(&Guest::default());
    let reject = |_| unreachable!("empty epoll has no guest-memory access");
    let args = [8, PAGE, 1, 0, 0];
    assert_eq!(state.dispatch(SYS_EPOLL_WAIT, args, reject), None);
    assert_eq!(state.dispatch(SYS_EPOLL_WAIT, [Word::MAX, PAGE, 1, 0, 0], reject), None);
    state.set_empty_epoll(8);
    for number in [SYS_EPOLL_WAIT, SYS_EPOLL_PWAIT] {
        assert_eq!(state.dispatch(number, args, reject), Some(0));
        for bad in [[7, PAGE, 1, 0, 0], [8, 0, 1, 0, 0], [8, PAGE, 0, 0, 0],
            [8, PAGE, Word::MAX, 0, 0], [8, PAGE, 1, 1, 0], [8, PAGE, 1, Word::MAX, 0]] {
            assert_eq!(state.dispatch(number, bad, reject), None);
        }
    }
    assert_eq!(state.dispatch(SYS_EPOLL_PWAIT, [8, PAGE, 1, 0, PAGE], reject), None);
}

#[test]
fn empty_receive_revalidates_flags_vector_and_nonzero_capacity_on_each_fault() {
    let mut state = local::Snapshot::capture(&Guest::default());
    let msg = PAGE + 64;
    let iov = PAGE + 128;
    let header = [7, msg, 0x40, 0, 0];
    let scalar = [7, 1, 1, 0x40, 0];
    let cold = |_| panic!("unauthorized guest memory load");
    assert_eq!(state.dispatch(SYS_RECVFROM, scalar, cold), None);
    state.set_empty_socket(7);
    assert_eq!(state.dispatch(SYS_RECVFROM, scalar, cold), Some(local::AGAIN));
    assert_eq!(state.dispatch(SYS_RECVMSG, header, cold), None);
    for args in [[6, 1, 1, 0x40, 0], [7, 0, 1, 0x40, 0], [7, 1, 0, 0x40, 0],
        [7, 1, 1, 0, 0], [7, 1, 1, 0x41, 0], [7, 1, Word::MAX, 0x40, 0]]
    {
        assert_eq!(state.dispatch(SYS_RECVFROM, args, cold), None);
    }
    state.authorize_input(PAGE);
    for args in [[8, msg, 0x40, 0, 0], [7, msg, 0, 0, 0], [7, msg, 0x41, 0, 0],
        [7, msg + 1, 0x40, 0, 0], [7, PAGE + 4048, 0x40, 0, 0], [7, msg + 4096, 0x40, 0, 0]]
    {
        assert_eq!(state.dispatch(SYS_RECVMSG, args, cold), None);
    }
    let run = |vector, count, base, first, last| {
        state.dispatch(SYS_RECVMSG, header, |p| {
            if p == msg + 16 { return vector; }
            if p == msg + 24 { return count; }
            assert!((iov..iov + 32).contains(&p));
            [base, first, 1, last][(p - iov) / 8]
        })
    };
    assert_eq!(run(iov, 2, 0, 0, 1), Some(local::AGAIN));
    assert_eq!(run(iov, 1, 1, 2, 0), Some(local::AGAIN));
    assert_eq!(run(iov, 2, 0, 1, 2), None);
    assert_eq!(run(iov, 2, 1, 0, 0), None);
    assert_eq!(run(iov, 2, 1, Word::MAX, 1), None);
    assert_eq!(run(iov, 2, 1, isize::MAX as Word, 1), None);
    for (vector, count) in [(iov, 0), (iov, 17), (iov, Word::MAX), (0, 1),
        (iov + 1, 1), (PAGE + 4080, 2), (iov + 4096, 1)]
    {
        assert_eq!(run(vector, count, 1, 1, 1), None);
    }
}
