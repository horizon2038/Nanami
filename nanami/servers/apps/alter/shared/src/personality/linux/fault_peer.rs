//! Under the Desk local fault delivery. Only immutable register results are
//! delegated. The first other fault is still uncommitted when we switch back.
use crate::state::{FaultRoute as Route, ReplyAction, Runtime};
use nanami_runtime::{ipc::ServiceRequest, Word};

const HAND_BACK: Word = 0x555444;
const ENTRY: Word = 0x0000_7fff_fe80_0000;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod native {
    use super::*;
    use a9n_abi::capability_call::ipc_port::OperationType;
    use nanami_runtime::ipc::process_slot_descriptor;
    core::arch::global_asm!(include_str!("fault_peer_x86_64.S"),
        kernel_call = const a9n_abi::KernelCallType::CapabilityCall as isize,
        receive = const OperationType::Receive as Word,
        reply_receive = const OperationType::ReplyReceive as Word,
        call = const OperationType::Call as Word,
        port = const process_slot_descriptor(1),
        callback = const process_slot_descriptor(2),
        invalid_call = const crate::abi::A9N_FAULT_INVALID_KERNEL_CALL,
        hand_back = const HAND_BACK,
    );
    unsafe extern "C" {
        static nanami_fault_peer_start: u8;
        static nanami_fault_peer_end: u8;
    }

    pub fn code() -> &'static [u8] {
        let start = core::ptr::addr_of!(nanami_fault_peer_start);
        let end = core::ptr::addr_of!(nanami_fault_peer_end);
        // Both symbols delimit immutable, relocation-free text in one section.
        unsafe { core::slice::from_raw_parts(start, end as usize - start as usize) }
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn append(cursor: &mut &mut [u8], data: &[u8]) -> Option<()> {
    let (target, rest) = core::mem::take(cursor).split_at_mut_checked(data.len())?;
    target.copy_from_slice(data);
    *cursor = rest;
    Some(())
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn observe(runtime: &mut Runtime, pid: Word, number: Word, result: isize) -> Result<(), ()> {
    if crate::common::syscall_profile::ENABLED
        || cfg!(feature = "syscall-scope")
        || runtime.signals_pending
        || runtime.trace_ever_enabled
    {
        return Ok(());
    }
    let Some(task) = runtime.managed_process_mut(pid) else {
        return Ok(());
    };
    if task.tgid != pid
        || task.vm_group != pid
        || task.trace_enabled
        || task.diagnostics_enabled
        || task.exited
    {
        return Ok(());
    }
    let local = if matches!(number, super::SYS_GETPID | super::SYS_GETTID) {
        result == pid as isize
    } else {
        result >= 0 && super::identity::GETTERS.iter().any(|(nr, _)| *nr == number)
    };
    if !task.fault_route.observe(local) || runtime.vm_member_indices(pid).count() != 1 {
        return Ok(());
    }
    // The original fault is still waiting for our reply. Only future faults
    // will be routed through the peer. Never resume on an ambiguous failure.
    let mut page = [0u8; 512];
    let mut bytes = page.as_mut_slice();
    append(&mut bytes, native::code()).ok_or(())?;
    // Store only values already confirmed by the common POSIX path. A cold
    // query hands back to the controller instead of issuing RPCs at install.
    for (nr, value) in [(super::SYS_GETPID, pid), (super::SYS_GETTID, pid)]
        .into_iter()
        .chain(
            super::identity::GETTERS
                .into_iter()
                .filter_map(|(nr, field)| {
                    runtime
                        .identity_cache
                        .cached(runtime.posix_port, field)
                        .map(|value| (nr, value))
                }),
        )
        .chain([(0, 0)])
    {
        append(&mut bytes, &nr.to_ne_bytes()).ok_or(())?;
        append(&mut bytes, &value.to_ne_bytes()).ok_or(())?;
    }
    let used = 512 - bytes.len();
    let installed =
        nanami_runtime::request_process_fault_receiver(pid, Some((ENTRY, &page[..used])))
            .map_err(|_| ())?;
    runtime.managed_process_mut(pid).ok_or(())?.fault_route = if installed {
        Route::Local
    } else {
        Route::Disabled
    };
    Ok(())
}

pub fn suspend(runtime: &mut Runtime, pid: Word, pcb: Word) -> Result<(), ()> {
    if let Some(task) = runtime.managed_process_mut(pid) {
        if task.fault_route == Route::Local {
            nanami_runtime::request_process_fault_receiver(pid, None).map_err(|_| ())?;
            task.fault_route = Route::Central;
            return Ok(());
        }
    }
    a9n_abi::arch::process_control_block::suspend(pcb).map_err(|_| ())
}

pub fn request(runtime: &mut Runtime, request: ServiceRequest) -> Option<ReplyAction> {
    use nanami_uapi::os::FAULT_RECEIVER_BADGE;
    if request.code != HAND_BACK || request.identifier & FAULT_RECEIVER_BADGE == 0 {
        return None;
    }
    let pid = request.identifier ^ FAULT_RECEIVER_BADGE;
    let task = runtime.managed_process(pid)?;
    if task.fault_route != Route::Local || task.exited {
        return None;
    }
    let pcb = task.pcb;
    // A9N cancels the guest's unresolved fault and the peer's callback.
    // Only an unhandled invalid kernel call is rewound by suspend. Re-execute
    // it under the original resolver; memory faults already point at the IP.
    if suspend(runtime, pid, pcb).is_err()
        || a9n_abi::arch::process_control_block::resume(pcb).is_err()
    {
        super::signals_runtime::terminate(runtime, pid, 11);
    }
    if option_env!("NANAMI_UTD_DIAG") == Some("1") {
        nanami_runtime::println!("[alter.utd.peer] pid={} local={}", pid, request.arg0);
    }
    Some(ReplyAction::DropReply)
}
