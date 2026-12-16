//! Translate the extensible clone3 ABI into the existing fork/shared-VM paths.
use super::*;

pub(super) const CLONE_VFORK: Word = 0x4000;
pub(super) const CLONE_CLEAR_SIGHAND: Word = 1 << 32;
const CLONE_DETACHED: Word = 0x400000;
const EXIT_SIGNAL_MASK: Word = 0xff;
const E2BIG: i32 = 7;

pub(super) fn clone3(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> EmulationAction {
    match arguments(runtime, pid, context) {
        Ok(translated) => finish(runtime, pid, context, translated),
        Err(errno) => EmulationAction::Return(-(errno as isize)),
    }
}

pub(super) fn finish(
    runtime: &mut Runtime, pid: Word, original: LinuxSyscallContext,
    translated: LinuxSyscallContext,
) -> EmulationAction {
    match sys_fork(runtime, pid, translated) {
        Ok(child) if translated.args[0] & CLONE_VFORK != 0 => {
            if runtime.park_signal_waiter(pid, child, original) {
                EmulationAction::Park
            } else { EmulationAction::Return(-(ESRCH as isize)) }
        }
        Ok(child) => EmulationAction::Return(child as isize),
        Err(errno) => EmulationAction::Return(-(errno as isize)),
    }
}

fn arguments(
    runtime: &mut Runtime,
    pid: Word,
    mut context: LinuxSyscallContext,
) -> Result<LinuxSyscallContext, i32> {
    let size = context.args[1];
    if size < 64 {
        return Err(EINVAL);
    }
    if size > LINUX_PAGE_SIZE {
        return Err(E2BIG); // Linux bounds extensible structures to one page.
    }
    // Known versions fit in one local record. Future extensions must be
    // checked in the same snapshot as the prefix, including partial fields.
    const KNOWN: usize = 88;
    let record;
    let bytes = if size <= KNOWN {
        record = read_guest_prefix::<KNOWN>(runtime, pid, context.args[0], size)?;
        &record[..]
    } else {
        read_target_memory(runtime, pid, context.args[0], size)?;
        let input = unsafe { core::slice::from_raw_parts(runtime.posix_shm as *const u8, size) };
        if input[KNOWN..].iter().any(|byte| *byte != 0) {
            return Err(E2BIG);
        }
        &input[..KNOWN]
    };
    let word = |offset: usize| -> Word {
        u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap()) as Word
    };
    let flags = word(0);
    let signal = word(32);
    if flags & (EXIT_SIGNAL_MASK | CLONE_DETACHED) != 0 || signal > 64 {
        return Err(EINVAL);
    }
    if flags & !(u32::MAX as Word | CLONE_CLEAR_SIGHAND) != 0
        || word(64) != 0
        || word(72) != 0
        || word(80) != 0
    {
        return Err(ENOSYS);
    }
    let stack = word(40);
    let stack_size = word(48);
    if (stack == 0) != (stack_size == 0) {
        return Err(EINVAL);
    }
    let stack_top = stack.checked_add(stack_size).ok_or(EINVAL)?;
    // Like Linux access_ok, validate the user address range, not every page's
    // current protection. glibc includes a PROT_NONE guard in this allocation.
    if stack_top > 0x0000_8000_0000_0000 {
        return Err(EFAULT);
    }
    context.number = SYS_CLONE;
    context.args = [flags | signal, stack_top, word(24), 0, 0, 0];
    #[cfg(target_arch = "x86_64")]
    {
        context.args[3] = word(16);
        context.args[4] = word(56);
    }
    #[cfg(target_arch = "aarch64")]
    {
        context.args[3] = word(56);
        context.args[4] = word(16);
    }
    Ok(context)
}
