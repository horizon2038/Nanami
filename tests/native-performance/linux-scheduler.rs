//! Execute production scheduler handlers with isolated guest-memory mocks.
#![allow(dead_code)]
type Word = usize;
const LINUX_PAGE_SIZE: Word = 4096;
const SYS_SCHED_SETATTR: Word = 314;
const SYS_SCHED_GETATTR: Word = 315;
const EIO: i32 = 5;
const E2BIG: i32 = 7;
const EINVAL: i32 = 22;
const ESRCH: i32 = 3;
const EFAULT: i32 = 14;
const EPERM: i32 = 1;
const EOPNOTSUPP: i32 = 95;
const SYS_SCHED_SETPARAM: Word = 142;
const SYS_SCHED_GETPARAM: Word = 143;
const SYS_SCHED_SETSCHEDULER: Word = 144;
const SYS_SCHED_GETSCHEDULER: Word = 145;
const SYS_SCHED_GET_PRIORITY_MAX: Word = 146;
const SYS_SCHED_GET_PRIORITY_MIN: Word = 147;
struct LinuxSyscallContext { number: Word, args: [Word; 6] }
struct Root { leader: Word }
struct Job { nice: i32 }
struct Process { pid: Word, rootfs: Root, exited: bool, reset_on_fork: bool, job: Job }
struct Runtime { managed: Vec<Process>, posix_scratch: Word, fail_detach: Option<Word> }
impl Runtime {
    fn detach_local_receiver(&self, pid: Word) -> Result<(), ()> {
        if self.fail_detach == Some(pid) { Err(()) } else { Ok(()) }
    }
    fn managed_process_mut(&mut self, pid: Word) -> Option<&mut Process> {
        self.managed.iter_mut().find(|p| p.pid == pid)
    }
    fn managed_process(&self, pid: Word) -> Option<&Process> {
        self.managed.iter().find(|p| p.pid == pid)
    }
}
fn read_target_memory(runtime: &mut Runtime, _: Word, input: Word, bytes: Word) -> Result<(), i32> {
    if input < 4096 || bytes > LINUX_PAGE_SIZE { return Err(EFAULT); }
    unsafe { core::ptr::copy_nonoverlapping(input as *const u8, runtime.posix_scratch as *mut u8, bytes); }
    Ok(())
}
fn read_shm_u32(runtime: &Runtime, offset: Word) -> u32 {
    unsafe { core::ptr::read_unaligned((runtime.posix_scratch + offset) as *const u32) }
}
fn read_shm_u64(runtime: &Runtime, offset: Word) -> Word {
    unsafe { core::ptr::read_unaligned((runtime.posix_scratch + offset) as *const Word) }
}
mod priority {
    use super::*;
    pub fn set_nice(runtime: &mut Runtime, pid: Word, nice: i32) -> Result<(), i32> {
        let p = runtime.managed.iter_mut().find(|p| p.pid == pid).ok_or(ESRCH)?;
        if nice < p.job.nice { return Err(EPERM); }
        p.job.nice = nice;
        Ok(())
    }
}
fn copyout_owned(_: &mut Runtime, _: Word, output: Word, bytes: &[u8]) -> Result<(), i32> {
    if output < 4096 { return Err(EFAULT); }
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), output as *mut u8, bytes.len()); }
    Ok(())
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/scheduler.rs"]
mod production;
fn fixture(shm: &mut [u8; LINUX_PAGE_SIZE]) -> Runtime {
    Runtime {
        managed: [(5, 5), (6, 5), (7, 7), (8, 5)].into_iter().map(|(pid, leader)| Process {
            pid, rootfs: Root { leader }, exited: pid == 8, reset_on_fork: false, job: Job { nice: 0 },
        }).collect(),
        posix_scratch: shm.as_mut_ptr() as Word,
        fail_detach: None,
    }
}
fn run(number: Word, mut args: [Word; 3], priority: &mut i32) -> Result<Word, i32> {
    if number == SYS_SCHED_SETSCHEDULER && args[2] == 1 { args[2] = priority as *mut i32 as Word; }
    if number == SYS_SCHED_SETPARAM && args[1] == 1 { args[1] = priority as *mut i32 as Word; }
    let mut shm = [0; LINUX_PAGE_SIZE];
    production::dispatch(&mut fixture(&mut shm), 5, LinuxSyscallContext {
        number, args: [args[0], args[1], args[2], 0, 0, 0],
    })
}
#[test]
fn normal_policy_is_coherent_for_self_and_other_threads() {
    for pid in [0, 5, 6] {
        let mut priority = 0;
        assert_eq!(run(SYS_SCHED_SETSCHEDULER, [pid, 0, 1], &mut priority), Ok(0));
        assert_eq!(run(SYS_SCHED_SETPARAM, [pid, 1, 0], &mut priority), Ok(0));
        assert_eq!(run(SYS_SCHED_GETSCHEDULER, [pid, 0, 0], &mut priority), Ok(0));
        let mut output = 99i32;
        assert_eq!(run(SYS_SCHED_GETPARAM, [pid, &mut output as *mut i32 as Word, 0], &mut priority), Ok(0));
        assert_eq!(output, 0);
    }
}
#[test]
fn realtime_limits_are_abi_values_not_permission_to_enter_realtime() {
    for policy in [1, 2] {
        let mut priority = 1;
        assert_eq!(run(SYS_SCHED_GET_PRIORITY_MAX, [policy, 0, 0], &mut priority), Ok(99));
        assert_eq!(run(SYS_SCHED_GET_PRIORITY_MIN, [policy, 0, 0], &mut priority), Ok(1));
        assert_eq!(run(SYS_SCHED_SETSCHEDULER, [0, policy, 1], &mut priority), Err(EPERM));
        priority = 100;
        assert_eq!(run(SYS_SCHED_SETSCHEDULER, [0, policy, 1], &mut priority), Err(EINVAL));
    }
    for policy in [0, 3, 5, 6] {
        assert_eq!(run(SYS_SCHED_GET_PRIORITY_MAX, [policy, 0, 0], &mut 0), Ok(0));
        assert_eq!(run(SYS_SCHED_GET_PRIORITY_MIN, [policy, 0, 0], &mut 0), Ok(0));
    }
}
#[test]
fn invalid_inputs_and_unsupported_changes_do_not_mutate_policy() {
    for pid in [7, 8, 9] {
        assert_eq!(run(SYS_SCHED_GETSCHEDULER, [pid, 0, 0], &mut 0), Err(ESRCH));
    }
    assert_eq!(run(SYS_SCHED_GETSCHEDULER, [Word::MAX, 0, 0], &mut 0), Err(EINVAL));
    assert_eq!(run(SYS_SCHED_GETPARAM, [0, 0, 0], &mut 0), Err(EFAULT));
    assert_eq!(run(SYS_SCHED_SETPARAM, [0, 0, 0], &mut 0), Err(EFAULT));
    assert_eq!(run(SYS_SCHED_SETPARAM, [0, 1, 0], &mut 1), Err(EINVAL));
    for policy in [3, 5] {
        assert_eq!(run(SYS_SCHED_SETSCHEDULER, [0, policy, 1], &mut 0), Err(EOPNOTSUPP));
    }
    assert_eq!(run(SYS_SCHED_SETSCHEDULER, [0, 0x40000000, 1], &mut 0), Ok(0));
    assert_eq!(run(SYS_SCHED_GET_PRIORITY_MAX, [9, 0, 0], &mut 0), Err(EINVAL));
}

