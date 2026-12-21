//! Opt-in monotonic event-loop intervals, not execution/idle accounting.
use super::{scope_controller::nanoseconds, state::Runtime, syscall_scope::Sample};
pub(crate) use super::scope_controller::EventKind;
pub(crate) use super::scope_gaps::{Endpoint, GapKind};

/// Host-only TCG filtering cookies, enabled solely in a dedicated diagnostic
/// build. No port, Kernel call, scheduling or observable guest data changes.
#[inline(always)]
pub(crate) fn receive_marker(armed: bool, begin: bool) {
    #[cfg(target_arch = "x86_64")]
    if armed && option_env!("NANAMI_RECEIVE_PROFILE_MARKERS") == Some("1") {
        unsafe {
            if begin {
                core::arch::asm!("movabs r11, {cookie}", cookie = const u64::from_le_bytes(*b"NRXBEGIN"),
                    out("r11") _, options(nomem, nostack, preserves_flags));
            } else {
                core::arch::asm!("movabs r11, {cookie}", cookie = const u64::from_le_bytes(*b"NRXEND!!"),
                    out("r11") _, options(nomem, nostack, preserves_flags));
            }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    { let _ = (armed, begin); }
}

pub(crate) fn endpoint(event: &nanami_runtime::ipc::ServiceEvent) -> Endpoint {
    use nanami_runtime::ipc::ServiceEvent;
    match event {
        ServiceEvent::Request(request) => Endpoint { kind: 3,
            identifier: request.identifier, detail: request.code },
        ServiceEvent::Notification { identifier, .. } => Endpoint { kind: 4,
            identifier: *identifier, detail: 0 },
        ServiceEvent::Fault { identifier, reason, fault_address, .. }
            if *reason == super::abi::A9N_FAULT_INVALID_KERNEL_CALL => Endpoint {
                kind: 1, identifier: *identifier, detail: *fault_address },
        ServiceEvent::Fault { identifier, reason, .. } => Endpoint {
            kind: 2, identifier: *identifier, detail: *reason },
    }
}

pub(crate) fn sample(runtime: &mut Runtime) -> Option<Sample> {
    let provider = runtime.timer_port;
    let reader = &mut runtime.clock_reader;
    runtime.syscall_scope.event_sample(|| reader.sample(provider).ok()
        .and_then(|(ticks, rate)| nanoseconds(ticks as u64, rate as u64)))
}

pub(crate) fn record(runtime: &mut Runtime, sample: Option<Sample>, kind: EventKind) {
    let provider = runtime.timer_port;
    let reader = &mut runtime.clock_reader;
    let _ = runtime.syscall_scope.record_event(sample, kind, || reader.sample(provider).ok()
        .and_then(|(ticks, rate)| nanoseconds(ticks as u64, rate as u64)));
}

pub(crate) fn record_gap(runtime: &mut Runtime, sample: Option<Sample>, kind: GapKind,
    from: Endpoint, to: Endpoint,
) {
    let provider = runtime.timer_port;
    let reader = &mut runtime.clock_reader;
    let Ok(ns) = runtime.syscall_scope.record_gap(sample, kind, from, to,
        || reader.sample(provider).ok().and_then(|(ticks, rate)|
            nanoseconds(ticks as u64, rate as u64))) else { return; };
    if ns >= super::scope_gaps::LONG_GAP_NS {
        parked_tasks(runtime, ns);
    }
}

fn parked_tasks(runtime: &mut Runtime, ns: u64) {
    use super::{scope_gaps::Wait, state::LinuxFileKind};
    let mut active = 0;
    for task in &runtime.managed {
        if task.pid == 0 || task.exited { continue; }
        active += 1;
        if active > 32 {
            runtime.syscall_scope.gap_observations().truncated = true;
            break;
        }
        let mut row = Wait {
            pid: task.pid, parent: task.parent_pid,
            number: task.parked_context().map(|c| c.number),
            ..Wait::default()
        };
        let Some(wait) = task.readiness_wait.as_ref() else {
            runtime.syscall_scope.gap_observations().observe_wait(row, ns);
            continue;
        };
        row.deadline = wait.deadline.is_some();
        row.count = wait.count;
        if wait.count == 0 || wait.count > wait.entries.len() {
            runtime.syscall_scope.gap_observations().observe_wait(row, ns);
            continue;
        }
        // Snapshot only the first four inline interests. A larger count
        // explicitly signals that this is a prefix of the poll set.
        for entry in &wait.entries[..wait.count.min(4)] {
            let mut observed = Wait { fd: Some(entry.fd), events: entry.events, ..row };
            if let Some(file) = runtime.linux_file(task.pid, entry.fd as usize) {
                observed.transport = match file.kind {
                    LinuxFileKind::SocketTcp => 6,
                    LinuxFileKind::SocketUdp => 17,
                    _ => 0,
                };
                if observed.transport != 0 {
                    observed.peer_port = file.peer_port;
                }
                observed.pipe_end = match file.kind {
                    LinuxFileKind::PipeRead => 1,
                    LinuxFileKind::PipeWrite => 2,
                    _ => 0,
                };
                if observed.pipe_end != 0 {
                    if let Some(pipe) = runtime.pipe(file.posix_fd) {
                        observed.pipe_id = file.posix_fd;
                        observed.readers = pipe.readers;
                        observed.writers = pipe.writers;
                        observed.bytes = pipe.len;
                    }
                }
            }
            runtime.syscall_scope.gap_observations().observe_wait(observed, ns);
        }
    }
}
