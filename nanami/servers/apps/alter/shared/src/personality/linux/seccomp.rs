//! Linux filter installation and synchronous SIGSYS delivery. A task with
//! filters always goes through the controller, including in UtD mode.
use super::*;
use crate::common::{fault::FaultAction, signals};
use crate::process::HardwareContext;
use crate::state::{syscall_filters as filter, FaultRoute};
use alloc::vec;

const TSYNC: u32 = 1;
const SIGSYS: Word = 31;

pub(super) fn syscall(runtime: &mut Runtime, pid: Word, args: [Word; 6]) -> Result<Word, i32> {
    let flags = args[1] as u32;
    match args[0] as u32 {
        1 if flags & !TSYNC == 0 => install(runtime, pid, args[2], flags == TSYNC),
        2 if flags == 0 => {
            if filter::supported(read_guest_u32(runtime, pid, args[2])?) {
                Ok(0)
            } else {
                Err(EOPNOTSUPP)
            }
        }
        _ => Err(EINVAL),
    }
}

pub(super) fn set_mode(
    runtime: &mut Runtime,
    pid: Word,
    mode: Word,
    program: Word,
) -> Result<Word, i32> {
    if mode as u32 != 2 {
        return Err(EINVAL);
    }
    install(runtime, pid, program, false)
}

fn install(runtime: &mut Runtime, pid: Word, program: Word, sync: bool) -> Result<Word, i32> {
    let caller = runtime.managed_process(pid).ok_or(ESRCH)?;
    if !caller.no_new_privs {
        return Err(EACCES);
    }
    let group = caller.tgid;
    // LP64 sock_fprog. Copy to controller memory before decoding any opcode.
    let [header, address] = read_guest_words(runtime, pid, program)?;
    let len = header as u16 as usize;
    if len == 0 || len > filter::MAX_INSNS {
        return Err(EINVAL);
    }
    let mut code = vec![filter::Instruction::default(); len];
    // Instruction is repr(C), eight bytes of integers without padding.
    // Copy to the final owned allocation before validation and installation.
    let bytes = unsafe {
        core::slice::from_raw_parts_mut(code.as_mut_ptr().cast(), core::mem::size_of_val(code.as_slice()))
    };
    copyin_bytes(runtime, pid, address, bytes)?;
    // Peers can only acquire descendants of their current chain. Do not
    // publish a partial group change or leave an active local receiver.
    let peers = |p: &crate::state::ManagedProcess| {
        p.pid != 0 && !p.exited && p.tgid == group && p.pid != pid
    };
    if sync {
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        super::fault_peer::detach_peers(runtime, pid)?;
        for (index, peer) in runtime.managed.iter().enumerate().filter(|(_, p)| peers(p)) {
            if runtime.fault_routes[index].get() == FaultRoute::Local
                || !runtime.syscall_filters.can_sync(pid, peer.pid)
            {
                return Ok(peer.pid);
            }
        }
    }
    runtime
        .syscall_filters
        .install(pid, code)
        .map_err(|error| match error {
            filter::Error::Invalid => EINVAL,
            filter::Error::Unsupported => EOPNOTSUPP,
            filter::Error::TooLong => ENOMEM,
        })?;
    if sync {
        for peer in runtime.managed.iter_mut().filter(|p| peers(p)) {
            runtime.syscall_filters.inherit(pid, peer.pid);
            peer.no_new_privs = true;
        }
    }
    Ok(0)
}

pub(crate) fn signal(
    runtime: &mut Runtime,
    pid: Word,
    pcb: Word,
    context: LinuxSyscallContext,
    mut registers: HardwareContext,
    fast: bool,
    verdict: u32,
) -> FaultAction {
    if verdict & 0xffff_0000 == filter::TRAP {
        let handler = runtime
            .managed_process(pid)
            .and_then(|task| task.signals())
            .filter(|state| state.blocked & signals::bit(SIGSYS) == 0)
            .map(|state| state.action(SIGSYS))
            .filter(|action| !matches!(action.handler, signals::SIG_IGN | signals::SIG_DFL));
        if let Some(action) = handler {
            if let Some(mut saved) = if fast {
                Some(registers)
            } else {
                crate::process::read_hardware_context(pcb).ok()
            } {
                let mut info = signals::Info::fault(SIGSYS, 1, context.program_counter);
                info.bytes[4..8].copy_from_slice(&(verdict & 0xffff).to_ne_bytes());
                info.bytes[24..28].copy_from_slice(&(context.number as u32).to_ne_bytes());
                info.bytes[28..32].copy_from_slice(&filter::ARCH.to_ne_bytes());
                if super::signals_runtime::enter_handler(
                    runtime, pid, &mut saved, None, info, action, None,
                )
                .is_ok()
                    && (fast || crate::process::write_hardware_context(pcb, &saved).is_ok())
                {
                    registers = saved;
                    return FaultAction::Continue {
                        hardware_context: registers,
                        hardware_context_count: if fast { registers.len() } else { 0 },
                    };
                }
            }
        }
    }
    if let Some(task) = runtime.managed_process_mut(pid) {
        task.signals_mut().exit_signal = SIGSYS;
    }
    FaultAction::Terminate {
        pid,
        status: 128 + SIGSYS,
    }
}
