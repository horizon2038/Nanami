//! Production ledger/controller models, not a runtime performance claim.
extern crate alloc;
#[path = "../../nanami/servers/apps/alter/shared/src/common/syscall_scope.rs"]
mod scope;
use scope::*;
use scope as syscall_scope;
#[path = "../../nanami/servers/apps/alter/shared/src/common/scope_gaps.rs"]
mod scope_gaps;
#[path = "../../nanami/servers/apps/alter/shared/src/common/scope_callers.rs"]
mod scope_callers;
#[path = "../../nanami/servers/apps/alter/shared/src/common/scope_controller.rs"]
mod controller;
use controller::{Command, Controller, EventKind, MmapPhase, IoPhase, SharedPhase};
#[path = "../negoto/guest/src/scope_packet.rs"]
mod scope_packet;

#[test]
fn caller_attribution_reuses_the_admitted_interval_and_preserves_epoch_lifecycle() {
    use scope_callers::{Identity, Outcome};
    let identity = Identity { pid: 7, tgid: 7, comm: [b'x'; 16], image: [b'X'; 24] };
    let mut observer = Controller::monotonic();
    observer.record_attributed(None, 47, Some(identity), Outcome::Again, || panic!("unarmed clock")).unwrap();
    assert!(observer.caller_rows().is_empty());
    observer.command(42, b"nscope.count", || Some(10)).unwrap();
    let stale = observer.sample(|| panic!("count start clock"));
    observer.record_attributed(stale, 47, Some(identity), Outcome::Again, || panic!("count end clock")).unwrap();
    assert_eq!(observer.caller_rows()[0].counts[Outcome::Again as usize], 1);
    assert_eq!(observer.caller_rows()[0].elapsed, 0);
    assert_eq!(observer.command(43, b"nscope.time", || Some(12)), Err(Error::Busy));
    assert!(!observer.retire(43));
    assert!(observer.retire(42));
    observer.command(42, b"nscope.time", || Some(100)).unwrap();
    assert!(observer.caller_rows().is_empty());
    assert_eq!(observer.record_attributed(stale, 47, Some(identity), Outcome::Again, || Some(101)), Err(Error::StaleSample));
    let sample = observer.sample(|| Some(102));
    let mut clocks = 0;
    observer.record_attributed(sample, 47, Some(identity), Outcome::Park, || { clocks += 1; Some(108) }).unwrap();
    assert_eq!(clocks, 1);
    assert_eq!(observer.caller_rows()[0].elapsed, 6);
    assert_eq!(observer.caller_rows()[0].counts[Outcome::Park as usize], 1);
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(110)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(summary.valid);
    assert_eq!(observer.totals().unwrap()[47], Total { calls: 1, ticks: 6 });
}

#[test]
fn caller_identity_loss_and_incomplete_rollups_invalidate_the_joint_report() {
    use scope_callers::{Identity, Outcome};
    for missing in [true, false] {
        let mut observer = Controller::monotonic();
        observer.command(42, b"nscope.time", || Some(10)).unwrap();
        let sample = observer.sample(|| Some(12));
        let identity = Identity { pid: 7, tgid: 7, comm: [0; 16], image: [0; 24] };
        let result = observer.record_attributed(sample, 47, if missing { None } else { Some(identity) },
            Outcome::Again, || Some(14));
        assert_eq!(result.is_err(), missing);
        if !missing {
            let sample = observer.sample(|| Some(16));
            observer.record(sample, 47, || Some(18)).unwrap();
        }
        let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(20)).unwrap() else {
            panic!("expected stopped scope");
        };
        assert!(!summary.valid);
    }
}

pub(crate) const EAGAIN: i32 = 11;
pub(crate) const EINTR: i32 = 4;
#[derive(Clone, Copy)]
pub(crate) enum EmulationAction { Return(isize), Park, Resume, RestoreSignalFrame, Exit(usize), Unsupported(usize) }
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/scope_outcome.rs"]
mod outcome_production;
mod caller_outcome {
    use super::*;
    #[test]
    fn every_dispatch_outcome_has_a_distinct_stable_bucket() {
        use EmulationAction::*;
        for (action, expected) in [(Return(1), 0), (Return(0), 1), (Return(-11), 2),
            (Return(-4), 3), (Return(-22), 4), (Return(isize::MIN), 4), (Park, 5),
            (Resume, 6), (RestoreSignalFrame, 7), (Exit(0), 8), (Unsupported(0), 9)] {
            assert_eq!(outcome_production::outcome(action) as usize, expected);
        }
    }
}

#[test]
fn graphics_quantities_follow_scope_lifetime_without_reading_a_clock() {
    let mut observer = Controller::monotonic();
    observer.graphics_region(64, 48, true);
    observer.graphics_copy(4096, 1);
    observer.graphics_publish(false);
    assert_eq!(*observer.graphics_totals(), controller::GraphicsTotals::default());
    observer.command(42, b"nscope.count", || Some(10)).unwrap();
    observer.graphics_region(64, 48, true);
    observer.graphics_region(4, 3, false);
    observer.graphics_copy(64 * 48 * 4, 3);
    observer.graphics_copy(4 * 3 * 4, 1);
    observer.graphics_publish(true);
    observer.graphics_publish(false);
    let expected = controller::GraphicsTotals {
        regions: 2, full_regions: 1, pixels: 64 * 48 + 4 * 3,
        copied_bytes: (64 * 48 + 4 * 3) * 4, page_queries: 4,
        publishes: 2, publish_errors: 1, overflow: false,
    };
    assert_eq!(*observer.graphics_totals(), expected);
    assert_eq!(observer.command(43, b"nscope.count", || Some(11)), Err(Error::Busy));
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(12)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(summary.valid);
    observer.graphics_copy(1, 1);
    observer.graphics_publish(true);
    assert_eq!(*observer.graphics_totals(), expected);
    observer.command(42, b"nscope.time", || Some(20)).unwrap();
    assert_eq!(*observer.graphics_totals(), controller::GraphicsTotals::default());
    observer.graphics_region(1, 1, false);
    assert!(!observer.retire(43));
    assert!(observer.retire(42));
    observer.graphics_copy(4, 1);
    assert_eq!(observer.graphics_totals().copied_bytes, 0);
    assert_eq!(observer.report(42), Err(Error::Inactive));
}

