//! Position-independent UtD receiver. No TLS, allocator or reference to the
//! supervisor. Each invocation starts on an empty stack in the task's VM.
#![no_std]
#![no_main]

use a9n_abi::capability_call::ipc_port::OperationType;
use nanami_runtime::{ipc::process_slot_descriptor, Word};

#[allow(dead_code)]
#[path = "../../shared/src/personality/linux/arch/x86_64.rs"]
mod numbers;
use numbers::*;
#[path = "../../shared/src/personality/linux/priority_bound.rs"]
mod bounds;
use bounds::priority_bound;
#[allow(dead_code)]
#[path = "../../shared/src/personality/linux/local_calls.rs"]
mod local;

core::arch::global_asm!(
    include_str!("../../shared/src/personality/linux/fault_peer_x86_64.S"),
    kernel_call = const a9n_abi::KernelCallType::CapabilityCall as isize,
    receive = const OperationType::Receive as Word,
    reply_receive = const OperationType::ReplyReceive as Word,
    call = const OperationType::Call as Word,
    port = const process_slot_descriptor(1),
    callback = const process_slot_descriptor(2),
    hand_back = const nanami_uapi::os::FAULT_RECEIVER_HAND_BACK,
    state = const local::IMAGE_OFFSET,
    buffer = const nanami_uapi::os::FAULT_RECEIVER_IMAGE_BYTES,
    stack = const nanami_uapi::os::FAULT_RECEIVER_WINDOW_BYTES,
    dispatch = sym dispatch,
);

// A9N invalid-call payload words 0..7 are the header. RDX, RDI and RSI
// occupy saved-register slots 3, 4 and 5 in the read-only IPC frame.
extern "C" fn dispatch(state: &local::Snapshot, number: Word, frame: *const Word) -> Word {
    let argument = |slot: usize| unsafe { frame.add(7 + slot).read_volatile() };
    state.execute(number, [argument(4), argument(5), argument(3)], |address| {
        // execute has checked the entire aligned record against the page
        // admitted by the controller. The sole VM user is stopped at fault.
        unsafe { (address as *const Word).read_volatile() }
    }).unwrap_or(local::UNKNOWN)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
