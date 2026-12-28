//! Local recovery for a new Coffee Lake RCS page fault. The machine
//! starts with recovery disabled. A reset is never proof of execution.
//! Keep all DMA pinned until the domain reset and queue setup read back.
use super::*;
use nanami_uapi::{
    gpu::renderer::StallReason,
    intel_graphics::{Generation, Platform},
};

const FAULT: Word = 0x4094;
const MODE: Word = 0x209c;
const STOP: u32 = 1 << 8;
const IDLE: u32 = 1 << 9;

#[derive(Default, Clone, Copy)]
pub(super) enum Recovery {
    #[default]
    Disabled,
    Armed(Topology),
    Verify(Topology),
}

impl Counters {
    /// Call only after the initial MI and Mesa readbacks both pass.
    pub fn enable_recovery(&self, topology: &Topology) {
        if topology.platform == Platform::Gen9(Generation::CoffeeLake) {
            self.recovery.set(Recovery::Armed(*topology));
        }
    }

    /// A sticky fault from a previous job cannot authorize a reset.
    pub(super) fn watch(&self, regs: &impl Registers) -> Option<Topology> {
        match self.recovery.get() {
            Recovery::Armed(topology) if regs.read(FAULT) & 1 == 0 => Some(topology),
            _ => None,
        }
    }

    /// Called outside the ICD, after restoring the trusted handle table.
    /// No untrusted producer can submit between a reset and these probes.
    pub fn recheck<E: exec::Engine>(
        &self, vm: &mut Resident<E>,
        mesa: impl FnOnce(&mut Resident<E>) -> Result<(), RequestError>,
    ) -> Result<bool, RequestError> {
        let Recovery::Verify(topology) = self.recovery.get() else { return Ok(false) };
        self.recovery.set(Recovery::Disabled);
        let result = (|| {
            if !vm.home_drained() { return Err(RequestError::Protocol); }
            exercise(vm, self)?;
            mesa(vm)?;
            if !vm.home_drained() { return Err(RequestError::Protocol); }
            Ok(true)
        })();
        if result.is_err() {
            vm.quarantine();
        } else {
            self.enable_recovery(&topology);
        }
        result
    }
}

pub(super) fn candidate(stall: Option<QueueStall>) -> bool {
    matches!(stall, Some(QueueStall {
        reason: StallReason::Timeout,
        fence: false, context_saved: false, idle: false,
        address_fault: true, engine_error: false, unreadable: false, ..
    }))
}

/// The native controller holds the primary forcewake references throughout
/// the service lifetime. Never borrow a firmware or auxiliary reference.
fn owned(regs: &impl Registers) -> Result<(), RequestError> {
    for register in [0xa188, 0x130044, 0xa278, 0xd84] {
        let value = regs.read(register);
        if value == u32::MAX || value & 1 == 0 {
            return Err(RequestError::Protocol);
        }
    }
    Sources::check(regs)
}

/// Never reset a progressing batch, even after READY_TO_RESET. Observe both
/// halves of ACTHD and BBADDR as well as the outer ring, CSB, fault address
/// and INSTDONE. This state is private to the driver, including GPU addresses.
#[derive(PartialEq, Eq)]
struct Stopped([u32; 15]);

impl Stopped {
    fn read(regs: &impl Registers, fault: u32) -> Result<Self, RequestError> {
        let snapshot = [
            0x2034, 0x2030, 0x203c, 0x2074, 0x205c, 0x2140, 0x2168,
            0x206c, 0x2238, 0x23a0, 0x2234, 0x4b10, 0x4b14, FAULT, MODE,
        ].map(|offset| regs.read(offset));
        let [head, tail, ctl, .., csb, _, _, high, current, mode] = snapshot;
        if snapshot.contains(&u32::MAX)
            || head & 0x1ffffc == tail & 0x1ffffc
            || ctl & 1 == 0
            || csb & 7 >= 6
            || high & (1 << 4) != 0 // global translation
            || current != fault || fault & 0x7007 != 1 // valid RCS page fault
            || mode & (STOP | IDLE) != STOP
            || regs.read(0x20b0) != 0 || regs.read(0x20b8) != 0
        {
            return Err(RequestError::Protocol);
        }
        Ok(Self(snapshot))
    }

    fn still(&self, regs: &impl Registers, fault: u32) -> Result<(), RequestError> {
        if Self::read(regs, fault)? != *self {
            return Err(RequestError::Transport);
        }
        Ok(())
    }
}

pub(super) fn restart(
    regs: &mut impl Registers, queue: &mut Queue, timer: Word, topology: &Topology,
) -> Result<(), RequestError> {
    owned(regs)?;
    let engine = Streamer::Render;
    let fault = regs.read(FAULT);
    engine.stop(regs)?;
    if !queue.active(regs) {
        return Err(RequestError::Protocol);
    }
    let stopped = Stopped::read(regs, fault)?;
    for _ in 0..50 {
        nanami_client::timer::timer_service_sleep_milliseconds(timer, 1)?;
        stopped.still(regs, fault)?;
    }
    engine.reset_checked(regs, timer, |regs| {
        owned(regs)?;
        if !queue.active(regs) {
            return Err(RequestError::Protocol);
        }
        stopped.still(regs, fault)
    })?;
    owned(regs)?;
    if regs.read(0x941c) != 0 || regs.read(0x20d0) & 7 != 0
        || regs.read(0x203c) & 1 != 0
    {
        return Err(RequestError::Protocol);
    }
    // Clear only the matching fault. Do not consume a new GT fault.
    let current = regs.read(FAULT);
    if current == fault {
        regs.write(FAULT, fault & !1);
    }
    if regs.read(FAULT) & 1 != 0 {
        return Err(RequestError::Protocol);
    }
    let mut stage = StartupFailure::Workarounds;
    configure(regs, timer, topology, &mut stage)?;
    queue.program(regs, &mut stage)?;
    let mode = regs.read(MODE);
    if mode == u32::MAX || mode & (STOP | IDLE) != IDLE {
        return Err(RequestError::Protocol);
    }
    owned(regs)
}
