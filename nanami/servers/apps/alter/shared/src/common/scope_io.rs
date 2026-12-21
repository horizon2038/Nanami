//! Diagnostic I/O and exec intervals, independent of nested mapping/event ledgers.
use super::{scope_controller::nanoseconds, state::{LinuxFile, LinuxFileKind, Runtime}, syscall_scope::Sample};
pub(crate) use super::scope_controller::IoPhase;

pub(crate) fn read_phase(file: LinuxFile) -> IoPhase {
    match file.kind {
        // This is the negotiated descriptor flag, not proof that transport
        // succeeded. Rejected/unavailable direct routes may still fall back.
        LinuxFileKind::Posix if file.posix_read_cursor() => IoPhase::ReadPosixCursor,
        LinuxFileKind::Posix => IoPhase::ReadPosix,
        LinuxFileKind::SocketUnix => IoPhase::ReadUnix,
        LinuxFileKind::PipeRead | LinuxFileKind::PipeWrite => IoPhase::ReadPipe,
        LinuxFileKind::SocketTcp | LinuxFileKind::SocketUdp | LinuxFileKind::SocketIcmp
            | LinuxFileKind::SocketTcpListener | LinuxFileKind::SocketNetlink => IoPhase::ReadNetwork,
        LinuxFileKind::VirtualFile | LinuxFileKind::VirtualDirectory => IoPhase::ReadVirtual,
        LinuxFileKind::Terminal | LinuxFileKind::PtyMaster | LinuxFileKind::PtySlave => IoPhase::ReadTerminal,
        _ => IoPhase::ReadResource,
    }
}

pub(crate) fn sample(runtime: &mut Runtime) -> Option<Sample> {
    let provider = runtime.timer_port;
    let reader = &mut runtime.clock_reader;
    runtime.syscall_scope.io_sample(|| reader.sample(provider).ok()
        .and_then(|(ticks, rate)| nanoseconds(ticks as u64, rate as u64)))
}

pub(crate) fn record(runtime: &mut Runtime, sample: Option<Sample>, phase: IoPhase) {
    let provider = runtime.timer_port;
    let reader = &mut runtime.clock_reader;
    let _ = runtime.syscall_scope.record_io(sample, phase,
        || reader.sample(provider).ok().and_then(|(ticks, rate)| nanoseconds(ticks as u64, rate as u64)));
}
