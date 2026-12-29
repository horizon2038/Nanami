//! Production VM-quiescence guard; model only task state and synchronous IPC.
#![allow(dead_code)]
extern crate alloc;
extern crate self as a9n_abi;
extern crate self as nanami_runtime;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/write_streams.rs"]
mod write_streams;
use std::cell::{Cell, RefCell};
use std::alloc::{GlobalAlloc, Layout, System};
thread_local! {
    static TRACK_ALLOCATIONS: Cell<bool> = const { Cell::new(false) };
    static FAIL_ALLOCATIONS: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}
struct Allocator;
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if FAIL_ALLOCATIONS.try_with(Cell::get).unwrap_or(false) { return core::ptr::null_mut(); }
        if TRACK_ALLOCATIONS.try_with(Cell::get).unwrap_or(false) {
            ALLOCATIONS.with(|count| count.set(count.get() + 1));
        }
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) { System.dealloc(pointer, layout); }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if FAIL_ALLOCATIONS.try_with(Cell::get).unwrap_or(false) { return core::ptr::null_mut(); }
        if TRACK_ALLOCATIONS.try_with(Cell::get).unwrap_or(false) {
            ALLOCATIONS.with(|count| count.set(count.get() + 1));
        }
        System.realloc(pointer, layout, size)
    }
}
#[global_allocator] static ALLOCATOR: Allocator = Allocator;
type Word = usize;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/readonly_mapping.rs"]
mod readonly_mapping;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/vm_member_set.rs"]
mod vm_member_set;
use vm_member_set::VmMembers;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/vm_members.rs"]
mod vm_members;
mod state { pub use super::readonly_mapping::{ReadonlyMapping, ReadonlyOrigins}; }
const EIO: i32 = 5;
const EFAULT: i32 = 14;
const LINUX_STACK_TOP: Word = 0x7fff_ffff_0000;
const LINUX_STACK_BYTES: Word = 8 << 20;
pub const OS_MEMORY_RESIDENCY_PAGES: usize = 64;
pub fn request_process_memory_residency(_: Word, _: Word, _: usize) -> Result<Word, ()> {
    panic!("unexpected residency query during fault repair");
}
const LINUX_PAGE_SIZE: Word = 4096;
const LINUX_MAP_FIXED: Word = 16;
const LINUX_MAP_LOCKED: Word = 0x2000;
const LINUX_MAP_POPULATE: Word = 0x8000;
mod guest_views {
    pub(super) struct BeforeMmap;
    impl BeforeMmap {
        pub(super) fn capture(_: &super::Runtime, _: usize) -> Option<Self> { Some(Self) }
        pub(super) fn completed_fault(self, _: &super::Runtime, _: usize, base: usize, bytes: usize) {
            super::REBASED.with_borrow_mut(|rows| rows.push((base, bytes)));
        }
    }
    pub(super) fn invalidate(_: &super::Runtime, _: usize) {}
    pub(super) fn has_cached_owner(runtime: &super::Runtime, _: usize) -> bool { runtime.cached_owner }
    pub(super) fn invalidate_range(_: &super::Runtime, _: usize, base: usize, bytes: usize) {
        super::RANGE_INVALIDATIONS.with_borrow_mut(|rows| rows.push((base, bytes,
            super::BACKEND.with_borrow(|b| b.calls.clone()))));
    }
}
thread_local! { static RANGE_INVALIDATIONS: RefCell<Vec<(Word, Word, Vec<Call>)>> = const { RefCell::new(Vec::new()) }; }
thread_local! { static REBASED: RefCell<Vec<(Word, Word)>> = const { RefCell::new(Vec::new()) }; }
pub use nanami_uapi::os::{OS_PRIVATE_WRITE_DETACH, OS_PRIVATE_WRITE_QUERY, OS_PRIVATE_WRITE_DETACH_DEFERRED, OS_PRIVATE_WRITE_DETACH_POPULATE};
#[macro_export]
macro_rules! println {
    ($($args:tt)*) => {};
}
#[derive(Default)]
struct Signals {
    stopped: bool,
    stopped_context: Option<()>,
}
#[derive(Default)]
struct Rootfs {
    prepared: bool,
}
struct Process {
    mappings: Mappings,
    pid: Word,
    pcb: Word,
    vm_group: Word,
    vm_members: VmMembers,
    vm_private_shared: bool,
    vm_writable_private_shared: bool,
    exited: bool,
    parked: bool,
    mmap_waiting: bool,
    file_io_waiting: bool,
    rootfs: Rootfs,
    signals: Signals,
}
struct Mapping { base: Word, size: Word, prot: Word, anonymous: bool, data_exempt: bool }
fn file_mapping(base: Word, size: Word, prot: Word) -> Mapping {
    Mapping { base, size, prot, anonymous: false, data_exempt: false }
}
struct Mappings(Word, Vec<Mapping>);
impl Mappings {
    fn record_anonymous_write(&self, _: Word) {}
    fn record_single_page_fault(&self, _: Word) {}
    fn invalidate_views(&self) {
        BACKEND.with_borrow_mut(|backend| backend.calls.push(Call::Invalidate));
    }
    fn generation(&self) -> Word { self.0 }
    fn iter(&self) -> impl Iterator<Item=&Mapping> { self.1.iter() }
    fn any_checked_overlap(&self, address: Word, end: Word, mut matches: impl FnMut(&Mapping) -> bool) -> bool {
        self.1.iter().any(|mapping| mapping.base < end
            && mapping.base.checked_add(mapping.size).is_some_and(|stop| address < stop)
            && matches(mapping))
    }
}
impl Process {
    fn parked_context(&self) -> Option<()> {
        self.parked.then_some(())
    }
    fn signals(&self) -> Option<&Signals> {
        Some(&self.signals)
    }
}
struct Runtime {
    fault_permissions: Option<Word>,
    fault_access: bool,
    cached_owner: bool,
    readonly_mapping: state::ReadonlyOrigins,
    anonymous_fault_support: Cell<u8>,
    anonymous_run_support: core::cell::Cell<Option<bool>>,
    fresh_cluster_support: core::cell::Cell<Option<bool>>,
    fresh_run_support: core::cell::Cell<Option<bool>>,
    fresh_page_support: bool,
    anonymous_writes: write_streams::WriteStreams,
    anonymous_write_history: [core::cell::Cell<(Word, Word, u64)>; 64],
    managed: Vec<Process>,
    current_fault_pid: Word,
}
impl Runtime {
    fn mapping_at(&self, pid: Word, address: Word) -> Option<&Mapping> {
        self.managed_process(pid)?.mappings.1.iter().find(|mapping|
            mapping.base <= address && address - mapping.base < mapping.size)
    }
    fn can_protect_mapping(&self, _: Word, _: Word, _: Word) -> bool { self.fault_access }
    fn mapping_protection_needed(&self, _: Word, _: Word, _: Word, _: Word) -> Option<bool> { Some(true) }
    fn mapping_prot(&self, _: Word, _: Word, _: Word) -> Option<Word> { self.fault_permissions }
    fn memory_access_allowed(&self, _: Word, _: Word, _: Word, _: Word) -> bool { self.fault_access }
    fn vm_group(&self, pid: Word) -> Word {
        self.managed_process(pid).map_or(0, |process| process.vm_group)
    }
    fn managed_process(&self, pid: Word) -> Option<&Process> {
        self.managed.iter().find(|p| p.pid == pid)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Query,
    Fused,
    Run(Word, Word),
    Cluster(Word),
    FreshRun(Word, Word),
    Point(Word),
    Suspend(Word),
    Detach,
    Protect,
    Invalidate,
    Write,
    Resume(Word),
    Kill(Word),
    Release,
}
struct Backend {
    fused_supported: bool,
    support_queries: usize,
    fail_fused: bool,
    decline_run: bool,
    shared: bool,
    fail_stop: Word,
    fail_resume: Word,
    fail_detach: bool,
    fail_protect: bool,
    calls: Vec<Call>,
    detach_modes: Vec<Word>,
}
thread_local! {
    static BACKEND: RefCell<Backend> = const { RefCell::new(Backend { fused_supported: false, support_queries: 0, fail_fused: false, decline_run: false, shared: true, fail_stop: 0, fail_resume: 0, fail_detach: false, fail_protect: false, calls: Vec::new(), detach_modes: Vec::new() }) };
}
mod large_fault {
    pub(super) fn fresh_page_supported(runtime: &super::Runtime) -> bool {
        runtime.fresh_page_support
    }
}
pub fn request_process_try_fresh_anonymous_fault(_: Word, page: Word) -> Result<bool, ()> {
    BACKEND.with_borrow_mut(|backend| {
        backend.calls.push(Call::Point(page));
        if backend.fail_fused { Err(()) } else { Ok(!backend.decline_run) }
    })
}
pub fn request_process_fresh_run_supported() -> Result<bool, ()> { Ok(false) }
pub fn request_process_try_fresh_run(_: Word, page: Word, last: Word) -> Result<bool, ()> {
    BACKEND.with_borrow_mut(|backend| {
        backend.calls.push(Call::FreshRun(page, last));
        if backend.fail_fused { Err(()) } else { Ok(!backend.decline_run) }
    })
}
pub fn request_process_fresh_cluster_supported() -> Result<bool, ()> { Ok(false) }
pub fn request_process_try_fresh_cluster(_: Word, base: Word) -> Result<bool, ()> {
    BACKEND.with_borrow_mut(|backend| {
        backend.calls.push(Call::Cluster(base));
        if backend.fail_fused { Err(()) } else { Ok(!backend.decline_run) }
    })
}
pub fn request_process_anonymous_run_supported() -> Result<bool, ()> { Ok(true) }
pub fn request_process_anonymous_run(_: Word, page: Word, last: Word) -> Result<Word, ()> {
    BACKEND.with_borrow_mut(|backend| {
        backend.calls.push(Call::Run(page, last));
        if backend.fail_fused { Err(()) } else if backend.decline_run { Ok(page) } else { Ok(last) }
    })
}
pub fn request_process_anonymous_fault_supported() -> Result<bool, ()> {
    BACKEND.with_borrow_mut(|backend| {
        backend.support_queries += 1;
        Ok(backend.fused_supported)
    })
}
pub fn request_process_anonymous_fault(_: Word, page: Word) -> Result<(), ()> {
    assert_eq!(page & 4095, 0);
    BACKEND.with_borrow_mut(|backend| {
        backend.calls.push(Call::Fused);
        if backend.fail_fused { Err(()) } else { Ok(()) }
    })
}
pub fn request_process_mapping_protect(_: Word, page: Word, bytes: Word, permissions: Word) -> Result<(), ()> {
    assert_eq!(page & 4095, 0);
    assert_eq!(bytes, 4096);
    assert!(permissions & 2 != 0);
    BACKEND.with(|backend| {
        let mut b = backend.borrow_mut();
        b.calls.push(Call::Protect);
        if b.fail_protect { Err(()) } else { Ok(()) }
    })
}
fn map_request_error(_: ()) -> i32 {
    EIO
}
pub fn request_process_private_write(_: Word, _: Word, _: Word, mode: Word) -> Result<bool, ()> {
    BACKEND.with(|backend| {
        let mut backend = backend.borrow_mut();
        if mode == OS_PRIVATE_WRITE_QUERY {
            backend.calls.push(Call::Query);
            return Ok(backend.shared);
        }
        assert!(matches!(mode, OS_PRIVATE_WRITE_DETACH | OS_PRIVATE_WRITE_DETACH_DEFERRED | OS_PRIVATE_WRITE_DETACH_POPULATE));
        backend.detach_modes.push(mode);
        backend.calls.push(Call::Detach);
        if backend.fail_detach {
            return Err(());
        }
        Ok(backend.shared)
    })
}
pub fn request_process_kill(pid: Word, _: Word) -> Result<(), ()> {
    BACKEND.with(|backend| backend.borrow_mut().calls.push(Call::Kill(pid)));
    Ok(())
}
pub mod arch {
    pub mod process_control_block {
        use super::super::*;
        pub fn suspend(pcb: Word) -> Result<(), ()> {
            BACKEND.with(|backend| {
                let mut backend = backend.borrow_mut();
                backend.calls.push(Call::Suspend(pcb));
                if backend.fail_stop == pcb {
                    return Err(());
                }
                Ok(())
            })
        }
        pub fn resume(pcb: Word) -> Result<(), ()> {
            BACKEND.with(|backend| {
                let mut backend = backend.borrow_mut();
                backend.calls.push(Call::Resume(pcb));
                if backend.fail_resume == pcb {
                    return Err(());
                }
                Ok(())
            })
        }
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/private_memory.rs"]
mod production;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/anonymous_fault.rs"]
mod anonymous_fault;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/file_remap.rs"]
mod remap;

// Model the mprotect adapter's hardware/metadata effects, using the production
// private-write guard. This checks that writable remap admission still enters
// its stop/DETACH/protect protocol rather than returning after a rights update.
fn sys_mprotect(runtime: &mut Runtime, pid: Word, base: Word, bytes: Word, prot: Word) -> Result<Word,i32> {
    let origin=remap::before_protect(runtime,pid,prot);
    production::with_private_protect(runtime,pid,base,bytes,|| {
        request_process_mapping_protect(pid,base,bytes,prot).map_err(map_request_error)
    })?;
    let group=runtime.vm_group(pid);
    for process in &mut runtime.managed {
        if process.vm_group==group { process.mappings.0+=1; }
    }
    remap::after_protect(runtime,pid,origin);
    Ok(0)
}
fn sys_munmap(_: &mut Runtime, _: Word, _: Word, _: Word) -> Result<Word,i32> {
    BACKEND.with_borrow_mut(|b| b.calls.push(Call::Release));
    Ok(0)
}
fn private_repaired(runtime: &Runtime, pid: Word, address: Word, code: Word) -> bool {
    production::materialize_private_write_fault(runtime, pid, address, code) == Some(true)
}

fn setup() -> Runtime {
    RANGE_INVALIDATIONS.with_borrow_mut(Vec::clear);
    REBASED.with_borrow_mut(Vec::clear);
    BACKEND.with(|backend| {
        *backend.borrow_mut() = Backend {
            fused_supported: false,
            support_queries: 0,
            fail_fused: false,
            decline_run: false,
            shared: true,
            fail_stop: 0,
            fail_resume: 0,
            fail_detach: false,
            fail_protect: false,
            calls: Vec::new(),
            detach_modes: Vec::new(),
        }
    });
    Runtime {
        fault_permissions: Some(3),
        fault_access: true,
        cached_owner: false,
        readonly_mapping: state::ReadonlyOrigins::new(),
        anonymous_fault_support: Cell::new(0),
        anonymous_run_support: core::cell::Cell::new(None),
        fresh_cluster_support: core::cell::Cell::new(None),
        fresh_run_support: core::cell::Cell::new(None),
        fresh_page_support: false,
        anonymous_writes: write_streams::WriteStreams::new(),
        anonymous_write_history: [const { Cell::new((0, 0, 0)) }; 64],
        current_fault_pid: 1,
        managed: (1..=8)
            .map(|pid| Process {
                mappings: Mappings(1, Vec::new()),
                pid,
                pcb: pid + 100,
                vm_group: 1,
                vm_members: (0..8).fold(VmMembers::EMPTY, VmMembers::with),
                vm_private_shared: true,
                vm_writable_private_shared: true,
                exited: false,
                parked: false,
                mmap_waiting: false,
                file_io_waiting: false,
                rootfs: Rootfs::default(),
                signals: Signals::default(),
            })
            .collect(),
    }
}

fn barrier_fixture(count: usize) -> Runtime {
    let mut runtime = setup();
    runtime.managed.truncate(count);
    for pid in 9..=count {
        runtime.managed.push(Process {
            mappings: Mappings(1, Vec::new()), pid, pcb: pid + 100, vm_group: 1,
            vm_members: VmMembers::EMPTY, vm_private_shared: true,
            vm_writable_private_shared: true, exited: false, parked: false, mmap_waiting: false, file_io_waiting: false,
            rootfs: Rootfs::default(), signals: Signals::default(),
        });
    }
    let mask = (0..count).fold(VmMembers::EMPTY, VmMembers::with);
    for process in &mut runtime.managed { process.vm_members = mask; }
    BACKEND.with_borrow_mut(|backend| backend.calls.reserve(2 * count + 8));
    runtime
}

#[test]
fn common_barriers_allocate_no_heap_and_overflow_keeps_all_peers_in_exact_stop_resume_order() {
    for count in [1, 2, 8, 9, 10, 32, 128] {
        let runtime = barrier_fixture(count);
        ALLOCATIONS.with(|counter| counter.set(0));
        TRACK_ALLOCATIONS.with(|enabled| enabled.set(true));
        let result = production::with_vm_quiescence(&runtime, 1, write);
        TRACK_ALLOCATIONS.with(|enabled| enabled.set(false));
        assert_eq!(result, Ok(91));
        let allocations = ALLOCATIONS.with(Cell::get);
        if count <= 9 { assert_eq!(allocations, 0); } else { assert!(allocations > 0); }
        let mut expected: Vec<_> = (2..=count).map(|pid| Call::Suspend(pid + 100)).collect();
        expected.push(Call::Write);
        expected.extend((2..=count).rev().map(|pid| Call::Resume(pid + 100)));
        calls(&expected);
    }
}

#[test]
fn barrier_scratch_allocation_failure_stops_no_peer_and_runs_no_mutation() {
    let runtime = barrier_fixture(12);
    FAIL_ALLOCATIONS.with(|enabled| enabled.set(true));
    let result = production::with_vm_quiescence(&runtime, 1,
        || panic!("scratch growth failure cannot execute mutation"));
    FAIL_ALLOCATIONS.with(|enabled| enabled.set(false));
    assert_eq!(result, Err::<(), _>(EIO));
    calls(&[]);
    // A subsequent full barrier still owns and resumes every peer normally.
    assert_eq!(production::with_vm_quiescence(&runtime, 1, write), Ok(91));
}

#[test]
fn overflow_barriers_resume_only_acknowledged_prefix_on_stop_failure() {
    for failed in [102, 109, 112, 132] {
        let runtime = barrier_fixture(32);
        BACKEND.with_borrow_mut(|backend| backend.fail_stop = failed);
        assert_eq!(production::with_vm_quiescence(&runtime, 1,
            || panic!("failed stop cannot execute mutation")), Err::<(), _>(EIO));
        let mut expected: Vec<_> = (102..=failed).map(Call::Suspend).collect();
        expected.extend((102..failed).rev().map(Call::Resume));
        calls(&expected);
    }
}

#[test]
fn confined_mapping_invalidation_keeps_stop_ack_order_and_does_not_run_after_failed_stop() {
    let r = setup();
    assert_eq!(production::with_mapping_mutation(&r, 1, 0x400000, 1 << 21, true, || {
        RANGE_INVALIDATIONS.with_borrow(|rows| {
            assert_eq!(rows.len(), 1);
            assert_eq!((rows[0].0, rows[0].1), (0x400000, 1 << 21));
            assert_eq!(rows[0].2, (2..=8).map(|p| Call::Suspend(p + 100)).collect::<Vec<_>>());
        });
        Err::<(), _>(EIO)
    }), Err(EIO));
    BACKEND.with_borrow(|b| assert!(b.calls.ends_with(
        &(2..=8).rev().map(|p| Call::Resume(p + 100)).collect::<Vec<_>>())));
    let r = setup();
    BACKEND.with_borrow_mut(|b| b.fail_stop = 104);
    assert_eq!(production::with_mapping_mutation(&r, 1, 0x400000, 1 << 21, true,
        || panic!("unacknowledged peer cannot reach mutation")), Err::<(), _>(EIO));
    RANGE_INVALIDATIONS.with_borrow(|rows| assert!(rows.is_empty()));
}
fn write() -> Result<Word, i32> {
    BACKEND.with(|backend| backend.borrow_mut().calls.push(Call::Write));
    Ok(91)
}
fn calls(expected: &[Call]) {
    BACKEND.with(|backend| assert_eq!(backend.borrow().calls, expected));
}

#[test]
fn protection_writes_and_faults_select_their_distinct_detach_contracts() {
    for kind in 0..5 {
        let r = setup();
        let result = match kind {
            0 => production::with_private_protect(&r, 1, 4096, 4096, write),
            1 => production::with_snapshot_write(&r, 1, 4096, 4096, write),
            2 => production::with_private_write(&r, 1, 4096, 4096, write),
            3 => production::with_checked_private_write(&r, 1, 4096, 4096, write),
            _ => {
                let repaired = private_repaired(&r, 1, 4099, 3);
                if !cfg!(target_arch = "x86_64") {
                    assert!(!repaired);
                    calls(&[]);
                    continue;
                }
                assert!(repaired);
                Ok(91)
            }
        };
        assert_eq!(result, Ok(91));
        BACKEND.with_borrow(|b| assert_eq!(b.detach_modes,
            [if kind < 2 { OS_PRIVATE_WRITE_DETACH_DEFERRED }
                else if kind == 4 { OS_PRIVATE_WRITE_DETACH_POPULATE } else { OS_PRIVATE_WRITE_DETACH }]));
    }
}

#[test]
fn writable_fixed_reuse_keeps_cow_peer_stop_and_cleanup_ack_failures_authoritative() {
    for copied in [false,true] {
        for failure in 0..4 {
            let mut r=setup();
            for p in &mut r.managed[2..] { p.parked=true; }
            let constructor=if copied { state::ReadonlyMapping::copied } else { state::ReadonlyMapping::new };
            r.readonly_mapping.set(1, constructor(1,1<<32|7,8192,4096,8192,0).in_vm(1));
            BACKEND.with_borrow_mut(|b| match failure {
                1 => b.fail_stop=102,
                2 => b.fail_detach=true,
                3 => b.fail_protect=true,
                _ => {},
            });
            assert_eq!(remap::reuse(&mut r,1,1<<32|7,8192,4096,4096,0,3,18),
                if failure==0 {Ok(true)} else {Err(EIO)});
            assert_eq!(r.readonly_mapping.get(1).generation,0);
            match failure {
                0 => calls(&[Call::Query,Call::Suspend(102),Call::Detach,Call::Protect,Call::Resume(102)]),
                1 => calls(&[Call::Query,Call::Suspend(102),Call::Release]),
                2 => calls(&[Call::Query,Call::Suspend(102),Call::Detach,Call::Resume(102),Call::Release]),
                _ => calls(&[Call::Query,Call::Suspend(102),Call::Detach,Call::Protect,Call::Resume(102),Call::Release]),
            }
        }
    }
    let mut r=setup();
    for p in &mut r.managed { p.vm_private_shared=false; }
    r.readonly_mapping.set(1, state::ReadonlyMapping::copied(1,1<<32|7,8192,4096,8192,0).in_vm(1));
    assert_eq!(remap::reuse(&mut r,1,1<<32|7,8192,4096,4096,0,3,18),Ok(true));
    calls(&[Call::Protect]); // sole-owner copied backing needs no detach
}

#[test]
fn protect_with_quiescent_peers_and_no_views_detaches_without_query() {
    for shared in [false, true] {
        let mut runtime = setup();
        runtime.managed[1].parked = true;
        runtime.managed[2].rootfs.prepared = true;
        runtime.managed[3].signals.stopped = true;
        runtime.managed[4].signals.stopped_context = Some(());
        runtime.managed[5].exited = true;
        runtime.managed[6].vm_group = 9;
        runtime.managed[7].pid = 0;
        BACKEND.with(|b| b.borrow_mut().shared = shared);
        assert_eq!(production::with_private_protect(&runtime, 1, 4096, 4096, write), Ok(91));
        calls(&[Call::Detach, Call::Write]);
    }
}

#[test]
fn queued_io_copyout_never_resumes_the_parked_caller_or_another_pending_reader() {
    // A notification can complete a COW read when there is no current fault.
    // Only the completion handler may set the result registers and resume.
    let mut runtime = barrier_fixture(3);
    runtime.current_fault_pid = 0;
    runtime.managed[0].file_io_waiting = true;
    runtime.managed[1].file_io_waiting = true;
    assert_eq!(production::with_vm_quiescence(&runtime, 1, write), Ok(91));
    calls(&[Call::Suspend(103), Call::Write, Call::Resume(103)]);
}

#[test]
fn a_peer_mapping_change_leaves_pending_file_io_parked_until_completion() {
    let mut runtime = barrier_fixture(2);
    runtime.managed[1].file_io_waiting = true;
    assert_eq!(production::with_vm_quiescence(&runtime, 1, write), Ok(91));
    calls(&[Call::Write]);
    BACKEND.with_borrow_mut(|backend| backend.calls.clear());
    runtime.managed[1].file_io_waiting = false;
    assert_eq!(production::with_vm_quiescence(&runtime, 1, write), Ok(91));
    calls(&[Call::Suspend(102), Call::Write, Call::Resume(102)]);
}

#[test]
fn accepted_mmap_is_not_a_running_vm_user_to_suspend_and_replay() {
    let mut runtime = barrier_fixture(2);
    runtime.managed[1].mmap_waiting = true;
    assert_eq!(production::with_vm_quiescence(&runtime, 1, write), Ok(91));
    calls(&[Call::Write]);
}

#[test]
fn quiescent_copyout_preparation_counts_shared_empty_and_failed_detach_requests() {
    for mode in 0..3 {
        let mut runtime = setup(); runtime.managed.truncate(1);
        runtime.readonly_mapping.set(1, state::ReadonlyMapping::new(3, 1 << 32 | 7, 4096, 4096, 4096, 0));
        BACKEND.with(|b| { let mut b=b.borrow_mut(); b.shared=mode!=0; b.fail_detach=mode==2; });
        assert_eq!(production::with_private_write(&runtime, 1, 4096, 4096, write), if mode==2 { Err(EIO) } else { Ok(91) });
        assert_eq!(runtime.readonly_mapping.get(1).generation, 0);
        BACKEND.with(|b| {
            let b=b.borrow();
            let requests=b.calls.iter().filter(|c| matches!(c, Call::Query | Call::Detach)).count();
            assert_eq!(requests, 1);
            assert!(!b.calls.iter().any(|c| matches!(c, Call::Suspend(_) | Call::Resume(_))));
            assert_eq!(b.calls.contains(&Call::Write), mode!=2);
            std::println!("COPYOUT-PREP mode={mode} requests={requests}");
        });
    }
}

#[test]
fn copyout_keeps_query_and_acknowledged_barrier_for_cached_views_or_running_peers() {
    for cached in [false,true] {
        for shared in [false,true] {
            let mut r=setup();r.managed.truncate(if cached { 1 } else { 2 });r.cached_owner=cached;
            BACKEND.with(|b| b.borrow_mut().shared=shared);
            production::with_private_write(&r,1,4096,4,write).unwrap();
            let expected=if !shared { vec![Call::Query,Call::Write] }
                else if cached { vec![Call::Query,Call::Detach,Call::Write] }
                else { vec![Call::Query,Call::Suspend(102),Call::Detach,Call::Write,Call::Resume(102)] };
            calls(&expected);
        }
    }
}

#[test]
fn protect_preserves_query_for_active_peers_or_any_cached_alias() {
    for cached in [false, true] {
        for shared in [false, true] {
            let mut runtime = setup(); runtime.managed.truncate(if cached { 1 } else { 2 });
            runtime.cached_owner = cached;
            BACKEND.with(|b| b.borrow_mut().shared = shared);
            assert_eq!(production::with_private_protect(&runtime, 1, 4096, 4096, write), Ok(91));
            let expected = if !shared { vec![Call::Query, Call::Write] }
                else if cached { vec![Call::Query, Call::Detach, Call::Write] }
                else { vec![Call::Query, Call::Suspend(102), Call::Detach, Call::Write, Call::Resume(102)] };
            calls(&expected);
        }
    }
}

#[test]
fn direct_protect_detach_failure_clears_proof_and_never_writes() {
    let mut runtime = setup(); runtime.managed.truncate(1);
    runtime.readonly_mapping.set(1, state::ReadonlyMapping::new(3, 1 << 32 | 7, 4096, 4096, 4096, 0));
    BACKEND.with(|b| b.borrow_mut().fail_detach = true);
    assert_eq!(production::with_private_protect(&runtime, 1, 4096, 4096, write), Err(EIO));
    calls(&[Call::Detach]);
    assert_eq!(runtime.readonly_mapping.get(1).generation, 0);
}

#[test]
fn unshared_or_zero_byte_protect_keeps_no_request_fast_path() {
    for bytes in [0, 4096] {
        let mut runtime = setup(); runtime.managed[0].vm_private_shared = false;
        assert_eq!(production::with_private_protect(&runtime, 1, 4096, bytes, write), Ok(91));
        calls(&[Call::Write]);
    }
}

#[test]
fn guard_stops_only_active_vm_peers_never_replaying_a_handled_wait() {
    let mut runtime = setup();
    runtime.managed[2].parked = true;
    runtime.managed[3].rootfs.prepared = true;
    runtime.managed[4].signals.stopped = true;
    runtime.managed[5].signals.stopped_context = Some(());
    runtime.managed[6].exited = true;
    runtime.managed[7].vm_group = 8;
    assert_eq!(
        production::with_private_write(&runtime, 1, 4096, 4096, write),
        Ok(91)
    );
    calls(&[
        Call::Query,
        Call::Suspend(102),
        Call::Detach,
        Call::Write,
        Call::Resume(102),
    ]);
}

#[test]
fn cold_write_view_requires_the_current_fault_and_no_runnable_vm_user() {
    let enabled=option_env!("NANAMI_COLD_WRITE_VIEWS")!=Some("0");
    for mode in 0..8 {
        let mut r=setup();r.managed.truncate(2);
        match mode {
            0=>{}, // A running peer forbids a cold attempt.
            1=>r.managed[1].parked=true,
            2=>r.managed[1].rootfs.prepared=true,
            3=>r.managed[1].signals.stopped=true,
            4=>r.managed[1].signals.stopped_context=Some(()),
            5=>r.managed[1].exited=true,
            6=>r.managed[1].vm_group=2,
            _=>r.managed[1].pid=0,
        }
        assert_eq!(production::can_try_cold_write_view(&r,1),enabled && mode!=0);
        BACKEND.with_borrow(|b|assert!(b.calls.is_empty()));
    }
    for invalid in 0..5 {
        let mut r=setup();r.managed.truncate(1);
        match invalid { 0=>r.current_fault_pid=0,1=>r.current_fault_pid=2,
            2=>r.managed[0].exited=true,3=>r.managed[0].vm_group=0,_=>r.managed[0].pid=2 }
        assert!(!production::can_try_cold_write_view(&r,1));
        assert!(!production::can_try_cold_write_view(&r,0));
    }
}

#[test]
fn known_snapshot_skips_query_but_still_detaches_under_vm_quiescence() {
    for marker in [false, true] {
        let mut runtime = setup(); runtime.managed.truncate(2);
        runtime.managed[0].vm_private_shared = marker;
        runtime.readonly_mapping.set(1, state::ReadonlyMapping::new(3, 1 << 32 | 7, 4096, 4096, 4096, 0));
        BACKEND.with(|b| b.borrow_mut().shared = false);
        assert_eq!(production::with_snapshot_write(&runtime, 1, 4096, 4096, write), Ok(91));
        RANGE_INVALIDATIONS.with_borrow(|rows| {
            assert_eq!(rows.as_slice(), &[(4096, 4096, vec![Call::Suspend(102)])]);
        });
        calls(&[Call::Suspend(102), Call::Detach, Call::Write, Call::Resume(102)]);
        assert_eq!(runtime.readonly_mapping.get(1).generation, 0);
    }
}

#[test]
fn known_snapshot_stop_detach_and_operation_failures_keep_barrier_order() {
    for stage in 0..3 {
        let mut runtime = setup(); runtime.managed.truncate(2);
        runtime.readonly_mapping.set(1, state::ReadonlyMapping::new(3, 1 << 32 | 7, 4096, 4096, 4096, 0));
        BACKEND.with(|b| {
            let mut b = b.borrow_mut(); b.fail_stop = if stage == 0 { 102 } else { 0 };
            b.fail_detach = stage == 1;
        });
        assert_eq!(production::with_snapshot_write(&runtime, 1, 4096, 4096, || {
            write()?; Err::<Word, _>(EIO)
        }), Err(EIO));
        RANGE_INVALIDATIONS.with_borrow(|rows| {
            if stage == 0 {
                assert!(rows.is_empty());
            } else {
                assert_eq!(rows.as_slice(), &[(4096, 4096, vec![Call::Suspend(102)])]);
            }
        });
        assert_eq!(runtime.readonly_mapping.get(1).generation, 0);
        match stage {
            0 => calls(&[Call::Suspend(102)]),
            1 => calls(&[Call::Suspend(102), Call::Detach, Call::Resume(102)]),
            _ => calls(&[Call::Suspend(102), Call::Detach, Call::Write, Call::Resume(102)]),
        }
    }
}

#[test]
fn ordinary_copyout_has_no_prepare_or_stop_and_unshared_range_only_queries() {
    let mut runtime = setup();
    runtime.managed[0].vm_private_shared = false;
    assert_eq!(
        production::with_private_write(&runtime, 1, 4096, 4096, write),
        Ok(91)
    );
    calls(&[Call::Write]);
    BACKEND.with(|backend| {
        let mut backend = backend.borrow_mut();
        backend.calls.clear();
        backend.shared = false;
    });
    runtime.managed[0].vm_private_shared = true;
    assert_eq!(
        production::with_private_write(&runtime, 1, 4096, 4096, write),
        Ok(91)
    );
    calls(&[Call::Query, Call::Write]);
}

#[test]
fn stop_failure_resumes_only_acknowledged_prefix_without_detach_or_write() {
    let runtime = setup();
    BACKEND.with(|backend| backend.borrow_mut().fail_stop = 103);
    assert_eq!(
        production::with_private_write(&runtime, 1, 4096, 4096, write),
        Err(EIO)
    );
    calls(&[
        Call::Query,
        Call::Suspend(102),
        Call::Suspend(103),
        Call::Resume(102),
    ]);
}

#[test]
fn detach_and_operation_failures_restore_only_previously_running_tasks() {
    for fail_detach in [true, false] {
        let mut runtime = setup();
        runtime.managed.truncate(3);
        BACKEND.with(|backend| backend.borrow_mut().fail_detach = fail_detach);
        assert_eq!(
            production::with_private_write(&runtime, 1, 4096, 4096, || Err::<Word, _>(EIO)),
            Err(EIO)
        );
        calls(&[
            Call::Query,
            Call::Suspend(102),
            Call::Suspend(103),
            Call::Detach,
            Call::Resume(103),
            Call::Resume(102),
        ]);
    }
}

#[test]
fn resume_failure_kills_failed_peer_without_reversing_a_committed_write() {
    let mut runtime = setup();
    runtime.managed.truncate(2);
    BACKEND.with(|backend| backend.borrow_mut().fail_resume = 102);
    assert_eq!(
        production::with_private_write(&runtime, 1, 4096, 4096, write),
        Ok(91)
    );
    calls(&[
        Call::Query,
        Call::Suspend(102),
        Call::Detach,
        Call::Write,
        Call::Resume(102),
        Call::Kill(2),
    ]);
}

#[test]
fn marking_sharing_follows_vm_group_not_process_group_and_reaches_all_peers() {
    let mut runtime = setup();
    runtime.managed[7].vm_group = 8;
    for process in &mut runtime.managed {
        process.vm_private_shared = false;
        process.vm_writable_private_shared = false;
    }
    production::mark_shared(&mut runtime, 1);
    assert!(runtime.managed[..7].iter().all(|p| p.vm_private_shared));
    assert!(!runtime.managed[7].vm_private_shared);
    assert!(runtime.managed[..7].iter().all(|p| p.vm_writable_private_shared));
    assert!(!runtime.managed[7].vm_writable_private_shared);
}

#[test]
fn checked_writes_in_another_vm_preserve_both_immutable_origins_even_at_the_same_va() {
    for copied in [false,true] {
        let mut r = setup();
        for p in &mut r.managed { p.vm_writable_private_shared = false; }
        r.managed[7].vm_group = 8;
        r.managed[7].mappings.0 = 99;
        let constructor = if copied { state::ReadonlyMapping::copied } else { state::ReadonlyMapping::new };
        let origin = constructor(1, 1 << 32 | 7, 8192, 4096, 8192, 0).in_vm(1);
        r.readonly_mapping.set(1, origin);
        for i in 0..2048 {
            // Coincident VAs in different VMs do not identify the same backing.
            production::with_checked_private_write(&r,8,4096 + i % 8192,8,|| Ok(())).unwrap();
            assert!(r.readonly_mapping.get(1).covers(1,1 << 32 | 7,8192,4096,8192,0));
        }
        calls(&[]);
        // Privileged writes invalidate their own VM, not unrelated loaders.
        production::with_private_write(&r,8,4096,8,|| Ok(())).unwrap();
        assert_eq!(r.readonly_mapping.get(1).generation,1);
    }
}

#[test]
fn foreign_vm_hint_never_authorizes_shared_vm_overlap_or_unknown_stale_and_failed_checks() {
    let origin = state::ReadonlyMapping::copied(1,1 << 32 | 7,8192,4096,8192,0).in_vm(1);
    for case in 0..7 {
        let mut r=setup();
        r.readonly_mapping.set(1, origin);
        let pid=if case==5 {99} else {8};
        match case {
            0 => {}, // CLONE_VM peer: same group and overlapping write
            1 => { r.managed[7].mappings.0=2; }, // stale same-VM generation
            2 => { r.managed[7].vm_group=0; },
            3 => { r.managed[7].vm_group=8;r.managed[7].mappings.0=0; },
            4 => { r.managed[7].vm_group=8;r.managed[7].exited=true; },
            5 => {},
            _ => { r.managed[7].vm_group=8; },
        }
        let (base,bytes)=if case==6 {(usize::MAX-1,4)} else {(4096,8)};
        production::invalidate_checked_write_origin(&r,pid,base,bytes);
        let expected = if case <= 1 { 0 } else { 1 };
        assert_eq!(r.readonly_mapping.get(1).generation,expected,"case={case}");
    }
    let mut r=setup();r.readonly_mapping.set(1, origin);
    production::invalidate_checked_write_origin(&r,8,12288,16);
    assert!(r.readonly_mapping.get(1).covers(1,1 << 32 | 7,8192,4096,8192,0));
    r.managed[0].mappings.0=2;
    r.managed[7].vm_group=8;r.managed[7].mappings.0=99;
    production::invalidate_checked_write_origin(&r,8,4096,8);
    assert!(!r.readonly_mapping.get(1).covers(2,1 << 32 | 7,8192,4096,8192,0),"foreign write cannot revive stale owner generation");
}

#[test]
fn checked_disjoint_writes_keep_immutable_provenance_but_overlap_and_stale_vm_clear_it() {
    let mut r = setup();
    for p in &mut r.managed { p.vm_writable_private_shared = false; }
    let origin = state::ReadonlyMapping::new(1, 1 << 32 | 7, 8192, 4096, 8192, 0);
    r.readonly_mapping.set(1, origin);
    for i in 0..2048 {
        let address = if i % 2 == 0 { 4080 } else { 12288 };
        production::with_checked_private_write(&r, 1, address, 16, || {
            assert!(r.readonly_mapping.get(1).covers(1, 1 << 32 | 7, 8192, 4096, 8192, 0));
            Ok(())
        }).unwrap();
    }
    calls(&[]);
    for (pid, address, bytes) in [(1,4095,2),(1,4096,1),(1,12287,2),
        (1,usize::MAX-1,4),(99,12288,16),(2,12288,16)] {
        r.managed[1].mappings.0 = 2;
        r.readonly_mapping.set(1, origin);
        production::invalidate_checked_write_origin(&r, pid, address, bytes);
        assert_eq!(r.readonly_mapping.get(1).generation, if pid == 99 { 1 } else { 0 });
    }
    r.readonly_mapping.set(1, origin);
    production::with_private_write(&r, 1, 12288, 16, || Ok(())).unwrap();
    assert_eq!(r.readonly_mapping.get(1).generation, 0);
}

#[test]
fn readonly_checked_copyout_skips_preparation_and_preserves_origin_invalidation() {
    for cached in [false, true] { for peers in [1, 2] {
        let mut r = setup(); r.managed.truncate(peers); r.cached_owner = cached;
        for p in &mut r.managed { p.vm_private_shared = false; p.vm_writable_private_shared = false; }
        production::mark_readonly_shared(&mut r, 1);
        assert!(r.managed.iter().all(|p| p.vm_private_shared && !p.vm_writable_private_shared));
        r.readonly_mapping.set(1, state::ReadonlyMapping::new(1, 1 << 32, 4096, 4096, 4096, 0));
        BACKEND.with(|b| b.borrow_mut().fail_detach = true);
        assert_eq!(production::with_checked_private_write(&r, 1, 4096, 16, || {
            assert_eq!(r.readonly_mapping.get(1).generation, 0); write()
        }), Ok(91));
        calls(&[Call::Write]);
    }}
}

#[test]
fn readonly_markers_keep_unchecked_writes_and_protect_on_the_full_cow_path() {
    for protect in [false, true] { for failed in [false, true] {
        let mut r = setup(); r.managed.truncate(2);
        for p in &mut r.managed { p.vm_private_shared = false; p.vm_writable_private_shared = false; }
        production::mark_readonly_shared(&mut r, 1);
        BACKEND.with(|b| b.borrow_mut().fail_detach = failed);
        let result = if protect { production::with_private_protect(&r, 1, 4096, 4096, write) }
            else { production::with_private_write(&r, 1, 4096, 16, write) };
        assert_eq!(result, if failed { Err(EIO) } else { Ok(91) });
        if failed { calls(&[Call::Query, Call::Suspend(102), Call::Detach, Call::Resume(102)]); }
        else { calls(&[Call::Query, Call::Suspend(102), Call::Detach, Call::Write, Call::Resume(102)]); }
    }}
}

#[test]
fn readonly_admission_never_downgrades_a_writable_fork_marker_and_hot_writes_skip_empty_ipc() {
    let mut r = setup(); r.managed.truncate(1);
    for p in &mut r.managed { p.vm_private_shared = false; p.vm_writable_private_shared = false; }
    production::mark_readonly_shared(&mut r, 1);
    BACKEND.with(|b| b.borrow_mut().shared = false);
    for _ in 0..2048 { production::with_private_write(&r, 1, 4096, 16, write).unwrap(); }
    let old = BACKEND.with(|b| b.borrow().calls.iter().filter(|c| matches!(c, Call::Query | Call::Detach)).count());
    BACKEND.with(|b| b.borrow_mut().calls.clear());
    for _ in 0..2048 { production::with_checked_private_write(&r, 1, 4096, 16, write).unwrap(); }
    let new = BACKEND.with(|b| b.borrow().calls.iter().filter(|c| matches!(c, Call::Query | Call::Detach)).count());
    assert_eq!((old, new), (2048, 0));
    std::println!("READONLY-COPYOUT writes=2048 old-prep-requests={old} new-prep-requests={new}");
    production::mark_shared(&mut r, 1);
    production::mark_readonly_shared(&mut r, 1);
    assert!(r.managed[0].vm_writable_private_shared);
    BACKEND.with(|b| { let mut b = b.borrow_mut(); b.shared = true; b.calls.clear(); });
    production::with_checked_private_write(&r, 1, 4096, 16, write).unwrap();
    calls(&[Call::Detach, Call::Write]);
}

#[test]
fn fork_barrier_quiesces_running_peers_even_without_shared_markers() {
    let mut runtime = setup();
    runtime.managed.truncate(2);
    runtime.managed[0].vm_private_shared = false;
    assert_eq!(production::with_vm_quiescence(&runtime, 1, write), Ok(91));
    calls(&[Call::Suspend(102), Call::Write, Call::Resume(102)]);
}

#[test]
fn large_mapping_mutations_stop_peers_before_the_rpc_and_resume_after_failure() {
    for fail in [false, true] {
        let mut r=setup(); r.managed.truncate(2);
        r.managed[0].mappings.1.push(file_mapping(0x400000, 1 << 21, 3));
        let result=production::with_mapping_mutation(&r,1,0x401000,4096,false,|| {
            write()?; if fail {Err(EIO)} else {Ok(91)}
        });
        assert_eq!(result,if fail {Err(EIO)} else {Ok(91)});
        calls(&[Call::Suspend(102),Call::Write,Call::Resume(102)]);
    }
}

#[test]
fn large_constructors_stop_peers_before_vma_publication_but_small_fresh_chunks_do_not() {
    for (base,bytes,creating,barrier) in [
        (0x400000,1<<21,true,true),
        (0x400000,65536,true,false),
        (0x3ff000,4096,false,false),
        (0x600000,4096,false,false),
        (0x5ff000,4096,false,true),
    ] {
        let mut r=setup(); r.managed.truncate(2);
        r.managed[0].mappings.1.push(file_mapping(0x400000, 1 << 21, 3));
        production::with_mapping_mutation(&r,1,base,bytes,creating,write).unwrap();
        if barrier { calls(&[Call::Suspend(102),Call::Write,Call::Resume(102)]); }
        else {calls(&[Call::Write]);}
    }
}

#[test]
fn huge_protect_combines_shape_and_cow_barriers_without_nested_resume() {
    for marker in [false,true] {
        let mut r=setup(); r.managed.truncate(2);
        r.managed[0].vm_private_shared=marker;
        r.managed[0].mappings.1.push(file_mapping(0x400000, 1 << 21, 3));
        BACKEND.with_borrow_mut(|b|b.shared=false);
        production::with_private_protect(&r,1,0x401000,4096,write).unwrap();
        if marker {calls(&[Call::Query,Call::Suspend(102),Call::Write,Call::Resume(102)]);}
        else {calls(&[Call::Suspend(102),Call::Write,Call::Resume(102)]);}
    }
    let mut r=setup();r.managed.truncate(2);
    r.managed[0].vm_writable_private_shared=false;
    r.managed[0].mappings.1.push(file_mapping(0x400000, 1 << 21, 3));
    production::with_checked_private_write(&r,1,0x401000,4,write).unwrap();
    calls(&[Call::Write]);
}

#[test]
fn huge_mutation_failed_stop_never_issues_rpc_and_resumes_only_acknowledged_stops() {
    let mut r=setup();r.managed.truncate(3);
    BACKEND.with_borrow_mut(|b|b.fail_stop=103);
    assert_eq!(production::with_mapping_mutation(&r,1,0x400000,1<<21,true,write),Err(EIO));
    calls(&[Call::Suspend(102),Call::Suspend(103),Call::Resume(102)]);
}

#[test]
fn privileged_writes_clear_immutable_origin_even_without_detach_or_guest_views() {
    for shared_marker in [false, true] {
        let mut runtime = setup();
        runtime.managed[0].vm_private_shared = shared_marker;
        BACKEND.with(|backend| backend.borrow_mut().shared = false);
        runtime.readonly_mapping.set(1, state::ReadonlyMapping::new(1, 1 << 32, 4096, 4096, 4096, 0));
        assert_eq!(production::with_private_write(&runtime, 1, 4096, 1, || {
            assert_eq!(runtime.readonly_mapping.get(1).generation, 0);
            write()
        }), Ok(91));
    }
}

#[test]
fn cow_fault_rejects_non_write_faults_and_requires_logical_rights_and_alpha_sharing() {
    for code in [0, 1, 4, 5, 15, 23, 39, 71] {
        let r = setup();
        assert!(!private_repaired(&r, 1, 0x12345, code));
        calls(&[]);
    }
    for rights in [None, Some(0), Some(1), Some(4), Some(5), Some(11)] {
        let mut r = setup(); r.fault_permissions = rights;
        assert!(!private_repaired(&r, 1, 0x12345, 7));
        calls(&[]);
    }
    let mut r = setup(); r.fault_access = false;
    assert!(!private_repaired(&r, 1, 0x12345, 7)); calls(&[]);
    let mut r = setup(); r.managed.truncate(1);
    BACKEND.with(|b| b.borrow_mut().shared = false);
    assert!(!private_repaired(&r, 1, 0x12345, 7));
    if cfg!(target_arch = "x86_64") {
        calls(&[Call::Detach]);
    } else {
        calls(&[]);
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn cow_fault_detaches_and_restores_rights_inside_acknowledged_vm_barrier() {
    for failure in 0..3 {
        let mut r = setup();
        r.managed.truncate(3);
        BACKEND.with(|b| { let mut b = b.borrow_mut();
            b.fail_stop = if failure == 1 { 103 } else { 0 };
            b.fail_detach = failure == 2;
        });
        assert_eq!(private_repaired(&r, 1, 0x47ffff, 7), failure == 0);
        let mut expected = vec![Call::Suspend(102), Call::Suspend(103)];
        RANGE_INVALIDATIONS.with_borrow(|rows| {
            if failure == 1 {
                assert!(rows.is_empty());
            } else {
                assert_eq!(rows.as_slice(), &[(0x440000, 0x40000, expected.clone())]);
            }
        });
        REBASED.with_borrow(|rows| {
            if failure == 0 {
                assert_eq!(rows.as_slice(), &[(0x440000, 0x40000)]);
            } else {
                assert!(rows.is_empty());
            }
        });
        if failure != 1 {
            expected.push(Call::Detach);
            expected.push(Call::Resume(103));
        }
        expected.push(Call::Resume(102));
        calls(&expected);
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn readonly_aliases_cannot_require_detachment_of_a_logically_writable_fault() {
    for code in [2, 3, 6, 7] {
        for permissions in [3, 7] {
            let mut r = setup();
            r.fault_permissions = Some(permissions);
            for process in &mut r.managed {
                process.vm_private_shared = false;
                process.vm_writable_private_shared = false;
            }
            production::mark_readonly_shared(&mut r, 1);
            assert!(r.managed.iter().all(|p| p.vm_private_shared && !p.vm_writable_private_shared));
            assert!(!private_repaired(&r, 1, 0x12345, code));
            calls(&[]);
            // A subsequent fork or zero-COW constructor must immediately
            // restore the complete barrier for every member of this same VM.
            production::mark_shared(&mut r, 1);
            assert!(r.managed.iter().all(|p| p.vm_writable_private_shared));
            assert!(private_repaired(&r, 1, 0x12345, code));
            let mut expected: Vec<_> = (102..=108).map(Call::Suspend).collect();
            expected.push(Call::Detach);
            expected.extend((102..=108).rev().map(Call::Resume));
            calls(&expected);
        }
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn parked_stopped_foreign_or_unaccepted_mapper_peers_keep_one_detach_request() {
    for state in 0..7 {
        let mut r = setup();
        r.managed.truncate(2);
        match state {
            0 => r.managed[1].parked = true,
            1 => r.managed[1].signals.stopped = true,
            2 => r.managed[1].vm_group = 2,
            3 => r.managed[1].mmap_waiting = true,
            4 => r.managed[1].rootfs.prepared = true,
            5 => r.managed[1].file_io_waiting = true,
            _ => r.managed[1].exited = true,
        }
        assert!(private_repaired(&r, 1, 0x12345, 7));
        calls(&[Call::Detach]);
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn missing_or_present_write_faults_use_the_sealed_population_mode_under_the_same_barrier() {
    for code in [2,3,6,7] {for shared in [false,true] {
        let mut r=setup();r.managed.truncate(1);
        BACKEND.with_borrow_mut(|b|b.shared=shared);
        assert_eq!(private_repaired(&r,1,0x12345,code),shared);
        calls(&[Call::Detach]);
        BACKEND.with_borrow(|b|assert_eq!(b.detach_modes,vec![OS_PRIVATE_WRITE_DETACH_POPULATE]));
    }}
}

#[test]
#[cfg(target_arch = "x86_64")]
fn cow_fault_success_is_final_without_an_extra_protection_transport() {
    for rights in [3, 7] {
        let mut r = setup(); r.fault_permissions = Some(rights);
        r.managed.truncate(1);
        // The old redundant transport would fail after a successful repair.
        BACKEND.with(|b| b.borrow_mut().fail_protect = true);
        assert!(private_repaired(&r, 1, 0x12345, 7));
        calls(&[Call::Detach]);
    }
}

#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/snapshot_fault.rs"]
mod snapshot_fault;

#[test]
#[cfg(target_arch = "aarch64")]
fn x86_fault_codes_do_not_modify_memory_or_issue_requests_on_arm() {
    for code in [0, 2, 3, 4, 6, 7, 16, 20, usize::MAX] {
        let runtime = setup();
        let origin = state::ReadonlyMapping::new(1, 1 << 32, 4096, 4096, 4096, 0);
        runtime.readonly_mapping.set(1, origin);
        assert!(!private_repaired(&runtime, 1, 0x12345, code));
        assert!(!snapshot_fault::materialize_snapshot_fault(&runtime, 1, 0x401123, code));
        assert_eq!(runtime.readonly_mapping.get(1).generation, origin.generation);
        calls(&[]);
    }
}

thread_local! {static POPULATE: std::cell::Cell<Result<bool,()>> = const {std::cell::Cell::new(Ok(true))};}
pub fn request_process_populate_snapshot_window(_: Word, page: Word, required: Word, start: Word, end: Word) -> Result<bool,()> {
    assert_eq!((start, end), (page, page + 4096));
    assert_eq!(page,0x401000);assert!(matches!(required,1|2|4));
    BACKEND.with_borrow_mut(|b| b.calls.push(Call::Write));POPULATE.with(|p|p.get())
}
#[test]
#[cfg(target_arch = "x86_64")]
fn snapshot_fault_requires_missing_pte_current_vma_and_alpha_admission_without_stopping_peers() {
    for code in [0,4,2,6,16,20] {
        let mut r=setup();r.fault_permissions=Some(7);
        assert!(snapshot_fault::materialize_snapshot_fault(&r,1,0x401123,code));
        BACKEND.with_borrow(|b|assert_eq!(b.calls,vec![Call::Write]));
    }
    for code in [1,3,5,8,9,32,64,usize::MAX] {
        let r=setup();assert!(!snapshot_fault::materialize_snapshot_fault(&r,1,0x401000,code));
        BACKEND.with_borrow(|b|assert!(b.calls.is_empty()));
    }
    for rights in [None,Some(0),Some(2),Some(8)] {
        let mut r=setup();r.fault_permissions=rights;
        assert!(!snapshot_fault::materialize_snapshot_fault(&r,1,0x401000,4));
        BACKEND.with_borrow(|b|assert!(b.calls.is_empty()));
    }
    for result in [Ok(false),Err(())] {
        let r=setup();POPULATE.with(|p|p.set(result));
        assert!(!snapshot_fault::materialize_snapshot_fault(&r,1,0x401000,4));
    }
    POPULATE.with(|p|p.set(Ok(true)));
}

mod private_memory {
    pub(super) use super::production::{with_mapping_mutation, with_vm_quiescence};
}

#[test]
fn unmarked_readonly_and_none_backing_still_detach_before_privileged_write_or_upgrade() {
    for rights in [0, 1, 4, 5] {
        for protect in [false, true] {
            let mut r = setup(); r.managed.truncate(1);
            r.managed[0].vm_private_shared = false;
            r.managed[0].vm_writable_private_shared = false;
            r.managed[0].mappings.1.push(file_mapping(0x400000, 4096, rights));
            let result = if protect {
                production::with_private_protect(&r, 1, 0x400000, 4096, || write())
            } else {
                production::with_private_write(&r, 1, 0x400000, 4096, || write())
            };
            assert_eq!(result, Ok(91));
            calls(&[Call::Detach, Call::Write]);
            BACKEND.with_borrow(|b| assert_eq!(b.detach_modes,
                vec![if protect { OS_PRIVATE_WRITE_DETACH_DEFERRED } else { OS_PRIVATE_WRITE_DETACH }]));
        }
    }
}

#[test]
fn unmarked_readonly_backing_retains_query_stop_ack_and_failed_stop_policy() {
    for fail in [false, true] {
        let mut r = setup();
        for p in &mut r.managed { p.vm_private_shared = false; p.vm_writable_private_shared = false; }
        r.managed[0].mappings.1.push(file_mapping(0x400000, 4096, 1));
        if fail { BACKEND.with_borrow_mut(|b| b.fail_stop = 104); }
        assert_eq!(production::with_private_protect(&r, 1, 0x400000, 4096, || write()),
            if fail { Err(EIO) } else { Ok(91) });
        BACKEND.with_borrow(|b| {
            assert_eq!(b.calls[0], Call::Query);
            let detach = b.calls.iter().position(|c| *c == Call::Detach);
            if fail { assert!(detach.is_none()); assert!(!b.calls.contains(&Call::Write)); }
            else {
                let detach = detach.unwrap();
                assert_eq!(&b.calls[1..detach], &(2..=8).map(|p| Call::Suspend(p + 100)).collect::<Vec<_>>());
                assert_eq!(b.calls[detach + 1], Call::Write);
            }
        });
    }
}

fn anonymous_fault_fixture() -> Runtime {
    let mut runtime = setup();
    runtime.managed.truncate(3);
    runtime.managed[0].mappings.1.push(Mapping {
        base: 0x12000, size: 4096, prot: 3, data_exempt: false, anonymous: true,
    });
    BACKEND.with_borrow_mut(|backend| backend.shared = false);
    runtime
}

#[test]
fn missing_anonymous_write_populates_before_the_single_vm_barrier_resumes() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let runtime = anonymous_fault_fixture();
    assert!(private_repaired(&runtime, 1, 0x12345, 6));
    calls(&[Call::Suspend(102), Call::Suspend(103), Call::Detach,
        Call::Invalidate, Call::Protect, Call::Resume(103), Call::Resume(102)]);
}

#[test]
fn non_anonymous_or_present_fault_never_turns_an_empty_detach_into_zero_memory() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    for (anonymous, code) in [(false, 6), (true, 7)] {
        let mut runtime = anonymous_fault_fixture();
        runtime.managed[0].mappings.1[0].anonymous = anonymous;
        assert!(!private_repaired(&runtime, 1, 0x12345, code));
        calls(&[Call::Suspend(102), Call::Suspend(103), Call::Detach,
            Call::Resume(103), Call::Resume(102)]);
    }
}

#[test]
fn a_file_replacing_the_initial_stack_keeps_the_file_fault_fallback() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let mut runtime = anonymous_fault_fixture();
    let address = LINUX_STACK_TOP - 4096;
    runtime.managed[0].mappings.1[0] = file_mapping(address, 4096, 3);
    assert!(!private_repaired(&runtime, 1, address, 6));
    calls(&[Call::Suspend(102), Call::Suspend(103), Call::Detach,
        Call::Resume(103), Call::Resume(102)]);
}

#[test]
fn repaired_cow_never_runs_the_anonymous_constructor() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let runtime = anonymous_fault_fixture();
    BACKEND.with_borrow_mut(|backend| backend.shared = true);
    assert!(private_repaired(&runtime, 1, 0x12345, 6));
    calls(&[Call::Suspend(102), Call::Suspend(103), Call::Detach,
        Call::Resume(103), Call::Resume(102)]);
}

#[test]
fn combined_fault_errors_resume_only_acknowledged_peers_and_keep_fallback() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    for stage in 0..3 {
        let runtime = anonymous_fault_fixture();
        BACKEND.with_borrow_mut(|backend| {
            backend.fail_stop = if stage == 0 { 103 } else { 0 };
            backend.fail_detach = stage == 1;
            backend.fail_protect = stage == 2;
        });
        assert!(!private_repaired(&runtime, 1, 0x12345, 6));
        let expected = match stage {
            0 => vec![Call::Suspend(102), Call::Suspend(103), Call::Resume(102)],
            1 => vec![Call::Suspend(102), Call::Suspend(103), Call::Detach,
                Call::Resume(103), Call::Resume(102)],
            _ => vec![Call::Suspend(102), Call::Suspend(103), Call::Detach,
                Call::Invalidate, Call::Protect, Call::Resume(103), Call::Resume(102)],
        };
        calls(&expected);
    }
}

#[test]
fn missing_anonymous_writes_still_require_current_rights_and_checked_access() {
    for mode in 0..4 {
        let mut runtime = anonymous_fault_fixture();
        match mode {
            0 => runtime.fault_permissions = None,
            1 => runtime.fault_permissions = Some(1),
            2 => runtime.fault_access = false,
            _ => runtime.fault_permissions = Some(11),
        }
        assert!(!private_repaired(&runtime, 1, 0x12345, 6));
        calls(&[]);
    }
}

#[test]
fn combined_fault_does_not_stop_parked_peers_or_leave_active_peers_stopped_on_resume_error() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    let mut runtime = anonymous_fault_fixture();
    runtime.managed[1].parked = true;
    BACKEND.with_borrow_mut(|backend| backend.fail_resume = 103);
    assert!(private_repaired(&runtime, 1, 0x12345, 6));
    calls(&[Call::Suspend(103), Call::Detach, Call::Invalidate, Call::Protect,
        Call::Resume(103), Call::Kill(3)]);
}

#[test]
fn private_fault_distinguishes_failed_work_from_an_unrelated_fault() {
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    for stage in 0..3 {
        let runtime = anonymous_fault_fixture();
        BACKEND.with_borrow_mut(|backend| {
            backend.fail_stop = if stage == 0 { 102 } else { 0 };
            backend.fail_detach = stage == 1;
            backend.fail_protect = stage == 2;
        });
        assert_eq!(production::materialize_private_write_fault(&runtime, 1, 0x12345, 6), Some(false));
    }
    let runtime = anonymous_fault_fixture();
    assert_eq!(production::materialize_private_write_fault(&runtime, 1, 0x12345, 4), None);
    BACKEND.with_borrow_mut(|backend| backend.shared = true);
    assert_eq!(production::materialize_private_write_fault(&runtime, 1, 0x12345, 6), Some(true));
}

#[test]
fn fused_anonymous_fault_keeps_the_barrier_and_uses_one_authoritative_mutation() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    for shared in [false, true] {
        let runtime = anonymous_fault_fixture();
        BACKEND.with_borrow_mut(|backend| {
            backend.fused_supported = true;
            backend.shared = shared;
            backend.fail_detach = true;
            backend.fail_protect = true;
        });
        for _ in 0..2 {
            assert_eq!(production::materialize_private_write_fault(&runtime, 1, 0x12345, 6), Some(true));
        }
        BACKEND.with_borrow(|backend| {
            assert_eq!(backend.support_queries, 1);
            let one = [Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
                Call::Fused, Call::Resume(103), Call::Resume(102)];
            assert_eq!(backend.calls, one.iter().chain(one.iter()).cloned().collect::<Vec<_>>());
        });
    }
}

#[test]
fn fused_fault_failure_never_retries_detach_or_a_constructor() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    for stage in 0..3 {
        let runtime = anonymous_fault_fixture();
        BACKEND.with_borrow_mut(|backend| {
            backend.fused_supported = true;
            backend.fail_stop = if stage == 0 { 103 } else { 0 };
            backend.fail_fused = stage == 1;
            backend.fail_resume = if stage == 2 { 103 } else { 0 };
        });
        assert_eq!(production::materialize_private_write_fault(&runtime, 1, 0x12345, 6),
            Some(stage == 2));
        BACKEND.with_borrow(|backend| {
            assert!(!backend.calls.contains(&Call::Detach));
            assert!(!backend.calls.contains(&Call::Protect));
            if stage == 0 {
                assert!(!backend.calls.contains(&Call::Fused));
                assert_eq!(backend.calls.last(), Some(&Call::Resume(102)));
            }
            if stage == 2 {
                assert!(backend.calls.contains(&Call::Kill(3)));
            }
        });
    }
}

#[test]
fn fused_fault_does_not_admit_present_file_or_non_rw_faults() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    for kind in 0..4 {
        let mut runtime = anonymous_fault_fixture();
        let mut code = 6;
        match kind {
            0 => code = 7,
            1 => runtime.managed[0].mappings.1[0].anonymous = false,
            2 => runtime.fault_permissions = Some(2),
            _ => runtime.fault_permissions = Some(7),
        }
        BACKEND.with_borrow_mut(|backend| backend.fused_supported = true);
        let _ = production::materialize_private_write_fault(&runtime, 1, 0x12345, code);
        BACKEND.with_borrow(|backend| {
            assert_eq!(backend.support_queries, 0);
            assert!(!backend.calls.contains(&Call::Fused));
            assert!(backend.calls.contains(&Call::Detach));
        });
    }
}

#[test]
fn fused_support_cache_is_runtime_local_and_keeps_old_servers_on_legacy_operations() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    let supported = anonymous_fault_fixture();
    BACKEND.with_borrow_mut(|backend| backend.fused_supported = true);
    assert!(private_repaired(&supported, 1, 0x12345, 6));

