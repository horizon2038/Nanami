use super::{get, put, user_address};

// rt_sigframe = pretcode + ucontext (40 + sigcontext[256] + sigset[8]) + siginfo[128].
pub const RETURN_BYTES: usize = 440;
// Standard XSAVE format for the x87, SSE and AVX components enabled by A9N.
const XFEATURES: usize = 0x7;
const XSTATE_BYTES: usize = 512 + 64 + 256;
const EXTENDED_BYTES: usize = XSTATE_BYTES + 4;
pub const FRAME_BYTES: usize = RETURN_BYTES + EXTENDED_BYTES;
pub const ENTRY_STACK_BYTES: usize = 16;
pub const UC_OFFSET: usize = 8;
pub const STACK_OFFSET: usize = UC_OFFSET + 16;
pub const MCONTEXT_OFFSET: usize = UC_OFFSET + 40;
pub const MASK_OFFSET: usize = MCONTEXT_OFFSET + 256;
pub const INFO_OFFSET: usize = MASK_OFFSET + 8;
pub const SP: usize = 18;
pub const PC: usize = 15;
pub const MINSIGSTKSZ: usize = 2048;
const ENTRY_OFFSET: usize = 8;
const ENTER_FROM: usize = 22;
const INTERRUPT_ENTRY: usize = 2;
// Linux sigcontext order -> A9N register index. Segment selectors/bases are not user-restored.
const GREGS: [usize; 18] = [7, 8, 9, 10, 11, 12, 13, 14, 4, 5, 6, 1, 3, 0, 2, 18, 15, 17];

pub fn frame_address(stack_top: usize) -> Option<usize> {
    // Preserve the SysV red zone. The XSAVE area is 64-byte aligned, so
    // the preceding 440-byte rt_sigframe also has RSP % 16 == 8.
    stack_top
        .checked_sub(128 + EXTENDED_BYTES)
        .and_then(|fp| (fp & !63).checked_sub(RETURN_BYTES))
}

pub fn return_frame_address(registers: &[usize]) -> Option<usize> {
    registers[SP].checked_sub(8)
}

pub fn save(frame: &mut [u8], registers: &[usize], restorer: usize, address: usize) {
    frame.fill(0);
    put(frame, 0, restorer);
    for (index, register) in GREGS.iter().enumerate() {
        put(frame, MCONTEXT_OFFSET + index * 8, registers[*register]);
    }
    put(
        frame,
        MCONTEXT_OFFSET + 144,
        registers[16] | (registers[19] << 48),
    );
    put(frame, UC_OFFSET, 1); // UC_FP_XSTATE
    put(frame, MCONTEXT_OFFSET + 184, address + RETURN_BYTES);
    // XSAVE leaves the Linux software-reserved bytes and trailing magic intact.
    let fp = &mut frame[RETURN_BYTES..];
    put(fp, 464, 0x4650_5853 | (EXTENDED_BYTES << 32));
    put(fp, 472, XFEATURES);
    put(fp, 480, XSTATE_BYTES);
    fp[XSTATE_BYTES..EXTENDED_BYTES].copy_from_slice(&0x4650_5845u32.to_le_bytes());
}

pub fn save_fault(frame: &mut [u8], reason: usize, code: usize, address: usize) {
    const REG_ERR: usize = MCONTEXT_OFFSET + 19 * 8;
    const REG_TRAPNO: usize = MCONTEXT_OFFSET + 20 * 8;
    const REG_CR2: usize = MCONTEXT_OFFSET + 22 * 8;
    let vector = match reason {
        1 | 2 => {
            put(frame, REG_ERR, code);
            put(frame, REG_CR2, address);
            14 // #PF
        }
        3 => 6, // #UD
        7 if matches!(code, 1 | 3) => code, // #DB or #BP
        _ => return,
    };
    put(frame, REG_TRAPNO, vector);
}

pub fn enter(registers: &mut [usize], address: usize, handler: usize, signal: usize, trampoline: usize) {
    registers[4] = signal;
    registers[5] = address + INFO_OFFSET;
    registers[3] = address + UC_OFFSET;
    registers[SP] = address;
    registers[7] = handler; // R8, consumed by the trampoline
    registers[PC] = trampoline + ENTRY_OFFSET;
    registers[17] = (registers[17] & !(0x100 | 0x400)) | 0x202;
    registers[ENTER_FROM] = INTERRUPT_ENTRY;
}

// The PCB register interface exposes GPRs, not the live SIMD state. Execute
// both operations in the interrupted task, with a separate area per nesting
// level. Never load guest FP state into the personality server.
#[cfg(target_arch = "x86_64")]
pub fn trampoline() -> &'static [u8] {
    let start: usize;
    let end: usize;
    unsafe {
        core::arch::asm!(
            "jmp 4f",
            "2:",
            include_str!("signal-x86_64.S"),
            "3:",
            "4:",
            "lea {start}, [rip + 2b]",
            "lea {end}, [rip + 3b]",
            start = out(reg) start,
            end = out(reg) end,
            mask = const XFEATURES,
            fp = const RETURN_BYTES,
            options(nostack, preserves_flags),
        );
        core::slice::from_raw_parts(start as *const u8, end - start)
    }
}

pub fn restore(frame: &[u8], registers: &mut [usize]) -> bool {
    let pc = get(frame, MCONTEXT_OFFSET + 16 * 8);
    let sp = get(frame, MCONTEXT_OFFSET + 15 * 8);
    if !user_address(pc) || !user_address(sp) {
        return false;
    }
    for (index, register) in GREGS[..17].iter().enumerate() {
        registers[*register] = get(frame, MCONTEXT_OFFSET + index * 8);
    }
    // Only user arithmetic/debug flags are writable. Never accept IOPL/NT/VM or CS/SS.
    registers[17] = (get(frame, MCONTEXT_OFFSET + 17 * 8) & 0x0004_0dd5) | 0x202;
    registers[ENTER_FROM] = INTERRUPT_ENTRY;
    true
}

pub fn restore_syscall_arguments(registers: &mut [usize], context: crate::process::LinuxSyscallContext) {
    for (index, register) in [4, 5, 3, 9, 7, 8].iter().enumerate() {
        registers[*register] = context.args[index];
    }
}

pub fn restart(registers: &mut [usize], context: crate::process::LinuxSyscallContext) {
    registers[0] = context.number;
    restore_syscall_arguments(registers, context);
    registers[PC] = context.program_counter - 2;
}