#[allow(dead_code)]
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/fixed_abi.rs"]
mod fixed_abi;

#[test]
fn attributes_match_nice_and_do_not_overwrite_caller_extensions() {
    let mut shm = [0; LINUX_PAGE_SIZE];
    let mut runtime = fixture(&mut shm);
    for size in [0u32, 48, 49, 56, 64] {
        let mut attr = [0u32; 16];
        attr[0] = size;
        attr[4] = 5;
        let addr = attr.as_mut_ptr() as Word;
        let set = LinuxSyscallContext { number: SYS_SCHED_SETATTR, args: [6, addr, 0, 0, 0, 0] };
        assert_eq!(production::dispatch(&mut runtime, 5, set), Ok(0));
        assert_eq!(runtime.managed[1].job.nice, 5);
        assert_eq!(runtime.managed[0].job.nice, 0);
        attr.fill(u32::MAX);
        let capacity = size.max(48);
        let get = LinuxSyscallContext { number: SYS_SCHED_GETATTR,
            args: [6, addr, capacity as Word, 0, 0, 0] };
        assert_eq!(production::dispatch(&mut runtime, 5, get), Ok(0));
        let written = capacity.min(56);
        assert_eq!(&attr[..6], &[written, 0, 0, 0, 5, 0]);
        let bytes = unsafe { core::slice::from_raw_parts(addr as *const u8, 64) };
        assert!(bytes[24..written as usize].iter().all(|b| *b == 0));
        assert!(bytes[written as usize..].iter().all(|b| *b == 0xff));
    }
}

