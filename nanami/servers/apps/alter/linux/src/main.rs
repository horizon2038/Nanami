#![no_std]
#![no_main]
#![feature(alloc_error_handler)]

extern crate alloc;

#[cfg(all(target_arch = "x86_64", feature = "embedded-receiver"))]
const UTD_IMAGE: &[u8] = include_bytes!(env!("NANAMI_UTD_IMAGE"));
#[cfg(all(target_arch = "x86_64", not(feature = "embedded-receiver")))]
const UTD_IMAGE: &[u8] = &[];
mod context_api;
mod notifications;

use nanami_runtime::ipc::{ServiceEvent, ServiceRequest};
use nanami_runtime::{RequestError, Word};

#[path = "../../shared/src/common.rs"]
pub mod common;
#[path = "../../shared/src/personality.rs"]
pub mod personality;

pub use crate::common::{abi, arch, elf, fault, launch, loader, process, state};
pub use crate::personality::linux;

use abi::*;
use fault::*;
use loader::*;
use state::*;

const ALTER_LINUX_HEAP_BYTES: Word = 4 * 1024 * 1024;
const SERVICE_NAME: &str = "alter-linux";

fn launch_personality_from_flags(_flags: Word) -> state::OsPersonality {
    state::OsPersonality::Linux
}

#[panic_handler]
fn panic(_info: &::core::panic::PanicInfo) -> ! {
    nanami_runtime::print!("[alter] panic\n");
    let _ = nanami_runtime::request_exit();
    loop {}
}

#[alloc_error_handler]
fn alloc_error(layout: ::core::alloc::Layout) -> ! {
    let (used, remaining, total) = nanami_runtime::heap::heap_stats();
    nanami_runtime::println!(
        "[alter] allocation failed size={:#x} align={:#x} heap-used={:#x} heap-rem={:#x} heap-total={:#x}",
        layout.size(),
        layout.align(),
        used,
        remaining,
        total
    );
    let _ = nanami_runtime::request_exit();
    loop {
        ::core::hint::spin_loop();
    }
}