    let legacy = anonymous_fault_fixture();
    assert!(private_repaired(&legacy, 1, 0x12345, 6));
    BACKEND.with_borrow_mut(|backend| {
        assert_eq!(backend.support_queries, 1);
        assert!(!backend.calls.contains(&Call::Fused));
        backend.calls.clear();
        backend.fused_supported = true;
    });
    assert!(private_repaired(&legacy, 1, 0x12345, 6));
    BACKEND.with_borrow_mut(|backend| {
        assert_eq!(backend.support_queries, 1);
        assert!(!backend.calls.contains(&Call::Fused));
        backend.calls.clear();
    });
    assert!(private_repaired(&supported, 1, 0x12345, 6));
    BACKEND.with_borrow(|backend| {
        assert_eq!(backend.support_queries, 1);
        assert!(backend.calls.contains(&Call::Fused));
        assert!(!backend.calls.contains(&Call::Detach));
    });
}

#[test]
fn adjacent_write_misses_use_one_stopped_vm_request_in_either_direction() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    for (prev, fault, last) in [(0x12000, 0x13000, 0x1a000), (0x16000, 0x15000, 0x12000),
        (0x3d000, 0x3e000, 0x3f000)]
    {
        let mut runtime = anonymous_fault_fixture();
        runtime.managed[0].mappings.1[0].size = 0x40000;
        BACKEND.with_borrow_mut(|b| b.fused_supported = true);
        assert!(private_repaired(&runtime, 1, prev, 6));
        BACKEND.with_borrow_mut(|b| b.calls.clear());
        assert!(private_repaired(&runtime, 1, fault, 6));
        calls(&[Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
            Call::Run(fault, last), Call::Resume(103), Call::Resume(102)]);
        assert_eq!(runtime.anonymous_writes.get(1, 1).map(|tip| tip.page), Some(last));
    }
}

