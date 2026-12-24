use super::syscall_profile;
use nanami_runtime::Word;

use crate::abi::A9N_FAULT_INVALID_KERNEL_CALL;
use crate::linux::EmulationAction;
use crate::personality;
use crate::process::{
    configure_personality_syscall_reply, configure_trapped_syscall_reply, read_syscall_context,
    syscall_context_from_hardware_context, write_personality_syscall_return, HardwareContext,
};
use crate::state::Runtime;

#[path = "fault_signal.rs"]
mod signal_reply;
use signal_reply::signal_return;
#[path = "fault_memory.rs"]
mod memory_reply;

// Library probes recur across threads and children of the same Alter server.
// Retain the first diagnostic for each ordinary Linux syscall number. Keep
// unusual numbers visible without indexing or allocating from guest input.
fn trace_unsupported_linux(number: Word) -> bool {
    use core::sync::atomic::{AtomicU64, Ordering};
    static SEEN: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
    match option_env!("NANAMI_LINUX_UNSUPPORTED_TRACE") {
        Some("0") => false,
        Some("1") => true,
        _ => {
            let Some(bits) = SEEN.get(number / 64) else { return true; };
            let bit = 1u64 << (number % 64);
            bits.fetch_or(bit, Ordering::Relaxed) & bit == 0
        }
    }
}

pub struct FaultEvent {
    pub identifier: Word,
    pub reason: Word,
    pub program_counter: Word,
    pub kernel_call_number: Word,
    pub architecture_fault_code: Word,
    pub hardware_context: HardwareContext,
    pub hardware_context_count: usize,
}

pub enum FaultAction {
    Continue {
        hardware_context: HardwareContext,
        hardware_context_count: usize,
    },
    Park,
    Terminate {
        pid: Word,
        status: Word,
    },
}