fn nanami_main() -> nanami_runtime::NanamiResult {
    nanami_runtime::print!("[alter] bootstrap\n");
    nanami_runtime::ipc::init_ipc_tls()
        .map_err(|e| log_error("[alter] ipc tls init failed: ", e))?;
    let _ = nanami_runtime::heap::init_heap(ALTER_LINUX_HEAP_BYTES)
        .map_err(|e| log_error("[alter] heap init failed: ", e))?;
    let notification =
        nanami_runtime::ipc::process_slot_descriptor(nanami_runtime::PROCESS_SLOT_NOTIFICATION);
    nanami_runtime::ipc::bind_current_thread_notification(notification)
        .map_err(|e| log_error("[alter] bind notification failed: ", e))?;

    let (posix_port, posix_provider) = connect_posix_service();
    let timer_port = connect_timer_service();
    let (posix_shm, posix_shm_size) =
        nanami_client::posix::posix_attach_shared_memory(posix_port, ALTER_DEFAULT_SHM_BYTES)
            .map_err(|e| log_error("[alter] posix shm attach failed: ", e))?;
    use nanami_client::posix::FileIoQueue;
    let queued_io_bytes = usize::from(FileIoQueue::configured() == FileIoQueue::Transfers)
        * nanami_client::posix::POSIX_FILE_IO_CAPACITY;
    let (posix_direct_shm, posix_direct_shm_size) =
        nanami_client::posix::posix_attach_direct_io(posix_port, ALTER_LINUX_FILE_IO_BYTES + queued_io_bytes)
            .unwrap_or((0, 0));

    let service_pid = nanami_client::registry::register_service_with_pid(SERVICE_NAME)
        .map_err(|e| log_error("[alter] service register failed: ", e))?;
    nanami_runtime::print!("[alter] service registered: alter-linux\n");
    nanami_runtime::println!("[alter] file-window-bytes={} io-quantum={}",
        posix_direct_shm_size, ALTER_DEFAULT_SHM_BYTES);

    #[cfg(target_arch = "x86_64")]
    nanami_runtime::bind_vm_worker(SLOT_VM_WORKER)?;
    let service_port = nanami_runtime::ipc::process_slot_descriptor(SLOT_SERVICE_PORT);
    let mut runtime = Runtime::new(
        posix_port,
        posix_shm,
        posix_shm_size,
        posix_direct_shm,
        posix_direct_shm_size,
        0,
        0,
        0,
    );
    runtime.timer_port = timer_port;
    #[cfg(target_arch = "x86_64")]
    linux::deferred_mmap::set_read_actor_owner(&mut runtime, service_pid, service_port);
    #[cfg(not(target_arch = "x86_64"))]
    let _ = service_pid;
    linux::queued_io::connect(&mut runtime, posix_provider);
    let (scratch, scratch_bytes) = nanami_runtime::request_heap(ALTER_DEFAULT_SHM_BYTES)?;
    runtime.internal_shm = scratch;
    runtime.internal_shm_size = scratch_bytes;
    runtime.client_shm = scratch;
    runtime.client_shm_size = scratch_bytes;
    let mut notifications = notifications::Notifications::default();
    let mut pending = ReplyAction::DropReply;
    #[cfg(feature = "syscall-scope")]
    let mut previous_event = common::scope_events::Endpoint::EMPTY;

    loop {
        runtime.finish_task_changes();
        notifications.before_receive(notification, || linux::elapsed_alarm_hint(&mut runtime));
        #[cfg(feature = "syscall-scope")]
        let receive_scope = common::scope_events::sample(&mut runtime);
        #[cfg(feature = "syscall-scope")]
        let receive_kind = match &pending {
            ReplyAction::Reply(..) => common::scope_events::GapKind::ServiceReply,
            ReplyAction::FaultContinue { .. } => common::scope_events::GapKind::FaultContinue,
            ReplyAction::DropReply => common::scope_events::GapKind::NoReply,
        };
        #[cfg(feature = "syscall-scope")]
        common::scope_events::receive_marker(receive_scope.is_some(), true);
        let event = match pending {
            ReplyAction::Reply(status, detail0, detail1) => {
                nanami_runtime::ipc::service_reply_receive_event(
                    service_port,
                    status,
                    detail0,
                    detail1,
                )
            }
            ReplyAction::FaultContinue {
                hardware_context,
                hardware_context_count,
            } => nanami_runtime::ipc::service_fault_continue_receive_event(
                service_port,
                &hardware_context[..hardware_context_count],
            ),
            ReplyAction::DropReply => nanami_runtime::ipc::service_receive_event(service_port),
        };
        #[cfg(feature = "syscall-scope")]
        common::scope_events::receive_marker(receive_scope.is_some(), false);

        let event = match event {
            Ok(event) => event,
            Err(e) => return Err(log_error("[alter] ipc receive failed: ", e)),
        };
        #[cfg(feature = "syscall-scope")]
        {
            let next_event = common::scope_events::endpoint(&event);
            common::scope_events::record_gap(&mut runtime, receive_scope, receive_kind,
                previous_event, next_event);
            previous_event = next_event;
        }
        #[cfg(feature = "syscall-scope")]
        let event_scope = common::scope_events::sample(&mut runtime);
        #[cfg(feature = "syscall-scope")]
        let event_kind = match &event {
            ServiceEvent::Request(request) if request.code == linux::deferred_mmap::WORK =>
                common::scope_events::EventKind::Continuation,
            ServiceEvent::Request(_) => common::scope_events::EventKind::ServiceRequest,
            ServiceEvent::Notification { .. } => common::scope_events::EventKind::Notification,
            ServiceEvent::Fault { reason, .. } if *reason == A9N_FAULT_INVALID_KERNEL_CALL =>
                common::scope_events::EventKind::SyscallFault,
            ServiceEvent::Fault { reason: 1 | 2, .. } => common::scope_events::EventKind::MemoryFault,
            ServiceEvent::Fault { .. } => common::scope_events::EventKind::OtherFault,
        };

        // Count every event, including notifications, handbacks and page faults.
        // A guest access must expire the reservation before it can acquire RAM.
        #[cfg(target_arch = "x86_64")]
        runtime.reservation.begin_event();
        runtime.current_fault_pid = 0;
        let mut fault_pid = 0;
        pending = match event {
            ServiceEvent::Request(request) => {
                let reply = handle_request(&mut runtime, request);
                // Fork/exec scratch must never overwrite another client's
                // pending launch payload while it is being assembled.
                runtime.client_shm = runtime.internal_shm;
                runtime.client_shm_size = runtime.internal_shm_size;
                reply
            }
            ServiceEvent::Notification { identifier, .. } => {
                notifications.delivered();
                if identifier & nanami_client::timer::TIMER_NOTIFICATION_IDENTIFIER_BIT != 0 {
                    linux::handle_timer_notification(&mut runtime, identifier);
                }
                if identifier & nanami_client::terminal::TERMINAL_NOTIFICATION_INPUT != 0 {
                    linux::handle_terminal_input(&mut runtime);
                }
                if identifier & nanami_client::net::NET_NOTIFICATION_RX != 0 {
                    linux::wake_network_waiters(&mut runtime);
                }
                if identifier & nanami_client::input::INPUT_NOTIFICATION_IDENTIFIER != 0 {
                    linux::wake_device_readers(&mut runtime);
                }
                linux::handle_readiness_notification(&mut runtime, identifier);
                ReplyAction::DropReply
            }
            ServiceEvent::Fault {
                identifier,
                reason,
                program_counter,
                fault_address,
                architecture_fault_code,
                hardware_context,
                hardware_context_count,
                ..
            } => {
                fault_pid = identifier;
                if fault_pid == 0 {
                    // Legacy unbadged faults may resolve to the sole managed
                    // process. Exclude its PID, not the zero wire identifier.
                    fault_pid = runtime
                        .process_for_fault_identifier(identifier)
                        .map_or(0, |process| process.pid);
                }
                runtime.current_fault_pid = fault_pid;
                runtime.trapped_faults = runtime.trapped_faults.saturating_add(1);
                match fault::handle_fault(
                    &mut runtime,
                    FaultEvent {
                        identifier,
                        reason,
                        program_counter,
                        kernel_call_number: fault_address,
                        architecture_fault_code,
                        hardware_context,
                        hardware_context_count,
                    },
                ) {
                    FaultAction::Continue {
                        hardware_context,
                        hardware_context_count,
                    } => ReplyAction::FaultContinue {
                        hardware_context,
                        hardware_context_count,
                    },
                    FaultAction::Park => {
                        runtime.pause_guest(fault_pid);
                        ReplyAction::DropReply
                    }
                    FaultAction::Terminate { pid, status } => {
                        let task = runtime.managed_process(pid);
                        let signal = task.and_then(|task| task.signals())
                            .map_or(0, |state| state.exit_signal);
                        if let Some(task) = task {
                            linux::diagnostics::fault_exit(
                                task, status, signal, reason, program_counter,
                                fault_address, architecture_fault_code,
                            );
                        }
                        if signal != 0 {
                            linux::GroupExit::Signal(signal).exit_peers(&mut runtime, pid);
                        }
                        runtime.mark_process_exited(pid, status);
                        // Zombies retain exit status, not open pipe writers.
                        linux::close_process_files(&mut runtime, pid);
                        notify_terminal_process_exit(&mut runtime, pid, status);
                        let _ = nanami_runtime::request_process_kill(pid, status);
                        let (code, detail) = if signal == 0 {
                            (1, status)
                        } else {
                            (2, signal)
                        };
                        // Parent 0 includes both externally supervised roots
                        // and adopted orphans. Notify every final group exit;
                        // only explicitly adopted orphans are auto-reaped.
                        linux::signals_runtime::notify_child(&mut runtime, pid, code, detail);
                        ReplyAction::DropReply
                    }
                }
            }
        };
        // A completion, readiness wakeup or signal frame can write guest
        // memory after dispatch, without a separate page-fault event.
        #[cfg(target_arch = "x86_64")]
        if runtime.reservation.cheap() && (runtime.readiness_changes != 0
            || runtime.signals_pending || runtime.queued_file_io.has_work()
            || runtime.deferred_mmap.has_work())
        {
            runtime.reservation.interrupt();
        }
        linux::queued_io::drive(&mut runtime);
        #[cfg(feature = "syscall-scope")]
        common::scope_events::record(&mut runtime, event_scope, event_kind);
        let post_before = common::syscall_profile::stamp();
        #[cfg(feature = "syscall-scope")]
        let post_scope = common::scope_events::sample(&mut runtime);
        linux::handle_readiness_changes(&mut runtime);
        linux::signals_runtime::pump(&mut runtime, fault_pid);
        linux::deferred_mmap::advance_health(&mut runtime);
        // Cancellation/exit after the first drain can drop the last parked
        // UNIX description. Publish its peer HUP before blocking in receive.
        for _ in 0..=runtime.managed.len() {
            if runtime.readiness_changes & state::readiness::READY_UNIX_COLLECT == 0 {
                break;
            }
            linux::handle_readiness_changes(&mut runtime);
            linux::signals_runtime::pump(&mut runtime, fault_pid);
        }
        common::syscall_profile::record_other(
            fault_pid, common::syscall_profile::Other::PostDispatch, post_before,
        );
        #[cfg(feature = "syscall-scope")]
        common::scope_events::record(&mut runtime, post_scope,
            common::scope_events::EventKind::PostDispatch);
    }
}