#[test]
fn interleaved_writers_keep_independent_directions_and_declines() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    let mut runtime = anonymous_fault_fixture();
    runtime.managed[0].mappings.1[0].size = 0x40000;
    runtime.managed[1].mappings.1.push(Mapping {
        base: 0x12000, size: 0x40000, prot: 3, data_exempt: false, anonymous: true,
    });
    BACKEND.with_borrow_mut(|b| b.fused_supported = true);
    for (pid, page, decline, operation) in [
        (1, 0x12000, false, Call::Fused),
        (2, 0x31000, false, Call::Fused),
        (1, 0x13000, true, Call::Run(0x13000, 0x1a000)),
        (2, 0x30000, false, Call::Run(0x30000, 0x29000)),
        (1, 0x14000, false, Call::Fused),
        (2, 0x28000, false, Call::Run(0x28000, 0x21000)),
    ] {
        runtime.current_fault_pid = pid;
        BACKEND.with_borrow_mut(|b| {
            b.decline_run = decline;
            b.calls.clear();
        });
        assert!(private_repaired(&runtime, pid, page, 6));
        let peer = 100 + (3 - pid);
        calls(&[Call::Suspend(peer), Call::Suspend(103), Call::Invalidate,
            operation, Call::Resume(103), Call::Resume(peer)]);
    }
}

