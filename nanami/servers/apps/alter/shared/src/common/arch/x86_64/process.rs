use nanami_runtime::Word;

use a9n_abi::CapabilityError;

use super::{HardwareContext, LinuxSyscallContext};
use crate::state::OsPersonality;

const REG_RAX: Word = 0;
const REG_RDX: Word = 3;
const REG_RDI: Word = 4;
const REG_RSI: Word = 5;
const REG_R8: Word = 7;
const REG_R9: Word = 8;
const REG_R10: Word = 9;
const REG_GPR_END: Word = 15;
pub const REG_PC: Word = 15;
const REG_RIP: Word = REG_PC;
const REG_RFLAGS: Word = 17;
pub const REG_RSP: Word = 18;
const REG_GS_BASE: Word = 20;
pub const REG_FS_BASE: Word = 21;

const REGISTER_COUNT_FOR_SYSCALL: Word = 16;
const REGISTER_COUNT_FOR_FREEBSD_SYSCALL: Word = 18;
const REGISTER_COUNT_FULL: Word = 22;

/// Read the caller-authorized PCB's cumulative scheduler samples and their
/// frequency. Older kernels reject the operation without returning a sample.
#[cfg(target_os = "none")]
pub fn execution_ticks(pcb: Word) -> Result<Option<(Word, Word)>, ()> {
    const READ_EXECUTION_TIME: Word = 6;
    let (success, error, ticks, hz): (Word, Word, Word, Word);
    // A9N capability call. MR0/1 return status, MR2/3 return ticks and Hz.
    // This operation uses only register MRs and leaves the IPC buffer intact.
    unsafe {
        core::arch::asm!(
            "syscall",
            inout("rax") a9n_abi::KernelCallType::CapabilityCall as isize => _,
            inout("rdi") pcb => success,
            inout("rsi") READ_EXECUTION_TIME => error,
            lateout("rdx") ticks, lateout("r8") hz,
            lateout("rcx") _, lateout("r11") _,
            options(nostack),
        );
    }
    match a9n_abi::convert_capability_result(success, error) {
        Ok(()) => Ok(Some((ticks, hz))),
        Err(CapabilityError::IllegalOperation) => Ok(None),
        Err(_) => Err(()),
    }
}
const REGISTER_MESSAGE_BASE: Word = 3;

pub fn syscall_context_from_hardware_context(
    hardware_context: &HardwareContext,
    kernel_call_number: Word,
    program_counter: Word,
) -> LinuxSyscallContext {
    LinuxSyscallContext {
        number: kernel_call_number,
        args: [
            hardware_context[REG_RDI as usize],
            hardware_context[REG_RSI as usize],
            hardware_context[REG_RDX as usize],
            hardware_context[REG_R10 as usize],
            hardware_context[REG_R8 as usize],
            hardware_context[REG_R9 as usize],
        ],
        program_counter,
    }
}

pub fn configure_personality_syscall_reply(
    hardware_context: &mut HardwareContext,
    context: LinuxSyscallContext,
    value: isize,
    personality: OsPersonality,
) -> usize {
    hardware_context[REG_RIP as usize] = context.program_counter;
    match personality {
        OsPersonality::Linux => {
            hardware_context[REG_RAX as usize] = value as Word;
            REGISTER_COUNT_FOR_SYSCALL as usize
        }
        OsPersonality::FreeBsd => {
            let mut rflags = hardware_context[REG_RFLAGS as usize];
            if value < 0 {
                hardware_context[REG_RAX as usize] = (-value) as Word;
                rflags |= 1;
            } else {
                hardware_context[REG_RAX as usize] = value as Word;
                rflags &= !1;
            }
            hardware_context[REG_RFLAGS as usize] = rflags;
            REGISTER_COUNT_FOR_FREEBSD_SYSCALL as usize
        }
    }
}

/// Configure a reply from the unmodified context delivered with this fault.
/// Linux only changes RAX when RIP already denotes the continuation. The
/// existing fault-reply ABI updates a register prefix, preserving the rest.
pub fn configure_trapped_syscall_reply(
    hardware_context: &mut HardwareContext,
    context: LinuxSyscallContext,
    value: isize,
    personality: OsPersonality,
) -> usize {
    let same_pc = hardware_context[REG_RIP as usize] == context.program_counter;
    let count = configure_personality_syscall_reply(hardware_context, context, value, personality);
    if personality == OsPersonality::Linux && same_pc {
        return 1;
    }
    count
}