#[test]
fn graphics_overflow_invalidates_the_scope_instead_of_wrapping_counts() {
    let mut observer = Controller::monotonic();
    observer.command(42, b"nscope.time", || Some(10)).unwrap();
    observer.graphics_copy(u64::MAX, 1);
    observer.graphics_copy(1, 1);
    assert_eq!(observer.graphics_totals().copied_bytes, u64::MAX);
    assert!(observer.graphics_totals().overflow);
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(20)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(!summary.valid);
}

#[test]
fn drm_leaves_are_nonoverlapping_and_never_added_to_the_enclosing_ioctl() {
    let mut observer = Controller::monotonic();
    observer.command(42, b"nscope.time", || Some(10)).unwrap();
    let dispatch = observer.sample(|| Some(11));
    for (index, phase) in [IoPhase::DrmClips, IoPhase::DrmSurface, IoPhase::DrmCopy, IoPhase::DrmPublish]
        .into_iter().enumerate()
    {
        let before = 12 + index as u64 * 3;
        let sample = observer.io_sample(|| Some(before));
        observer.record_io(sample, phase, || Some(before + 2)).unwrap();
    }
    observer.record(dispatch, 16, || Some(25)).unwrap();
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(26)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(summary.valid);
    assert_eq!(observer.totals().unwrap()[16].ticks, 14);
    assert_eq!(observer.io_totals().unwrap().iter().map(|row| row.ticks).sum::<u64>(), 8);
}

mod common {
    pub(crate) use crate::scope_callers;
    #[cfg(feature = "syscall-scope")]
    pub mod scope_mmap {
        pub(crate) use crate::controller::MmapPhase;
        pub(crate) fn sample(runtime: &mut super::scope_io::Runtime) -> Option<crate::scope::Sample> {
            runtime.tick += 1;
            runtime.observer.mmap_sample(|| Some(runtime.tick))
        }
        pub(crate) fn record(runtime: &mut super::scope_io::Runtime,
            sample: Option<crate::scope::Sample>, phase: MmapPhase)
        {
            runtime.tick += 2;
            runtime.observer.record_mmap(sample, phase, || Some(runtime.tick)).unwrap();
        }
    }
    #[cfg(feature = "syscall-scope")]
    pub mod scope_io {
        pub(crate) use crate::controller::IoPhase;
        pub(crate) struct Runtime { pub observer: crate::Controller, pub tick: u64 }
        pub(crate) fn sample(runtime: &mut Runtime) -> Option<crate::scope::Sample> {
            runtime.tick += 1;
            runtime.observer.io_sample(|| Some(runtime.tick))
        }
        pub(crate) fn record(runtime: &mut Runtime, sample: Option<crate::scope::Sample>, phase: IoPhase) {
            runtime.tick += 2;
            runtime.observer.record_io(sample, phase, || Some(runtime.tick)).unwrap();
        }
    }
}

#[cfg(feature = "syscall-scope")]
mod diagnostic_memfd_phase {
    include!("../../nanami/servers/apps/alter/shared/src/personality/linux/mmap_scope_macros.rs");
    #[test]
    fn selected_memfd_phase_keeps_failed_construction_cleanup_outside_the_leaf() {
        use crate::common::{scope_io::Runtime, scope_mmap::MmapPhase};
        let mut runtime = Runtime { observer: crate::Controller::monotonic(), tick: 0 };
        runtime.observer.command(42, b"nscope.time", || Some(0)).unwrap();
        let runtime = &mut runtime;
        let mut selections = 0;
        let mut work = 0;
        let mut cleanups = 0;
        for shared in [true, false] {
            let result = mmap_stage!(runtime, @phase {
                selections += 1;
                if shared { MmapPhase::SharedConstruct } else { MmapPhase::MemfdPrivate }
            }, (|| {
                work += 1;
                if shared { return Err(17); }
                Ok(23)
            })());
            if result.is_err() { cleanups += 1; }
            assert_eq!(result, if shared { Err(17) } else { Ok(23) });
        }
        assert_eq!((selections, work, cleanups), (2, 2, 1));
        for phase in [MmapPhase::SharedConstruct, MmapPhase::MemfdPrivate] {
            assert_eq!(runtime.observer.mmap_totals().unwrap()[phase as usize], crate::Total { calls: 1, ticks: 2 });
        }
    }
}

#[cfg(not(feature = "syscall-scope"))]
mod ordinary_memfd_phase {
    include!("../../nanami/servers/apps/alter/shared/src/personality/linux/mmap_scope_macros.rs");
    include!("../../nanami/servers/apps/alter/shared/src/personality/linux/shared_scope_macros.rs");
    #[test]
    fn uninstrumented_memfd_phase_runs_only_the_original_expression_and_cleanup() {
        let runtime = ();
        let mut calls = 0;
        let result = mmap_stage!(runtime, @phase no_probe_in_a_normal_build(), (|| {
            calls += 1;
            Err::<(), _>(17)
        })());
        let cleanup = result.is_err();
        assert_eq!((result, calls, cleanup), (Err(17), 1, true));
        let result = shared_stage!(runtime, BackingPages, { calls += 1; Err::<(), _>(19) });
        assert_eq!((result, calls), (Err(19), 2));
        let _ = runtime;
    }
}

#[test]
fn shared_inner_leaves_preserve_the_outer_constructor_and_busy_scope() {
    let mut observer = Controller::monotonic();
    observer.command(42, b"nscope.time", || Some(10)).unwrap();
    let outer = observer.mmap_sample(|| Some(11));
    for (index, phase) in [SharedPhase::BackingPages, SharedPhase::AliasPages, SharedPhase::PublishRights]
        .into_iter().enumerate()
    {
        let before = 12 + index as u64 * 3;
        let sample = observer.shared_sample(|| Some(before));
        observer.record_shared(sample, phase, || Some(before + 2)).unwrap();
    }
    assert_eq!(observer.command(43, b"nscope.time", || Some(22)), Err(Error::Busy));
    assert_eq!(observer.command(43, b"nscope.stop", || Some(22)), Err(Error::NotOwner));
    observer.record_mmap(outer, MmapPhase::SharedConstruct, || Some(24)).unwrap();
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(25)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(summary.valid);
    assert_eq!(observer.shared_totals().unwrap().iter().map(|row| row.ticks).sum::<u64>(), 6);
    assert_eq!(observer.mmap_totals().unwrap()[MmapPhase::SharedConstruct as usize].ticks, 13);
    assert_eq!(controller::SHARED_PHASE_NAMES.len(), SharedPhase::PublishRights as usize + 1);
}

