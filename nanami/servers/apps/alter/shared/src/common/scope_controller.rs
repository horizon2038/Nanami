//! Feature-gated observer control; ledgers live for the event-loop lifetime.
use alloc::vec::Vec;
use core::cell::RefCell;
use super::syscall_scope::{Error, Ledger, Mode, Sample, Summary, Total, SYSCALLS};
use super::scope_gaps::{Endpoint, GapKind, Gaps};
use super::scope_callers::{Callers, Identity, Outcome};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Ignored,
    Started { epoch: u64, mode: Mode },
    Stopped(Summary),
}

/// Disjoint top-level Alter loop intervals. SyscallFault is inclusive of
/// dispatch timing, so the two ledgers must never simply be added together.
#[derive(Clone, Copy)]
pub(crate) enum EventKind {
    ReceiveGap,
    SyscallFault,
    OtherFault,
    Notification,
    ServiceRequest,
    PostDispatch,
    FaultContinueGap,
    ServiceReplyGap,
    MemoryFault,
    Continuation,
}
pub(crate) const EVENT_NAMES: [&str; 10] = [
    "receive-without-reply", "syscall-fault-inclusive", "other-fault",
    "notification", "service-request", "post-dispatch",
    "fault-continue-receive", "service-reply-receive", "memory-fault", "mmap-continuation",
];

/// Leaf stages only: their ledger is independent of enclosing dispatch/event
/// intervals and rejects nested/overlapping stages rather than double-counting.
#[derive(Clone, Copy)]
pub(crate) enum MmapPhase {
    FileStat, FileRemap, FileReserve, FileSource, FileSnapshot, FileCopy,
    FileStream, HardwareProtect, FileBookkeeping, AnonymousConstruct,
    AnonymousReserve, SourceFill, SourceFinish, ViewMaintenance,
    MemfdReserve, MemfdMetadata, SharedConstruct, MemfdPrivate,
}
pub(crate) const MMAP_PHASE_NAMES: [&str; 18] = [
    "file-stat", "file-remap", "file-reserve", "file-source", "file-snapshot", "file-copy",
    "file-stream", "hardware-protect", "file-bookkeeping", "anonymous-construct",
    "anonymous-reserve", "source-fill", "source-finish", "view-maintenance",
    "memfd-reserve", "memfd-metadata", "shared-construct", "memfd-private",
];

/// Inner shared-RAM construction leaves. Independent of the enclosing mmap
/// ledger, so their totals must never be added to SharedConstruct again.
#[derive(Clone, Copy)]
pub(crate) enum SharedPhase { SinglePage, BackingPages, AliasPages, PublishRights }
pub(crate) const SHARED_PHASE_NAMES: [&str; 4] = [
    "single-page", "backing-pages", "alias-pages", "publish-rights",
];

/// Independent, nonoverlapping exec, scalar write, open/read and DRM transfer leaves. Read bodies
/// include provider waits/copyout, never time parked after return. DRM copying
/// and publishing exclude one another; publishing is not native scanout time.
#[derive(Clone, Copy)]
pub(crate) enum IoPhase {
    OpenPath, OpenResolve, OpenInstall, OpenVirtual, OpenProvider,
    ReadPosix, ReadPosixCursor, ReadUnix, ReadPipe, ReadNetwork, ReadVirtual, ReadTerminal, ReadResource,
    WriteCopy, WritePosix, ExecStrings, ExecImage, ExecInterpreter,
    ExecReplaceShareable, ExecReplacePrivate, ExecInstall, ExecTrack, ExecStack,
    DrmClips, DrmSurface, DrmCopy, DrmPublish,
}
pub(crate) const IO_PHASE_NAMES: [&str; 27] = [
    "open-path", "open-resolve", "open-install", "open-virtual", "open-provider",
    "read-posix", "read-posix-cursor", "read-unix", "read-pipe", "read-network", "read-virtual",
    "read-terminal", "read-resource",
    "write-copy", "write-posix", "exec-strings", "exec-image", "exec-interpreter",
    "exec-replace-shareable", "exec-replace-private", "exec-install", "exec-track", "exec-stack",
    "drm-clips", "drm-surface", "drm-copy", "drm-publish",
];

