//! Gen8+ Execlists. Every streamer has a separate GGTT context and ring,
//! private PPGTT, status page, completion cursor and local clock.
extern crate alloc;
use alloc::{boxed::Box, rc::Rc};
#[path = "execlist/render.rs"]
pub mod render;
use crate::{
    gen9::{self, Registers},
    ppgtt,
};
use nanami_runtime::{RequestError, Word};
use nanami_uapi::gpu::renderer::{QueueStall, StallReason, StartupFailure};
const PAGE: Word = gen9::PAGE_BYTES;
// A bounded MMIO-read budget, not a hardware-time assumption. Short jobs can
// retire without paying for a 1ms timer round trip. Slow jobs still yield.
const COMPLETION_SPIN_POLLS: usize = 32;
const COMPLETION_CLOCK_POLLS: usize = 512;
const COMPLETION_SPIN_NS: Word = 100_000;
const COMPLETION_SLEEP_POLLS: usize = 200;
const RENDER_SLEEP_POLLS: usize = 2000;

/// Event from which to budget the short retirement poll.
pub enum PollStart {
    Submission,
    Interrupt,
    MissedInterrupt,
}

const IDLE: u32 = 1 << 9;
const STOP_RING: u32 = 1 << 8;
const RUN_LIST: u32 = 1 << 15;
const CONTEXT_COMPLETE: u32 = 1 << 4;
const ACTIVE_TO_IDLE: u32 = 1 << 3;
const SWITCH_TYPE: u32 = 0xf;
const CSB_ENTRIES: u32 = 6;
const CSB_LAST: u32 = CSB_ENTRIES - 1;
const LRI: u32 = (0x22 << 23) | (1 << 12);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Streamer {
    Blitter,
    Render,
}

fn sleep(timer: Word) -> Result<(), RequestError> {
    nanami_client::timer::timer_service_sleep_milliseconds(timer, 1)
}
pub fn wait(
    regs: &impl Registers,
    timer: Word,
    register: Word,
    mask: u32,
    expected: u32,
) -> Result<(), RequestError> {
    for _ in 0..50 {
        let value = regs.read(register);
        if value == u32::MAX {
            return Err(RequestError::Protocol);
        }
        if value & mask == expected {
            return Ok(());
        }
        sleep(timer)?;
    }
    nanami_runtime::println!(
        "[intel-graphics] GT wait timeout register={:#x} mask={:#x} expected={:#x} actual={:#x}",
        register,
        mask,
        expected,
        regs.read(register)
    );
    Err(RequestError::Transport)
}
impl Streamer {
    /// A live batch can hang KBL even with READY_TO_RESET asserted. Stop
    /// fetching and check for idle before requesting reset (i915
    /// execlists_reset_prepare / intel_engine_stop_cs). On failure leave
    /// the owner stopped and its DMA quarantined.
    pub fn stop_and_reset(self, regs: &mut impl Registers, timer: Word) -> Result<(), RequestError> {
        self.stop(regs)?;
        let mode = self.base() + 0x9c;
        wait(regs, timer, mode, STOP_RING | IDLE, STOP_RING | IDLE)?;
        self.reset(regs, timer)
    }

    pub(super) fn stop(self, regs: &mut impl Registers) -> Result<(), RequestError> {
        let mode = self.base() + 0x9c;
        if regs.read(mode) == u32::MAX
            || regs.read(self.base() + 0xd0) & 5 != 0
            || regs.read(0x941c) != 0
        {
            return Err(RequestError::Protocol);
        }
        regs.write(mode, (STOP_RING << 16) | STOP_RING);
        Ok(())
    }

    /// Only for a quiescent streamer. Never escalate to a full GT reset.
    pub fn reset(self, regs: &mut impl Registers, timer: Word) -> Result<(), RequestError> {
        self.reset_checked(regs, timer, |_| Ok(()))
    }