#[test]
fn shared_leaves_are_clock_lazy_and_reject_stale_or_overlapping_samples() {
    let mut observer = Controller::monotonic();
    assert!(observer.shared_sample(|| panic!("inactive clock")).is_none());
    observer.record_shared(None, SharedPhase::SinglePage, || panic!("unarmed clock")).unwrap();
    observer.command(42, b"nscope.count", || Some(10)).unwrap();
    let stale = observer.shared_sample(|| panic!("count start clock"));
    observer.record_shared(stale, SharedPhase::SinglePage, || panic!("count end clock")).unwrap();
    assert_eq!(observer.shared_totals().unwrap()[0], Total { calls: 1, ticks: 0 });
    assert!(!observer.retire(43));
    assert!(observer.retire(42));
    assert!(observer.shared_sample(|| panic!("retired clock")).is_none());
    observer.command(42, b"nscope.time", || Some(100)).unwrap();
    assert_eq!(observer.record_shared(stale, SharedPhase::SinglePage, || Some(101)), Err(Error::StaleSample));
    let outer = observer.shared_sample(|| Some(102));
    let inner = observer.shared_sample(|| Some(103));
    observer.record_shared(inner, SharedPhase::AliasPages, || Some(105)).unwrap();
    assert_eq!(observer.record_shared(outer, SharedPhase::BackingPages, || Some(106)), Err(Error::Overlap));
    assert_eq!(observer.shared_totals().unwrap()[SharedPhase::BackingPages as usize], Total::default());
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(110)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(!summary.valid);
}

#[cfg(feature = "syscall-scope")]
mod diagnostic_io_body {
    include!("../../nanami/servers/apps/alter/shared/src/personality/linux/io_scope_macros.rs");
    #[test]
    fn function_body_early_returns_and_expression_errors_are_recorded_once() {
        use crate::common::scope_io::{IoPhase, Runtime};
        fn run(runtime: &mut Runtime, fail: bool) -> Result<usize, usize> {
            io_stage!(runtime, @body IoPhase::ReadUnix, {
                if fail { return Err(17); }
                Ok(23)
            })
        }
        let mut runtime = Runtime { observer: crate::Controller::monotonic(), tick: 0 };
        runtime.observer.command(42, b"nscope.time", || Some(0)).unwrap();
        assert_eq!(run(&mut runtime, true), Err(17));
        assert_eq!(run(&mut runtime, false), Ok(23));
        let row = runtime.observer.io_totals().unwrap()[IoPhase::ReadUnix as usize];
        assert_eq!(row, crate::Total { calls: 2, ticks: 4 });
        let mut calls = 0;
        let runtime = &mut runtime;
        let result = io_stage!(runtime, OpenResolve, { calls += 1; Err::<usize, _>(19) });
        assert_eq!(result, Err(19));
        assert_eq!(calls, 1);
        assert_eq!(runtime.observer.io_totals().unwrap()[IoPhase::OpenResolve as usize],
            crate::Total { calls: 1, ticks: 2 });
    }
}

#[test]
fn io_phases_preserve_independent_enclosing_dispatch_event_and_mapping_totals() {
    let mut observer = Controller::monotonic();
    observer.command(42, b"nscope.time", || Some(10)).unwrap();
    let event = observer.event_sample(|| Some(12));
    let dispatch = observer.sample(|| Some(14));
    let read = observer.io_sample(|| Some(15));
    let mapping = observer.mmap_sample(|| Some(16));
    observer.record_mmap(mapping, MmapPhase::AnonymousConstruct, || Some(20)).unwrap();
    observer.record_io(read, IoPhase::ReadPosix, || Some(25)).unwrap();
    observer.record(dispatch, 0, || Some(27)).unwrap();
    observer.record_event(event, EventKind::SyscallFault, || Some(29)).unwrap();
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(30)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(summary.valid);
    assert_eq!(observer.io_totals().unwrap()[IoPhase::ReadPosix as usize], Total { calls: 1, ticks: 10 });
    assert_eq!(observer.mmap_totals().unwrap()[MmapPhase::AnonymousConstruct as usize].ticks, 4);
    assert_eq!(observer.totals().unwrap()[0].ticks, 13);
    assert_eq!(observer.event_totals().unwrap()[EventKind::SyscallFault as usize].ticks, 17);
    assert_eq!(controller::IO_PHASE_NAMES.len(), IoPhase::DrmPublish as usize + 1);
    assert_eq!(observer.report(42).unwrap().len(), controller::REPORT_BYTES);
}

#[test]
fn io_overlap_invalidates_the_joint_report_without_publishing_the_outer_row() {
    let mut observer = Controller::monotonic();
    observer.command(42, b"nscope.time", || Some(10)).unwrap();
    let outer = observer.io_sample(|| Some(12));
    let inner = observer.io_sample(|| Some(14));
    observer.record_io(inner, IoPhase::OpenResolve, || Some(20)).unwrap();
    assert_eq!(observer.record_io(outer, IoPhase::ReadPosix, || Some(25)), Err(Error::Overlap));
    assert_eq!(observer.io_totals().unwrap()[IoPhase::ReadPosix as usize], Total::default());
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(30)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(!summary.valid);
}

#[test]
fn io_lifecycle_is_clock_lazy_epoch_checked_and_cancelled_with_the_owner() {
    let mut observer = Controller::monotonic();
    assert!(observer.io_sample(|| panic!("inactive clock")).is_none());
    observer.record_io(None, IoPhase::ReadPipe, || panic!("unarmed clock")).unwrap();
    observer.command(42, b"nscope.count", || Some(10)).unwrap();
    let sample = observer.io_sample(|| panic!("count start clock"));
    observer.record_io(sample, IoPhase::ReadPipe, || panic!("count end clock")).unwrap();
    assert_eq!(observer.io_totals().unwrap()[IoPhase::ReadPipe as usize], Total { calls: 1, ticks: 0 });
    assert!(observer.retire(42));
    assert!(observer.io_sample(|| panic!("retired clock")).is_none());
    observer.command(42, b"nscope.time", || Some(100)).unwrap();
    assert_eq!(observer.record_io(sample, IoPhase::ReadPipe, || Some(101)), Err(Error::StaleSample));
    assert!(observer.io_totals().unwrap().iter().all(|row| *row == Total::default()));
}