pub fn cleanup_process_tree(runtime: &mut Runtime, root_pid: Word, signal: Word) -> usize {
    let mut cleaned = 0usize;
    while let Some(process) = runtime.deepest_process_in_tree(root_pid) {
        let _ = nanami_runtime::request_process_kill(process.pid, signal);
        match nanami_runtime::request_process_reap(process.pid) {
            Ok(()) => {
                cleaned += 1;
            }
            Err(e) => {
                log_request_error("[alter] process cleanup reap failed: ", e);
            }
        }
        linux::close_process_files(runtime, process.pid);
        runtime.remove_process(process.pid);
    }
    cleaned
}

pub fn cleanup_exited_processes(runtime: &mut Runtime) -> usize {
    let mut cleaned = 0usize;
    while let Some(process) = runtime.exited_process() {
        match nanami_runtime::request_process_reap(process.pid) {
            Ok(()) => {
                cleaned += 1;
            }
            Err(e) => {
                log_request_error("[alter] exited cleanup reap failed: ", e);
            }
        }
        linux::close_process_files(runtime, process.pid);
        runtime.remove_process(process.pid);
    }
    cleaned
}

fn notify_terminal_process_exit(runtime: &mut Runtime, pid: Word, status: Word) {
    if runtime.terminal_port == 0 || runtime.terminal_shm == 0 {
        return;
    }
    let Some(terminal_id) = runtime.terminal_exit_target(pid) else {
        return;
    };

    let mut message = [0u8; 40];
    let mut pos = 0usize;
    pos = append_bytes(&mut message, pos, b"\x1b]9001;");
    pos = append_decimal(&mut message, pos, pid);
    pos = append_bytes(&mut message, pos, b";");
    pos = append_decimal(&mut message, pos, status);
    pos = append_bytes(&mut message, pos, b"\x07");
    unsafe {
        ::core::ptr::copy_nonoverlapping(message.as_ptr(), runtime.terminal_shm as *mut u8, pos);
    }
    let _ = nanami_client::terminal::terminal_write_output(
        runtime.terminal_port,
        terminal_id,
        0,
        pos as Word,
    );
}

