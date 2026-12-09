//! Feature-gated observer control; ledgers live for the event-loop lifetime.
use alloc::vec::Vec;
use super::syscall_scope::{Error, Ledger, Mode, Sample, Summary, Total, SYSCALLS};
use super::scope_gaps::{Endpoint, GapKind, Gaps};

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
}
pub(crate) const MMAP_PHASE_NAMES: [&str; 14] = [
    "file-stat", "file-remap", "file-reserve", "file-source", "file-snapshot", "file-copy",
    "file-stream", "hardware-protect", "file-bookkeeping", "anonymous-construct",
    "anonymous-reserve", "source-fill", "source-finish", "view-maintenance",
];

/// Independent, nonoverlapping open leaves and valid-FD read-dispatch bodies.
/// Read bodies include provider waits/copyout, never time parked after return.
#[derive(Clone, Copy)]
pub(crate) enum IoPhase {
    OpenPath, OpenResolve, OpenInstall, OpenVirtual, OpenProvider,
    ReadPosix, ReadPosixCursor, ReadUnix, ReadPipe, ReadNetwork, ReadVirtual, ReadTerminal, ReadResource,
}
pub(crate) const IO_PHASE_NAMES: [&str; 13] = [
    "open-path", "open-resolve", "open-install", "open-virtual", "open-provider",
    "read-posix", "read-posix-cursor", "read-unix", "read-pipe", "read-network", "read-virtual",
    "read-terminal", "read-resource",
];

pub(crate) struct Controller {
    // Dispatch and top-level events use independent ledgers because the
    // latter encloses the former. Never recreate either epoch on stop/cancel.
    ledger: Vec<Ledger>,
    completed: Option<(usize, Summary)>,
    clock: u64,
    gaps: Gaps,
}

pub(crate) const REPORT_MAGIC: u64 = 0x0031_5043_534e_414e;
pub(crate) const REPORT_BYTES: usize = 64 + (SYSCALLS + 1) * 16;
pub(crate) const MONOTONIC_NANOSECONDS: u64 = 2;

/// Normalize a timer-service sample, never an uncalibrated CPU counter.
/// Failure invalidates timed records rather than inventing a rate or clamp.
pub(crate) fn nanoseconds(ticks: u64, rate: u64) -> Option<u64> {
    if rate == 0 { return None; }
    u64::try_from((ticks as u128 * 1_000_000_000) / rate as u128).ok()
}

impl Controller {
    pub(crate) const fn new() -> Self {
        Self { ledger: Vec::new(), completed: None, clock: 1, gaps: Gaps::new() }
    }