#[cfg(not(feature = "syscall-scope"))]
mod ordinary_io_expression {
    include!("../../nanami/servers/apps/alter/shared/src/personality/linux/io_scope_macros.rs");
    #[test]
    fn expressions_are_evaluated_once_and_body_returns_keep_function_semantics() {
        let mut calls = 0;
        let result = io_stage!(unused_runtime, OpenPath, { calls += 1; Err::<usize, _>(17) });
        assert_eq!(calls, 1);
        assert_eq!(result, Err(17));
        let values = [5usize, 7];
        let borrowed = io_stage!(unused_runtime, OpenResolve, &values[1]);
        assert!(core::ptr::eq(borrowed, &values[1]));
        fn run(error: bool) -> Result<usize, usize> {
            io_stage!(unused_runtime, @body panic!("normal build evaluated phase"), {
                if error { return Err(19); }
                Ok(23)
            })
        }
        assert_eq!(run(true), Err(19));
        assert_eq!(run(false), Ok(23));
    }
}

#[test]
fn mmap_leaf_phases_do_not_double_count_their_enclosing_dispatch_and_event() {
    let mut observer = Controller::monotonic();
    observer.command(42, b"nscope.time", || Some(10)).unwrap();
    let event = observer.event_sample(|| Some(12));
    let dispatch = observer.sample(|| Some(14));
    let stat = observer.mmap_sample(|| Some(15));
    observer.record_mmap(stat, MmapPhase::FileStat, || Some(20)).unwrap();
    let source = observer.mmap_sample(|| Some(21));
    observer.record_mmap(source, MmapPhase::FileSource, || Some(30)).unwrap();
    observer.record(dispatch, 9, || Some(32)).unwrap();
    observer.record_event(event, EventKind::SyscallFault, || Some(34)).unwrap();
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(40)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(summary.valid);
    assert_eq!(observer.mmap_totals().unwrap()[MmapPhase::FileStat as usize], Total { calls: 1, ticks: 5 });
    assert_eq!(observer.mmap_totals().unwrap().iter().map(|row| row.ticks).sum::<u64>(), 14);
    assert_eq!(observer.totals().unwrap()[9].ticks, 18);
    assert_eq!(observer.event_totals().unwrap()[EventKind::SyscallFault as usize].ticks, 22);
    assert_eq!(controller::MMAP_PHASE_NAMES.len(), MmapPhase::MemfdPrivate as usize + 1);
}

#[test]
fn overlapping_mmap_phases_invalidate_the_joint_report_without_partial_totals() {
    let mut observer = Controller::monotonic();
    observer.command(42, b"nscope.time", || Some(10)).unwrap();
    let outer = observer.mmap_sample(|| Some(12));
    let inner = observer.mmap_sample(|| Some(14));
    observer.record_mmap(inner, MmapPhase::FileCopy, || Some(16)).unwrap();
    assert_eq!(observer.record_mmap(outer, MmapPhase::FileSource, || Some(20)), Err(Error::Overlap));
    assert_eq!(observer.mmap_totals().unwrap()[MmapPhase::FileSource as usize], Total::default());
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(30)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(!summary.valid);
}

#[test]
fn mmap_phase_lifecycle_is_lazy_and_retires_with_both_other_ledgers() {
    let mut observer = Controller::monotonic();
    assert!(observer.mmap_sample(|| panic!("inactive stage clock")).is_none());
    observer.record_mmap(None, MmapPhase::FileStat, || panic!("unarmed stage clock")).unwrap();
    observer.command(42, b"nscope.count", || Some(10)).unwrap();
    let sample = observer.mmap_sample(|| panic!("count stage clock"));
    observer.record_mmap(sample, MmapPhase::FileStat, || panic!("count stage end clock")).unwrap();
    assert_eq!(observer.mmap_totals().unwrap()[0], Total { calls: 1, ticks: 0 });
    assert!(observer.retire(42));
    assert!(observer.mmap_sample(|| panic!("retired stage clock")).is_none());
    observer.command(42, b"nscope.time", || Some(100)).unwrap();
    assert_eq!(observer.record_mmap(sample, MmapPhase::FileStat, || Some(102)), Err(Error::StaleSample));
    assert!(observer.mmap_totals().unwrap().iter().all(|row| *row == Total::default()));
}

#[cfg(not(feature = "syscall-scope"))]
mod ordinary_mmap_expression {
    include!("../../nanami/servers/apps/alter/shared/src/personality/linux/mmap_scope_macros.rs");
    #[test]
    fn errors_and_borrowed_results_are_evaluated_once_without_observer_state() {
        let mut calls = 0;
        let result = mmap_stage!(unused_runtime, FileSource, { calls += 1; Err::<usize, _>(17) });
        assert_eq!(result, Err(17));
        assert_eq!(calls, 1);
        let values = [5usize, 7];
        let borrowed = mmap_stage!(unused_runtime, FileSource, &values[1]);
        assert!(core::ptr::eq(borrowed, &values[1]));
    }
}

