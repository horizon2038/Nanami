//! Broadwell and Gen9 render command streamer. Only a trusted, in-process producer
//! may follow the MI readback test on the private queue.
extern crate alloc;
#[path = "rcs/demand.rs"]
mod demand;
#[path = "rcs/frequency.rs"]
mod frequency;
#[path = "rcs/recovery.rs"]
mod recovery;
use recovery::Recovery;
use crate::{
    blt,
    exec::{self, Binding, Completion, ExecBuffer, Outcome, Point, Retirement},
    execlist::{PollStart, Queue, Streamer},
    gen9::{Registers, PAGE_BYTES},
    mesa::Resident,
    softpin::{ADDRESS_48, PINNED, WRITE},
    topology::Topology,
};
use nanami_runtime::{RequestError, Word};
use core::cell::Cell;
use nanami_uapi::gpu::renderer::{Activity, QueueFault, QueueStall, QueueTiming, StartupFailure};

const MI_STORE_DATA_IMM: u32 = (0x20 << 23) | 2;
const MI_BATCH_BUFFER_END: u32 = 0x0a << 23;
const FIRST: u32 = 0x9bd6_e128;
const LAST: u32 = !FIRST;

const MASTER_IRQ: Word = 0x44200;
const MASTER_ENABLE: u32 = 1 << 31;
const GT_IMR: Word = 0x44304;
const GT_IIR: Word = 0x44308;
const GT_IER: Word = 0x4430c;
const RCS_IMR: Word = 0x20a8;
const USER_INTERRUPT: u32 = 1;

pub trait Message {
    /// False only when direct MSI is unavailable and no route was changed.
    fn enable(&mut self) -> Result<bool, RequestError>;
    fn wait(&mut self, timer: Word, active: &dyn Fn() -> bool) -> Result<(), RequestError>;
    fn disable(&mut self) -> Result<(), RequestError>;
}

pub enum Probe<'a> {
    Poll,
    Interrupt(&'a mut dyn Message),
    Auto(&'a mut dyn Message),
}

impl<'a> Probe<'a> {
    fn start(
        self, regs: &impl Registers, broadwell: bool,
    ) -> Result<Option<&'a mut dyn Message>, RequestError> {
        let required = matches!(self, Self::Interrupt(_));
        let message = match self {
            Self::Poll => return Ok(None),
            Self::Interrupt(msg) | Self::Auto(msg) => msg,
        };
        // Never proceed over an active master, pending GT0 or a conflicting
        // render interrupt. Check the rest of the chip once at takeover.
        Sources::check(regs)?;
        if let Some((ier, bits)) = Sources::conflict(regs, broadwell) {
            nanami_runtime::println!(
                "[intel-graphics] MSI unavailable register={:#x} bits={:#x}", ier, bits
            );
        } else if message.enable().inspect_err(|error| {
            nanami_runtime::println!("[intel-graphics] RCS MSI setup failed: {}", error);
        })? {
            return Ok(Some(message));
        }
        if required {
            return Err(RequestError::Unsupported);
        }
        nanami_runtime::println!("[intel-graphics] using bounded RCS completion polling");
        Ok(None)
    }
}

struct Sources {
    previous_mask: u32,
}

impl Sources {
    /// The Gen8/9 master gates GT, display, PCH and power events together
    /// (SKL PRM vol. 12 pp. 139-140). Even with no pending interrupt now,
    /// an enabled and unmasked foreign source could signal the RCS vector
    /// later. Leave those registers alone. We own only RCS and GT0.
    fn conflict(regs: &impl Registers, broadwell: bool) -> Option<(Word, u32)> {
        // On Gen9, entering DC5/6 can turn off GT interrupt delivery.
        // Do not change the inherited DMC policy to obtain an IRQ.
        if !broadwell {
            let dc = regs.read(0x45504) & 3;
            if dc != 0 {
                return Some((0x45504, dc));
            }
        }
        // Pipe A is always on. B and C share Broadwell's display well
        // or Gen9 power well 2. Both report state at CTL2 bit 30.
        let wells = regs.read(0x45404);
        if wells == u32::MAX {
            return Some((0x45404, wells));
        }
        for ier in [
            0x4431c, 0x4432c, 0x4433c, // GT1, GT2, GT3
            0x4440c, 0x4441c, 0x4442c, // display pipes A, B, C
            0x4444c, 0x4446c, 0x444ec, 0xc400c, // port, misc, PCU, PCH
        ] {
            if matches!(ier, 0x4441c | 0x4442c) && wells & (1 << 30) == 0 {
                continue;
            }
            let enabled = regs.read(ier);
            if enabled != 0 {
                let unmasked = enabled & !regs.read(ier - 8);
                if unmasked != 0 {
                    return Some((ier, unmasked));
                }
            }
        }
        None
    }

