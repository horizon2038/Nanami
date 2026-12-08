//! Opt-in native FIFO continuation experiment, not shipped in standard images.
//! This fixture reads its exact injected ELF and changes only its entry in an
//! owned read window to start isolated helper/observer processes. A production
//! loader needs an explicit versioned worker export, not runtime-address guesses.
#![no_std]
#![no_main]
#![feature(alloc_error_handler)]
use nanami_runtime::*;
use nanami_uapi::posix::*;

const NAME: &str = "continuation-probe";
const HELLO: Word = 1;
const WORK: Word = 2;
const PING: Word = 3;
const DONE: Word = 4;
const STEPS: Word = 48;
const BYTES: Word = 2 * 1024 * 1024;

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    nanami_runtime::println!("CONTINUATION-FAIL {}", info);
    let _ = request_exit();
    loop { core::hint::spin_loop(); }
}
#[alloc_error_handler]
fn allocation_error(_: core::alloc::Layout) -> ! { panic!("probe allocation"); }

fn rpc(port: Word, code: Word, args: [Word; 4], count: u8) -> Result<(Word, Word), RequestError> {
    let (status, first, second) = call_service_port(port, code, args[0], args[1], args[2], args[3], count)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    Ok((first, second))
}
fn init() {
    ipc::init_ipc_tls().unwrap();
    heap::init_heap(64 * 1024).unwrap();
}
extern "C" fn worker() -> ! {
    init();
    // This port is deliberately NOT bound to the PCB: an early wake remains
    // pending without interrupting an in-flight normal Call/reply exchange.
    request_notification_port_create(23, 1).unwrap();
    connect_service_by_name(NAME, 22).unwrap();
    let port = ipc::process_slot_descriptor(22);
    rpc(port, HELLO, [23, 0, 0, 0], 2).unwrap();
    loop {
        ipc::notification_wait(ipc::process_slot_descriptor(23)).unwrap();
        loop {
            let (more, stop) = rpc(port, WORK, [0; 4], 1).unwrap();
            if stop != 0 { let _ = request_exit(); loop { core::hint::spin_loop(); } }
            if more == 0 { break; }
        }
    }
}
extern "C" fn observer() -> ! {
    init();
    connect_service_by_name(NAME, 22).unwrap();
    let port = ipc::process_slot_descriptor(22);
    let mut calls = 0;
    let mut transitions = 0;
    let mut previous = 0;
    loop {
        let (step, done) = rpc(port, PING, [0; 4], 1).unwrap();
        calls += 1;
        if step != previous { transitions += 1; previous = step; }
        if done != 0 { break; }
        assert!(calls < 100000, "continuation made no progress");
    }
    rpc(port, DONE, [calls, transitions, 0, 0], 3).unwrap();
    let _ = request_exit();
    loop { core::hint::spin_loop(); }
}
macro_rules! entry {
    ($name:ident, $function:ident) => {
        #[cfg(target_arch = "x86_64")]
        #[unsafe(naked)]
        unsafe extern "C" fn $name() -> ! {
            core::arch::naked_asm!("xor rbp, rbp", "and rsp, -16", "call {}", "ud2", sym $function);
        }
        #[cfg(target_arch = "aarch64")]
        #[unsafe(naked)]
        unsafe extern "C" fn $name() -> ! {
            core::arch::naked_asm!("mov x29, xzr", "bl {}", "brk #0", sym $function);
        }
    };
}
entry!(worker_start, worker);
entry!(observer_start, observer);

