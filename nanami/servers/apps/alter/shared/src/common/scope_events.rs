//! Opt-in monotonic event-loop intervals, not execution/idle accounting.
use super::{scope_controller::nanoseconds, state::Runtime, syscall_scope::Sample};
pub(crate) use super::scope_controller::EventKind;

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