    fn check(regs: &impl Registers) -> Result<(), RequestError> {
        // Never claim an active master or clear another engine's events.
        let master = regs.read(MASTER_IRQ);
        let enable = regs.read(GT_IER);
        let pending = regs.read(GT_IIR);
        let mask = regs.read(RCS_IMR);
        if master != 0 || enable != 0 || pending != 0 || mask & USER_INTERRUPT == 0 {
            nanami_runtime::println!(
                "[intel-graphics] IRQ busy master={:#x} enable={:#x} pending={:#x} rcs-mask={:#x}",
                master, enable, pending, mask
            );
            return Err(RequestError::Unsupported);
        }
        Ok(())
    }

    fn arm(regs: &mut impl Registers) -> Result<Self, RequestError> {
        Self::check(regs)?;
        let sources = Self {
            previous_mask: regs.read(GT_IMR),
        };
        regs.write(RCS_IMR, !USER_INTERRUPT);
        regs.write(GT_IMR, !USER_INTERRUPT);
        regs.write(GT_IER, USER_INTERRUPT);
        regs.write(MASTER_IRQ, MASTER_ENABLE);
        if regs.read(MASTER_IRQ) != MASTER_ENABLE
            || regs.read(GT_IER) != USER_INTERRUPT
            || regs.read(RCS_IMR) & USER_INTERRUPT != 0
            || regs.read(GT_IMR) & USER_INTERRUPT != 0
        {
            let _ = sources.disarm(regs, false);
            return Err(RequestError::Protocol);
        }
        Ok(sources)
    }

