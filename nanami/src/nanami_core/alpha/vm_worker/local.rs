//! The leaf path uses only its own grant and never locks the process manager.
//! Its bounded frame slots and initialization aliases are private to this core.
use super::*;
use nun::MessageInfo;

fn slot(index: usize) -> Word {
    make_root_slot_descriptor(ROOT_BITS, index)
}

struct Local;
impl window::Leaves for Local {
    type Error = CapabilityError;

    fn zero(&mut self, index: usize) {
        // The previous UNMAP and shootdown have completed, or this is a
        // fresh pool slot. This alias is in the worker's address space.
        unsafe {
            ptr::write_bytes((SCRATCH + index * PAGE_SIZE) as *mut u8, 0, PAGE_SIZE);
        }
    }

    fn map(&mut self, index: usize, va: usize, rights: usize) -> Result<(), CapabilityError> {
        let attr = Attribute::from_bits(rights).ok_or(CapabilityError::InvalidArgument)?;
        arch::address_space::map(slot(TARGET), slot(POOL + index), va, attr)
    }

    fn unmap(&mut self, index: usize, va: usize) -> Result<(), CapabilityError> {
        arch::address_space::unmap(slot(TARGET), slot(POOL + index), va)
    }
}

pub(super) extern "C" fn entry() -> ! {
    let controls = unsafe { &*(STATE as *const ControlPage) };
    controls.clock.secondary();
    let shared = &controls.shared;
    let apic = if option_env!("NANAMI_VM_WORKER_TRACE") == Some("1") {
        core::arch::x86_64::__cpuid(1).ebx as usize >> 24
    } else {
        0
    };
    let mut reply = false;
    loop {
        let mut info = MessageInfo::normal(true, if reply { 3 } else { 0 }, 0);
        let mut caller = 0;
        let result = if reply {
            arch::ipc_port::reply_receive(slot(PORT), &mut info, &mut caller)
        } else {
            arch::ipc_port::receive(slot(PORT), &mut info, &mut caller)
        };
        reply = false;
        if result.is_err() || !info.is_normal() {
            continue;
        }
        let buf = arch::ipc_buffer::get_ipc_buffer();
        use nanami_uapi::os::{FAULT_RECEIVER_BADGE, VM_PAGE_NEW, VM_RECEIVER_FAULT};
        let code = buf.get_message(4);
        let words = info.message_length();
        if caller & FAULT_RECEIVER_BADGE == 0 && info.transfer_count() == 0
            && nanami_uapi::os::vm_supervisor_request(code, words as u8)
        {
            let request = OsRequestEvent {
                identifier: caller, code,
                arg0: buf.get_message(5),
                arg1: if words >= 3 { buf.get_message(6) } else { 0 },
                arg2: if words >= 4 { buf.get_message(7) } else { 0 },
                arg3: if words >= 5 { buf.get_message(8) } else { 0 },
            };
            let (status, a, b) = supervisor::dispatch(shared.cpu, request);
            let buf = arch::ipc_buffer::get_ipc_buffer();
            buf.configure_message(4, status);
            buf.configure_message(5, a);
            buf.configure_message(6, b);
            reply = true;
            continue;
        }
        let result = if caller & FAULT_RECEIVER_BADGE != 0 {
            let va = buf.get_message(5);
            if info.message_length() != 2
                || info.transfer_count() != 0
                || buf.get_message(4) != VM_RECEIVER_FAULT
            {
                Err(CapabilityError::PermissionDenied)
            } else if va & nanami_uapi::os::VM_RECEIVER_COW != 0 {
                supervisor::receiver_cow(shared.cpu, caller, va)
            } else {
                shared
                    .try_with(|w| {
                        w.apic = apic;
                        w.apply(
                            &mut Local,
                            caller,
                            caller ^ FAULT_RECEIVER_BADGE,
                            va,
                            VM_PAGE_NEW,
                            3,
                        )
                    })
                    .unwrap_or(Ok(false))
            }
        } else if info.message_length() == 5
            && info.transfer_count() == 0
            && buf.get_message(4) == OS_REQUEST_VM_WORKER_PAGE
        {
            let (pid, va, op, rights) = (
                buf.get_message(5),
                buf.get_message(6),
                buf.get_message(7),
                buf.get_message(8),
            );
            shared
                .try_with(|w| {
                    w.apic = apic;
                    w.apply(&mut Local, caller, pid, va, op, rights)
                })
                .unwrap_or(Ok(false))
        } else {
            Err(CapabilityError::InvalidArgument)
        };
        let buf = arch::ipc_buffer::get_ipc_buffer();
        buf.configure_message(
            4,
            if result.is_ok() {
                OS_RESPONSE_OK
            } else {
                OS_RESPONSE_FATAL
            },
        );
        buf.configure_message(5, Word::from(result.unwrap_or(false)));
        buf.configure_message(6, 0);
        reply = true;
    }
}