pub fn read_syscall_context(
    pcb: Word,
    kernel_call_number: Word,
    program_counter: Word,
) -> Result<LinuxSyscallContext, CapabilityError> {
    a9n_abi::arch::process_control_block::read_register(pcb, REGISTER_COUNT_FOR_SYSCALL)?;
    let ipc = a9n_abi::arch::ipc_buffer::get_ipc_buffer();
    Ok(LinuxSyscallContext {
        number: kernel_call_number,
        args: [
            ipc.get_message((REGISTER_MESSAGE_BASE + REG_RDI) as usize),
            ipc.get_message((REGISTER_MESSAGE_BASE + REG_RSI) as usize),
            ipc.get_message((REGISTER_MESSAGE_BASE + REG_RDX) as usize),
            ipc.get_message((REGISTER_MESSAGE_BASE + REG_R10) as usize),
            ipc.get_message((REGISTER_MESSAGE_BASE + REG_R8) as usize),
            ipc.get_message((REGISTER_MESSAGE_BASE + REG_R9) as usize),
        ],
        program_counter,
    })
}

pub fn write_syscall_return(
    pcb: Word,
    context: LinuxSyscallContext,
    value: isize,
) -> Result<(), ()> {
    a9n_abi::arch::process_control_block::read_register(pcb, REGISTER_COUNT_FOR_SYSCALL)
        .map_err(|_| ())?;
    let ipc = a9n_abi::arch::ipc_buffer::get_ipc_buffer();
    // Deferred replies must retain Linux's syscall argument registers. In
    // particular, glibc vfork keeps its return address in RDI while parked.
    for (register, value) in [REG_RDI, REG_RSI, REG_RDX, REG_R10, REG_R8, REG_R9]
        .into_iter().zip(context.args)
    {
        ipc.configure_message((REGISTER_MESSAGE_BASE + register) as usize, value);
    }
    ipc.configure_message((REGISTER_MESSAGE_BASE + REG_RAX) as usize, value as Word);
    ipc.configure_message(
        (REGISTER_MESSAGE_BASE + REG_RIP) as usize,
        context.program_counter,
    );
    a9n_abi::arch::process_control_block::write_register(pcb, REGISTER_COUNT_FOR_SYSCALL)
        .map_err(|_| ())
}

pub fn write_personality_syscall_return(
    pcb: Word,
    context: LinuxSyscallContext,
    value: isize,
    personality: OsPersonality,
) -> Result<(), ()> {
    match personality {
        OsPersonality::Linux => write_syscall_return(pcb, context, value),
        OsPersonality::FreeBsd => write_freebsd_syscall_return(pcb, context, value),
    }
}

fn write_freebsd_syscall_return(
    pcb: Word,
    context: LinuxSyscallContext,
    value: isize,
) -> Result<(), ()> {
    a9n_abi::arch::process_control_block::read_register(pcb, REGISTER_COUNT_FULL)
        .map_err(|_| ())?;
    let ipc = a9n_abi::arch::ipc_buffer::get_ipc_buffer();
    let mut rflags = ipc.get_message((REGISTER_MESSAGE_BASE + REG_RFLAGS) as usize);
    if value < 0 {
        ipc.configure_message((REGISTER_MESSAGE_BASE + REG_RAX) as usize, (-value) as Word);
        rflags |= 1;
    } else {
        ipc.configure_message((REGISTER_MESSAGE_BASE + REG_RAX) as usize, value as Word);
        rflags &= !1;
    }
    ipc.configure_message((REGISTER_MESSAGE_BASE + REG_RFLAGS) as usize, rflags);
    ipc.configure_message(
        (REGISTER_MESSAGE_BASE + REG_RIP) as usize,
        context.program_counter,
    );
    a9n_abi::arch::process_control_block::write_register(pcb, REGISTER_COUNT_FULL).map_err(|_| ())
}