pub fn handle_fault(runtime: &mut Runtime, fault: FaultEvent) -> FaultAction {
    if fault.reason != A9N_FAULT_INVALID_KERNEL_CALL {
        if matches!(fault.reason, 1 | 2) {
            if let Some(process) = runtime.process_for_fault_identifier(fault.identifier) {
                let before = syscall_profile::stamp();
                let repaired = memory_reply::materialize(runtime, process.pid, process.personality,
                    fault.kernel_call_number, fault.architecture_fault_code);
                syscall_profile::record_other(process.pid, syscall_profile::Other::MemoryFault, before);
                if repaired {
                    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
                    if runtime.loader_placement
                        && process.mode == nanami_uapi::alter::ExecutionMode::UnderTheDesk
                        && process.personality == crate::state::OsPersonality::Linux
                    {
                        crate::linux::fault_peer::place_repaired_write(
                            runtime, process.slot, process.pid, fault.architecture_fault_code,
                        );
                    }
                    return FaultAction::Continue {
                        hardware_context: fault.hardware_context,
                        hardware_context_count: 0,
                    };
                }
            }
        }
        if runtime
            .process_for_fault_identifier(fault.identifier)
            .is_some_and(|process| process.personality == crate::state::OsPersonality::Linux)
        {
            return synchronous_signal(runtime, &fault);
        }
        nanami_runtime::println!(
            "[alter] unsupported fault pid={} reason={:#x} pc={:#x}",
            fault.identifier,
            fault.reason,
            fault.program_counter
        );
        return FaultAction::Terminate {
            pid: fault.identifier,
            status: 1,
        };
    }

    let Some(process) = runtime.process_for_fault_identifier(fault.identifier) else {
        nanami_runtime::println!(
            "[alter] fault from unmanaged pid={} syscall={}",
            fault.identifier,
            fault.kernel_call_number
        );

        return FaultAction::Terminate {
            pid: fault.identifier,
            status: 1,
        };
    };
    let pid = process.pid;
    let pcb = process.pcb;

    let fast_context = fault.hardware_context_count == nanami_runtime::ipc::HARDWARE_CONTEXT_WORDS;
    let context = if fast_context {
        syscall_context_from_hardware_context(
            &fault.hardware_context,
            fault.kernel_call_number,
            fault.program_counter,
        )
    } else {
        match read_syscall_context(pcb, fault.kernel_call_number, fault.program_counter) {
            Ok(context) => context,
            Err(error) => {
                nanami_runtime::println!(
                    "[alter] register read failed pid={} pcb={:#x} err={:?}",
                    pid,
                    pcb,
                    error
                );
                return FaultAction::Terminate { pid, status: 1 };
            }
        }
    };

    let before = syscall_profile::stamp();
    #[cfg(feature = "syscall-scope")]
    let scoped_before = if process.personality == crate::state::OsPersonality::Linux {
        let provider = runtime.timer_port;
        let reader = &mut runtime.clock_reader;
        runtime.syscall_scope.sample(|| reader.sample(provider).ok().and_then(|(ticks, rate)|
            super::scope_controller::nanoseconds(ticks as u64, rate as u64)))
    } else {
        None
    };
    #[cfg(feature = "syscall-scope")]
    let scoped_identity = if scoped_before.is_some() {
        runtime.managed_process(pid).map(|task| super::scope_callers::Identity {
            pid: task.pid, tgid: task.tgid, comm: task.comm, image: task.image_name,
        })
    } else { None };
    // Filter at the guest entry boundary, before UNIX I/O, continuations or
    // other side effects. Retrying a parked operation is not a new entry.
    #[cfg(feature = "syscall-scope")]
    if process.personality == crate::state::OsPersonality::Linux {
        let utd = process.mode == nanami_uapi::alter::ExecutionMode::UnderTheDesk;
        runtime.syscall_scope.supervisor_entry(utd, fast_context);
    }
    let verdict = runtime.syscall_filters.evaluate(
        pid, context.number, context.program_counter, &context.args,
    );
    let action = match verdict {
        crate::state::syscall_filters::ALLOW => {
            personality::dispatch_syscall(process.personality, runtime, pid, context)
        }
        value if value & 0xffff_0000 == crate::state::syscall_filters::ERRNO => {
            EmulationAction::Return(-((value & 0xffff).min(4095) as isize))
        }
        value => return crate::linux::seccomp::signal(
            runtime, pid, pcb, context, fault.hardware_context, fast_context, value,
        ),
    };
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    if fast_context && process.mode == nanami_uapi::alter::ExecutionMode::UnderTheDesk
        && process.personality == crate::state::OsPersonality::Linux
    {
        crate::linux::fault_peer::place(runtime, process.slot, pid, context.number, context.args, &action);
    }
    #[cfg(feature = "syscall-scope")]
    {
        let provider = runtime.timer_port;
        let reader = &mut runtime.clock_reader;
        let _ = runtime.syscall_scope.record_attributed(scoped_before, context.number,
            scoped_identity, crate::linux::scoped_outcome(action),
            || reader.sample(provider).ok().and_then(|(ticks, rate)|
                super::scope_controller::nanoseconds(ticks as u64, rate as u64)));
    }
    syscall_profile::record(
        pid,
        context.number,
        before,
        matches!(action, EmulationAction::Exit(_)),
    );

    match action {
        EmulationAction::Return(value) => {
            let mut hardware_context = fault.hardware_context;
            if process.personality == crate::state::OsPersonality::Linux && runtime.signals_pending
                && !runtime.managed_process(pid).is_some_and(|p| p.mmap_waiting)
            {
                return signal_return(
                    runtime,
                    pid,
                    pcb,
                    context,
                    value,
                    hardware_context,
                    fast_context,
                    false,
                );
            }
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            if fast_context && process.mode == nanami_uapi::alter::ExecutionMode::UnderTheDesk
                && process.personality == crate::state::OsPersonality::Linux
                && crate::linux::fault_peer::observe(runtime, pid, process.fault_route, context.number, context.args, value).is_err()
            {
                nanami_runtime::println!(
                    "[alter.utd] receiver setup failed pid={} syscall={} pc={:#x}",
                    pid, context.number, context.program_counter
                );
                return FaultAction::Terminate { pid, status: 1 };
            }
            if fast_context {
                let hardware_context_count = configure_trapped_syscall_reply(
                    &mut hardware_context,
                    context,
                    value,
                    process.personality,
                );
                return FaultAction::Continue {
                    hardware_context,
                    hardware_context_count,
                };
            }
            if write_personality_syscall_return(pcb, context, value, process.personality).is_err() {
                nanami_runtime::println!(
                    "[alter] register write failed pid={} pcb={:#x}",
                    pid,
                    pcb
                );
                return FaultAction::Terminate { pid, status: 1 };
            }
            FaultAction::Continue {
                hardware_context,
                hardware_context_count: 0,
            }
        }
        EmulationAction::Resume => {
            if process.personality == crate::state::OsPersonality::Linux && runtime.signals_pending
            {
                let Ok(mut registers) = crate::process::read_hardware_context(pcb) else {
                    return FaultAction::Terminate { pid, status: 139 };
                };
                return deliver_reply(runtime, pid, &mut registers);
            }
            FaultAction::Continue {
                hardware_context: fault.hardware_context,
                hardware_context_count: 0,
            }
        }
        EmulationAction::RestoreSignalFrame => {
            let mut registers = if fast_context {
                fault.hardware_context
            } else {
                match crate::process::read_hardware_context(pcb) {
                    Ok(registers) => registers,
                    Err(()) => return FaultAction::Terminate { pid, status: 139 },
                }
            };
            if crate::linux::signals_runtime::restore(runtime, pid, &mut registers).is_err() {
                if let Some(process) = runtime.managed_process_mut(pid) {
                    process.signals_mut().exit_signal = 11;
                }
                return FaultAction::Terminate { pid, status: 139 };
            }
            deliver_reply(runtime, pid, &mut registers)
        }
        EmulationAction::Park => {
            #[cfg(target_os = "none")]
            if runtime.managed_process(pid).is_some_and(|task| task.file_io_waiting) {
                return FaultAction::Park;
            }
            if process.personality == crate::state::OsPersonality::Linux && runtime.signals_pending
            {
                return signal_return(
                    runtime,
                    pid,
                    pcb,
                    context,
                    -4,
                    fault.hardware_context,
                    fast_context,
                    true,
                );
            }
            FaultAction::Park
        }
        EmulationAction::Exit(status) => FaultAction::Terminate { pid, status },
        EmulationAction::Unsupported(number) => {
            let enosys: isize = match process.personality {
                crate::state::OsPersonality::Linux => 38,
                crate::state::OsPersonality::FreeBsd => 78,
            };
            if process.personality != crate::state::OsPersonality::Linux
                || trace_unsupported_linux(number)
            {
                nanami_runtime::println!(
                    "[alter/{}] unsupported syscall {}, returning -ENOSYS",
                    personality::name(process.personality),
                    number
                );
            }
            let mut hardware_context = fault.hardware_context;
            if process.personality == crate::state::OsPersonality::Linux && runtime.signals_pending
            {
                return signal_return(
                    runtime,
                    pid,
                    pcb,
                    context,
                    -enosys,
                    hardware_context,
                    fast_context,
                    false,
                );
            }
            if fast_context {
                let hardware_context_count = configure_trapped_syscall_reply(
                    &mut hardware_context,
                    context,
                    -enosys,
                    process.personality,
                );
                return FaultAction::Continue {
                    hardware_context,
                    hardware_context_count,
                };
            }
            if write_personality_syscall_return(pcb, context, -enosys, process.personality).is_err()
            {
                return FaultAction::Terminate { pid, status: 1 };
            }
            FaultAction::Continue {
                hardware_context,
                hardware_context_count: 0,
            }
        }
    }
}

