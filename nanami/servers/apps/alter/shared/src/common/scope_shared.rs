//! Shared-constructor leaves only. Fresh timer RPCs deliberately work through
//! an immutable Runtime borrow; this is opt-in diagnostics, never CPU time.
//! Count mode and inactive scopes issue no clock requests.
use super::{scope_controller::nanoseconds, state::Runtime, syscall_scope::Sample};
pub(crate) use super::scope_controller::SharedPhase;

fn stamp(runtime: &Runtime) -> Option<u64> {
    nanami_client::timer::timer_service_monotonic_ticks(runtime.timer_port).ok()
        .and_then(|(ticks, rate)| nanoseconds(ticks as u64, rate as u64))
}

pub(crate) fn sample(runtime: &Runtime) -> Option<Sample> {
    runtime.syscall_scope.shared_sample(|| stamp(runtime))
}

pub(crate) fn record(runtime: &Runtime, sample: Option<Sample>, phase: SharedPhase) {
    let _ = runtime.syscall_scope.record_shared(sample, phase, || stamp(runtime));
}