    /// Run the final stop check with RESET_CTL acknowledged, before GDRST.
    pub(super) fn reset_checked<R: Registers>(
        self, regs: &mut R, timer: Word, check: impl FnOnce(&R) -> Result<(), RequestError>,
    ) -> Result<(), RequestError> {
        let domain = match self {
            Self::Blitter => 1 << 3,
            Self::Render => 1 << 1,
        };
        let request = self.base() + 0xd0;
        if regs.read(request) & 5 != 0 || regs.read(0x941c) != 0 {
            return Err(RequestError::Protocol);
        }
        regs.write(request, (1 << 16) | 1);
        let result = (|| {
            wait(regs, timer, request, 2, 2)?;
            if regs.read(request) & 6 != 2 || regs.read(0x941c) != 0 {
                return Err(RequestError::Protocol);
            }
            check(regs)?;
            for _ in 0..2 {
                regs.write(0x941c, domain);
                wait(regs, timer, 0x941c, domain, 0)?;
            }
            nanami_client::timer::timer_service_sleep_milliseconds(timer, 1)?;
            if regs.read(self.base() + 0x3c) & 1 != 0 {
                return Err(RequestError::Protocol);
            }
            Ok(())
        })();
        regs.write(request, 1 << 16);
        result
    }

    pub fn base(self) -> Word {
        match self {
            Self::Blitter => 0x22000,
            Self::Render => 0x2000,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum FaultSpace {
    Global,
    Buffer,
    Unbound,
    Unreadable,
}

// Gen8/9 GAM fault TLB data, as in i915 gen8_check_faults. This is a
// diagnostic snapshot only. A sticky fault can predate the current job.
pub fn fault_space(tables: &ppgtt::PageTables, low: u32, high: u32) -> FaultSpace {
    if high == u32::MAX {
        return FaultSpace::Unreadable;
    }
    if high & (1 << 4) != 0 {
        return FaultSpace::Global;
    }
    let address = ((high as Word & 0xf) << 44) | ((low as Word) << 12);
    if tables.bound(address) { FaultSpace::Buffer } else { FaultSpace::Unbound }
}

pub struct RetirementTime {
    pub elapsed_ns: Word,
    pub delayed: bool,
}

pub struct Queue {
    kind: Streamer,
    pub memory: Word,
    pub gpu: Word,
    pub tables: Box<ppgtt::PageTables>,
    render: Option<Box<render::Bank>>,
    // Includes the per-process HWSP. The shared ring follows slot zero.
    context_bytes: Word,
    context_id: u32,
    csb_head: u32,
    pub stall: Option<QueueStall>,
    timer: Word,
    completion_clock: Option<nanami_client::timer::MonotonicReader>,
}

impl Queue {
    /// Initialize only after a quiescent reset, with forcewake held.
    /// Keep render control pages solely in GGTT. Only the blitter
    /// needs extra GGTT pages for its private surface self-test.
    pub fn new(
        regs: &mut impl Registers,
        entries: Word,
        timer: Word,
        pat: u64,
        policy: Option<render::Policy>,
        stage: &mut StartupFailure,
    ) -> Result<Self, RequestError> {
        *stage = StartupFailure::ContextMemory;
        let kind = if policy.is_some() { Streamer::Render } else { Streamer::Blitter };
        let (context_bytes, bytes) = match policy.as_ref() {
            Some(p) => (p.context_bytes(), render::Bank::bytes(p)),
            None => (2 * PAGE, 6 * PAGE),
        };
        let tables = Box::new(match policy.as_ref() {
            Some(p) => ppgtt::PageTables::for_render(pat, p.platform)?,
            None => ppgtt::PageTables::new(pat)?,
        });
        *stage = StartupFailure::AddressSpace;
        let start = gen9::free_span(regs, entries.min((1usize << 32) / PAGE), bytes / PAGE)?;
        *stage = StartupFailure::ContextMemory;
        let (physical, memory) = ppgtt::dma(bytes)?;
        crate::cache::flush(memory, bytes);
        *stage = StartupFailure::ContextMapping;
        gen9::bind(regs, start, physical, bytes / PAGE)?;
        let gpu = start * PAGE;
        let mut clock = nanami_client::timer::MonotonicReader::new();
        let completion_clock = if clock.sample(timer).is_ok() && clock.uses_local_counter() {
            Some(clock)
        } else {
            None
        };
        let mut engine = Self {
            kind,
            memory,
            gpu,
            tables,
            // SAFETY: the GGTT mapping and DMA run span all save slots.
            // A post failure quarantines them for the life of the driver.
            render: policy.map(|p| Box::new(unsafe { render::Bank::new(p, memory, gpu) })),
            context_bytes,
            context_id: 0,
            csb_head: CSB_LAST,
            stall: None,
            timer,
            completion_clock,
        };

        if matches!(kind, Streamer::Blitter) {
            if let Err(error) = engine.tables.map(gpu, physical, bytes) {
                gen9::unbind(regs, start, bytes / PAGE);
                return Err(error);
            }
        }
        if let Err(error) = engine.program(regs, stage) {
            // No descriptor was posted, so this run can still be released.
            gen9::unbind(regs, start, bytes / PAGE);
            return Err(error);
        }
        Ok(engine)
    }

    /// Set up a new or reset queue. Never reuse an old completion cursor.
    /// Keep descriptor IDs increasing across a reset.
    pub(super) fn program(
        &mut self, regs: &mut impl Registers, stage: &mut StartupFailure,
    ) -> Result<(), RequestError> {
        let kind = self.kind;
        let base = kind.base();
        self.csb_head = CSB_LAST;
        self.stall = None;
        // Leave interrupts masked until a vector is bound.
        regs.write(base + 0x98, u32::MAX);
        regs.write(base + 0xa8, u32::MAX);
        regs.write(base + 0x3a0, (7 << 16) | CSB_LAST | (7 << 24) | (CSB_LAST << 8));
        let status_page = (self.gpu + self.context_bytes + PAGE) as u32;
        regs.write(base + 0x80, status_page);
        regs.write(base + 0x29c, (RUN_LIST << 16) | RUN_LIST);
        regs.write(base + 0x9c, STOP_RING << 16);

        // KBL PRM Vol 2c, HWS_PGA, GFX_MODE and MI_MODE. An ELSP post
        // may write global status before the first batch executes. Check
        // ownership of the status page and the initial CSB position while
        // the engine is still quiescent. Masked writes have WO upper bits.
        let mode = regs.read(base + 0x9c);
        let gfx = regs.read(base + 0x29c);
        let page_ok = regs.read(base + 0x80) == status_page;
        let tail = regs.read(base + 0x3a0) & 7;
        let failure = if !page_ok {
            Some(StartupFailure::StatusPage)
        } else if tail != CSB_LAST {
            Some(StartupFailure::StatusPointer)
        } else if gfx == u32::MAX || gfx & RUN_LIST == 0 {
            Some(StartupFailure::ExecutionLists)
        } else if mode & STOP_RING != 0 {
            Some(StartupFailure::CommandParser)
        } else {
            None
        };
        if let Some(failure) = failure {
            *stage = failure;
            nanami_runtime::println!(
                "[intel-graphics] {:?} setup refused status-page={} csb-tail={} gfx={:#x} mode={:#x}",
                kind, page_ok, tail, gfx, mode
            );
            return Err(RequestError::Protocol);
        }
        Ok(())
    }

    fn fence_offset(&self) -> Word {
        self.context_bytes + PAGE + 0x200
    }

    pub fn fence(&self) -> Word {
        self.gpu + self.fence_offset()
    }

    /// EXECLIST_STATUS_HI is the active descriptor's context ID.
    pub(super) fn active(&self, regs: &impl Registers) -> bool {
        self.context_id != 0 && regs.read(self.kind.base() + 0x238) == self.context_id
    }

    /// A long shader can run past the normal completion deadline. Only
    /// extend for the descriptor we posted, on a running, fault-free RCS.
    /// This check can never retire work or authorize releasing a mapping.
    fn rendering(&self, regs: &impl Registers) -> bool {
        self.kind == Streamer::Render
            && self.active(regs)
            && regs.read(0x209c) & (STOP_RING | IDLE) == 0
            && regs.read(0x4094) & 1 == 0
            && regs.read(0x20b0) == 0
            && regs.read(0x20b8) == 0
    }

    pub fn next_id(&self) -> u32 {
        // The context-complete event retires each prior ID before reuse.
        self.context_id % 0xfffff + 1
    }

    pub fn broadwell(&self) -> bool {
        self.render.as_ref().is_some_and(|r| r.broadwell())
    }

    pub fn select_render(&mut self, owner: &Rc<()>) -> Result<(), RequestError> {
        let render = self.render.as_mut().ok_or(RequestError::Protocol)?;
        render.select(owner, &mut self.tables)
    }

    pub fn usage(&self, owner: &Rc<()>) -> Option<nanami_uapi::gpu::renderer::ClientUsage> {
        Some(self.render.as_ref()?.usage(owner))
    }

    pub fn render_commands(&mut self, owner: &Rc<()>, batch: Word) -> Result<render::Commands, RequestError> {
        let id = self.next_id();
        let fence = self.fence();
        let render = self.render.as_mut().ok_or(RequestError::Protocol)?;
        if !render.selected(owner) {
            return Err(RequestError::Protocol);
        }
        Ok(render.commands(batch, fence, id))
    }

    fn context(&self, tail: u32) -> Word {
        let base = self.kind.base();
        let offset = self.render.as_ref().map_or(0, |r| r.offset());
        let local = self.memory + offset + PAGE;
        let gpu = self.gpu + offset;
        let restore = self.render.as_ref().is_some_and(|r| r.restore());
        if restore {
            // Only change the ring cursor and restore enable. The previous
            // complete event made the hardware-saved register file visible.
            crate::cache::flush(local, 64);
            unsafe {
                let regs = core::slice::from_raw_parts_mut(local as *mut u32, 16);
                regs[3] = (15 << 16) | 8;
                regs[5] = 0;
                regs[7] = tail;
            }
            crate::cache::flush(local, 64);
            return gpu;
        }
        let regs = unsafe { core::slice::from_raw_parts_mut(local as *mut u32, PAGE / 4) };
        regs.fill(0);
        let broadwell = self.broadwell();
        regs[1] = LRI | 27; // Gen8/Gen9 RCS and Gen9 BCS all use 14 pairs.
        let values = [
            (0x02, base + 0x244, (15 << 16) | 9),
            (0x04, base + 0x34, 0),
            (0x06, base + 0x30, tail),
            (
                0x08,
                base + 0x38,
                (self.gpu + self.context_bytes) as u32,
            ),
            (0x0a, base + 0x3c, 1),
            (0x0c, base + 0x168, 0),
            (0x0e, base + 0x140, 0),
            (0x10, base + 0x110, 1 << 5),
            (0x12, base + 0x11c, 0),
            (0x14, base + 0x114, 0),
            (0x16, base + 0x118, 0),
            (0x18, base + 0x1c0, 0),
            (0x1a, base + 0x1c4, 0),
            // RCS indirect batch offset in 64-byte units.
            (
                0x1c,
                base + 0x1c8,
                if broadwell {
                    0x17 << 6
                } else if self.kind == Streamer::Render {
                    0x26 << 6
                } else {
                    0
                },
            ),
        ];
        for (index, register, value) in values {
            regs[index] = register as u32;
            regs[index + 1] = value;
        }
        regs[0x21] = LRI | 17; // timestamp and four upper/lower PDP pairs.
        regs[0x22] = (base + 0x3a8) as u32;
        for (index, pdp) in (0x24..=0x30).step_by(4).zip((0..4).rev()) {
            regs[index] = (base + 0x274 + pdp * 8) as u32;
            regs[index + 2] = (base + 0x270 + pdp * 8) as u32;
        }
        render::write_root(regs, self.tables.root());
        match self.kind {
            Streamer::Blitter => {
                regs[0x41] = LRI | 1;
                regs[0x42] = (base + 0x200) as u32;
            }
            Streamer::Render => {
                // R_PWR_CLK_STATE, non-posted LRI. Use the same fused
                // topology for the initial MI probe and the ICD.
                regs[0x41] = (0x22 << 23) | 1;
                regs[0x42] = (base + 0xc8) as u32;
                let (power, indirect) = self.render.as_ref().unwrap().setup();
                regs[0x43] = power;
                regs[0x1b] = indirect;
            }
        }
        if broadwell {
            // Gen8 RCS ends at R_PWR_CLK_STATE. The following register
            // group and its MI_MODE offset exist only in Gen9 contexts.
            regs[0x44] = 0x0a << 23;
            crate::cache::flush(local, PAGE);
            return gpu;
        }
        // Gen9 saves/restores MI_MODE at fixed context offset 0x54. Supply
        // its complete register group so a subsequent hardware restore cannot
        // inherit STOP_RING or load registers from a Gen8-shaped image.
        regs[0x51] = LRI | 87; // 44 pairs
        let fixed = [
            0x28, 0x9c, 0xc0, 0x178, 0x17c, 0x358, 0x170, 0x150, 0x154, 0x158, 0x41c,
        ];
        for (index, offset) in fixed
            .into_iter()
            .chain((0x600..0x680).step_by(4))
            .chain(core::iter::once(0x68))
            .enumerate()
        {
            regs[0x52 + index * 2] = (base + offset) as u32;
        }
        regs[0x55] = STOP_RING << 16;
        regs[0xaa] = 0x0a << 23; // MI_BATCH_BUFFER_END
        crate::cache::flush(local, PAGE);
        gpu
    }

    /// The caller supplies only driver-generated
    /// commands, never bytes from a client. A timeout poisons the owner.
    /// Only for an unretired, already posted descriptor. Reset retires
    /// the hardware, but does not validate the contents of any target.
    pub fn stop_and_reset(&self, regs: &mut impl Registers) -> Result<(), RequestError> {
        self.kind.stop_and_reset(regs, self.timer)
    }

    pub fn submit(
        &mut self,
        regs: &mut impl Registers,
        words: &[u32],
        after_post: impl FnOnce(&dyn Fn() -> bool) -> PollStart,
    ) -> Result<Option<RetirementTime>, RequestError> {
        let count = words.len();
        if count == 0 || count % 2 != 0 || count >= PAGE / 4 {
            return Err(RequestError::InvalidArgument);
        }
        let base = self.kind.base();
        let ring = self.memory + self.context_bytes;
        let fence = self.memory + self.fence_offset();
        self.context_id = self.next_id();
        // The previous full context-complete event, not merely the breadcrumb,
        // permits updating the private context and ring for the next job.
        unsafe {
            core::ptr::copy_nonoverlapping(words.as_ptr(), ring as *mut u32, count);
            core::ptr::write_volatile(fence as *mut u32, 0);
        }
        // The common ring and breadcrumb are separate from each saved LRC.
        crate::cache::flush(ring, count * 4);
        crate::cache::flush(fence, 64);
        let context = self.context((count * 4) as u32);
        // Force a restore for RCS even on consecutive jobs from the same
        // producer. Always use the new ring cursor and page-table root.
        let restore = if self.render.is_some() { 1 << 2 } else { 0 };
        let coherent = if self.broadwell() { 1 << 5 } else { 0 };
        let descriptor = context as u64 | 1 | restore | coherent | (3 << 3) | (1 << 8)
            | ((self.context_id as u64) << 32);
        let start = self.completion_time();
        let mut deadline = start.map(|now| now.saturating_add(COMPLETION_SPIN_NS));
        let mut spins = if deadline.is_some() {
            COMPLETION_CLOCK_POLLS
        } else {
            COMPLETION_SPIN_POLLS
        };
        let mut sleeps = 0;
        let mut sleep_limit = COMPLETION_SLEEP_POLLS;
        let mut final_poll = false;
        // ELSP consumes descriptor 1 first, then descriptor 0, high DWORD first.
        for value in [0, 0, (descriptor >> 32) as u32, descriptor as u32] {
            regs.write(base + 0x230, value);
        }
        // Delivery may race ELSP. Wait only on a dedicated, already
        // armed receiver. Always verify retirement even after an IRQ error.
        // The interrupt can precede the CSB save. Time blocked on MSI
        // counts toward latency, but uses none of the MMIO poll budget.
        // Only sample again if the first retirement check actually misses.
        let event = after_post(&|| self.rendering(regs));
        let mut after_interrupt = matches!(event, PollStart::Interrupt);
        let mut completed = false;
        let (reason, pointer) = loop {
            let pointer = regs.read(base + 0x3a0);
            let tail = pointer & 7;
            if tail >= CSB_ENTRIES {
                break (StallReason::InvalidCompletion, pointer);
            }
            let mut steps = 0;
            while self.csb_head != tail && steps < CSB_ENTRIES {
                self.csb_head = (self.csb_head + 1) % CSB_ENTRIES;
                let offset = base + 0x370 + self.csb_head as Word * 8;
                let status = regs.read(offset);
                let id = regs.read(offset + 4);
                // PRM Vol 6, Context Status. Only one descriptor is in
                // flight. It must switch to idle on completion. An idle
                // to active event has undefined remaining fields, and
                // preemption or an element switch cannot retire this job.
                completed |= id == self.context_id
                    && status & (SWITCH_TYPE | CONTEXT_COMPLETE) == ACTIVE_TO_IDLE | CONTEXT_COMPLETE;
                steps += 1;
            }
            if steps != 0 {
                regs.write(base + 0x3a0, (7 << 24) | (self.csb_head << 8));
            }
            if completed {
                crate::cache::flush(fence, 64);
                let value = unsafe { core::ptr::read_volatile(fence as *const u32) };
                let mode = regs.read(base + 0x9c);
                if value == self.context_id && mode != u32::MAX && mode & IDLE != 0 {
                    // Only RCS collects a second timestamp. Stop the clock
                    // before copying the initial context for later restores.
                    let timing = if self.render.is_some() {
                        start.and_then(|then| self.completion_time()?.checked_sub(then))
                            .map(|elapsed_ns| RetirementTime { elapsed_ns, delayed: sleeps != 0 })
                    } else {
                        None
                    };
                    if let Some(bank) = &mut self.render { bank.retired(); }
                    return Ok(timing);
                }
            }
            if spins != 0
                && deadline.as_mut().is_none_or(|end| {
                    let Some(now) = self.completion_time() else { return false };
                    if after_interrupt {
                        *end = now.saturating_add(COMPLETION_SPIN_NS);
                        after_interrupt = false;
                    }
                    now < *end
                })
            {
                spins -= 1;
                core::hint::spin_loop();
                continue;
            }
            spins = 0;
            // In MSI mode the interrupt wait already covered execution.
            // Keep the short deadline for context save, a missed IRQ, BLT
            // and any engine that no longer owns this descriptor.
            if sleeps == sleep_limit {
                if final_poll {
                    break (StallReason::Timeout, pointer);
                }
                if sleep_limit < RENDER_SLEEP_POLLS && !completed
                    && matches!(event, PollStart::Submission) && self.rendering(regs)
                {
                    sleep_limit += COMPLETION_SLEEP_POLLS;
                } else {
                    // The CSB can advance between the poll above and the
                    // active descriptor check. Read it once more before reset.
                    final_poll = true;
                    continue;
                }
            }
            if nanami_client::timer::timer_service_sleep_milliseconds(self.timer, 1).is_err() {
                break (StallReason::TimerFailed, pointer);
            }
            sleeps += 1;
        };

        // Capture before the engine reset clears the fault and CS state.
        // No user payload, physical address or GPU virtual address is logged.
        crate::cache::flush(fence, 64);
        let observed = unsafe { core::ptr::read_volatile(fence as *const u32) };
        let mode = regs.read(base + 0x9c);
        let error = regs.read(base + 0xb0);
        let status = regs.read(base + 0xb8);
        let fault = regs.read(0x4094);
        // A late store can race the final poll. Report it, but never turn
        // the snapshot into a completion or release possibly live DMA.
        self.stall = Some(QueueStall {
            reason,
            sleeps: sleeps as u32,
            fence: observed == self.context_id,
            context_saved: completed,
            idle: mode != u32::MAX && mode & IDLE != 0,
            address_fault: fault != u32::MAX && fault & 1 != 0,
            engine_error: [error, status].iter().any(|&v| v != 0 && v != u32::MAX),
            unreadable: [pointer, mode, error, status, fault].contains(&u32::MAX),
        });
        nanami_runtime::println!(
            "[intel-graphics] {:?} stall {:?} id={} fence={} complete={} csb-head={} csb-ptr={:#x} el-status={:#x}",
            self.kind, reason, self.context_id, observed, completed, self.csb_head,
            pointer, regs.read(base + 0x234)
        );
        nanami_runtime::println!(
            "[intel-graphics] head={:#x} tail={:#x} control={:#x} mode={:#x} eir={:#x} esr={:#x} done={:#x} fault={:#x}",
            regs.read(base + 0x34), regs.read(base + 0x30), regs.read(base + 0x3c),
            mode, error, status, regs.read(base + 0x6c), fault
        );
        if fault != u32::MAX && fault & 1 != 0 {
            let space = fault_space(&self.tables, regs.read(0x4b10), regs.read(0x4b14));
            nanami_runtime::println!(
                "[intel-graphics] GT fault engine={} source={} type={} space={:?}",
                (fault >> 12) & 7, (fault >> 3) & 0xff, (fault >> 1) & 3, space
            );
        }
        Err(RequestError::Transport)
    }
    pub(super) fn completion_time(&mut self) -> Option<Word> {
        self.completion_clock.as_mut()?.local_nanoseconds()
    }
}