fn append_bytes(out: &mut [u8], mut pos: usize, bytes: &[u8]) -> usize {
    let mut i = 0usize;
    while i < bytes.len() && pos < out.len() {
        out[pos] = bytes[i];
        pos += 1;
        i += 1;
    }
    pos
}

fn append_decimal(out: &mut [u8], pos: usize, value: Word) -> usize {
    if value == 0 {
        return append_bytes(out, pos, b"0");
    }
    let mut digits = [0u8; 20];
    let mut count = 0usize;
    let mut n = value;
    while n != 0 && count < digits.len() {
        digits[count] = b'0' + (n % 10) as u8;
        n /= 10;
        count += 1;
    }
    let mut out_pos = pos;
    while count != 0 {
        count -= 1;
        out_pos = append_bytes(out, out_pos, &digits[count..count + 1]);
    }
    out_pos
}

fn connect_posix_service() -> (Word, Word) {
    let mut tries = 0usize;
    loop {
        let registration = if linux::queued_io::enabled() {
            nanami_client::registry::connect_service_with_pid(
                nanami_client::registry::POSIX_SERVICE, SLOT_POSIX_SERVICE,
            )
        } else {
            nanami_client::registry::connect_posix_service(SLOT_POSIX_SERVICE).map(|()| 0)
        };
        match registration {
            Ok(provider) => return (nanami_runtime::ipc::process_slot_descriptor(SLOT_POSIX_SERVICE), provider),
            Err(e) => {
                if tries == 0 {
                    log_request_error("[alter] waiting posix-service: ", e);
                }
                tries += 1;
                nanami_runtime::yield_now();
            }
        }
    }
}

fn connect_timer_service() -> Word {
    // A domain may deliberately omit a timer provider. A high-priority retry
    // loop here can starve the lower-priority process that is still booting.
    match nanami_client::registry::connect_timer_service(SLOT_TIMER_SERVICE) {
        Ok(()) => nanami_runtime::ipc::process_slot_descriptor(SLOT_TIMER_SERVICE),
        Err(error) => {
            log_request_error("[alter] timer unavailable; clock calls will retry: ", error);
            0
        }
    }
}