fn probe() -> NanamiResult {
    init();
    register_service_by_name(NAME, 20).expect("register continuation endpoint");
    connect_service_by_name(nanami_uapi::registry::POSIX_SERVICE, 22).expect("connect POSIX");
    let posix = ipc::process_slot_descriptor(22);
    let (window, capacity) = rpc(posix, POSIX_REQUEST_CONTROL,
        [POSIX_CONTROL_ATTACH_SHARED_MEMORY, BYTES, 0, 0], 3)?;
    let path = b"/bin/continuation-probe";
    unsafe { core::ptr::copy_nonoverlapping(path.as_ptr(), (window + 512) as *mut u8, path.len()); }
    let (fd, _) = rpc(posix, POSIX_REQUEST_OPEN, [512, path.len(), 0, 0], 5)?;
    let (_, metadata) = rpc(posix, POSIX_REQUEST_FSTAT, [fd, 0, 0, 0], 3)?;
    let size = metadata & POSIX_STAT_SIZE_MASK;
    assert!(size >= 64 && size <= capacity);
    let (read, _) = rpc(posix, POSIX_REQUEST_PREAD, [fd, 0, size, 0], 5)?;
    assert_eq!(read, size);
    unsafe {
        let header = core::slice::from_raw_parts(window as *const u8, 64);
        assert_eq!(&header[..6], b"\x7fELF\x02\x01");
        core::ptr::write_unaligned((window + 24) as *mut u64, worker_start as *const () as u64);
    }
    let worker_pid = request_process_spawn_memory(window, size, 4)?;
    unsafe { core::ptr::write_unaligned((window + 24) as *mut u64, observer_start as *const () as u64); }
    let observer_pid = request_process_spawn_memory(window, size, 4)?;
    rpc(posix, POSIX_REQUEST_CLOSE, [fd, 0, 0, 0], 2)?;
    let input = request_memory_create(BYTES)?;
    let port = ipc::process_slot_descriptor(20);
    let mut response = None;
    let mut ready = false;
    let mut started = false;
    let mut finished = false;
    let mut step = 0;
    let mut in_work_pings = 0;
    let mut calls = 0;
    let mut transitions = 0;
    loop {
        let event = if let Some((first, second)) = response.take() {
            ipc::service_reply_receive_event(port, OS_RESPONSE_OK, first, second)?
        } else { ipc::service_receive_event(port)? };
        let ipc::ServiceEvent::Request(request) = event else { continue; };
        assert!(request.identifier == worker_pid || request.identifier == observer_pid);
        match (request.identifier == worker_pid, request.code) {
            (true, HELLO) => {
                assert!(!ready);
                request_notification_port_copy(worker_pid, request.arg0, 35, 1)?;
                ready = true;
                response = Some((0, 0));
            }
            (false, PING) => {
                if !started && ready {
                    started = true;
                    ipc::notification_notify(ipc::process_slot_descriptor(35))?;
                }
                if step != 0 && step < STEPS { in_work_pings += 1; }
                response = Some((step, Word::from(step == STEPS)));
            }
            (true, WORK) => {
                if finished {
                    ipc::service_reply(port, OS_RESPONSE_OK, 0, 1)?;
                    break;
                }
                assert!(started && step < STEPS);
                let source = request_memory_create_source(BYTES, input, BYTES)?;
                request_mapping_release(source, BYTES)?;
                step += 1;
                response = Some((Word::from(step < STEPS), 0));
            }
            (false, DONE) => {
                assert_eq!(step, STEPS);
                calls = request.arg0;
                transitions = request.arg1;
                assert!(in_work_pings > 1 && transitions > 1);
                finished = true;
                // Wake is lossless even if the worker has not yet left the
                // final Work Call. Its dedicated wake port is not PCB-bound.
                ipc::notification_notify(ipc::process_slot_descriptor(35))?;
                response = Some((0, 0));
            }
            _ => panic!("unexpected continuation request"),
        }
    }
    request_mapping_release(input, BYTES)?;
    for pid in [worker_pid, observer_pid] {
        let _ = request_process_kill(pid, 15);
        request_process_reap(pid)?;
    }
    nanami_runtime::println!("CONTINUATION-PASS steps={} useful-bytes={} pings={} transitions={} in-work-pings={} kernel-poll=false",
        step, step * BYTES, calls, transitions, in_work_pings);
    Ok(())
}
fn main() -> NanamiResult {
    let result = probe();
    if let Err(error) = &result { nanami_runtime::println!("CONTINUATION-FAIL {:?}", error); }
    result
}
nanami_runtime::nanami_entry!(main);
