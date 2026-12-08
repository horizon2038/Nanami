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
        // Serialize ELF64 rather than relying on a second build/package or the
        // currently installed Alter ELF matching runtime symbol addresses.
        const CODE: usize = 192;
        let mut image = [0u8; 1024];
        let sections = (CODE + size + 7) & !7;
        let strings = sections + 3 * 64;
        let symbols = (strings + 20 + 7) & !7;
        let total = symbols + 48;
        if total > image.len() || config + 40 > size {
            return Err(RequestError::Protocol);
        }
        let base: u64 = if cfg!(target_arch = "x86_64") { 0x0100_0000 } else { 0x1000 };
        let machine: u16 = if cfg!(target_arch = "x86_64") { 62 } else { 183 };
        image[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        image[16..18].copy_from_slice(&2u16.to_le_bytes());
        image[18..20].copy_from_slice(&machine.to_le_bytes());
        image[20..24].copy_from_slice(&1u32.to_le_bytes());
        image[24..32].copy_from_slice(&(base + CODE as u64).to_le_bytes());
        image[32..40].copy_from_slice(&64u64.to_le_bytes());
        image[40..48].copy_from_slice(&(sections as u64).to_le_bytes());
        image[52..54].copy_from_slice(&64u16.to_le_bytes());
        image[54..56].copy_from_slice(&56u16.to_le_bytes());
        image[56..58].copy_from_slice(&2u16.to_le_bytes());
        image[58..60].copy_from_slice(&64u16.to_le_bytes());
        image[60..62].copy_from_slice(&3u16.to_le_bytes());
        image[64..68].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
        image[68..72].copy_from_slice(&5u32.to_le_bytes()); // RX
        image[80..88].copy_from_slice(&base.to_le_bytes());
        image[96..104].copy_from_slice(&((CODE + size) as u64).to_le_bytes());
        image[104..112].copy_from_slice(&4096u64.to_le_bytes());
        image[112..120].copy_from_slice(&4096u64.to_le_bytes());
        // Alpha requires a distinct, writable IPC-buffer page and its symbol
        // even though this actor uses only the hardware message registers.
        image[120..124].copy_from_slice(&1u32.to_le_bytes());
        image[124..128].copy_from_slice(&6u32.to_le_bytes()); // RW, no file data
        image[136..144].copy_from_slice(&(base + 4096).to_le_bytes());
        image[160..168].copy_from_slice(&4096u64.to_le_bytes());
        image[168..176].copy_from_slice(&4096u64.to_le_bytes());
        let symtab = sections + 64;
        image[symtab + 4..symtab + 8].copy_from_slice(&2u32.to_le_bytes());
        image[symtab + 24..symtab + 32].copy_from_slice(&(symbols as u64).to_le_bytes());
        image[symtab + 32..symtab + 40].copy_from_slice(&48u64.to_le_bytes());
        image[symtab + 40..symtab + 44].copy_from_slice(&2u32.to_le_bytes());
        image[symtab + 44..symtab + 48].copy_from_slice(&1u32.to_le_bytes());
        image[symtab + 48..symtab + 56].copy_from_slice(&8u64.to_le_bytes());
        image[symtab + 56..symtab + 64].copy_from_slice(&24u64.to_le_bytes());
        let strtab = sections + 128;
        image[strtab + 4..strtab + 8].copy_from_slice(&3u32.to_le_bytes());
        image[strtab + 24..strtab + 32].copy_from_slice(&(strings as u64).to_le_bytes());
        image[strtab + 32..strtab + 40].copy_from_slice(&20u64.to_le_bytes());
        image[strings + 1..strings + 19].copy_from_slice(b"__ipc_buffer_start");
        image[symbols + 24..symbols + 28].copy_from_slice(&1u32.to_le_bytes());
        image[symbols + 28] = 0x11; // STB_GLOBAL / STT_OBJECT
        image[symbols + 30..symbols + 32].copy_from_slice(&0xfff1u16.to_le_bytes());
        image[symbols + 32..symbols + 40].copy_from_slice(&(base + 4096).to_le_bytes());
        image[symbols + 40..symbols + 48].copy_from_slice(&4096u64.to_le_bytes());
        unsafe {
            core::ptr::copy_nonoverlapping(start as *const u8, image[CODE..].as_mut_ptr(), size);
        }
        let config = CODE + config;
        image[config..config + name.len()].copy_from_slice(name.as_bytes());
        image[config + 24..config + 32].copy_from_slice(&(hello as u64).to_le_bytes());
        image[config + 32..config + 40].copy_from_slice(&(work as u64).to_le_bytes());
        request_process_spawn_memory(image.as_ptr() as Word, total, 4)
    }
}

pub fn spawn(name: &str, hello: Word, work: Word) -> Result<Word, RequestError> {
    #[cfg(target_os = "none")]
    { native::spawn(name, hello, work) }
    #[cfg(not(target_os = "none"))]
    { let _ = (name, hello, work); Err(RequestError::Protocol) }
}