fn handle_request(runtime: &mut Runtime, request: ServiceRequest) -> ReplyAction {
    if let Some(action) = linux::fault_peer::request(runtime, request) {
        return action;
    }
    let work_before = common::syscall_profile::stamp();
    if let Some(reply) = linux::deferred_mmap::request(runtime, request) {
        common::syscall_profile::record_other(
            request.identifier, common::syscall_profile::Other::Continuation, work_before,
        );
        return reply;
    }
    if let Some((address, bytes)) = runtime.client_memory(request.identifier) {
        runtime.client_shm = address;
        runtime.client_shm_size = bytes;
    }
    use nanami_client::uapi::alter::*;
    match request.code {
        ALTER_REQUEST_PREPARE_CONTEXT
        | ALTER_REQUEST_START_CONTEXT
        | ALTER_REQUEST_DELETE_CONTEXT
        | ALTER_REQUEST_SIGNAL_CONTEXT => context_api::handle(runtime, request),
        venus::REQUEST => match linux::virtgpu::native::control(
            runtime, request.identifier, request.arg0, request.arg1, request.arg2, request.arg3,
        ) {
            Ok((a, b)) => ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, a, b),
            Err(errno) => ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, errno as Word, 0),
        },
        ALTER_REQUEST_CONTROL => handle_control(runtime, request),
        ALTER_REQUEST_LOAD_ELF => handle_load_elf(runtime, request),
        ALTER_REQUEST_SPAWN_INITRAMFS => handle_spawn_initramfs(runtime, request),
        ALTER_REQUEST_SPAWN_LINUX => launch::handle_spawn_linux(runtime, request),
        ALTER_REQUEST_STATUS => handle_status(runtime, request),
        ALTER_REQUEST_KILL => handle_kill(runtime, request),
        ALTER_REQUEST_KILL_TERMINAL => handle_kill_terminal(runtime, request),
        _ => ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
    }
}

fn handle_status(runtime: &mut Runtime, request: ServiceRequest) -> ReplyAction {
    if request.arg0 == 0 {
        return ReplyAction::Reply(
            nanami_runtime::OS_RESPONSE_OK,
            runtime.trapped_faults,
            runtime.loaded_entry,
        );
    }
    let Some(process) = runtime.managed_process(request.arg0) else {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, 1, 1);
    };
    if process.rootfs.leader != 0 && process.owner_pid != request.identifier {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED, 0, 0);
    }
    // Also observe native faults/external termination. Ordinary Alter status
    // queries retain their existing local-only path.
    if process.rootfs.leader != 0 && !process.exited {
        match nanami_runtime::request_process_status(process.pid) {
            Ok((true, status)) => {
                linux::diagnostics::native_exit(process, status);
                let pid = process.pid;
                runtime.mark_process_exited(pid, status);
                linux::close_process_files(runtime, pid);
                return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, 1, status);
            }
            Ok((false, _)) => {}
            Err(error) => return ReplyAction::Reply(map_request_error_to_status(error), 0, 0),
        }
    }
    ReplyAction::Reply(
        nanami_runtime::OS_RESPONSE_OK,
        if process.exited { 1 } else { 0 },
        process.exit_status,
    )
}

fn handle_kill(runtime: &mut Runtime, request: ServiceRequest) -> ReplyAction {
    let pid = request.arg0;
    if pid == 0 || runtime.managed_process(pid).is_none() {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    if runtime
        .managed_process(pid)
        .is_some_and(|process| process.owner_pid != request.identifier)
    {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED, 0, 0);
    }
    let signal = if request.arg1 == 0 { 1 } else { request.arg1 };
    let cleaned = cleanup_process_tree(runtime, pid, signal);
    if cleaned != 0 {
        ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, cleaned as Word, 0)
    } else {
        ReplyAction::Reply(nanami_runtime::OS_RESPONSE_FATAL, 0, 0)
    }
}

fn handle_kill_terminal(runtime: &mut Runtime, request: ServiceRequest) -> ReplyAction {
    let terminal_id = request.arg0;
    if terminal_id == 0 {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    let signal = if request.arg1 == 0 { 1 } else { request.arg1 };
    let mut cleaned = 0usize;
    while let Some(process) = runtime.root_process_for_terminal(terminal_id) {
        cleaned += cleanup_process_tree(runtime, process.pid, signal);
    }
    ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, cleaned as Word, 0)
}