#[test]
fn colliding_writers_cannot_borrow_each_others_tip() {
    let streams = write_streams::WriteStreams::new();
    streams.record(1, 1, 0x12000, true);
    streams.record(17, 1, 0x13000, false);
    assert!(streams.get(1, 1).is_none());
    assert!(streams.get(17, 2).is_none());
    assert!(!streams.get(17, 1).unwrap().declined_for(0x14000));
}

#[test]
fn run_hints_never_override_mapping_identity_or_replay_a_failed_operation() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    for kind in 0..5 {
        let mut runtime = anonymous_fault_fixture();
        runtime.managed[0].mappings.1[0].size = 0x10000;
        runtime.anonymous_writes.record(1, 1, 0x12000, false);
        BACKEND.with_borrow_mut(|b| b.fused_supported = true);
        match kind {
            0 => runtime.anonymous_run_support.set(Some(false)),
            1 => runtime.anonymous_writes.record(1, 2, 0x12000, false),
            2 | 3 => runtime.managed[0].mappings.1.push(Mapping {
                base: 0x16000, size: 4096, data_exempt: false,
                anonymous: kind == 2, prot: if kind == 2 { 1 } else { 3 },
            }),
            _ => BACKEND.with_borrow_mut(|b| b.fail_fused = true),
        }
        assert_eq!(production::materialize_private_write_fault(&runtime, 1, 0x13000, 6), Some(kind != 4));
        let operation = if kind == 4 { Call::Run(0x13000, 0x1a000) } else { Call::Fused };
        calls(&[Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
            operation, Call::Resume(103), Call::Resume(102)]);
    }
}