#[test]
fn gap_histograms_reconstruct_timed_event_rows_and_reset_at_the_next_epoch() {
    use scope_gaps::{Endpoint, GapKind};
    let mut observer = Controller::monotonic();
    observer.record_gap(None, GapKind::NoReply, Endpoint::EMPTY, Endpoint::EMPTY,
        || panic!("inactive gap clock")).unwrap();
    observer.command(42, b"nscope.time", || Some(10)).unwrap();
    let event = observer.event_sample(|| Some(12));
    let from = Endpoint { kind: 3, identifier: usize::MAX, detail: 0xb1f1 };
    let to = Endpoint { kind: 1, identifier: 17, detail: 9 };
    observer.record_gap(event, GapKind::ServiceReply, from, to, || Some(50_012)).unwrap();
    let event = observer.event_sample(|| Some(50_013));
    observer.record_gap(event, GapKind::ServiceReply, from, to, || Some(150_014)).unwrap();
    let row = observer.event_totals().unwrap()[EventKind::ServiceReplyGap as usize];
    let bins = observer.gaps().bins[1];
    assert_eq!(bins.iter().map(|bin| bin.calls).sum::<u64>(), row.calls);
    assert_eq!(bins.iter().map(|bin| bin.ns).sum::<u64>(), row.ticks);
    assert_eq!(observer.gaps().top()[0].from, from);
    assert_eq!(observer.gaps().top()[0].to, to);
    assert_eq!(observer.gaps().maximum_ns[1], 100_001);
    observer.command(42, b"nscope.stop", || Some(150_015)).unwrap();
    observer.command(42, b"nscope.time", || Some(200_000)).unwrap();
    assert!(observer.gaps().top().is_empty());
    assert_eq!(observer.gaps().maximum_ns, [0; 3]);
    assert_eq!(observer.record_gap(event, GapKind::ServiceReply, from, to, || Some(200_001)), Err(Error::StaleSample));
    assert!(observer.gaps().top().is_empty());
}

#[test]
fn count_mode_and_invalid_event_samples_do_not_create_fake_gap_times() {
    use scope_gaps::{Endpoint, GapKind};
    let mut observer = Controller::monotonic();
    observer.command(42, b"nscope.count", || Some(10)).unwrap();
    let event = observer.event_sample(|| panic!("count gap clock"));
    observer.record_gap(event, GapKind::FaultContinue, Endpoint::EMPTY, Endpoint::EMPTY,
        || panic!("count record gap clock")).unwrap();
    assert_eq!(observer.event_totals().unwrap()[EventKind::FaultContinueGap as usize].calls, 1);
    assert!(observer.gaps().top().is_empty());
    observer.command(42, b"nscope.stop", || Some(20)).unwrap();
    observer.command(42, b"nscope.time", || Some(100)).unwrap();
    let event = observer.event_sample(|| Some(102));
    assert_eq!(observer.record_gap(event, GapKind::NoReply, Endpoint::EMPTY, Endpoint::EMPTY,
        || Some(101)), Err(Error::NonMonotonic));
    assert!(observer.gaps().top().is_empty());
    assert!(observer.gaps().bins.iter().flatten().all(|bin| bin.calls == 0 && bin.ns == 0));
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(110)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(!summary.valid);
}

#[test]
fn top_level_events_include_dispatch_without_overlapping_its_ledger() {
    let mut observer = Controller::monotonic();
    observer.command(42, b"nscope.time", || Some(10)).unwrap();
    let event = observer.event_sample(|| Some(12));
    let handler = observer.sample(|| Some(13));
    observer.record(handler, 9, || Some(18)).unwrap();
    observer.record_event(event, EventKind::SyscallFault, || Some(20)).unwrap();
    let receive = observer.event_sample(|| Some(22));
    observer.record_event(receive, EventKind::ReceiveGap, || Some(29)).unwrap();
    let fault = observer.event_sample(|| Some(31));
    observer.record_event(fault, EventKind::OtherFault, || Some(37)).unwrap();
    let post = observer.event_sample(|| Some(38));
    observer.record_event(post, EventKind::PostDispatch, || Some(40)).unwrap();
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(50)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(summary.valid);
    assert_eq!(observer.totals().unwrap()[9], Total { calls: 1, ticks: 5 });
    let events = observer.event_totals().unwrap();
    assert_eq!(events[EventKind::SyscallFault as usize], Total { calls: 1, ticks: 8 });
    assert_eq!(events.iter().map(|row| row.ticks).sum::<u64>(), 23);
    // 5 dispatch ns are inside 8 fault ns, not another exclusive interval.
    assert_eq!(summary.end - summary.start - 23, 17);
}

#[test]
fn event_lifecycle_is_lazy_counted_and_epoch_checked_with_dispatch() {
    let mut observer = Controller::monotonic();
    assert!(observer.event_sample(|| panic!("inactive event read clock")).is_none());
    observer.record_event(None, EventKind::Notification, || panic!("unarmed record clock")).unwrap();
    observer.command(42, b"nscope.count", || Some(10)).unwrap();
    let event = observer.event_sample(|| panic!("count event read clock"));
    observer.record_event(event, EventKind::Notification, || panic!("count record clock")).unwrap();
    assert_eq!(observer.event_totals().unwrap()[EventKind::Notification as usize], Total { calls: 1, ticks: 0 });
    assert!(!observer.retire(99));
    assert!(observer.retire(42));
    assert!(observer.event_sample(|| panic!("retired event read clock")).is_none());
    observer.command(42, b"nscope.time", || Some(100)).unwrap();
    assert_eq!(observer.record_event(event, EventKind::ServiceRequest, || Some(101)), Err(Error::StaleSample));
    let fresh = observer.event_sample(|| Some(102));
    observer.record_event(fresh, EventKind::ServiceRequest, || Some(104)).unwrap();
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(110)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(summary.valid);
    assert_eq!(observer.event_totals().unwrap()[EventKind::ServiceRequest as usize], Total { calls: 1, ticks: 2 });
    assert_eq!(observer.event_totals().unwrap()[EventKind::Notification as usize], Total::default());
}

#[test]
fn invalid_event_intervals_invalidate_the_joint_report() {
    for missing in [false, true] {
        let mut observer = Controller::monotonic();
        observer.command(42, b"nscope.time", || Some(10)).unwrap();
        let first = observer.event_sample(|| Some(11));
        observer.record_event(first, EventKind::ReceiveGap, || Some(20)).unwrap();
        let bad = observer.event_sample(|| if missing { None } else { Some(19) });
        assert!(observer.record_event(bad, EventKind::OtherFault, || Some(21)).is_err());
        let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(30)).unwrap() else {
            panic!("expected stopped scope");
        };
        assert!(!summary.valid);
        assert_eq!(&observer.report(42).unwrap()[40..48], &0u64.to_le_bytes());
    }
    let mut observer = Controller::monotonic();
    observer.command(42, b"nscope.time", || Some(10)).unwrap();
    let event = observer.event_sample(|| Some(12));
    observer.record_event(event, EventKind::OtherFault, || Some(20)).unwrap();
    let Command::Stopped(summary) = observer.command(42, b"nscope.stop", || Some(19)).unwrap() else {
        panic!("expected stopped scope");
    };
    assert!(!summary.valid);
}