pub fn write_register_value(pcb: Word, register_index: Word, value: Word) -> Result<(), ()> {
    let count = register_index.checked_add(1).ok_or(())?;
    a9n_abi::arch::process_control_block::read_register(pcb, count).map_err(|_| ())?;
    let ipc = a9n_abi::arch::ipc_buffer::get_ipc_buffer();
    ipc.configure_message((REGISTER_MESSAGE_BASE + register_index) as usize, value);
    a9n_abi::arch::process_control_block::write_register(pcb, count).map_err(|_| ())
}

pub fn write_exec_registers(
    pcb: Word,
    entry_point: Word,
    stack_pointer: Word,
    fs_base: Word,
    gs_base: Word,
    rdi: Word,
    rsi: Word,
    rdx: Word,
) -> Result<(), ()> {
    a9n_abi::arch::process_control_block::read_register(pcb, REGISTER_COUNT_FULL)
        .map_err(|_| ())?;
    let ipc = a9n_abi::arch::ipc_buffer::get_ipc_buffer();
    // Preserve the CS/SS selectors initialized by A9N. Clearing the entire
    // context here makes the first interrupt return to a null user segment.
    for register in 0..REG_GPR_END {
        ipc.configure_message((REGISTER_MESSAGE_BASE + register) as usize, 0);
    }
    ipc.configure_message((REGISTER_MESSAGE_BASE + REG_RDX) as usize, rdx);
    ipc.configure_message((REGISTER_MESSAGE_BASE + REG_RDI) as usize, rdi);
    ipc.configure_message((REGISTER_MESSAGE_BASE + REG_RSI) as usize, rsi);
    ipc.configure_message((REGISTER_MESSAGE_BASE + REG_RIP) as usize, entry_point);
    ipc.configure_message((REGISTER_MESSAGE_BASE + REG_RFLAGS) as usize, 0x202);
    ipc.configure_message((REGISTER_MESSAGE_BASE + REG_RSP) as usize, stack_pointer);
    ipc.configure_message((REGISTER_MESSAGE_BASE + REG_GS_BASE) as usize, gs_base);
    ipc.configure_message((REGISTER_MESSAGE_BASE + REG_FS_BASE) as usize, fs_base);
    a9n_abi::arch::process_control_block::write_register(pcb, REGISTER_COUNT_FULL).map_err(|_| ())
}

pub fn clone_registers_for_fork(
    parent_pcb: Word,
    child_pcb: Word,
    context: LinuxSyscallContext,
    child_stack: Word,
    child_fs_base: Word,
) -> Result<(), CapabilityError> {
    let registers = super::read_hardware_context(parent_pcb).map_err(|_| CapabilityError::Fatal)?;
    clone_registers_from_context(&registers, child_pcb, context, child_stack, child_fs_base)
}

pub fn clone_registers_from_context(
    registers: &HardwareContext,
    child_pcb: Word,
    context: LinuxSyscallContext,
    child_stack: Word,
    child_fs_base: Word,
) -> Result<(), CapabilityError> {
    let ipc = a9n_abi::arch::ipc_buffer::get_ipc_buffer();
    for (index, value) in registers.iter().enumerate() {
        ipc.configure_message(REGISTER_MESSAGE_BASE as usize + index, *value);
    }
    ipc.configure_message((REGISTER_MESSAGE_BASE + REG_RAX) as usize, 0);
    ipc.configure_message(
        (REGISTER_MESSAGE_BASE + REG_RIP) as usize,
        context.program_counter,
    );
    if child_stack != 0 {
        ipc.configure_message((REGISTER_MESSAGE_BASE + REG_RSP) as usize, child_stack);
    }
    ipc.configure_message(
        (REGISTER_MESSAGE_BASE + REG_FS_BASE) as usize,
        child_fs_base,
    );
    a9n_abi::arch::process_control_block::write_register(child_pcb, REGISTER_COUNT_FULL)
}

pub fn read_register_value(pcb: Word, register_index: Word) -> Result<Word, ()> {
    let count = register_index.checked_add(1).ok_or(())?;
    a9n_abi::arch::process_control_block::read_register(pcb, count).map_err(|_| ())?;
    let ipc = a9n_abi::arch::ipc_buffer::get_ipc_buffer();
    Ok(ipc.get_message((REGISTER_MESSAGE_BASE + register_index) as usize))
}