fn synchronous_signal(runtime: &mut Runtime, fault: &FaultEvent) -> FaultAction {
    let process = runtime
        .process_for_fault_identifier(fault.identifier)
        .unwrap();
    let pid = process.pid;
    let signal = match fault.reason {
        1 | 2 if crate::linux::bus_fault(runtime, pid, fault.kernel_call_number) => 7,
        1 | 2 => 11,
        3 => 4,
        4 => 8,
        7 if cfg!(target_arch = "x86_64")
            && matches!(fault.architecture_fault_code, 1 | 3) => 5,
        _ => 11,
    };
    let state = runtime.managed_process_mut(pid).unwrap().signals_mut();
    // Synchronous faults cannot be left pending forever behind a blocked/ignored action.
    if state.blocked & crate::common::signals::bit(signal) != 0 || state.action(signal).handler == 1
    {
        state.exit_signal = signal;
        return FaultAction::Terminate {
            pid,
            status: 128 + signal,
        };
    }
    let address = if matches!(fault.reason, 1 | 2) {
        fault.kernel_call_number
    } else {
        fault.program_counter
    };
    let code = if signal == 5 {
        128 // SI_KERNEL: an x86 user INT3/debug trap, not an inaccessible page.
    } else if signal == 7 || (signal == 11 && runtime.mapping_at(pid, address).is_some()) {
        2
    } else {
        1
    };
    let signal_address = if signal == 5 { 0 } else { address };
    let info = crate::common::signals::Info::fault(signal, code, signal_address);
    let _ = crate::linux::signals_runtime::queue(runtime, pid, info);
    let Ok(mut registers) = crate::process::read_hardware_context(process.pcb) else {
        return FaultAction::Terminate {
            pid,
            status: 128 + signal,
        };
    };
    match crate::linux::signals_runtime::deliver(runtime, pid, &mut registers, None) {
        crate::linux::signals_runtime::Delivery::Handler => {
            // A9N's inline fault-reply context applies only to INVALID_KERNEL_CALL.
            if crate::process::write_hardware_context(process.pcb, &registers).is_ok() {
                return FaultAction::Continue {
                    hardware_context: registers,
                    hardware_context_count: 0,
                };
            }
        }
        crate::linux::signals_runtime::Delivery::Terminate(signal) => {
            nanami_runtime::println!(
                "[alter/linux] fatal signal={} pid={} reason={} pc={:#x} address={:#x} code={:#x}",
                signal, pid, fault.reason, fault.program_counter, address, fault.architecture_fault_code
            );
            return FaultAction::Terminate {
                pid,
                status: 128 + signal,
            };
        }
        _ => {}
    }
    runtime
        .managed_process_mut(pid)
        .unwrap()
        .signals_mut()
        .exit_signal = signal;
    FaultAction::Terminate {
        pid,
        status: 128 + signal,
    }
}

fn deliver_reply(runtime: &mut Runtime, pid: Word, registers: &mut HardwareContext) -> FaultAction {
    match crate::linux::signals_runtime::deliver(runtime, pid, registers, None) {
        crate::linux::signals_runtime::Delivery::Stopped => FaultAction::Park,
        crate::linux::signals_runtime::Delivery::Terminate(signal) => FaultAction::Terminate {
            pid,
            status: 128 + signal,
        },
        _ => FaultAction::Continue {
            hardware_context: *registers,
            hardware_context_count: registers.len(),
        },
    }
}
