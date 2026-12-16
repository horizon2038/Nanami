//! Execute production scheduler handlers with isolated guest-memory mocks.
#![allow(dead_code)]
type Word = usize;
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
struct Process { pid: Word, rootfs: Root, exited: bool }
struct Runtime { managed: Vec<Process>, posix_shm: Word }
impl Runtime {
    fn managed_process(&self, pid: Word) -> Option<&Process> {
        self.managed.iter().find(|p| p.pid == pid)
    }
}
fn read_target_memory(_: &mut Runtime, _: Word, input: Word, bytes: Word) -> Result<(), i32> {
    if input == 0 || bytes != 4 { return Err(EFAULT); }
    Ok(())
}
fn copyout_owned(_: &mut Runtime, _: Word, output: Word, bytes: &[u8]) -> Result<(), i32> {
    if output == 0 { return Err(EFAULT); }
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), output as *mut u8, bytes.len()); }
    Ok(())
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/scheduler.rs"]
mod production;
fn run(number: Word, args: [Word; 3], priority: &mut i32) -> Result<Word, i32> {
    let mut runtime = Runtime {
        managed: vec![Process { pid: 5, rootfs: Root { leader: 5 }, exited: false },
            Process { pid: 6, rootfs: Root { leader: 5 }, exited: false },
            Process { pid: 7, rootfs: Root { leader: 7 }, exited: false },
            Process { pid: 8, rootfs: Root { leader: 5 }, exited: true }],
        posix_shm: priority as *mut i32 as Word,
    };
    production::dispatch(&mut runtime, 5, LinuxSyscallContext {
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
    assert_eq!(run(SYS_SCHED_SETSCHEDULER, [0, 0x40000000, 1], &mut 0), Err(EINVAL));
    assert_eq!(run(SYS_SCHED_GET_PRIORITY_MAX, [9, 0, 0], &mut 0), Err(EINVAL));
}

#[allow(dead_code)]
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/fixed_abi.rs"]
mod fixed_abi;