    /// Every supplied timestamp must come from the monotonic timer service,
    /// normalized by its advertised nonzero rate using nanoseconds().
    pub(crate) const fn monotonic() -> Self {
        Self { ledger: Vec::new(), completed: None, clock: MONOTONIC_NANOSECONDS, gaps: Gaps::new() }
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
            if self.ledger.is_empty() {
                self.ledger.try_reserve_exact(4).map_err(|_| Error::NoMemory)?;
                for _ in 0..4 { self.ledger.push(Ledger::new()); }
            }
            let now = clock().ok_or(Error::MissingClock)?;
            let epoch = self.ledger[0].start(owner, mode, now)?;
            for index in 1..self.ledger.len() {
                if let Err(error) = self.ledger[index].start(owner, mode, now) {
                    for ledger in &mut self.ledger[..index] { let _ = ledger.cancel(owner); }
                    return Err(error);
                }
            }
            self.completed = None;
            self.gaps = Gaps::new();
            Ok(Command::Started { epoch, mode })
        } else {
            let ledger = self.ledger.first_mut().ok_or(Error::Inactive)?;
            let now = clock().ok_or(Error::MissingClock)?;
            let mut summary = ledger.stop(owner, now)?;
            for ledger in &mut self.ledger[1..] {
                let other = ledger.stop(owner, now)?;
                summary.valid &= other.valid && other.epoch == summary.epoch;
            }
            summary.valid &= self.gaps.valid;
            self.completed = Some((owner, summary));
            Ok(Command::Stopped(summary))
        }
    }

    pub(crate) fn sample(&self, clock: impl FnOnce() -> Option<u64>) -> Option<Sample> {
        let ledger = self.ledger.first()?;
        let now = if ledger.needs_clock() { clock() } else { None };
        ledger.sample(now)
    }

    pub(crate) fn record(
        &mut self, sample: Option<Sample>, number: usize, clock: impl FnOnce() -> Option<u64>,
    ) -> Result<(), Error> {
        let Some(sample) = sample else { return Ok(()); };
        let ledger = self.ledger.first_mut().ok_or(Error::StaleSample)?;
        let now = if ledger.needs_clock() { clock() } else { None };
        ledger.record(sample, number, now)
    }

    pub(crate) fn event_sample(&self, clock: impl FnOnce() -> Option<u64>) -> Option<Sample> {
        let ledger = self.ledger.get(1)?;
        let now = if ledger.needs_clock() { clock() } else { None };
        ledger.sample(now)
    }

    pub(crate) fn record_event(
        &mut self, sample: Option<Sample>, kind: EventKind, clock: impl FnOnce() -> Option<u64>,
    ) -> Result<(), Error> {
        let Some(sample) = sample else { return Ok(()); };
        let ledger = self.ledger.get_mut(1).ok_or(Error::StaleSample)?;
        let now = if ledger.needs_clock() { clock() } else { None };
        ledger.record(sample, kind as usize, now)
    }

    pub(crate) fn event_totals(&self) -> Option<&[Total]> {
        Some(&self.ledger.get(1)?.totals()[..EVENT_NAMES.len()])
    }

    pub(crate) fn record_gap(
        &mut self, sample: Option<Sample>, kind: GapKind, from: Endpoint, to: Endpoint,
        clock: impl FnOnce() -> Option<u64>,
    ) -> Result<(), Error> {
        if sample.is_none() { return Ok(()); }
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
        }
        Ok(())
    }

    pub(crate) fn gaps(&self) -> &Gaps { &self.gaps }

    pub(crate) fn mmap_sample(&self, clock: impl FnOnce() -> Option<u64>) -> Option<Sample> {
        let ledger = self.ledger.get(2)?;
        let now = if ledger.needs_clock() { clock() } else { None };
        ledger.sample(now)
    }

    pub(crate) fn record_mmap(
        &mut self, sample: Option<Sample>, phase: MmapPhase, clock: impl FnOnce() -> Option<u64>,
    ) -> Result<(), Error> {
        let Some(sample) = sample else { return Ok(()); };
        let ledger = self.ledger.get_mut(2).ok_or(Error::StaleSample)?;
        let now = if ledger.needs_clock() { clock() } else { None };
        ledger.record(sample, phase as usize, now)
    }

    pub(crate) fn mmap_totals(&self) -> Option<&[Total]> {
        Some(&self.ledger.get(2)?.totals()[..MMAP_PHASE_NAMES.len()])
    }

    pub(crate) fn io_sample(&self, clock: impl FnOnce() -> Option<u64>) -> Option<Sample> {
        let ledger = self.ledger.get(3)?;
        let now = if ledger.needs_clock() { clock() } else { None };
        ledger.sample(now)
    }

    pub(crate) fn record_io(
        &mut self, sample: Option<Sample>, phase: IoPhase, clock: impl FnOnce() -> Option<u64>,
    ) -> Result<(), Error> {
        let Some(sample) = sample else { return Ok(()); };
        let ledger = self.ledger.get_mut(3).ok_or(Error::StaleSample)?;
        let now = if ledger.needs_clock() { clock() } else { None };
        ledger.record(sample, phase as usize, now)
    }

    pub(crate) fn io_totals(&self) -> Option<&[Total]> {
        Some(&self.ledger.get(3)?.totals()[..IO_PHASE_NAMES.len()])
    }

    pub(crate) fn retire(&mut self, owner: usize) -> bool {
        if self.completed.is_some_and(|(expected, _)| expected == owner) {
            self.completed = None;
        }
        let cancelled = self.ledger.first_mut().is_some_and(|ledger| ledger.cancel(owner).is_ok());
        if cancelled {
            for ledger in &mut self.ledger[1..] { let _ = ledger.cancel(owner); }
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
                      self.clock /* 1: unverified local ticks; 2: monotonic nanoseconds */] {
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