fn fixture_packet(mode: u64) -> Vec<u8> {
    let mut words = vec![0u64; 1034];
    words[..8].copy_from_slice(&[controller::REPORT_MAGIC, mode + 1, mode, 10, 100, 1, 513, 1]);
    if mode == 0 {
        for (number, calls) in [(39, 7), (57, 1), (60, 1), (61, 1), (157, 2), (512, 1)] {
            words[8 + number * 2] = calls;
        }
    } else {
        words[8 + 39 * 2] = 5;
        words[9 + 39 * 2] = 40;
    }
    words.into_iter().flat_map(u64::to_le_bytes).collect()
}

#[test]
fn native_fixture_decoder_rejects_corrupt_or_unverified_protocol_fields() {
    scope_packet::validate(&fixture_packet(0), 0);
    scope_packet::validate(&fixture_packet(1), 1);
    for mode in [0, 1] {
        let mut packet = fixture_packet(mode);
        packet[56..64].copy_from_slice(&2u64.to_le_bytes());
        scope_packet::validate(&packet, mode);
    }
    for (mode, word, value) in [(0, 0, 0), (0, 1, 9), (0, 2, 1), (0, 4, 0),
                              (0, 5, 0), (0, 6, 512), (0, 7, 0), (0, 7, 3),
                              (0, 8 + 39 * 2, 8), (0, 9 + 39 * 2, 1),
                              (1, 9 + 39 * 2, 0), (1, 9 + 39 * 2, 1000)] {
        let mut packet = fixture_packet(mode);
        packet[word * 8..word * 8 + 8].copy_from_slice(&u64::to_le_bytes(value));
        assert!(std::panic::catch_unwind(|| scope_packet::validate(&packet, mode)).is_err());
    }
    assert!(std::panic::catch_unwind(|| scope_packet::validate(&[0; 16], 0)).is_err());
}

#[test]
fn timer_samples_normalize_checked_full_width_ticks_and_identify_nanosecond_reports() {
    assert_eq!(controller::nanoseconds(0, 0), None);
    assert_eq!(controller::nanoseconds(0, 1), Some(0));
    assert_eq!(controller::nanoseconds(17, 1_000_000_000), Some(17));
    assert_eq!(controller::nanoseconds(25_000_000, 10_000_000), Some(2_500_000_000));
    assert_eq!(controller::nanoseconds(u64::MAX, u64::MAX), Some(1_000_000_000));
    assert_eq!(controller::nanoseconds(u64::MAX, 1), None);
    let mut observer = Controller::monotonic();
    observer.command(42, b"nscope.time", || Some(10)).unwrap();
    let sample = observer.sample(|| Some(12));
    observer.record(sample, 9, || Some(17)).unwrap();
    observer.command(42, b"nscope.stop", || Some(20)).unwrap();
    let packet = observer.report(42).unwrap();
    assert_eq!(u64::from_le_bytes(packet[56..64].try_into().unwrap()), controller::MONOTONIC_NANOSECONDS);
    assert_eq!(observer.totals().unwrap()[9], Total { calls: 1, ticks: 5 });
}

#[test]
fn unarmed_and_count_control_never_read_per_handler_clocks() {
    let mut controller = Controller::new();
    assert_eq!(controller.command(1, b"ordinary", || panic!("ignored clock")), Ok(Command::Ignored));
    assert!(controller.sample(|| panic!("unarmed clock")).is_none());
    assert_eq!(controller.command(1, b"nscope.count", || Some(10)),
               Ok(Command::Started { epoch: 1, mode: Mode::Count }));
    let sample = controller.sample(|| panic!("count clock"));
    controller.record(sample, 1, || panic!("count clock")).unwrap();
    assert_eq!(controller.totals().unwrap()[1], Total { calls: 1, ticks: 0 });
    let Command::Stopped(summary) = controller.command(1, b"nscope.stop", || Some(20)).unwrap() else {
        panic!("missing stop");
    };
    assert!(summary.valid);
    assert!(controller.sample(|| panic!("stopped clock")).is_none());
}

#[test]
fn controller_retirement_and_stop_discard_pending_records() {
    let mut controller = Controller::new();
    controller.command(42, b"nscope.time", || Some(10)).unwrap();
    let pending = controller.sample(|| Some(11));
    assert!(!controller.retire(99));
    assert!(controller.retire(42));
    assert!(!controller.retire(42));
    controller.command(42, b"nscope.time", || Some(100)).unwrap();
    assert_eq!(controller.record(pending, 1, || Some(101)), Err(Error::StaleSample));
    let pending = controller.sample(|| Some(102));
    let Command::Stopped(summary) = controller.command(42, b"nscope.stop", || Some(103)).unwrap() else {
        panic!("missing stop");
    };
    assert!(summary.valid);
    assert_eq!(summary.epoch, 2);
    assert_eq!(controller.record(pending, 1, || panic!("closed clock")), Err(Error::StaleSample));
    assert_eq!(controller.totals().unwrap()[1], Total::default());
}

#[test]
fn controller_rejects_missing_clocks_and_does_not_reset_a_busy_scope() {
    let mut controller = Controller::new();
    assert_eq!(controller.command(42, b"nscope.time", || None), Err(Error::MissingClock));
    assert!(controller.sample(|| panic!("unarmed clock")).is_none());
    controller.command(42, b"nscope.time", || Some(10)).unwrap();
    assert_eq!(controller.command(99, b"nscope.count", || Some(11)), Err(Error::Busy));
    assert_eq!(controller.command(99, b"nscope.stop", || Some(12)), Err(Error::NotOwner));
    let sample = controller.sample(|| Some(13));
    controller.record(sample, 2, || Some(15)).unwrap();
    assert_eq!(controller.totals().unwrap()[2], Total { calls: 1, ticks: 2 });
    let Command::Stopped(summary) = controller.command(42, b"nscope.stop", || Some(20)).unwrap() else {
        panic!("missing stop");
    };
    assert!(summary.valid);
    assert_eq!(summary.epoch, 1);
}

