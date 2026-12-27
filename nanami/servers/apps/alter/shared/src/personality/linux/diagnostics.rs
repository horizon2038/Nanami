//! Report the originating task, not each sibling killed by group teardown.
use super::{Word, SYS_EXIT, SYS_EXIT_GROUP};
use crate::abi::A9N_FAULT_INVALID_KERNEL_CALL;
use crate::state::ManagedProcess;

#[inline]
fn exit_enabled(task: &ManagedProcess) -> bool {
    task.trace_enabled || verbose(task)
}

pub(crate) fn fault_exit(
    task: &ManagedProcess,
    status: Word,
    signal: Word,
    reason: Word,
    pc: Word,
    fault_word: Word,
    code: Word,
) {
    if !exit_enabled(task) {
        return;
    }
    if reason != A9N_FAULT_INVALID_KERNEL_CALL {
        let address = if matches!(reason, 1 | 2) {
            fault_word
        } else {
            pc
        };
        nanami_runtime::println!(
            "[alter/linux] fatal signal={} pid={} reason={} pc={:#x} address={:#x} code={:#x} tgid={} image={:?} last_syscall={}",
            signal, task.pid, reason, pc, address, code, task.tgid, image(task), task.last_syscall as isize
        );
        return;
    }

    // INVALID_KERNEL_CALL carries the syscall number, not a fault address.
    // A signal delivered on return is not a fault at the syscall instruction.
    if signal != 0 || !matches!(fault_word, SYS_EXIT | SYS_EXIT_GROUP) {
        nanami_runtime::println!(
            "[alter/linux] terminate pid={} tgid={} image={:?} signal={} status={} syscall={} pc={:#x} last_syscall={}",
            task.pid, task.tgid, image(task), signal, status, fault_word, pc, task.last_syscall as isize
        );
    } else if task.trace_enabled {
        nanami_runtime::println!(
            "[alter/linux] exit pid={} syscall={} status={} last_syscall={} last_ret={} tgid={} image={:?}",
            task.pid, fault_word, status, task.last_syscall as isize, task.last_syscall_return,
            task.tgid, image(task)
        );
    } else {
        nanami_runtime::println!(
            "[alter/linux] exit pid={} syscall={} status={} last_syscall={} tgid={} image={:?}",
            task.pid,
            fault_word,
            status,
            task.last_syscall as isize,
            task.tgid,
            image(task)
        );
    }
}

pub(super) fn signal_exit(task: &ManagedProcess, signal: Word) {
    if !exit_enabled(task) {
        return;
    }
    nanami_runtime::println!(
        "[alter/linux] fatal signal={} pid={} tgid={} image={:?} origin=async last_syscall={}",
        signal,
        task.pid,
        task.tgid,
        image(task),
        task.last_syscall as isize
    );
}

pub(crate) fn native_exit(task: &ManagedProcess, status: Word) {
    if exit_enabled(task) {
        nanami_runtime::println!(
            "[alter/linux] exit pid={} tgid={} image={:?} origin=native status={} last_syscall={}",
            task.pid,
            task.tgid,
            image(task),
            status,
            task.last_syscall as isize
        );
    }
}

// Context launches (e.g. negoto) have no alter -d flag. Only examine labels
// on exit or peer EOF, never on a successful data transfer or syscall entry.
pub(super) fn verbose(task: &ManagedProcess) -> bool {
    task.diagnostics_enabled
        || option_env!("NANAMI_LINUX_EXIT_TRACE").is_some_and(|filter| {
            let label = &task.image_name[..task.image_name_len];
            filter == "1"
                || filter
                    .split(',')
                    .any(|name| !name.is_empty() && name.as_bytes() == label)
        })
}

pub(super) fn image(task: &ManagedProcess) -> &str {
    core::str::from_utf8(&task.image_name[..task.image_name_len]).unwrap_or("?")
}