#[test]
fn a_declined_run_suppresses_only_speculation_in_the_current_window() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    let mut runtime = anonymous_fault_fixture();
    runtime.managed[0].mappings.1[0].size = 0x50000;
    BACKEND.with_borrow_mut(|b| {
        b.fused_supported = true;
        b.decline_run = true;
    });
    assert!(private_repaired(&runtime, 1, 0x3c000, 6));
    for (page, expected) in [
        (0x3d000, Call::Run(0x3d000, 0x3f000)),
        (0x3e000, Call::Fused),
        (0x3f000, Call::Fused),
        (0x40000, Call::Run(0x40000, 0x47000)),
        (0x3f000, Call::Run(0x3f000, 0x38000)),
    ] {
        BACKEND.with_borrow_mut(|b| b.calls.clear());
        assert!(private_repaired(&runtime, 1, page, 6));
        calls(&[Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
            expected, Call::Resume(103), Call::Resume(102)]);
        assert_eq!(runtime.anonymous_writes.get(1, 1).map(|tip| tip.page), Some(page));
    }
}

#[test]
fn medium_anonymous_mappings_expand_only_after_a_dense_run() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    for (pages, seed, first, second, last, next, end) in [
        (507, None, 0x40000, 0x41000, 0x48000, 0x49000, 0x7f000),
        (507, None, 0x7f000, 0x7e000, 0x77000, 0x76000, 0x40000),
        (507, Some(0x55000), 0x40000, 0x41000, 0x48000, 0x49000, 0x54000),
        (507, Some(0x55000), 0x7f000, 0x7e000, 0x77000, 0x76000, 0x56000),
        (128, None, 0x40000, 0x41000, 0x48000, 0x49000, 0x50000),
    ] {
        let mut runtime = anonymous_fault_fixture();
        runtime.managed[0].mappings.1[0].size = pages * 4096;
        BACKEND.with_borrow_mut(|b| b.fused_supported = true);
        if let Some(page) = seed { assert!(private_repaired(&runtime, 1, page, 6)); }
        assert!(private_repaired(&runtime, 1, first, 6));
        for (fault, tip) in [(second, last), (next, end)] {
            BACKEND.with_borrow_mut(|b| b.calls.clear());
            assert!(private_repaired(&runtime, 1, fault, 6));
            calls(&[Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
                Call::Run(fault, tip), Call::Resume(103), Call::Resume(102)]);
        }
    }
}