#[test]
fn attributes_refuse_unsupported_controls_and_invalid_ranges() {
    let mut attr = [0u32; 16];
    let addr = attr.as_mut_ptr() as Word;
    for size in [1, 47, 64, 4097] {
        attr[0] = size;
        attr[15] = 1;
        assert_eq!(run(SYS_SCHED_SETATTR, [0, addr, 0], &mut 0), Err(E2BIG));
        assert_eq!(attr[0], 56);
    }
    for size in [0, 47, 4097] {
        assert_eq!(run(SYS_SCHED_GETATTR, [0, addr, size], &mut 0), Err(EINVAL));
    }
    for (policy, flags, nice, priority, result) in [
        (0, 0, -1i32, 0, Err(EPERM)), (1, 0, 0, 10, Err(EPERM)),
        (0, 0, 0, 1, Err(EINVAL)), (0, 0x80, 0, 0, Err(EINVAL)),
        (5, 0, 0, 0, Err(EOPNOTSUPP)), (0, 0x20, 0, 0, Err(EOPNOTSUPP)),
        (0, 0x10, -10, 0, Ok(0)), (5, 8, 0, 0, Ok(0)),
    ] {
        attr[..6].copy_from_slice(&[56, policy, flags, 0, nice as u32, priority]);
        assert_eq!(run(SYS_SCHED_SETATTR, [5, addr, 0], &mut 0), result);
    }
    for nr in [SYS_SCHED_SETATTR, SYS_SCHED_GETATTR] {
        let n = if nr == SYS_SCHED_SETATTR { 0 } else { 56 };
        assert_eq!(run(nr, [0, 0, n], &mut 0), Err(EINVAL));
        assert_eq!(run(nr, [6, 1, n], &mut 0), Err(EFAULT));
        assert_eq!(run(nr, [7, addr, n], &mut 0), Err(ESRCH));
    }
}

#[test]
fn reset_on_fork_survives_the_normal_policy_fallback_and_cannot_be_cleared() {
    let mut shm = [0; LINUX_PAGE_SIZE];
    let mut runtime = fixture(&mut shm);
    let mut attr = [0u32; 14];
    let addr = attr.as_mut_ptr() as Word;
    let mut call = |number, args| production::dispatch(
        &mut runtime, 5, LinuxSyscallContext { number, args },
    );
    attr[0] = 56;
    attr[2] = 0x21;
    assert_eq!(call(SYS_SCHED_SETATTR, [0, addr, 0, 0, 0, 0]), Err(EOPNOTSUPP));
    assert_eq!(call(SYS_SCHED_GETSCHEDULER, [0; 6]), Ok(0));
    attr[2] = 1;
    assert_eq!(call(SYS_SCHED_SETATTR, [0, addr, 0, 0, 0, 0]), Ok(0));
    assert_eq!(call(SYS_SCHED_GETSCHEDULER, [0; 6]), Ok(0x40000000));
    attr[2] = 0;
    attr[4] = 10;
    assert_eq!(call(SYS_SCHED_SETATTR, [0, addr, 0, 0, 0, 0]), Err(EPERM));
    assert_eq!(call(SYS_SCHED_GETATTR, [0, addr, 56, 0, 0, 0]), Ok(0));
    assert_eq!(&attr[..6], &[56, 0, 1, 0, 0, 0]);
}

#[test]
fn failed_receiver_revocation_preserves_policy_and_nice_before_setattr() {
    let mut shm = [0; LINUX_PAGE_SIZE];
    let mut runtime = fixture(&mut shm);
    runtime.fail_detach = Some(6);
    let mut attr = [0u32; 14];
    attr[0] = 56;
    attr[2] = 1;
    attr[4] = 10;
    let addr = attr.as_ptr() as Word;
    assert_eq!(production::dispatch(&mut runtime, 5, LinuxSyscallContext {
        number: SYS_SCHED_SETATTR, args: [6, addr, 0, 0, 0, 0],
    }), Err(EIO));
    let target = runtime.managed_process(6).unwrap();
    assert_eq!(target.job.nice, 0);
    assert!(!target.reset_on_fork);
}
