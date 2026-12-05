//! vfork inherits the stopped parent's stack; it has no clone argument words.
use super::*;

pub(super) fn sys_vfork(
    runtime: &mut Runtime,
    parent_pid: Word,
    context: LinuxSyscallContext,
) -> EmulationAction {
    // Only the calling task waits. Other threads keep running in this VM;
    // exec detaches the child through the existing CLONE_VM | CLONE_VFORK path.
    let mut translated = context;
    translated.args = [LINUX_CLONE_VM | super::clone3::CLONE_VFORK | LINUX_SIGCHLD, 0, 0, 0, 0, 0];
    let child = super::threads::clone_vm(runtime, parent_pid, translated);
    match child {
        Ok(child_pid) => {
            if runtime.park_signal_waiter(parent_pid, child_pid, context) {
                EmulationAction::Park
            } else {
                EmulationAction::Return(-(ESRCH as isize))
            }
        }
        Err(errno) => EmulationAction::Return(-(errno as isize)),
    }
}