#[test]
fn anonymous_runs_end_before_a_recent_store_in_either_direction() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    for (seed, start, next, op) in [
        (0x47000, 0x40000, 0x41000, Call::Run(0x41000, 0x46000)),
        (0x48000, 0x4f000, 0x4e000, Call::Run(0x4e000, 0x49000)),
        (0x42000, 0x40000, 0x41000, Call::Fused),
        (0x7d000, 0x7f000, 0x7e000, Call::Fused),
        (0x45000, 0x3f000, 0x40000, Call::Run(0x40000, 0x44000)),
        (0x7b000, 0x80000, 0x7f000, Call::Run(0x7f000, 0x7c000)),
    ] {
        let mut runtime = anonymous_fault_fixture();
        runtime.managed[0].mappings.1[0].size = 1 << 21;
        BACKEND.with_borrow_mut(|b| b.fused_supported = true);
        for page in [seed, start] { assert!(private_repaired(&runtime, 1, page, 6)); }
        BACKEND.with_borrow_mut(|b| b.calls.clear());
        assert!(private_repaired(&runtime, 1, next, 6));
        calls(&[Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
            op, Call::Resume(103), Call::Resume(102)]);
    }
}

#[test]
fn unrelated_or_superseded_write_history_cannot_suppress_faults() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    for (group, base, history) in [(2, 0x40000, 4), (1, 0x1040000, 4), (1, 0x40000, 6)] {
        let mut runtime = anonymous_fault_fixture();
        runtime.managed[0].mappings.1[0].size = 1 << 21;
        BACKEND.with_borrow_mut(|b| b.fused_supported = true);
        runtime.anonymous_writes.record(1, 1, 0x40000, false);
        runtime.anonymous_write_history[1].set((group, base, history));
        assert!(private_repaired(&runtime, 1, 0x41000, 6));
        calls(&[Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
            Call::Run(0x41000, 0x7f000), Call::Resume(103), Call::Resume(102)]);
        assert_eq!(runtime.anonymous_write_history[1].get(), (1, 0x40000, u64::MAX - 1));
    }
}

