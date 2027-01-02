//! Position-independent UtD receiver. No TLS, allocator or reference to the
//! supervisor. Each invocation starts on an empty stack in the task's VM.
#![no_std]
#![no_main]

#[cfg(target_feature = "sse")]
compile_error!("UtD receivers require the x86_64-unknown-none soft-float target");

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
#[path = "../../shared/src/personality/linux/fixed_abi.rs"]
mod fixed_abi;
// Admission and snapshot construction are compiled into the controller.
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
    pager = const process_slot_descriptor(3),
    cow_tag = const nanami_uapi::os::VM_RECEIVER_COW,
    cow_span = const nanami_uapi::os::VM_RECEIVER_SPAN,
    vm_fault = const nanami_uapi::os::VM_RECEIVER_FAULT,
    vm_page = const local::THREAD_OFFSET + core::mem::offset_of!(local::ThreadSnapshot, vm_page),
    hand_back = const nanami_uapi::os::FAULT_RECEIVER_HAND_BACK,
    state = const local::IMAGE_OFFSET,
    tid = const local::THREAD_OFFSET + core::mem::offset_of!(local::ThreadSnapshot, tid),
    tgid = const local::THREAD_OFFSET + core::mem::offset_of!(local::ThreadSnapshot, tgid),
    ids = const local::THREAD_OFFSET + core::mem::offset_of!(local::ThreadSnapshot, identities),
    private = const local::THREAD_OFFSET + core::mem::offset_of!(local::ThreadSnapshot, private_dispatch),
    getpid = const SYS_GETPID,
    gettid = const SYS_GETTID,
    sched_yield = const SYS_SCHED_YIELD,
    first_id = const SYS_GETUID,
    last_id = const SYS_GETPGRP - SYS_GETUID,
    buffer = const nanami_uapi::os::FAULT_RECEIVER_PRIVATE_IMAGE_BYTES,
    stack = const nanami_uapi::os::FAULT_RECEIVER_PRIVATE_WINDOW_BYTES,
    dispatch = sym dispatch,
);

// After the seven-word fault header, RDI, RSI, RDX, R10 and R8 occupy
// saved-register slots 4, 5, 3, 9 and 7 in the read-only IPC frame.
extern "C" fn dispatch(state: &local::Snapshot, number: Word, frame: *const Word) -> Word {
    let argument = |slot: usize| unsafe { frame.add(7 + slot).read_volatile() };
    state.dispatch(number, [argument(4), argument(5), argument(3), argument(9), argument(7)], Guest)
        .unwrap_or(local::UNKNOWN)
}

// The peer shares the guest page table. The controller and Alpha admitted a
// resident page before installation. execute checks each complete span and
// alignment before using it. The sole VM user is stopped for this fault.
struct Guest;
impl local::UserMemory for Guest {
    fn stamp(&mut self) -> Option<Word> {
        nanami_runtime::diagnostics::local_stamp().map(|stamp| stamp as Word)
    }

    fn load(&mut self, address: Word) -> Word {
        unsafe { (address as *const Word).read_volatile() }
    }

    fn load_u32(&mut self, address: Word) -> u32 {
        unsafe { (address as *const u32).read_volatile() }
    }

    // The complete range was checked before the first store. Keep the
    // receiver integer-only, including for unaligned guest destinations.
    fn zero(&mut self, address: Word, bytes: Word) {
        unsafe {
            core::arch::asm!("cld", "rep stosb",
                inout("rdi") address => _, inout("rcx") bytes => _, in("al") 0u8,
                options(nostack));
        }
    }

    // Small fixed records compile to integer moves, including unaligned
    // fields. Leave variable or large copies to REP MOVSB.
    fn store_array<const N: usize>(&mut self, address: Word, bytes: &[u8; N]) {
        unsafe { (address as *mut [u8; N]).write_unaligned(*bytes); }
    }

    fn store_bytes(&mut self, address: Word, bytes: &[u8]) {
        unsafe {
            core::arch::asm!("cld", "rep movsb",
                inout("rdi") address => _, inout("rsi") bytes.as_ptr() => _,
                inout("rcx") bytes.len() => _, options(nostack));
        }
    }

    fn store_byte(&mut self, address: Word, value: u8) {
        unsafe { (address as *mut u8).write_volatile(value); }
    }

    fn store(&mut self, address: Word, value: Word) {
        unsafe { (address as *mut Word).write_volatile(value); }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
}