#[test]
fn owned_report_is_bounded_le_and_does_not_survive_owner_retirement() {
    let mut controller = Controller::new();
    assert_eq!(controller.report(42), Err(Error::Inactive));
    controller.command(42, b"nscope.count", || Some(10)).unwrap();
    assert_eq!(controller.report(42), Err(Error::Inactive));
    controller.record(controller.sample(|| None), 39, || None).unwrap();
    controller.command(42, b"nscope.stop", || Some(20)).unwrap();
    assert_eq!(controller.report(99), Err(Error::NotOwner));
    let packet = controller.report(42).unwrap();
    assert_eq!(packet.len(), controller::REPORT_BYTES);
    let word = |index: usize| u64::from_le_bytes(packet[index * 8..index * 8 + 8].try_into().unwrap());
    assert_eq!(word(0), controller::REPORT_MAGIC);
    assert_eq!((word(1), word(2), word(5), word(6), word(7)), (1, 0, 1, 513, 1));
    assert_eq!((word(8 + 39 * 2), word(9 + 39 * 2)), (1, 0));
    assert_eq!(controller.report(42).unwrap(), packet);
    assert!(!controller.retire(99));
    assert_eq!(controller.report(42).unwrap(), packet);
    assert!(!controller.retire(42)); // closed scope, but its report must be gone
    assert_eq!(controller.report(42), Err(Error::Inactive));
    controller.command(42, b"nscope.count", || Some(30)).unwrap();
    assert_eq!(controller.report(42), Err(Error::Inactive));
}

#[test]
fn timed_intervals_are_serial_and_outside_numbers_are_not_dropped() {
    let mut ledger = Ledger::new();
    assert!(ledger.sample(Some(1)).is_none());
    ledger.start(42, Mode::Time, 10).unwrap();
    assert!(ledger.needs_clock());
    let sample = ledger.sample(Some(12)).unwrap();
    ledger.record(sample, 9, Some(17)).unwrap();
    let sample = ledger.sample(Some(20)).unwrap();
    ledger.record(sample, usize::MAX, Some(23)).unwrap();
    assert_eq!(ledger.totals()[9], Total { calls: 1, ticks: 5 });
    assert_eq!(ledger.totals()[OUTSIDE], Total { calls: 1, ticks: 3 });
    let summary = ledger.stop(42, 30).unwrap();
    assert!(summary.valid);
    assert_eq!((summary.start, summary.end), (10, 30));
    assert!(!ledger.needs_clock());
}

#[test]
fn count_mode_does_not_require_per_handler_clocks() {
    let mut ledger = Ledger::new();
    ledger.start(42, Mode::Count, 10).unwrap();
    assert!(!ledger.needs_clock());
    for _ in 0..20 {
        ledger.record(ledger.sample(None).unwrap(), 1, None).unwrap();
    }
    assert_eq!(ledger.totals()[1], Total { calls: 20, ticks: 0 });
    assert!(ledger.stop(42, 20).unwrap().valid);
}

#[test]
fn stale_samples_and_wrong_owners_do_not_corrupt_another_phase() {
    let mut ledger = Ledger::new();
    ledger.start(42, Mode::Time, 10).unwrap();
    let old = ledger.sample(Some(11)).unwrap();
    assert_eq!(ledger.start(99, Mode::Count, 12), Err(Error::Busy));
    assert_eq!(ledger.stop(99, 13), Err(Error::NotOwner));
    assert_eq!(ledger.cancel(99), Err(Error::NotOwner));
    ledger.cancel(42).unwrap();
    assert_eq!(ledger.stop(42, 14), Err(Error::Inactive));
    ledger.start(42, Mode::Time, 100).unwrap();
    assert_eq!(ledger.record(old, 1, Some(120)), Err(Error::StaleSample));
    assert_eq!(ledger.totals()[1], Total::default());
    assert!(ledger.stop(42, 130).unwrap().valid);
}

#[test]
fn missing_reversed_or_overlapping_clocks_invalidate_the_phase() {
    for (before, end, error) in [(None, Some(12), Error::MissingClock),
                               (Some(12), None, Error::MissingClock),
                               (Some(9), Some(12), Error::NonMonotonic),
                               (Some(12), Some(11), Error::NonMonotonic)] {
        let mut ledger = Ledger::new();
        ledger.start(42, Mode::Time, 10).unwrap();
        assert_eq!(ledger.record(ledger.sample(before).unwrap(), 1, end), Err(error));
        assert!(!ledger.stop(42, 20).unwrap().valid);
    }
    let mut ledger = Ledger::new();
    ledger.start(42, Mode::Time, 10).unwrap();
    let pending = ledger.sample(Some(12)).unwrap();
    ledger.record(ledger.sample(Some(11)).unwrap(), 1, Some(15)).unwrap();
    assert_eq!(ledger.record(pending, 1, Some(20)), Err(Error::Overlap));
    assert!(!ledger.stop(42, 21).unwrap().valid);
}

#[test]
fn stop_cannot_claim_a_valid_interval_before_recorded_work() {
    let mut ledger = Ledger::new();
    ledger.start(42, Mode::Time, 10).unwrap();
    ledger.record(ledger.sample(Some(12)).unwrap(), 1, Some(30)).unwrap();
    assert!(!ledger.stop(42, 20).unwrap().valid);
}

#[test]
fn long_receive_snapshots_are_bounded_and_reset_without_mixing_epochs() {
    use scope_gaps::{Wait, LONG_GAP_NS};
    let mut c = Controller::monotonic();
    c.command(1, b"nscope.time", || Some(1)).unwrap();
    let key = Wait { pid: 17, number: Some(7), count: 1, fd: Some(4), ..Wait::default() };
    let gaps = c.gap_observations();
    gaps.observe_wait(key, LONG_GAP_NS - 1);
    assert!(gaps.waits.is_empty());
    gaps.observe_wait(key, LONG_GAP_NS);
    gaps.observe_wait(key, 2 * LONG_GAP_NS);
    gaps.observe_wait(Wait { bytes: 1, ..key }, LONG_GAP_NS);
    gaps.observe_wait(Wait { transport: 17, peer_port: 53, ..key }, LONG_GAP_NS);
    assert_eq!(gaps.waits.len(), 3);
    assert_eq!((gaps.waits[0].1.calls, gaps.waits[0].1.ns), (2, 3 * LONG_GAP_NS));
    for pid in 100..300 {
        gaps.observe_wait(Wait { pid, ..key }, LONG_GAP_NS);
    }
    assert_eq!(gaps.waits.len(), 128);
    assert!(gaps.truncated);
    assert!(gaps.valid);
    c.command(1, b"nscope.stop", || Some(100)).unwrap();
    c.command(1, b"nscope.time", || Some(101)).unwrap();
    assert!(c.gaps().waits.is_empty());
    assert!(!c.gaps().truncated);
}