// Test both directions and the exact order of the live and stopped paths.
#[test]
fn full_clusters_use_the_original_peer_safe_operation() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    for (prev, page, last) in [(0x3f000, 0x40000, 0x7f000), (0x80000, 0x7f000, 0x40000)] {
        for case in 0..4 {
            let mut r = anonymous_fault_fixture();
            r.managed[0].mappings.1[0].size = 0x400000;
            r.anonymous_writes.record(1, 1, prev, false);
            if case != 3 { r.fresh_cluster_support.set(Some(true)); }
            BACKEND.with_borrow_mut(|b| {
                b.fused_supported = true;
                b.fail_fused = case == 1;
                b.decline_run = case == 2;
            });
            RANGE_INVALIDATIONS.with_borrow_mut(Vec::clear);
            assert_eq!(production::materialize_private_write_fault(&r, 1, page + 25, 6), Some(case != 1));
            let mut expected = vec![];
            if case != 3 {
                RANGE_INVALIDATIONS.with_borrow(|v| assert_eq!(v[0], (0x40000, 0x40000, vec![])));
                expected.extend([Call::Invalidate, Call::Cluster(0x40000)]);
            }
            if case >= 2 {
                expected.extend([Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
                    Call::Run(page, last), Call::Resume(103), Call::Resume(102)]);
            }
            calls(&expected);
            // Case 2 declines both the live cluster and the stopped run.
            let tip = match case { 1 => prev, 2 => page, _ => last };
            assert_eq!(r.anonymous_writes.get(1, 1).unwrap().page, tip);
        }
    }
}

