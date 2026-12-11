//! A native FIFO continuation actor with one code page and one IPC page.
//! No application image, runtime TLS, heap,
//! periodic wakeup, or pointer into the parent's data is inherited by the actor.
//! Its unbound wake port cannot interrupt an in-flight Work Call.
use nanami_runtime::{RequestError, Word};

pub const WAKE_SLOT: Word = 23;

#[cfg(target_os = "none")]
mod native {
    use super::*;
    use a9n_abi::capability_call::{ipc_port, notification_port};
    use nanami_runtime::*;

    #[cfg(target_arch = "x86_64")]
    core::arch::global_asm!(include_str!("continuation_worker/x86_64.S"),
        kernel_call = const a9n_abi::KernelCallType::CapabilityCall as isize,
        call = const ipc_port::OperationType::Call as Word,
        wait = const notification_port::OperationType::Wait as Word,
        os_port = const OS_PORT_SLOT2_DESCRIPTOR,
        service_port = const ipc::process_slot_descriptor(22),
        wake_port = const ipc::process_slot_descriptor(WAKE_SLOT),
        create = const OS_REQUEST_NOTIFICATION_PORT_CREATE,
        connect = const OS_REQUEST_SERVICE_CONNECT,
        exit = const OS_REQUEST_EXIT,
    );
    #[cfg(target_arch = "aarch64")]
    core::arch::global_asm!(include_str!("continuation_worker/aarch64.S"),
        kernel_call = const a9n_abi::KernelCallType::CapabilityCall as isize,
        call = const ipc_port::OperationType::Call as Word,
        wait = const notification_port::OperationType::Wait as Word,
        os_port_hi = const OS_PORT_SLOT2_DESCRIPTOR >> 48,
        service_port_hi = const ipc::process_slot_descriptor(22) >> 48,
        wake_port_hi = const ipc::process_slot_descriptor(WAKE_SLOT) >> 48,
        create = const OS_REQUEST_NOTIFICATION_PORT_CREATE,
        connect = const OS_REQUEST_SERVICE_CONNECT,
        exit = const OS_REQUEST_EXIT,
    );
    unsafe extern "C" {
        static nanami_continuation_start: u8;
        static nanami_continuation_config: u8;
        static nanami_continuation_end: u8;
    }

    pub fn spawn(name: &str, hello: Word, work: Word) -> Result<Word, RequestError> {
        if name.is_empty() || name.len() > 24 {
            return Err(RequestError::InvalidArgument);
        }
        let start = core::ptr::addr_of!(nanami_continuation_start) as usize;
        let size = core::ptr::addr_of!(nanami_continuation_end) as usize - start;
        let config = core::ptr::addr_of!(nanami_continuation_config) as usize - start;
        let mut parameters = [0u8; 40];
        parameters[..name.len()].copy_from_slice(name.as_bytes());
        parameters[24..32].copy_from_slice(&(hello as u64).to_le_bytes());
        parameters[32..40].copy_from_slice(&(work as u64).to_le_bytes());
        let code = unsafe { core::slice::from_raw_parts(start as *const u8, size) };
        super::super::native_actor::Image::new(code, config, &parameters)?.spawn(4)
    }
}

pub fn spawn(name: &str, hello: Word, work: Word) -> Result<Word, RequestError> {
    #[cfg(target_os = "none")]
    { native::spawn(name, hello, work) }
    #[cfg(not(target_os = "none"))]
    { let _ = (name, hello, work); Err(RequestError::Protocol) }
}