#[test]
fn macro_clock_identifies_the_precise_rate_and_preserves_fractional_cycles() {
    assert_eq!(controller::scope_clock(None), controller::MONOTONIC_NANOSECONDS);
    let source = controller::scope_clock(Some("3194099000"));
    assert_eq!(source & 255, 3);
    let rate = source >> 8;
    assert_eq!(rate, 3_194_099_000);
    assert_eq!(controller::nanoseconds(rate, rate), Some(1_000_000_000));
    assert_eq!(controller::nanoseconds(rate + 4, rate), Some(1_000_000_001));
    for invalid in ["", "0", "3000000.5", "72057594037927936"] {
        assert!(std::panic::catch_unwind(|| controller::scope_clock(Some(invalid))).is_err());
    }
}

#[test]
fn exec_and_scalar_writes_partition_io_without_changing_dispatch_totals() {
    let mut observer = Controller::monotonic();
    observer.command(1, b"nscope.time", || Some(100)).unwrap();
    let phases = [
        (IoPhase::ExecStrings, "exec-strings"), (IoPhase::ExecImage, "exec-image"),
        (IoPhase::ExecInterpreter, "exec-interpreter"),
        (IoPhase::ExecReplaceShareable, "exec-replace-shareable"),
        (IoPhase::ExecReplacePrivate, "exec-replace-private"),
        (IoPhase::ExecInstall, "exec-install"), (IoPhase::ExecTrack, "exec-track"),
        (IoPhase::ExecStack, "exec-stack"), (IoPhase::WriteCopy, "write-copy"),
        (IoPhase::WritePosix, "write-posix"),
    ];
    let mut now = 100;
    for (phase, name) in phases {
        assert_eq!(controller::IO_PHASE_NAMES[phase as usize], name);
        let sample = observer.io_sample(|| Some(now));
        now += 1;
        observer.record_io(sample, phase, || Some(now)).unwrap();
    }
    assert!(matches!(observer.command(1, b"nscope.stop", || Some(now)).unwrap(),
                     Command::Stopped(summary) if summary.valid));
    assert_eq!(observer.io_totals().unwrap().iter().map(|r| r.ticks).sum::<u64>(), 10);
    assert!(observer.totals().unwrap().iter().all(|r| *r == Total::default()));
}

#[test]
fn placement_replies_count_only_during_the_owning_command() {
    let mut c = Controller::new();
    c.placement(257, false, true, Some(true));
    assert!(c.placements().is_empty());
    c.command(7, b"nscope.count", || Some(1)).unwrap();
    for reply in [Some(true), Some(false), None] {
        c.placement(257, false, true, reply);
    }
    c.placement(257, false, false, Some(false));
    c.placement(257, true, false, Some(true));
    c.placement(5, false, true, Some(true));
    assert!(c.command(8, b"nscope.count", || Some(2)).is_err());
    assert!(c.command(8, b"nscope.stop", || Some(3)).is_err());
    let Command::Stopped(summary) = c.command(7, b"nscope.stop", || Some(4)).unwrap() else {
        panic!("expected completion");
    };
    assert!(summary.valid);
    c.placement(5, false, true, None);
    let rows = c.placements();
    assert_eq!(rows.len(), 4);
    assert_eq!((rows[0].accepted, rows[0].declined, rows[0].failed), (1, 1, 1));
    assert_eq!(rows[1].accepted, 1);
    assert_eq!(rows[2].declined, 1);
    assert_eq!(rows[3].failed, 0);
    c.command(7, b"nscope.time", || Some(5)).unwrap();
    assert!(c.placements().is_empty());
    c.retire(7);
    c.placement(5, false, true, None);
    assert!(c.placements().is_empty());
}

#[test]
fn incomplete_placement_data_invalidates_the_scope() {
    let mut c = Controller::new();
    c.command(7, b"nscope.count", || Some(1)).unwrap();
    for number in 0..SYSCALLS {
        c.placement(number, false, true, Some(true));
    }
    let Command::Stopped(summary) = c.command(7, b"nscope.stop", || Some(2)).unwrap() else {
        panic!("expected completion");
    };
    assert!(!summary.valid);
}

#[test]
fn route_observations_separate_contexts_and_installs_by_epoch() {
    use controller::Routes;
    let mut c = Controller::new();
    c.supervisor_entry(true, true);
    assert_eq!(c.routes, Routes::default());
    c.command(7, b"nscope.count", || Some(1)).unwrap();
    for _ in 0..3 { c.supervisor_entry(true, true); }
    c.supervisor_entry(true, false);
    c.supervisor_entry(false, true);
    c.receiver_attempt(true, true);
    c.receiver_attempt(false, true);
    c.receiver_attempt(false, false);
    c.receiver_sample(3);
    c.receiver_sample(1);
    c.receiver_handback(4);
    c.receiver_handback(5);
    c.command(7, b"nscope.stop", || Some(2)).unwrap();
    c.receiver_attempt(true, true);
    assert_eq!(c.routes, Routes { other: 1, fast: 3, saved: 1, private: 1, shared: 1, declined: 1,
        eligible: 2, longest: 3, handbacks: 2, local: 9 });
    c.command(7, b"nscope.count", || Some(3)).unwrap();
    assert_eq!(c.routes, Routes::default());
    c.routes.fast = u64::MAX;
    c.supervisor_entry(true, true);
    let Command::Stopped(summary) = c.command(7, b"nscope.stop", || Some(4)).unwrap() else {
        panic!("expected completion");
    };
    assert!(!summary.valid);
}
