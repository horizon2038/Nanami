//! Production clone3 decoding / prctl; only guest-memory copying and fork are mocked.
#![allow(dead_code)]
#[cfg(feature = "syscall-scope")]
extern crate alloc;
#[cfg(feature = "syscall-scope")]
extern crate self as nanami_runtime;
#[cfg(feature = "syscall-scope")]
pub use std::println;
#[cfg(feature = "syscall-scope")]
mod diagnostics {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TICKS: AtomicU64 = AtomicU64::new(100);
    pub fn local_stamp() -> Option<u64> { Some(TICKS.fetch_add(10, Ordering::Relaxed)) }
}
#[cfg(feature = "syscall-scope")]
#[path = "../../nanami/servers/apps/alter/shared/src/common/syscall_scope.rs"]
pub(crate) mod syscall_scope;
#[cfg(feature = "syscall-scope")]
#[path = "../../nanami/servers/apps/alter/shared/src/common/scope_gaps.rs"]
pub(crate) mod scope_gaps;
#[cfg(feature = "syscall-scope")]
#[path = "../../nanami/servers/apps/alter/shared/src/common/scope_controller.rs"]
pub(crate) mod scope_controller;
#[cfg(feature = "syscall-scope")]
#[path = "../../nanami/servers/apps/alter/shared/src/common/scope_callers.rs"]
pub(crate) mod scope_callers;
#[cfg(feature = "syscall-scope")]
mod common { pub(crate) use crate::{scope_controller, syscall_scope}; }
type Word = usize;
const EINVAL: i32 = 22;
const EFAULT: i32 = 14;
const ESRCH: i32 = 3;
const ENOSYS: i32 = 38;
const EOPNOTSUPP: i32 = 95;
const EPERM: i32 = 1;
const ENOMEM: i32 = 12;
const LINUX_PAGE_SIZE: usize = 4096;
const LINUX_PROT_WRITE: usize = 2;
const SYS_CLONE: usize = 56;
const LINUX_CLONE_VM: usize = 0x100;
const LINUX_SIGCHLD: usize = 17;
#[derive(Debug)]
enum EmulationAction { Return(isize), Park }
#[derive(Clone, Copy, Debug)]
struct LinuxSyscallContext {
    number: Word,
    args: [Word; 6],
    program_counter: Word,
}
struct Process {
    dumpable: bool,
    comm: [u8; 16],
    no_new_privs: bool,
    keep_capabilities: bool,
    child_subreaper: bool,
}
struct Runtime {
    #[cfg(feature = "syscall-scope")]
    syscall_scope: scope_controller::Controller,
    #[cfg(feature = "syscall-scope")]
    timer_port: usize,
    #[cfg(feature = "syscall-scope")]
    clock_reader: ClockReader,
    process: Process,
    posix_scratch: usize,
    scratch: Box<[u8; 4096]>,
    captured: Option<LinuxSyscallContext>,
    parked: Option<(usize, usize, LinuxSyscallContext)>,
    threads: bool,
    used_shared: bool,
}
#[cfg(feature = "syscall-scope")]
struct ClockReader;
#[cfg(feature = "syscall-scope")]
impl ClockReader {
    fn sample(&mut self, _: usize) -> Result<(usize, usize), ()> {
        Ok((diagnostics::local_stamp().unwrap() as usize, 1_000_000_000))
    }
}
impl Runtime {
    fn new() -> Self {
        let mut scratch = Box::new([0; 4096]);
        Self {
            #[cfg(feature = "syscall-scope")]
            syscall_scope: scope_controller::Controller::monotonic(),
            #[cfg(feature = "syscall-scope")]
            timer_port: 0,
            #[cfg(feature = "syscall-scope")]
            clock_reader: ClockReader,
            process: Process {
                dumpable: true,
                comm: [0; 16],
                no_new_privs: false,
                keep_capabilities: false,
                child_subreaper: false,
            },
            posix_scratch: scratch.as_mut_ptr() as usize,
            scratch,
            captured: None,
            parked: None,
            threads: false,
            used_shared: false,
        }
    }
    fn managed_process(&self, pid: usize) -> Option<&Process> {
        (pid == 1 || pid == 17).then_some(&self.process)
    }
    fn managed_process_mut(&mut self, pid: usize) -> Option<&mut Process> {
        (pid == 1 || pid == 17).then_some(&mut self.process)
    }
    fn memory_access_allowed(&self, _: usize, _: usize, _: usize, _: usize) -> bool {
        true
    }
    fn park_signal_waiter(&mut self, pid: usize, child: usize, context: LinuxSyscallContext) -> bool {
        self.parked = Some((pid, child, context));
        true
    }
    fn has_live_threads(&self, _: usize) -> bool { self.threads }
    fn set_dumpable(&mut self, pid: Word, enabled: bool) -> Option<()> {
        self.managed_process_mut(pid)?.dumpable = enabled;
        Some(())
    }
    fn thread_group(&self, pid: usize) -> usize {
        if pid == 17 { 1 } else { pid }
    }
}
fn read_target_memory(
    runtime: &Runtime,
    _: usize,
    pointer: usize,
    bytes: usize,
) -> Result<(), i32> {
    if pointer < 4096 || bytes > 4096 {
        return Err(EFAULT);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(pointer as *const u8, runtime.posix_scratch as *mut u8, bytes);
    }
    Ok(())
}
fn copyin_bytes(_: &Runtime, _: usize, pointer: usize, output: &mut [u8]) -> Result<(), i32> {
    if pointer < 4096 || output.len() > 4096 {
        return Err(EFAULT);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(pointer as *const u8, output.as_mut_ptr(), output.len());
    }
    Ok(())
}
fn read_shm_u8(runtime: &Runtime, offset: usize) -> u8 {
    runtime.scratch[offset]
}
fn copyout_from(
    _: &Runtime,
    _: usize,
    destination: usize,
    source: usize,
    bytes: usize,
) -> Result<(), i32> {
    if destination < 4096 {
        return Err(EFAULT);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(source as *const u8, destination as *mut u8, bytes);
    }
    Ok(())
}
fn sys_fork(runtime: &mut Runtime, _: usize, context: LinuxSyscallContext) -> Result<usize, i32> {
    runtime.captured = Some(context);
    Ok(77)
}
fn copyout_owned(runtime: &Runtime, pid: usize, destination: usize, source: &[u8]) -> Result<(), i32> {
    copyout_from(runtime, pid, destination, source.as_ptr() as usize, source.len())
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/clone3.rs"]
mod clone3;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/vfork.rs"]
mod vfork;
mod threads {
    use super::*;
    pub(super) fn clone_vm(runtime: &mut Runtime, _: usize, context: LinuxSyscallContext) -> Result<usize, i32> {
        runtime.used_shared = true;
        runtime.captured = Some(context);
        Ok(77)
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/prctl.rs"]
mod prctl;

#[cfg(feature = "syscall-scope")]
#[test]
fn scope_controls_follow_successful_checked_name_copy_and_owner_lookup() {
    let mut runtime = Runtime::new();
    assert_eq!(prctl::prctl(&mut runtime, 1, [15, 1, 0, 0, 0, 0]), Err(EFAULT));
    assert!(runtime.syscall_scope.sample(|| panic!("unarmed clock")).is_none());
    let count = b"nscope.count\0";
    assert_eq!(prctl::prctl(&mut runtime, 2, [15, count.as_ptr() as usize, 0, 0, 0, 0]), Err(ESRCH));
    assert!(runtime.syscall_scope.sample(|| panic!("unarmed clock")).is_none());
    assert_eq!(prctl::prctl(&mut runtime, 1, [15, count.as_ptr() as usize, 0, 0, 0, 0]), Ok(0));
    let sample = runtime.syscall_scope.sample(|| panic!("count clock"));
    runtime.syscall_scope.record(sample, 39, || panic!("count clock")).unwrap();
    let stop = b"nscope.stop\0";
    assert_eq!(prctl::prctl(&mut runtime, 1, [15, stop.as_ptr() as usize, 0, 0, 0, 0]), Ok(0));
    assert_eq!(runtime.syscall_scope.totals().unwrap()[39].calls, 1);
    assert!(runtime.syscall_scope.sample(|| panic!("closed clock")).is_none());
    let mut packet = vec![0u8; scope_controller::REPORT_BYTES];
    assert_eq!(prctl::prctl(&mut runtime, 1, [0x4e53_0001, 1, packet.len(), 0, 0, 0]), Err(EFAULT));
    assert_eq!(prctl::prctl(&mut runtime, 1, [0x4e53_0001, packet.as_mut_ptr() as usize, 16, 0, 0, 0]), Err(EINVAL));
    assert_eq!(prctl::prctl(&mut runtime, 1, [0x4e53_0001, packet.as_mut_ptr() as usize, packet.len(), 0, 0, 0]), Ok(packet.len()));
    assert_eq!(u64::from_le_bytes(packet[..8].try_into().unwrap()), scope_controller::REPORT_MAGIC);
    assert_eq!(prctl::prctl(&mut runtime, 1, [0x4e53_0001, packet.as_mut_ptr() as usize, packet.len(), 1, 0, 0]), Err(EINVAL));
    assert_eq!(prctl::prctl(&mut runtime, 1, [0x4e53_0001, packet.as_mut_ptr() as usize, packet.len(), 0, 0, usize::MAX]), Ok(packet.len()));
}

#[test]
fn subreaper_is_process_wide_and_get_copies_exactly_one_checked_int() {
    let mut runtime = Runtime::new();
    let mut words = [0x55aacc33u32; 3];
    let pointer = &mut words[1] as *mut u32 as Word;
    assert_eq!(prctl::prctl(&mut runtime, 17, [37, pointer, 0, 0, 0, 0]), Ok(0));
    assert_eq!(words, [0x55aacc33, 0, 0x55aacc33]);
    for value in [1, Word::MAX, 0] {
        assert_eq!(prctl::prctl(&mut runtime, 17, [36, value, 0, 0, 0, 0]), Ok(0));
        assert_eq!(prctl::prctl(&mut runtime, 1, [37, pointer, 0, 0, 0, 0]), Ok(0));
        assert_eq!(words, [0x55aacc33, u32::from(value != 0), 0x55aacc33]);
    }
    assert_eq!(prctl::prctl(&mut runtime, 1, [37, 1, 0, 0, 0, 0]), Err(EFAULT));
    assert_eq!(prctl::prctl(&mut runtime, 2, [36, 1, 0, 0, 0, 0]), Err(ESRCH));
    assert_eq!(prctl::prctl(&mut runtime, 2, [37, pointer, 0, 0, 0, 0]), Err(ESRCH));
}

fn clone(runtime: &mut Runtime, words: &[u64; 12], bytes: usize) -> Result<usize, i32> {
    match clone3::clone3(
        runtime,
        1,
        LinuxSyscallContext {
            number: 435,
            args: [words.as_ptr() as usize, bytes, 0, 0, 0, 0],
            program_counter: 0x123456,
        },
    ) {
        EmulationAction::Return(value) if value < 0 => Err(-value as i32),
        EmulationAction::Return(value) => Ok(value as usize),
        EmulationAction::Park => Ok(runtime.parked.unwrap().1),
    }
}

#[test]
fn root_only_credentials_never_fake_a_privilege_drop() {
    assert_eq!(prctl::setid(70001, 70001), Ok(0));
    assert_eq!(prctl::setid(70001, 0), Err(EPERM));
    assert_eq!(prctl::setresid(70001, [70001, usize::MAX, 70001, 0, 0, 0]), Ok(0));
    assert_eq!(prctl::setresid(70001, [usize::MAX, 0, usize::MAX, 0, 0, 0]), Err(EPERM));
    assert_eq!(prctl::setid(0, 0), Ok(0));
    for id in [1, 1000, u32::MAX as usize, usize::MAX] {
        assert_eq!(prctl::setid(0, id), Err(EOPNOTSUPP));
    }
    assert_eq!(
        prctl::setresid(0, [0, 0xffff_ffff, usize::MAX, 0, 0, 0]),
        Ok(0)
    );
    for index in 0..3 {
        let mut args = [0; 6];
        args[index] = 1000;
        assert_eq!(prctl::setresid(0, args), Err(EOPNOTSUPP));
    }
}
#[test]
fn comm_truncates_pads_and_preserves_the_old_name_on_fault() {
    let mut runtime = Runtime::new();
    let long = b"0123456789abcdefghi\0";
    assert_eq!(
        prctl::prctl(&mut runtime, 1, [15, long.as_ptr() as usize, 0, 0, 0, 0]),
        Ok(0)
    );
    assert_eq!(&runtime.process.comm, b"0123456789abcde\0");
    assert_eq!(
        prctl::prctl(&mut runtime, 1, [15, 1, 0, 0, 0, 0]),
        Err(EFAULT)
    );
    assert_eq!(&runtime.process.comm, b"0123456789abcde\0");
    let mut short = [0x5a; 16];
    short[1] = 0;
    short[0] = b'x';
    assert_eq!(
        prctl::prctl(&mut runtime, 1, [15, short.as_ptr() as usize, 0, 0, 0, 0]),
        Ok(0)
    );
    let mut out = [0x55u8; 17];
    assert_eq!(
        prctl::prctl(&mut runtime, 1, [16, out.as_mut_ptr() as usize, 0, 0, 0, 0]),
        Ok(0)
    );
    assert_eq!(out[0], b'x');
    assert_eq!(&out[1..16], &[0; 15]);
    assert_eq!(out[16], 0x55);
}
#[test]
fn no_new_privs_is_irreversible_and_validates_every_unused_argument() {
    let mut runtime = Runtime::new();
    assert_eq!(prctl::prctl(&mut runtime, 1, [39, 0, 0, 0, 0, 0]), Ok(0));
    assert_eq!(prctl::prctl(&mut runtime, 1, [38, 1, 0, 0, 0, 0]), Ok(0));
    assert_eq!(
        prctl::prctl(&mut runtime, 1, [38, 0, 0, 0, 0, 0]),
        Err(EINVAL)
    );
    assert_eq!(prctl::prctl(&mut runtime, 1, [39, 0, 0, 0, 0, 0]), Ok(1));
    for index in 2..5 {
        let mut args = [38, 1, 0, 0, 0, 0];
        args[index] = 1;
        assert_eq!(prctl::prctl(&mut runtime, 1, args), Err(EINVAL));
    }
    assert_eq!(
        prctl::prctl(&mut runtime, 1, [22, 2, 0, 0, 0, 0]),
        Err(EINVAL)
    );
}
#[test]
fn clone3_accepts_all_struct_versions_and_zero_extended_future_fields() {
    let mut runtime = Runtime::new();
    let mut words = [0; 12];
    words[4] = 17;
    for bytes in [64, 80, 88, 96] {
        assert_eq!(clone(&mut runtime, &words, bytes), Ok(77));
        let saved = runtime.captured.unwrap();
        assert_eq!(saved.number, SYS_CLONE);
        assert_eq!(saved.program_counter, 0x123456);
        assert_eq!(saved.args, [17, 0, 0, 0, 0, 0]);
    }
}
#[test]
fn clone3_translates_stack_tls_and_tid_without_losing_the_resume_pc() {
    let mut runtime = Runtime::new();
    let mut words = [0; 12];
    words[0] = 0x100 | 0x80000 | 0x100000 | 0x1000000;
    words[2] = 0x123;
    words[3] = 0x456;
    words[4] = 17;
    words[5] = 0x10000;
    words[6] = 0x4000;
    words[7] = 0x789;
    assert_eq!(clone(&mut runtime, &words, 88), Ok(77));
    let saved = runtime.captured.unwrap();
    #[cfg(target_arch = "x86_64")]
    assert_eq!(
        saved.args,
        [words[0] as usize | 17, 0x14000, 0x456, 0x123, 0x789, 0]
    );
    #[cfg(target_arch = "aarch64")]
    assert_eq!(
        saved.args,
        [words[0] as usize | 17, 0x14000, 0x456, 0x789, 0x123, 0]
    );
    assert_eq!(saved.program_counter, 0x123456);
}
#[test]
fn clone3_rejects_small_large_and_unknown_nonzero_tails_before_fork() {
    let mut runtime = Runtime::new();
    let mut words = [0; 12];
    assert_eq!(clone(&mut runtime, &words, 63), Err(EINVAL));
    assert_eq!(clone(&mut runtime, &words, 4097), Err(7));
    words[11] = 1;
    assert_eq!(clone(&mut runtime, &words, 96), Err(7));
    assert!(runtime.captured.is_none());
}
#[test]
fn clone3_rejects_signal_bits_and_bad_stacks() {
    let mut runtime = Runtime::new();
    let mut words = [0; 12];
    words[0] = 17;
    assert_eq!(clone(&mut runtime, &words, 88), Err(EINVAL));
    words[0] = 0;
    words[5] = 0x10000;
    assert_eq!(clone(&mut runtime, &words, 88), Err(EINVAL));
    words[6] = u64::MAX;
    assert_eq!(clone(&mut runtime, &words, 88), Err(EINVAL));
    assert!(runtime.captured.is_none());
}

#[test]
fn shared_vfork_parks_with_the_original_clone3_pc_and_arguments() {
    let mut runtime = Runtime::new();
    let mut words = [0; 12];
    words[0] = 0x4100 | (1 << 32);
    words[4] = 17; words[5] = 0x10000; words[6] = 0x10000;
    assert_eq!(clone(&mut runtime, &words, 88), Ok(77));
    let (_, child, original) = runtime.parked.unwrap();
    assert_eq!(child, 77);
    assert_eq!(original.number, 435);
    assert_eq!(original.program_counter, 0x123456);
    assert_eq!(original.args[0], words.as_ptr() as usize);
    assert_eq!(runtime.captured.unwrap().args[0], words[0] as usize | 17);
}

#[test]
fn vfork_ignores_all_argument_registers_and_shares_the_inherited_stack() {
    let mut runtime = Runtime::new();
    let original = LinuxSyscallContext { number: 58, args: [usize::MAX; 6], program_counter: 0x123456 };
    assert!(matches!(vfork::sys_vfork(&mut runtime, 1, original), EmulationAction::Park));
    assert!(runtime.used_shared);
    let child = runtime.captured.unwrap();
    assert_eq!(child.number, 58);
    assert_eq!(child.program_counter, original.program_counter);
    assert_eq!(child.args, [0x4111, 0, 0, 0, 0, 0]);
    let (parent, pid, resumed) = runtime.parked.unwrap();
    assert_eq!((parent, pid), (1, 77));
    assert_eq!(resumed.args, original.args);
    assert_eq!(resumed.program_counter, original.program_counter);
}

#[test]
fn keepcaps_roundtrips_without_accepting_invalid_values_or_missing_tasks() {
    let mut runtime = Runtime::new();
    assert_eq!(prctl::prctl(&mut runtime, 1, [7, 0, 0, 0, 0, 0]), Ok(0));
    assert_eq!(prctl::prctl(&mut runtime, 1, [8, 1, 0, 0, 0, 0]), Ok(0));
    assert_eq!(prctl::prctl(&mut runtime, 1, [7, 0, 0, 0, 0, 0]), Ok(1));
    assert_eq!(prctl::prctl(&mut runtime, 1, [8, 2, 0, 0, 0, 0]), Err(EINVAL));
    assert_eq!(prctl::prctl(&mut runtime, 2, [8, 1, 0, 0, 0, 0]), Err(ESRCH));
    assert_eq!(prctl::prctl(&mut runtime, 1, [8, 0, 0, 0, 0, 0]), Ok(0));
    assert_eq!(prctl::prctl(&mut runtime, 1, [7, 0, 0, 0, 0, 0]), Ok(0));
}

#[test]
fn multithreaded_vfork_shares_the_vm_and_parks_only_the_original_caller() {
    let mut runtime = Runtime::new(); runtime.threads = true;
    let original = LinuxSyscallContext { number: 58, args: [usize::MAX; 6], program_counter: 0x123456 };
    assert!(matches!(vfork::sys_vfork(&mut runtime, 1, original), EmulationAction::Park));
    assert!(runtime.used_shared);
    assert_eq!(runtime.captured.unwrap().args, [0x4111, 0, 0, 0, 0, 0]);
    let (caller, child, resumed) = runtime.parked.unwrap();
    assert_eq!((caller, child), (1, 77));
    assert_eq!(resumed.args, original.args);
    assert_eq!(resumed.program_counter, original.program_counter);
}

#[test]
fn dumpable_is_checked_before_mutation_and_read_back() {
    let mut r = Runtime::new();
    let get = [3, 0, 0, 0, 0, 0];
    let set = |v| [4, v, 0, 0, 0, 0];
    assert_eq!(prctl::prctl(&mut r, 1, get), Ok(1));
    for value in [0, 1] {
        assert_eq!(prctl::prctl(&mut r, 1, set(value)), Ok(0));
        for invalid in [2, 1 << 32, Word::MAX] {
            assert_eq!(prctl::prctl(&mut r, 1, set(invalid)), Err(EINVAL));
        }
        assert_eq!(prctl::prctl(&mut r, 1, get), Ok(value));
    }
    assert_eq!(prctl::prctl(&mut r, 2, set(1)), Err(ESRCH));
    assert_eq!(prctl::prctl(&mut r, 2, get), Err(ESRCH));
}

#[test]
fn bounding_set_is_empty_and_drop_never_claims_privilege() {
    let mut r = Runtime::new();
    for cap in 0..=40 {
        assert_eq!(prctl::prctl(&mut r, 1, [23, cap, 0, 0, 0, 0]), Ok(0));
        assert_eq!(prctl::prctl(&mut r, 1, [24, cap, 0, 0, 0, 0]), Err(EPERM));
    }
    for cap in [41, usize::MAX] {
        assert_eq!(prctl::prctl(&mut r, 1, [23, cap, 0, 0, 0, 0]), Err(EINVAL));
        assert_eq!(prctl::prctl(&mut r, 1, [24, cap, 0, 0, 0, 0]), Err(EPERM));
    }
    assert_eq!(prctl::prctl(&mut r, 2, [23, 0, 0, 0, 0, 0]), Err(ESRCH));
}