    fn disarm(self, regs: &mut impl Registers, retired: bool) -> Result<(), RequestError> {
        regs.write(MASTER_IRQ, 0);
        let master = regs.read(MASTER_IRQ);
        regs.write(RCS_IMR, u32::MAX);
        regs.write(GT_IER, 0);
        let pending = regs.read(GT_IIR);
        if pending != u32::MAX && pending & USER_INTERRUPT != 0 {
            regs.write(GT_IIR, USER_INTERRUPT);
        }
        let remaining = regs.read(GT_IIR);
        regs.write(GT_IMR, self.previous_mask);
        let restored = regs.read(GT_IMR);
        if master & MASTER_ENABLE != 0
            || pending & !USER_INTERRUPT != 0
            || (retired && pending != USER_INTERRUPT)
            || remaining & USER_INTERRUPT != 0
            || restored != self.previous_mask
        {
            nanami_runtime::println!(
                "[intel-graphics] IRQ restore failed master={:#x} pending={:#x} remaining={:#x} mask={:#x} expected={:#x}",
                master, pending, remaining, restored, self.previous_mask
            );
            return Err(RequestError::Protocol);
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Counters {
    recovery: Cell<Recovery>,
    pub activity: Cell<Activity>,
    pub timing: Cell<QueueTiming>,
    stall: Cell<Option<QueueStall>>,
    frequency: Cell<frequency::Sampler>,
    pub last_memory: Cell<Option<nanami_uapi::gpu::renderer::BufferMemory>>,
    pub memory_failure: Cell<Option<StartupFailure>>,
}

impl Counters {
    /// Available even when the boot probe failed and no client can open
    /// a context. These reads must never touch MMIO on a stopped engine.
    pub fn query(&self, args: [Word; 4]) -> Option<(Word, Word)> {
        use nanami_uapi::gpu::venus;
        match args {
            [venus::ACTIVITY, 0, 0, 0] => Some(self.activity.get().encode()),
            [venus::QUEUE_TIMING, 0, 0, 0] => Some(self.timing.get().encode()),
            [venus::QUEUE_STALL, 0, 0, 0] => self.stall.get().map(QueueStall::encode),
            [venus::QUEUE_FREQUENCY, 0, 0, 0] => self.frequency.get().snapshot().map(|s| s.encode()),
            _ => None,
        }
    }

    fn record(&self, sample: crate::execlist::RetirementTime) {
        let mut timing = self.timing.get();
        // Stop updating the whole tuple if any counter would overflow.
        let Some(count) = timing.samples.checked_add(1) else { return };
        let Some(total) = timing.total_ns.checked_add(sample.elapsed_ns as u64) else { return };
        timing.total_ns = total;
        timing.samples = count;
        timing.delayed += u32::from(sample.delayed);
        self.timing.set(timing);
    }
}

pub struct RenderEngine<'a, 'b, R> {
    regs: &'a mut R,
    queue: Queue,
    timer: Word,
    message: Option<&'b mut dyn Message>,
    counters: &'a Counters,
}

impl<R: Registers> exec::Engine for RenderEngine<'_, '_, R> {
    const CLIENT_USAGE: bool = true;
    fn usage(&self, owner: &alloc::rc::Rc<()>) -> Option<nanami_uapi::gpu::renderer::ClientUsage> {
        self.queue.usage(owner)
    }

    fn select(&mut self, owner: &alloc::rc::Rc<()>) -> Result<(), RequestError> {
        if matches!(self.counters.recovery.get(), Recovery::Verify(_)) {
            return Err(RequestError::Transport);
        }
        self.queue.select_render(owner)
    }

    fn tables(&mut self) -> &mut crate::ppgtt::PageTables {
        &mut self.queue.tables
    }

    fn post(&mut self, batch: Word, owner: &alloc::rc::Rc<()>) -> Retirement {
        let regs = &mut *self.regs;
        let queue = &mut self.queue;
        let timer = self.timer;
        let commands = match queue.render_commands(owner, batch) {
            Ok(commands) => commands,
            Err(error) => return Retirement::Rejected(error),
        };
        // Driver-local telemetry. Count only after the final ELSP write,
        // and separately after CSB save, fence and idle all agree.
        let mut stats = self.counters.activity.get();
        let mut posted = || {
            stats.submitted = stats.submitted.saturating_add(1);
            PollStart::Submission
        };
        let watch = self.counters.watch(regs);
        let (retirement, delivery, restored) = match self.message.as_deref_mut() {
            None => (queue.submit(regs, commands.words(false), |_| posted()), Ok(()), true),
            Some(message) => {
                let sources = match Sources::arm(regs) {
                    Ok(sources) => sources,
                    Err(error) => {
                        // The descriptor never reached ELSP.
                        self.counters.activity.set(Activity { fault: QueueFault::InterruptArm, ..stats });
                        return Retirement::Rejected(error);
                    }
                };
                let mut delivery = Err(RequestError::Transport);
                let retired = queue.submit(regs, commands.words(true), |active| {
                    posted();
                    delivery = message.wait(timer, active);
                    if delivery.is_ok() { PollStart::Interrupt } else { PollStart::MissedInterrupt }
                });
                let source = sources.disarm(regs, retired.is_ok());
                // A batch that never reached MI_USER_INTERRUPT also
                // lacks a message. Only diagnose delivery after retirement.
                if let (Ok(_), Err(error)) = (&retired, &delivery) {
                    nanami_runtime::println!(
                        "[intel-graphics] RCS MSI delivery failed: {} retired=true irq-source={}",
                        error, source.is_ok()
                    );
                }
                let restored = source.is_ok();
                (retired, delivery.and(source), restored)
            }
        };
        match retirement {
            Err(error) => {
                self.counters.stall.set(queue.stall);
                if let Some(topology) = watch.filter(|_| restored && recovery::candidate(queue.stall)) {
                    self.counters.recovery.set(Recovery::Disabled);
                    match recovery::restart(regs, queue, timer, &topology) {
                        Ok(()) => {
                            self.counters.activity.set(Activity { fault: QueueFault::EngineReset, ..stats });
                            self.counters.recovery.set(Recovery::Verify(topology));
                            return Retirement::Reset(error);
                        }
                        Err(reason) => {
                            nanami_runtime::println!("[intel-graphics] RCS recovery refused: {}", reason);
                            self.counters.activity.set(Activity { fault: QueueFault::RetirementUnknown, ..stats });
                            return Retirement::Uncertain(error);
                        }
                    }
                }
                let reset = queue.stop_and_reset(regs);
                stats.fault = if reset.is_ok() { QueueFault::EngineReset } else { QueueFault::RetirementUnknown };
                self.counters.activity.set(stats);
                nanami_runtime::println!("[intel-graphics] RCS timeout reset={:?}", reset);
                return Retirement::Uncertain(error);
            }
            Ok(Some(sample)) => self.counters.record(sample),
            Ok(None) => {}
        }
        // A lost MSI fails the probe even when the fence and context
        // save permit unbinding. Never reset an already retired streamer.
        // Sample the first completed batch and then one in 32. Keep
        // MMIO outside the timed portion, before releasing forcewake.
        if stats.completed % 32 == 0 {
            let mut sample = self.counters.frequency.get();
            sample.record(regs);
            self.counters.frequency.set(sample);
        }
        stats.completed = stats.completed.saturating_add(1);
        if delivery.is_err() {
            stats.fault = QueueFault::InterruptDelivery;
        } else if stats.interrupt_mode {
            stats.interrupts = stats.interrupts.saturating_add(1);
        }
        self.counters.activity.set(stats);
        match delivery {
            Ok(()) => Retirement::Retired,
            Err(error) => Retirement::Rejected(error),
        }
    }
}

/// Require full retirement of the platform's engine inventory at boot.
/// The live blitter owns the GT/render forcewake references.
pub fn probe(
    regs: &mut impl Registers,
    entries: Word,
    timer: Word,
    topology: &Topology,
    owner: &blt::Engine,
    mode: Probe,
) -> Result<(), RequestError> {
    let queue = prepare(regs, entries, timer, topology, owner)?;
    let counters = Counters::default();
    with_device(regs, queue, timer, mode, 2 * PAGE_BYTES, &counters, |_| Ok(()))?;
    nanami_runtime::println!(
        "[intel-graphics] Gen9 RCS PPGTT batch write and completion verified msi={}",
        counters.activity.get().interrupt_mode
    );
    Ok(())
}

pub fn prepare(
    regs: &mut impl Registers,
    entries: Word,
    timer: Word,
    topology: &Topology,
    owner: &blt::Engine,
) -> Result<Queue, RequestError> {
    let policy = owner.render_policy(regs)?;
    prepare_awake(regs, entries, timer, topology, policy, &mut StartupFailure::Engine)
}

/// Only after a quiescent GT retirement. Forcewake must remain held
/// throughout the lifetime of this queue, independently of BCS.
pub(super) fn prepare_awake(
    regs: &mut impl Registers,
    entries: Word,
    timer: Word,
    topology: &Topology,
    policy: u64,
    stage: &mut StartupFailure,
) -> Result<Queue, RequestError> {
    *stage = StartupFailure::Engine;
    let base = Streamer::Render.base();
    let config = crate::execlist::render::Policy::new(topology)?;
    if regs.read(base + 0x3c) & 1 != 0
        || regs.read(base + 0xd0) & 7 != 0
        || regs.read(0x941c) != 0
    {
        return Err(RequestError::Unsupported);
    }
    configure(regs, timer, topology, stage)?;
    Queue::new(regs, entries, timer, policy, Some(config), stage)
}

fn configure(
    regs: &mut impl Registers, timer: Word, topology: &Topology, stage: &mut StartupFailure,
) -> Result<(), RequestError> {
    *stage = StartupFailure::Workarounds;
    match topology.platform {
        crate::topology::Platform::Broadwell => initialize_broadwell(regs, timer)?,
        crate::topology::Platform::Gen9(generation) => {
            initialize_gen9(regs, topology, generation)?;
            *stage = StartupFailure::BatchRegisters;
            initialize_batch_registers(regs, generation)?;
            *stage = StartupFailure::ObjectPolicy;
            initialize_cache_policy(regs)?;
        }
    }
    Ok(())
}

/// Broadwell uses inline memory object controls. The Gen9 MOCS and L3
/// tables must never be touched here. These are GT-only workarounds
/// from i915 intel_clock_gating.c, without any display register changes.
fn initialize_broadwell(regs: &mut impl Registers, timer: Word) -> Result<(), RequestError> {
    use crate::gen9::update;
    update(regs, 0x4090, 0, 1 << 6)?; // SOL/VF arbitration
    update(regs, 0x20a0, (1 << 19) | (1 << 15), 0)?; // VS/DS refcount
    regs.write(0x2050, (1 << 28) | (1 << 12)); // semaphore idle message
    update(regs, 0x9430, 0, 1 << 14)?; // SDE unit clock gating
    update(regs, 0x9400, 0, 1 << 16)?; // EU TC unit clock gating

    // Disable DOP gating temporarily to program the L3 priority credits.
    // Delay the restoration by at least 100 GT clocks. This is boot-only.
    let gating = update(regs, 0x9424, 1, 0)?;
    let credits = update(regs, 0xb100, 0x3ff << 14, (15 << 19) | (1 << 14));
    let delay = nanami_client::timer::timer_service_sleep_milliseconds(timer, 1);
    regs.write(0x9424, gating);
    if regs.read(0x9424) & 1 != gating & 1 { return Err(RequestError::Protocol); }
    credits.and(delay)
}

/// GT and engine workarounds from Linux v6.12 intel_workarounds.c.
/// Runs once after reset, before the MOCS reads and the first render job.
/// Display sharing is restricted to linear, uncompressed surfaces, so we
/// never reprogram the inherited display compression hash here.
fn initialize_gen9(
    regs: &mut impl Registers,
    topology: &Topology,
    generation: nanami_uapi::intel_graphics::Generation,
) -> Result<(), RequestError> {
    use crate::gen9::update;
    use nanami_uapi::intel_graphics::Generation;
    // Steer multicast reads to a real slice/subslice, including GT3/GT4
    // configurations with fused-off instances. Keep broadcast writes.
    let slice = topology.slices().trailing_zeros();
    let subslice = topology.subslices().trailing_zeros();
    update(regs, 0xfdc, 15 << 24, (slice << 26) | (subslice << 24))?;

    let kill_logic = if generation == Generation::CoffeeLake { 0 } else { 1 << 8 };
    update(regs, 0x4090, 0, (1 << 25) | kill_logic)?; // GAM HDC invalidation
    update(regs, 0x4ddc, 0, (1 << 31) | (1 << 27))?; // sampler/PBE hash
    if topology.early_kaby_lake() {
        update(regs, 0x4ab8, 0, 1 << 28)?; // disable dynamic credit sharing
    }
    // Skylake H0 starts at revision 7. KBL and CFL need this throughout.
    if generation != Generation::Skylake || topology.revision < 7 {
        update(regs, 0x4ab0, 0, 1 << 18)?;
    }

    // These two CS registers use an upper-half write mask.
    for (offset, bit) in [(0x20e0, 1 << 14), (0x20d4, 1 << 2)] {
        regs.write(offset, bit << 16 | bit);
        let readback = regs.read(offset);
        if readback == u32::MAX || readback & bit == 0 {
            return Err(RequestError::Protocol);
        }
    }
    update(regs, 0xb004, 0, 1 << 7)?; // GAPS TSV credits
    // Enable coherent line flush and SLA retry, disable the two L3
    // coherent atomic paths and the eviction optimization as one policy.
    update(regs, 0xb008, 1, 0)?;
    update(regs, 0xb118, 1 << 22, 1 << 21)?;
    update(regs, 0xb11c, 1 << 8, 1 << 2)?;
    Ok(())
}

/// Gen9 RCS runs private Mesa batches in non-privileged PPGTT mode.
/// In particular, ANV programs CS_CHICKEN1 on queue initialization.
/// Rebuild all FORCE_TO_NONPRIV slots after reset. Do not inherit access
/// from firmware, promote the batch or expose any MMIO to clients.
fn initialize_batch_registers(
    regs: &mut impl Registers,
    generation: nanami_uapi::intel_graphics::Generation,
) -> Result<(), RequestError> {
    use nanami_uapi::intel_graphics::Generation::*;

    const READ_ONLY: u32 = 1 << 28;
    const FOUR_DWORDS: u32 = 1;
    const SLOTS: usize = 12;
    let base = Streamer::Render.base();
    let nopid = (base + 0x94) as u32;
    // i915 intel_workarounds.c, gen9/skl/kbl/cfl_whitelist_build.
    let permissions = [
        0x2248, // CTX_PREEMPT_REG
        0x2580, // CS_CHICKEN1
        0x7014, // COMMON_SLICE_CHICKEN2
        0x7304, // HDC_CHICKEN1
        match generation {
            Skylake | KabyLake => 0xb118, // L3SQCREG4
            CoffeeLake => 0x2348 | READ_ONLY | FOUR_DWORDS, // PS invocation and depth counters
        },
    ];
    for slot in 0..SLOTS {
        let offset = base + 0x4d0 + slot * 4;
        let value = permissions.get(slot).copied().unwrap_or(nopid);
        regs.write(offset, value);
        if regs.read(offset) != value {
            return Err(RequestError::Protocol);
        }
    }
    Ok(())
}

/// Mesa ISL on Gen9 selects indices 0 (uncached), 1 (PTE) and 2
/// (write back). L3 evictions use 63. Program only the RCS table and
/// the paired L3 policies, after GT retirement and before first use.
fn initialize_cache_policy(regs: &mut impl Registers) -> Result<(), RequestError> {
    const RCS: Word = 0xc800;
    const L3: Word = 0xb020;
    const AGE: u32 = 3 << 4;
    const LLC_ELLC: u32 = 2 << 2;
    const LLC: u32 = 1 << 2;
    const UC: u32 = 1;
    const WB: u32 = 3;
    for index in 0..64 {
        let value = match index {
            0 => LLC_ELLC | UC,
            2 => AGE | LLC_ELLC | WB,
            63 => AGE | LLC | WB,
            _ => AGE,
        };
        let offset = RCS + index * 4;
        regs.write(offset, value);
        if regs.read(offset) != value { return Err(RequestError::Protocol); }
    }
    for pair in 0..32 {
        let low = if pair == 0 { UC } else { WB };
        let high = if pair == 31 { UC } else { WB };
        let value = low << 4 | high << 20;
        let offset = L3 + pair * 4;
        regs.write(offset, value);
        if regs.read(offset) != value { return Err(RequestError::Protocol); }
    }
    Ok(())
}

/// A single PCI message route, GGTT context and VM live across all batches.
/// If the initial MI stores or full retirement fail, never start Mesa.
pub fn with_device<R: Registers, T>(
    regs: &mut R,
    queue: Queue,
    timer: Word,
    mode: Probe,
    budget: Word,
    counters: &Counters,
    ready: impl FnOnce(&mut Resident<RenderEngine<'_, '_, R>>) -> Result<T, RequestError>,
) -> Result<T, RequestError> {
    counters.recovery.set(Recovery::Disabled);
    counters.timing.set(QueueTiming::default());
    counters.stall.set(None);
    counters.frequency.set(frequency::Sampler::default());
    counters.memory_failure.set(None);
    counters.last_memory.set(None);
    if !matches!(mode, Probe::Poll) {
        counters.activity.set(Activity { interrupt_mode: true, fault: QueueFault::InterruptSetup, ..Activity::default() });
    }
    let mut message = mode.start(regs, queue.broadwell())?;
    counters.frequency.set(frequency::Sampler::start(regs, queue.broadwell()));
    counters.activity.set(Activity { interrupt_mode: message.is_some(), ..Activity::default() });
    let result = {
        let engine = RenderEngine {
            regs,
            queue,
            timer,
            counters,
            message: message.as_mut().map(|m| &mut **m as &mut dyn Message),
        };
        let mut context = Resident::new(1, budget, engine);
        let result = exercise(&mut context, counters).and_then(|()| ready(&mut context));
        // Retain a snapshot on startup failure. A running service
        // answers from the live pool inside ready().
        counters.last_memory.set(context.buffer_memory());
        result
    };
    if let Some(message) = message {
        message.disable()?;
    }
    result
}

fn exercise(context: &mut Resident<impl exec::Engine>, counters: &Counters) -> Result<(), RequestError> {
    let (batch, _) = context.create(PAGE_BYTES)?;
    let (output, _) = context.create(PAGE_BYTES)?;
    // SAFETY: private to this device, used only while the queue is idle.
    let result_page = unsafe { context.map(output, 0, PAGE_BYTES)? };
    let sync = context.create_sync(Completion::Timeline(0))?;
    // Exercise the upper canonical half of the VM with a guard page
    // at its top. None of the render data has a global GGTT alias.
    let dest = 0usize.wrapping_sub(2 * PAGE_BYTES);
    let objects = [
        Binding::new(output, dest, PINNED | ADDRESS_48 | WRITE, PAGE_BYTES),
        Binding::new(batch, dest - PAGE_BYTES, PINNED | ADDRESS_48, PAGE_BYTES),
    ];
    // STORE_DATA_IMM uses a 48-bit field, unlike the full canonical
    // address in BATCH_BUFFER_START.
    let dest_high = ((dest >> 32) & 0xffff) as u32;
    // PPGTT maps just the batch and a zero-filled output page. Write
    // both boundaries so a partial or misdirected store cannot pass.
    // The Gen9 context status buffer has six entries. Submit one
    // more job than that so the same queue must retire across wrap.
    // Vary both the batch cache line and store values to expose stale
    // CPU data, a replayed batch or a stale readback independently.
    const JOBS: u32 = 7;
    for job in 0..JOBS {
        let first = FIRST.rotate_left(job);
        let last = LAST.rotate_left(job);
        let start = job * 64;
        let commands = [
            MI_STORE_DATA_IMM,
            dest as u32,
            dest_high,
            first,
            MI_STORE_DATA_IMM,
            (dest + PAGE_BYTES - 4) as u32,
            dest_high,
            last,
            MI_BATCH_BUFFER_END,
            0,
        ];
        let mut encoded = [0u8; 10 * core::mem::size_of::<u32>()];
        for (slot, word) in encoded.chunks_exact_mut(4).zip(commands) {
            slot.copy_from_slice(&word.to_le_bytes());
        }
        context.upload(batch, start as Word, &encoded)?;
        // Dirty both destination lines from the CPU. Check that the GT
        // observes the new command bytes and overwrites only the intended
        // words. Do this on the actual mapping policy before serving Mesa.
        let guard = job + 1;
        let words = result_page.cast::<u32>();
        // SAFETY: the entire page is mapped and aligned. No outstanding
        // work owns either line between jobs, including on the first use.
        unsafe {
            words.write_volatile(!first);
            words.add(1).write_volatile(guard);
            words.add(PAGE_BYTES / 4 - 2).write_volatile(!guard);
            words.add(PAGE_BYTES / 4 - 1).write_volatile(!last);
        }
        let value = u64::from(job) + 1;
        let points = [
            Point {
                handle: sync,
                flags: exec::WAIT,
                value: value - 1,
            },
            Point {
                handle: sync,
                flags: exec::SIGNAL,
                value,
            },
        ];
        let result = context.execute(&ExecBuffer {
            context: 1,
            flags: exec::NO_RELOC | exec::HANDLE_LUT | exec::TIMELINE_FENCES,
            batch_start: start,
            batch_length: core::mem::size_of_val(&commands) as u32,
            objects: &objects,
            points: if job == 0 { &points[1..] } else { &points },
        })?;
        if result != Outcome::Complete || context.query_sync(sync)? != Completion::Timeline(value) {
            return Err(RequestError::Protocol);
        }
        if job + 1 == JOBS {
            // The final readback mapping survives close of both handles.
            context.destroy_sync(sync)?;
            context.close(batch)?;
            context.close(output)?;
        }
        // SAFETY: this private one-page alias outlives its handle. The
        // completed timeline point and context save precede every read.
        let bytes = unsafe { core::slice::from_raw_parts(result_page, PAGE_BYTES) };
        let start_ok = bytes[..4] == first.to_le_bytes();
        let end_ok = bytes[PAGE_BYTES - 4..] == last.to_le_bytes();
        let neighbors_ok = bytes[4..8] == guard.to_le_bytes()
            && bytes[PAGE_BYTES - 8..PAGE_BYTES - 4] == (!guard).to_le_bytes();
        let interior_ok = bytes[8..PAGE_BYTES - 8].iter().all(|&byte| byte == 0);
        if !start_ok || !end_ok || !neighbors_ok || !interior_ok {
            let failure = StartupFailure::Memory {
                batch: job + 1, first_ok: start_ok, last_ok: end_ok, neighbors_ok, interior_ok,
            };
            counters.memory_failure.set(Some(failure));
            nanami_runtime::println!("[intel-graphics] MI readback failed {:?}", failure);
            return Err(RequestError::Protocol);
        }
    }
    context.unmap(result_page, PAGE_BYTES)?;
    if !context.home_drained() {
        return Err(RequestError::Protocol);
    }
    Ok(())
}