#[test]
fn short_fresh_runs_invalidate_just_the_hint_and_stop_peers_only_on_decline() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    for (prev, page, last) in [(0x43000, 0x44000, 0x4b000), (0x50000, 0x4f000, 0x48000)] {
        for case in 0..4 {
            let mut r = anonymous_fault_fixture();
            r.managed[0].mappings.1[0].size = 0x60000;
            r.anonymous_writes.record(1, 1, prev, false);
            if case != 3 { r.fresh_run_support.set(Some(true)); }
            BACKEND.with_borrow_mut(|b| {
                b.fused_supported = true;
                b.fail_fused = case == 1;
                b.decline_run = case == 2;
            });
            RANGE_INVALIDATIONS.with_borrow_mut(Vec::clear);
            let ok = production::materialize_private_write_fault(&r, 1, page + 81, 6);
            assert_eq!(ok, Some(case != 1));
            let mut expected = vec![];
            if case != 3 {
                RANGE_INVALIDATIONS.with_borrow(|v| assert_eq!(v[0], (page.min(last), 8 * 4096, vec![])));
                expected.extend([Call::Invalidate, Call::FreshRun(page, last)]);
            }
            if case >= 2 {
                expected.extend([Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
                    Call::Run(page, last), Call::Resume(103), Call::Resume(102)]);
            }
            calls(&expected);
            let tip = match case { 1 => prev, 2 => page, _ => last };
            assert_eq!(r.anonymous_writes.get(1, 1).unwrap().page, tip);
        }
    }
}

#[test]
fn two_pages_use_the_stopped_constructor_even_with_live_range_support() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    let mut r = anonymous_fault_fixture();
    r.managed[0].mappings.1[0].size = 0x400000;
    r.fresh_cluster_support.set(Some(true));
    r.fresh_run_support.set(Some(true));
    r.anonymous_writes.record(1, 1, 0x7d000, false);
    BACKEND.with_borrow_mut(|b| b.fused_supported = true);
    assert!(private_repaired(&r, 1, 0x7e000, 6));
    calls(&[Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
        Call::Run(0x7e000, 0x7f000), Call::Resume(103), Call::Resume(102)]);
}

#[test]
fn live_cluster_never_extends_a_short_run_to_the_cluster_boundary() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return;
    }
    let mut r = anonymous_fault_fixture();
    r.managed[0].mappings.1[0].size = 0x400000;
    r.fresh_cluster_support.set(Some(true));
    r.anonymous_writes.record(1, 1, 0x40000, false);
    BACKEND.with_borrow_mut(|b| b.fused_supported = true);
    assert!(private_repaired(&r, 1, 0x41000, 6));
    calls(&[Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
        Call::Run(0x41000, 0x7f000), Call::Resume(103), Call::Resume(102)]);
}

#[test]
fn missing_rw_point_only_retries_an_explicit_decline_with_stopped_peers() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0")
        || option_env!("NANAMI_COMBINED_ANONYMOUS_FAULT") == Some("0")
    { return; }
    for case in 0..4 {
        let mut r = anonymous_fault_fixture();
        r.fresh_page_support = case != 3;
        BACKEND.with_borrow_mut(|b| {
            b.fused_supported = true;
            b.fail_fused = case == 1;
            b.decline_run = case == 2;
        });
        RANGE_INVALIDATIONS.with_borrow_mut(Vec::clear);
        REBASED.with_borrow_mut(Vec::clear);
        assert_eq!(production::materialize_private_write_fault(&r, 1, 0x12abc, 6), Some(case != 1));
        let mut expected = vec![];
        if case != 3 {
            RANGE_INVALIDATIONS.with_borrow(|v| assert_eq!(v[0], (0x12000, 4096, vec![])));
            expected.extend([Call::Invalidate, Call::Point(0x12000)]);
        }
        if case >= 2 {
            expected.extend([Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
                Call::Fused, Call::Resume(103), Call::Resume(102)]);
        }
        calls(&expected);
        assert_eq!(r.anonymous_writes.get(1, 1).map(|tip| tip.page), (case != 1).then_some(0x12000));
        REBASED.with_borrow(|v| assert_eq!(v.len(), usize::from(case != 1)));
    }
}

#[test]
fn fresh_point_never_replaces_an_existing_cow_or_interrupts_a_predicted_run() {
    if !cfg!(target_arch = "x86_64") || option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0")
        || option_env!("NANAMI_COMBINED_ANONYMOUS_FAULT") == Some("0")
    { return; }
    for case in 0..4 {
        let mut r = anonymous_fault_fixture();
        r.fresh_page_support = true;
        BACKEND.with_borrow_mut(|b| b.fused_supported = true);
        match case {
            0 => BACKEND.with_borrow_mut(|b| b.shared = true),
            1 => r.managed.truncate(1),
            2 => {
                r.managed[0].mappings.1[0].size = 0x40000;
                r.anonymous_writes.record(1, 1, 0x12000, false);
            }
            _ => {
                r.fault_permissions = Some(7);
                r.managed[0].mappings.1[0].prot = 7;
            }
        }
        let code = if case == 0 { 7 } else { 6 };
        let page = if case == 2 { 0x13000 } else { 0x12000 };
        assert!(private_repaired(&r, 1, page, code));
        match case {
            0 => calls(&[Call::Suspend(102), Call::Suspend(103), Call::Detach,
                Call::Resume(103), Call::Resume(102)]),
            1 => calls(&[Call::Invalidate, Call::Fused]),
            2 => calls(&[Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
                Call::Run(0x13000, 0x1a000), Call::Resume(103), Call::Resume(102)]),
            _ => calls(&[Call::Suspend(102), Call::Suspend(103), Call::Detach,
                Call::Invalidate, Call::Protect, Call::Resume(103), Call::Resume(102)]),
        }
    }
}

#[cfg(target_arch = "x86_64")]
fn unshared_fault_fixture() -> Runtime {
    let mut r = anonymous_fault_fixture();
    for task in &mut r.managed { task.vm_writable_private_shared = false; }
    r.managed[0].mappings.1[0].size = 12 * 4096;
    r
}

#[test]
#[cfg(target_arch = "x86_64")]
fn unshared_anonymous_misses_use_live_runs_without_changing_copyout_policy() {
    if option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0")
        || option_env!("NANAMI_COMBINED_ANONYMOUS_FAULT") == Some("0")
    { return; }
    for (first, second, third, last) in [
        (0x12000, 0x13000, 0x14000, 0x1b000),
        (0x1d000, 0x1c000, 0x1b000, 0x14000),
    ] {
        let mut r = unshared_fault_fixture();
        r.fresh_page_support = true;
        r.fresh_run_support.set(Some(true));
        BACKEND.with_borrow_mut(|b| b.fused_supported = true);
        for addr in [first, second, third] {
            assert_eq!(production::materialize_private_write_fault(&r, 1, addr + 1, 6), Some(true));
        }
        calls(&[Call::Invalidate, Call::Point(first), Call::Invalidate, Call::Point(second),
            Call::Invalidate, Call::FreshRun(third, last)]);
        assert_eq!(r.anonymous_writes.get(1, 1).unwrap().page, last);
        assert!(!production::needs_checked_write_preparation(&r, 1));
        assert_eq!(production::materialize_private_write_fault(&r, 1, first, 7), None);
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn an_older_store_across_a_gap_does_not_extend_an_unshared_pair() {
    if option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0")
        || option_env!("NANAMI_COMBINED_ANONYMOUS_FAULT") == Some("0")
    { return; }
    for pages in [[0x12000, 0x14000, 0x15000], [0x1d000, 0x1b000, 0x1a000]] {
        let mut r = unshared_fault_fixture();
        r.fresh_page_support = true;
        r.fresh_run_support.set(Some(true));
        BACKEND.with_borrow_mut(|b| b.fused_supported = true);
        for page in pages {
            assert_eq!(production::materialize_private_write_fault(&r, 1, page, 6), Some(true));
        }
        calls(&[Call::Invalidate, Call::Point(pages[0]), Call::Invalidate, Call::Point(pages[1]),
            Call::Invalidate, Call::Point(pages[2])]);
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn unshared_faults_require_ordinary_multi_page_rw_and_a_supported_constructor() {
    for case in 0..11 {
        let mut r = unshared_fault_fixture();
        let vma = &mut r.managed[0].mappings.1[0];
        let mut code = 6;
        match case {
            0 => code = 7,
            1 => code = 4,
            2 => code = 22,
            3 => vma.anonymous = false,
            4 => vma.size = 4096,
            5 => vma.data_exempt = true,
            6 => r.fault_permissions = Some(7),
            7 => r.fault_permissions = Some(2),
            8 => r.fault_access = false,
            9 => vma.prot = 1,
            _ => (),
        }
        BACKEND.with_borrow_mut(|b| b.fused_supported = case != 10);
        assert_eq!(production::materialize_private_write_fault(&r, 1, 0x12345, code), None, "case {case}");
        calls(&[]);
        assert!(r.anonymous_writes.get(1, 1).is_none());
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn unshared_miss_stops_peers_only_on_decline_and_never_retries_a_lost_result() {
    if option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0")
        || option_env!("NANAMI_COMBINED_ANONYMOUS_FAULT") == Some("0")
    { return; }
    for lost in [true, false] {
        let mut r = unshared_fault_fixture();
        r.fresh_page_support = true;
        BACKEND.with_borrow_mut(|b| {
            b.fused_supported = true;
            b.fail_fused = lost;
            b.decline_run = !lost;
        });
        assert_eq!(production::materialize_private_write_fault(&r, 1, 0x12345, 6), Some(!lost));
        let mut expected = vec![Call::Invalidate, Call::Point(0x12000)];
        if !lost {
            expected.extend([Call::Suspend(102), Call::Suspend(103), Call::Invalidate,
                Call::Fused, Call::Resume(103), Call::Resume(102)]);
        }
        calls(&expected);
    }
}