/// Quantities, not timing samples. Copied bytes count completed stores, even
/// when a later page lookup or publication fails. No guest data is retained.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GraphicsTotals {
    pub regions: u64,
    pub full_regions: u64,
    pub pixels: u64,
    pub copied_bytes: u64,
    pub page_queries: u64,
    pub publishes: u64,
    pub publish_errors: u64,
    pub overflow: bool,
}

impl GraphicsTotals {
    const EMPTY: Self = Self {
        regions: 0, full_regions: 0, pixels: 0, copied_bytes: 0,
        page_queries: 0, publishes: 0, publish_errors: 0, overflow: false,
    };

    fn add(field: &mut u64, amount: u64, overflow: &mut bool) {
        if let Some(value) = field.checked_add(amount) {
            *field = value;
        } else {
            *field = u64::MAX;
            *overflow = true;
        }
    }
}

/// Supervisor requests issued while a command is being profiled.
/// A reply is the resulting placement, so false acknowledges a return.
/// Do not infer how many tasks actually changed CPUs from these counts.
#[derive(Clone, Copy, Default)]
pub(crate) struct Placement {
    pub number: usize,
    pub startup: bool,
    pub local: bool,
    pub accepted: u64,
    pub declined: u64,
    pub failed: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Routes {
    pub other: u64,
    pub fast: u64,
    pub saved: u64,
    pub private: u64,
    pub shared: u64,
    pub declined: u64,
    pub eligible: u64,
    pub longest: u8,
    pub handbacks: u64,
    pub local: u64,
}

impl Routes {
    const EMPTY: Self = Self { other: 0, fast: 0, saved: 0, private: 0, shared: 0, declined: 0,
        eligible: 0, longest: 0, handbacks: 0, local: 0 };
}

pub(crate) struct Controller {
    placements: Vec<Placement>,
    placement_overflow: bool,
    pub(crate) routes: Routes,
    // Dispatch and top-level events use independent ledgers because the
    // latter encloses the former. Never recreate either epoch on stop/cancel.
    ledger: Vec<Ledger>,
    completed: Option<(usize, Summary)>,
    clock: u64,
    gaps: Gaps,
    graphics: GraphicsTotals,
    // Shared constructors borrow Runtime immutably while peers are stopped.
    // Only this diagnostic ledger needs interior mutability; no runtime state
    // or timing authority is made mutable through the shared borrow.
    shared: RefCell<Vec<Ledger>>,
    callers: Callers,
}

pub(crate) const REPORT_MAGIC: u64 = 0x0031_5043_534e_414e;
pub(crate) const REPORT_BYTES: usize = 64 + (SYSCALLS + 1) * 16;
pub(crate) const MONOTONIC_NANOSECONDS: u64 = 2;

// The low byte identifies the source. Only the macro harness opts in to
// source 3. It rejects packets unless QMP reports this exact rate on every
// vCPU and the ledger bounds enclose the guest agent's own fenced reads.
pub(crate) const fn scope_clock(rate: Option<&str>) -> u64 {
    match rate {
        None => MONOTONIC_NANOSECONDS,
        Some(raw) => match u64::from_str_radix(raw, 10) {
            Ok(hz) if hz > 0 && hz <= u64::MAX >> 8 => (hz << 8) | 3,
            _ => panic!("invalid NANAMI_SCOPE_TSC_HZ"),
        },
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub(crate) const SCOPE_CLOCK: u64 = scope_clock(option_env!("NANAMI_SCOPE_TSC_HZ"));
#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
pub(crate) const SCOPE_CLOCK: u64 = MONOTONIC_NANOSECONDS;

// All ledgers in an epoch use the same clock. Never fall back between
// samples. Keep the timer closure lazy in the TSC build.
#[inline]
fn stamp(timer: impl FnOnce() -> Option<u64>) -> Option<u64> {
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    if SCOPE_CLOCK & 0xff == 3 {
        return nanoseconds(nanami_runtime::diagnostics::local_stamp()?, SCOPE_CLOCK >> 8);
    }
    timer()
}

/// Normalize a timer-service or calibrated diagnostic counter sample.
/// Failure invalidates timed records rather than inventing a rate or clamp.
pub(crate) fn nanoseconds(ticks: u64, rate: u64) -> Option<u64> {
    if rate == 0 { return None; }
    u64::try_from((ticks as u128 * 1_000_000_000) / rate as u128).ok()
}

impl Controller {
    pub(crate) const fn new() -> Self {
        Self { ledger: Vec::new(), completed: None, clock: 1, gaps: Gaps::new(), graphics: GraphicsTotals::EMPTY, shared: RefCell::new(Vec::new()), callers: Callers::new(),
            placements: Vec::new(), placement_overflow: false, routes: Routes::EMPTY }
    }

    /// Every supplied timestamp must come from the monotonic timer service,
    /// normalized by its advertised nonzero rate using nanoseconds().
    pub(crate) const fn monotonic() -> Self {
        Self { ledger: Vec::new(), completed: None, clock: SCOPE_CLOCK, gaps: Gaps::new(), graphics: GraphicsTotals::EMPTY, shared: RefCell::new(Vec::new()), callers: Callers::new(),
            placements: Vec::new(), placement_overflow: false, routes: Routes::EMPTY }
    }

    pub(crate) fn command(
        &mut self, owner: usize, name: &[u8], clock: impl FnOnce() -> Option<u64>,
    ) -> Result<Command, Error> {
        let name = name.split(|byte| *byte == 0).next().unwrap_or(&[]);
        let mode = match name {
            b"nscope.count" => Some(Mode::Count),
            b"nscope.time" => Some(Mode::Time),
            b"nscope.stop" => None,
            _ => return Ok(Command::Ignored),
        };
        if let Some(mode) = mode {
            if mode == Mode::Time { self.gaps.reserve_pairs()?; }
            if self.ledger.is_empty() {
                // No allocation or serial output during a placement request.
                self.placements.try_reserve_exact(64).map_err(|_| Error::NoMemory)?;
                self.ledger.try_reserve_exact(4).map_err(|_| Error::NoMemory)?;
                for _ in 0..4 { self.ledger.push(Ledger::new()); }
            }
            let shared = self.shared.get_mut();
            if shared.is_empty() {
                shared.try_reserve_exact(1).map_err(|_| Error::NoMemory)?;
                shared.push(Ledger::new());
            }
            let now = stamp(clock).ok_or(Error::MissingClock)?;
            let epoch = self.ledger[0].start(owner, mode, now)?;
            for index in 1..self.ledger.len() {
                if let Err(error) = self.ledger[index].start(owner, mode, now) {
                    for ledger in &mut self.ledger[..index] { let _ = ledger.cancel(owner); }
                    return Err(error);
                }
            }
            if let Err(error) = self.shared.get_mut()[0].start(owner, mode, now) {
                for ledger in &mut self.ledger { let _ = ledger.cancel(owner); }
                return Err(error);
            }
            self.completed = None;
            self.gaps.reset(mode == Mode::Time);
            self.graphics = GraphicsTotals::EMPTY;
            self.callers.reset();
            self.placements.clear();
            self.placement_overflow = false;
            self.routes = Routes::EMPTY;
            Ok(Command::Started { epoch, mode })
        } else {
            let ledger = self.ledger.first_mut().ok_or(Error::Inactive)?;
            let now = stamp(clock).ok_or(Error::MissingClock)?;
            let mut summary = ledger.stop(owner, now)?;
            for ledger in &mut self.ledger[1..] {
                let other = ledger.stop(owner, now)?;
                summary.valid &= other.valid && other.epoch == summary.epoch;
            }
            let shared = self.shared.get_mut()[0].stop(owner, now)?;
            summary.valid &= shared.valid && shared.epoch == summary.epoch;
            summary.valid &= self.gaps.valid;
            summary.valid &= !self.graphics.overflow && !self.placement_overflow;
            summary.valid &= self.callers.matches(self.ledger[0].totals());
            self.completed = Some((owner, summary));
            Ok(Command::Stopped(summary))
        }
    }

    pub(crate) fn sample(&self, clock: impl FnOnce() -> Option<u64>) -> Option<Sample> {
        let ledger = self.ledger.first()?;
        let now = if ledger.needs_clock() { stamp(clock) } else { None };
        ledger.sample(now)
    }

    pub(crate) fn record(
        &mut self, sample: Option<Sample>, number: usize, clock: impl FnOnce() -> Option<u64>,
    ) -> Result<(), Error> {
        let Some(sample) = sample else { return Ok(()); };
        let ledger = self.ledger.first_mut().ok_or(Error::StaleSample)?;
        let now = if ledger.needs_clock() { stamp(clock) } else { None };
        ledger.record(sample, number, now)
    }

    pub(crate) fn event_sample(&self, clock: impl FnOnce() -> Option<u64>) -> Option<Sample> {
        let ledger = self.ledger.get(1)?;
        let now = if ledger.needs_clock() { stamp(clock) } else { None };
        ledger.sample(now)
    }

    /// Count precisely the samples admitted by the ordinary dispatch ledger.
    /// The small name snapshot belongs to syscall entry, before exec/prctl or
    /// exit changes its task. No extra clock read or guest-data lookup occurs.
    pub(crate) fn record_attributed(&mut self, sample: Option<Sample>, number: usize,
        identity: Option<Identity>, outcome: Outcome, clock: impl FnOnce() -> Option<u64>) -> Result<(), Error>
    {
        let Some(sample) = sample else { return Ok(()); };
        let bucket = number.min(SYSCALLS);
        let before = self.totals().ok_or(Error::Inactive)?[bucket].ticks;
        self.record(Some(sample), number, clock)?;
        let elapsed = self.totals().ok_or(Error::Inactive)?[bucket].ticks - before;
        let Some(identity) = identity else {
            self.callers.missing_identity();
            return Err(Error::StaleSample);
        };
        self.callers.record(identity, number, outcome, elapsed)
    }

    pub(crate) fn caller_rows(&self) -> &[super::scope_callers::Row] { self.callers.rows() }

    pub(crate) fn record_event(
        &mut self, sample: Option<Sample>, kind: EventKind, clock: impl FnOnce() -> Option<u64>,
    ) -> Result<(), Error> {
        let Some(sample) = sample else { return Ok(()); };
        let ledger = self.ledger.get_mut(1).ok_or(Error::StaleSample)?;
        let now = if ledger.needs_clock() { stamp(clock) } else { None };
        ledger.record(sample, kind as usize, now)
    }

    pub(crate) fn event_totals(&self) -> Option<&[Total]> {
        Some(&self.ledger.get(1)?.totals()[..EVENT_NAMES.len()])
    }

    pub(crate) fn record_gap(
        &mut self, sample: Option<Sample>, kind: GapKind, from: Endpoint, to: Endpoint,
        clock: impl FnOnce() -> Option<u64>,
    ) -> Result<u64, Error> {
        if sample.is_none() { return Ok(0); }
        let event = match kind {
            GapKind::FaultContinue => EventKind::FaultContinueGap,
            GapKind::ServiceReply => EventKind::ServiceReplyGap,
            GapKind::NoReply => EventKind::ReceiveGap,
        };
        let ledger = self.ledger.get(1).ok_or(Error::StaleSample)?;
        let timed = ledger.needs_clock();
        let before = ledger.totals()[event as usize].ticks;
        self.record_event(sample, event, clock)?;
        if timed {
            let ns = self.ledger[1].totals()[event as usize].ticks - before;
            self.gaps.record(kind, ns, from, to);
            return Ok(ns);
        }
        Ok(0)
    }

    pub(crate) fn gap_observations(&mut self) -> &mut Gaps { &mut self.gaps }

    pub(crate) fn gaps(&self) -> &Gaps { &self.gaps }

    pub(crate) fn mmap_sample(&self, clock: impl FnOnce() -> Option<u64>) -> Option<Sample> {
        let ledger = self.ledger.get(2)?;
        let now = if ledger.needs_clock() { stamp(clock) } else { None };
        ledger.sample(now)
    }

    pub(crate) fn record_mmap(
        &mut self, sample: Option<Sample>, phase: MmapPhase, clock: impl FnOnce() -> Option<u64>,
    ) -> Result<(), Error> {
        let Some(sample) = sample else { return Ok(()); };
        let ledger = self.ledger.get_mut(2).ok_or(Error::StaleSample)?;
        let now = if ledger.needs_clock() { stamp(clock) } else { None };
        ledger.record(sample, phase as usize, now)
    }

    pub(crate) fn mmap_totals(&self) -> Option<&[Total]> {
        Some(&self.ledger.get(2)?.totals()[..MMAP_PHASE_NAMES.len()])
    }

    pub(crate) fn shared_sample(&self, clock: impl FnOnce() -> Option<u64>) -> Option<Sample> {
        let ledgers = self.shared.borrow();
        let ledger = ledgers.first()?;
        let now = if ledger.needs_clock() { stamp(clock) } else { None };
        ledger.sample(now)
    }

    pub(crate) fn record_shared(&self, sample: Option<Sample>, phase: SharedPhase,
        clock: impl FnOnce() -> Option<u64>) -> Result<(), Error>
    {
        let Some(sample) = sample else { return Ok(()); };
        let mut ledgers = self.shared.borrow_mut();
        let ledger = ledgers.first_mut().ok_or(Error::StaleSample)?;
        let now = if ledger.needs_clock() { stamp(clock) } else { None };
        ledger.record(sample, phase as usize, now)
    }

    pub(crate) fn shared_totals(&self) -> Option<[Total; 4]> {
        self.shared.borrow().first()?.totals()[..SHARED_PHASE_NAMES.len()].try_into().ok()
    }

    pub(crate) fn io_sample(&self, clock: impl FnOnce() -> Option<u64>) -> Option<Sample> {
        let ledger = self.ledger.get(3)?;
        let now = if ledger.needs_clock() { stamp(clock) } else { None };
        ledger.sample(now)
    }

    pub(crate) fn record_io(
        &mut self, sample: Option<Sample>, phase: IoPhase, clock: impl FnOnce() -> Option<u64>,
    ) -> Result<(), Error> {
        let Some(sample) = sample else { return Ok(()); };
        let ledger = self.ledger.get_mut(3).ok_or(Error::StaleSample)?;
        let now = if ledger.needs_clock() { stamp(clock) } else { None };
        ledger.record(sample, phase as usize, now)
    }

    pub(crate) fn io_totals(&self) -> Option<&[Total]> {
        Some(&self.ledger.get(3)?.totals()[..IO_PHASE_NAMES.len()])
    }

    // Count only supervisor observations. The receiver need not publish
    // or mutate any guest data. An installation is not a local completion.
    pub(crate) fn supervisor_entry(&mut self, utd: bool, fast: bool) {
        self.route(|r| if !utd { &mut r.other } else if fast { &mut r.fast } else { &mut r.saved });
    }

    pub(crate) fn receiver_attempt(&mut self, shared: bool, installed: bool) {
        self.route(|r| if !installed { &mut r.declined } else if shared { &mut r.shared } else { &mut r.private });
    }

    pub(crate) fn receiver_sample(&mut self, depth: u8) {
        if !self.scope_active() { return; }
        self.routes.longest = self.routes.longest.max(depth);
        self.route(|r| &mut r.eligible);
    }

    // The receiver reports its lifetime count on a normal handback.
    // A forced detach need not report. Never use this to authorize a reply.
    pub(crate) fn receiver_handback(&mut self, replies: u64) {
        if !self.scope_active() { return; }
        self.route(|r| &mut r.handbacks);
        match self.routes.local.checked_add(replies) {
            Some(count) => self.routes.local = count,
            None => self.placement_overflow = true,
        }
    }

    fn route(&mut self, select: impl FnOnce(&mut Routes) -> &mut u64) {
        if !self.scope_active() { return; }
        let slot = select(&mut self.routes);
        match slot.checked_add(1) {
            Some(count) => *slot = count,
            None => self.placement_overflow = true,
        }
    }

    pub(crate) fn placement(&mut self, number: usize, startup: bool, local: bool, reply: Option<bool>) {
        if !self.scope_active() { return; }
        let number = number.min(SYSCALLS);
        let rows = &mut self.placements;
        let index = match rows.iter().position(|p|
            p.number == number && p.startup == startup && p.local == local)
        {
            Some(i) => i,
            None if rows.len() < rows.capacity() => {
                rows.push(Placement { number, startup, local, ..Placement::default() });
                rows.len() - 1
            }
            None => {
                self.placement_overflow = true;
                return;
            }
        };
        let entry = &mut rows[index];
        let count = match reply {
            Some(placed) if placed == local => &mut entry.accepted,
            Some(_) => &mut entry.declined,
            None => &mut entry.failed,
        };
        match count.checked_add(1) {
            Some(value) => *count = value,
            None => self.placement_overflow = true,
        }
    }

    pub(crate) fn placements(&self) -> &[Placement] { &self.placements }

    fn scope_active(&self) -> bool {
        // Only inspect scope ownership: quantity collection needs no clock,
        // and must stop immediately on stop/cancel or owner retirement.
        self.ledger.first().is_some_and(|ledger| ledger.sample(None).is_some())
    }

    pub(crate) fn graphics_region(&mut self, width: usize, height: usize, full: bool) {
        if !self.scope_active() { return; }
        let g = &mut self.graphics;
        GraphicsTotals::add(&mut g.regions, 1, &mut g.overflow);
        GraphicsTotals::add(&mut g.full_regions, u64::from(full), &mut g.overflow);
        if let Some(pixels) = width.checked_mul(height).and_then(|n| u64::try_from(n).ok()) {
            GraphicsTotals::add(&mut g.pixels, pixels, &mut g.overflow);
        } else {
            g.overflow = true;
        }
    }

    pub(crate) fn graphics_copy(&mut self, bytes: u64, queries: u64) {
        if !self.scope_active() { return; }
        let g = &mut self.graphics;
        GraphicsTotals::add(&mut g.copied_bytes, bytes, &mut g.overflow);
        GraphicsTotals::add(&mut g.page_queries, queries, &mut g.overflow);
    }

    pub(crate) fn graphics_publish(&mut self, success: bool) {
        if !self.scope_active() { return; }
        let g = &mut self.graphics;
        GraphicsTotals::add(&mut g.publishes, 1, &mut g.overflow);
        GraphicsTotals::add(&mut g.publish_errors, u64::from(!success), &mut g.overflow);
    }

    pub(crate) fn graphics_totals(&self) -> &GraphicsTotals { &self.graphics }

    pub(crate) fn retire(&mut self, owner: usize) -> bool {
        if self.completed.is_some_and(|(expected, _)| expected == owner) {
            self.completed = None;
        }
        let cancelled = self.ledger.first_mut().is_some_and(|ledger| ledger.cancel(owner).is_ok());
        if cancelled {
            for ledger in &mut self.ledger[1..] { let _ = ledger.cancel(owner); }
            if let Some(ledger) = self.shared.get_mut().first_mut() { let _ = ledger.cancel(owner); }
        }
        cancelled
    }

    /// Bounded owned LE packet, copied with the ordinary checked guest writer.
    /// No native address, mapping authority or pointer is placed in the packet.
    pub(crate) fn report(&self, owner: usize) -> Result<Vec<u8>, Error> {
        let (expected, summary) = self.completed.ok_or(Error::Inactive)?;
        if owner != expected {
            return Err(Error::NotOwner);
        }
        let mut packet = Vec::new();
        packet.try_reserve_exact(REPORT_BYTES).map_err(|_| Error::NoMemory)?;
        let mode = if summary.mode == Mode::Count { 0 } else { 1 };
        for value in [REPORT_MAGIC, summary.epoch, mode, summary.start, summary.end,
                      u64::from(summary.valid), (SYSCALLS + 1) as u64,
                      self.clock] {
            packet.extend_from_slice(&value.to_le_bytes());
        }
        let rows = self.totals().ok_or(Error::Inactive)?;
        for row in rows {
            packet.extend_from_slice(&row.calls.to_le_bytes());
            packet.extend_from_slice(&row.ticks.to_le_bytes());
        }
        Ok(packet)
    }

    pub(crate) fn totals(&self) -> Option<&[Total; SYSCALLS + 1]> {
        self.ledger.first().map(Ledger::totals)
    }
}