fn handle_control(runtime: &mut Runtime, request: ServiceRequest) -> ReplyAction {
    match request.arg0 {
        ALTER_CONTROL_ATTACH_SHARED_MEMORY => {
            let size = if request.arg1 == 0 {
                ALTER_DEFAULT_SHM_BYTES
            } else {
                request.arg1
            };
            if let Some(client) = runtime.attached_client(request.identifier) {
                if size > client.bytes {
                    return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
                }
                return ReplyAction::Reply(
                    nanami_runtime::OS_RESPONSE_OK,
                    client.peer,
                    client.bytes,
                );
            }
            if !runtime.has_client_slot() {
                return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
            }
            match nanami_runtime::request_shared_memory(request.identifier, size) {
                Ok((local, peer)) => {
                    if !runtime.remember_client(request.identifier, local, peer, size) {
                        return ReplyAction::Reply(
                            nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
                            0,
                            0,
                        );
                    }
                    runtime.client_shm = local;
                    runtime.client_shm_size = size;
                    ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, peer, size)
                }
                Err(e) => ReplyAction::Reply(map_request_error_to_status(e), 0, 0),
            }
        }
        _ => ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
    }
}

fn handle_spawn_initramfs(runtime: &mut Runtime, request: ServiceRequest) -> ReplyAction {
    if runtime.client_shm == 0 || request.arg1 == 0 || request.arg1 > 24 {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    if request
        .arg0
        .checked_add(request.arg1)
        .filter(|end| *end <= runtime.client_shm_size)
        .is_none()
    {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }

    let name = unsafe {
        ::core::slice::from_raw_parts(
            (runtime.client_shm + request.arg0) as *const u8,
            request.arg1 as usize,
        )
    };
    let Ok(image_name) = ::core::str::from_utf8(name) else {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let Some(pcb_slot) = runtime.next_pcb_slot() else {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    };

    match nanami_runtime::request_process_spawn_fault_handler(image_name, pcb_slot) {
        Ok(pid) => {
            let pcb = nanami_runtime::ipc::process_slot_descriptor(pcb_slot);
            if !runtime.install_managed_process(
                pid,
                request.identifier,
                pcb,
                0,
                image_name.as_bytes(),
            ) {
                let _ = nanami_runtime::request_process_kill(pid, 1);
                let _ = nanami_runtime::request_process_reap(pid);
                return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
            }
            nanami_runtime::println!(
                "[alter] managed process image={} pid={} pcb={:#x}",
                image_name,
                pid,
                pcb
            );
            ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, pid, pcb)
        }
        Err(e) => ReplyAction::Reply(map_request_error_to_status(e), 0, 0),
    }
}

fn handle_load_elf(runtime: &mut Runtime, request: ServiceRequest) -> ReplyAction {
    if runtime.client_shm == 0 {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }

    match validate_linux_elf(runtime, request.arg0, request.arg1) {
        Ok(metadata) => {
            runtime.loaded_entry = metadata.entry_point;
            runtime.loaded_segment_count = metadata.load_segment_count;
            nanami_runtime::println!(
                "[alter] ELF ok entry={:#x} phoff={:#x} phnum={} load={}",
                metadata.entry_point,
                metadata.program_header_offset,
                metadata.program_header_count,
                metadata.load_segment_count
            );
            nanami_runtime::println!(
                "[alter] first load va={:#x} off={:#x} file={:#x} mem={:#x} flags={:#x}",
                metadata.first_load.virtual_address,
                metadata.first_load.offset,
                metadata.first_load.file_size,
                metadata.first_load.memory_size,
                metadata.first_load.flags
            );
            ReplyAction::Reply(
                nanami_runtime::OS_RESPONSE_OK,
                metadata.entry_point,
                metadata.load_segment_count,
            )
        }
        Err(e) => ReplyAction::Reply(map_load_error_to_status(e), 0, 0),
    }
}

fn log_error(prefix: &str, error: RequestError) -> nanami_runtime::NanamiError {
    log_request_error(prefix, error);
    error.into()
}

fn log_request_error(prefix: &str, error: RequestError) {
    nanami_runtime::print!("{}", prefix);
    match error {
        RequestError::InvalidArgument => nanami_runtime::print!("invalid-arg\n"),
        RequestError::Unsupported => nanami_runtime::print!("unsupported\n"),
        RequestError::Transport => nanami_runtime::print!("transport\n"),
        RequestError::Protocol => nanami_runtime::print!("protocol\n"),
        RequestError::Status(status) => nanami_runtime::println!("status={:#x}", status),
    }
}

nanami_runtime::nanami_entry!(nanami_main);
