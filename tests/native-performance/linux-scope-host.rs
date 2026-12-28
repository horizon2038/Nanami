//! Deterministic clock for the production I/O and mapping ledgers in host tests.
#[path = "../../nanami/servers/apps/alter/shared/src/common/syscall_scope.rs"]
mod syscall_scope;
#[path = "../../nanami/servers/apps/alter/shared/src/common/scope_gaps.rs"]
mod scope_gaps;
#[path = "../../nanami/servers/apps/alter/shared/src/common/scope_controller.rs"]
pub(crate) mod scope_controller;
#[path = "../../nanami/servers/apps/alter/shared/src/common/scope_callers.rs"]
mod scope_callers;

use crate::Runtime;
use std::cell::Cell;

// Advance only when the real controller asks for a timestamp. A shared
// page constructor may sample through an immutable borrow of its runtime.
fn stamp(tick: &Cell<u64>) -> Option<u64> {
    tick.set(tick.get() + 1);
    Some(tick.get())
}

pub(crate) mod scope_io {
    pub(crate) use super::scope_controller::IoPhase;
    use super::{stamp, syscall_scope::Sample, Runtime};

    pub(crate) fn sample(runtime: &mut Runtime) -> Option<Sample> {
        runtime.syscall_scope.io_sample(|| stamp(&runtime.scope_tick))
    }

    pub(crate) fn record(runtime: &mut Runtime, sample: Option<Sample>, phase: IoPhase) {
        runtime.syscall_scope.record_io(sample, phase, || stamp(&runtime.scope_tick)).unwrap();
    }
}

pub(crate) mod scope_mmap {
    pub(crate) use super::scope_controller::MmapPhase;
    use super::{stamp, syscall_scope::Sample, Runtime};

    pub(crate) fn sample(runtime: &mut Runtime) -> Option<Sample> {
        runtime.syscall_scope.mmap_sample(|| stamp(&runtime.scope_tick))
    }

    pub(crate) fn record(runtime: &mut Runtime, sample: Option<Sample>, phase: MmapPhase) {
        runtime.syscall_scope.record_mmap(sample, phase, || stamp(&runtime.scope_tick)).unwrap();
    }
}

pub(crate) mod scope_shared {
    pub(crate) use super::scope_controller::SharedPhase;
    use super::{stamp, syscall_scope::Sample, Runtime};

    pub(crate) fn sample(runtime: &Runtime) -> Option<Sample> {
        runtime.syscall_scope.shared_sample(|| stamp(&runtime.scope_tick))
    }

    pub(crate) fn record(runtime: &Runtime, sample: Option<Sample>, phase: SharedPhase) {
        runtime.syscall_scope.record_shared(sample, phase, || stamp(&runtime.scope_tick)).unwrap();
    }
}
