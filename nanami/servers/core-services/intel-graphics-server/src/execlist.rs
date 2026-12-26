//! Gen9 Execlists. Every streamer has a separate GGTT context and ring,
//! private PPGTT, status page, completion cursor and local clock.
use crate::{
    gen9::{self, Registers},
    ppgtt,
};
use nanami_runtime::{RequestError, Word};
const PAGE: Word = gen9::PAGE_BYTES;
// A bounded MMIO-read budget, not a hardware-time assumption. Short jobs can
// retire without paying for a 1ms timer round trip. Slow jobs still yield.
const COMPLETION_SPIN_POLLS: usize = 32;
const COMPLETION_CLOCK_POLLS: usize = 512;
const COMPLETION_SPIN_NS: Word = 100_000;
const COMPLETION_SLEEP_POLLS: usize = 200;

const IDLE: u32 = 1 << 9;
const STOP_RING: u32 = 1 << 8;
const RUN_LIST: u32 = 1 << 15;
const CONTEXT_COMPLETE: u32 = 1 << 4;
const IDLE_TO_ACTIVE: u32 = 1;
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
    /// The caller must own a timed-out context or have checked firmware idle.
    /// Reset this engine only. Never escalate to a full GT reset.
    pub fn reset(self, regs: &mut impl Registers, timer: Word) -> Result<(), RequestError> {
        let domain = match self {
            Self::Blitter => 1 << 3,
            Self::Render => 1 << 1,
        };
        let request = self.base() + 0xd0;
        if regs.read(request) & 4 != 0 || regs.read(0x941c) != 0 {
            return Err(RequestError::Protocol);
        }
        regs.write(request, (1 << 16) | 1);
        let result = (|| {
            wait(regs, timer, request, 2, 2)?;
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
    // Include the per-process hardware status page. Render has a much
    // larger context save area. Never let that overwrite the ring.
    pub fn context_bytes(self) -> Word {
        match self {
            Self::Blitter => 2 * PAGE,
            Self::Render => 22 * PAGE,
        }
    }
}

pub struct Queue {
    kind: Streamer,
    pub memory: Word,
    pub gpu: Word,
    pub tables: ppgtt::PageTables,
    context_id: u32,
    csb_head: u32,
    timer: Word,
    completion_clock: Option<nanami_client::timer::MonotonicReader>,
}

impl Queue {
    /// Initialize only after a quiescent reset, with forcewake held.
    /// Reserve ring and status after the context, followed by two
    /// streamer-specific pages. The render batch sees only these last two.
    pub fn new(
        regs: &mut impl Registers,
        kind: Streamer,
        entries: Word,
        timer: Word,
        pat: u64,
    ) -> Result<Self, RequestError> {
        let base = kind.base();
        let bytes = kind.context_bytes() + 4 * PAGE;
        let tables = ppgtt::PageTables::new(pat)?;
        let start = gen9::free_span(regs, entries.min((1usize << 32) / PAGE), bytes / PAGE)?;
        let (physical, memory) = ppgtt::dma(bytes)?;
        crate::cache::flush(memory, bytes);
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
            context_id: 0,
            csb_head: 5,
            timer,
            completion_clock,
        };

        let private_start = match kind {
            Streamer::Blitter => 0,
            Streamer::Render => bytes - 2 * PAGE,
        };
        if let Err(error) = engine.tables.map(
            gpu + private_start,
            physical + private_start,
            bytes - private_start,
        ) {
            gen9::unbind(regs, start, bytes / PAGE);
            return Err(error);
        }
        // Leave interrupts masked until a vector is bound.
        regs.write(base + 0x98, u32::MAX);
        regs.write(base + 0xa8, u32::MAX);
        regs.write(base + 0x3a0, (7 << 16) | 5 | (7 << 24) | (5 << 8));
        regs.write(base + 0x80, (gpu + kind.context_bytes() + PAGE) as u32);
        regs.write(base + 0x29c, (RUN_LIST << 16) | RUN_LIST);
        regs.write(base + 0x9c, STOP_RING << 16);
        let _ = regs.read(base + 0x9c);
        Ok(engine)
    }

    pub fn scratch_offset(&self) -> Word {
        self.kind.context_bytes() + 2 * PAGE
    }

    fn fence_offset(&self) -> Word {
        self.kind.context_bytes() + PAGE + 0x200
    }

    pub fn fence(&self) -> Word {
        self.gpu + self.fence_offset()
    }

    pub fn next_id(&self) -> u32 {
        // The context-complete event retires each prior ID before reuse.
        self.context_id % 0xfffff + 1
    }
    fn context(&self, tail: u32) {
        let base = self.kind.base();
        let regs =
            unsafe { core::slice::from_raw_parts_mut((self.memory + PAGE) as *mut u32, PAGE / 4) };
        regs.fill(0);
        regs[1] = LRI | 27; // Gen9: 14 register/value pairs, not Gen8's 11.
        let values = [
            (0x02, base + 0x244, (15 << 16) | 9),
            (0x04, base + 0x34, 0),
            (0x06, base + 0x30, tail),
            (
                0x08,
                base + 0x38,
                (self.gpu + self.kind.context_bytes()) as u32,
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
            // No indirect batch. Program Gen9's RCS cacheline offset
            // only on RCS. BCS reserves this field.
            (
                0x1c,
                base + 0x1c8,
                if self.kind == Streamer::Render {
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
        regs[0x31] = (self.tables.root() >> 32) as u32;
        regs[0x33] = self.tables.root() as u32;
        match self.kind {
            Streamer::Blitter => {
                regs[0x41] = LRI | 1;
                regs[0x42] = (base + 0x200) as u32;
            }
            Streamer::Render => {
                // R_PWR_CLK_STATE, non-posted LRI. Keep power gating
                // requests disabled for the MI-only boot probe.
                regs[0x41] = (0x22 << 23) | 1;
                regs[0x42] = (base + 0xc8) as u32;
            }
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
        crate::cache::flush(self.memory + PAGE, PAGE);
    }

    /// The caller supplies only driver-generated
    /// commands, never bytes from a client. A timeout poisons the owner.
    pub fn submit(
        &mut self,
        regs: &mut impl Registers,
        words: &[u32],
        after_post: impl FnOnce(),
    ) -> Result<(), RequestError> {
        let count = words.len();
        if count == 0 || count % 2 != 0 || count >= PAGE / 4 {
            return Err(RequestError::InvalidArgument);
        }
        let base = self.kind.base();
        let ring = self.memory + self.kind.context_bytes();
        let fence = self.memory + self.fence_offset();
        self.context_id = self.next_id();
        // The previous full context-complete event, not merely the breadcrumb,
        // permits rebuilding this private context and ring for the next job.
        unsafe {
            core::ptr::copy_nonoverlapping(words.as_ptr(), ring as *mut u32, count);
            core::ptr::write_volatile(fence as *mut u32, 0);
        }
        // context() rewrites and flushes the full context image. Publish only
        // the new ring extent and breadcrumb here, not unchanged DMA pages.
        crate::cache::flush(ring, count * 4);
        crate::cache::flush(fence, 64);
        self.context((count * 4) as u32);
        let descriptor =
            self.gpu as u64 | 1 | (3 << 3) | (1 << 8) | ((self.context_id as u64) << 32);
        let deadline = self
            .completion_time()
            .map(|now| now.saturating_add(COMPLETION_SPIN_NS));
        let mut spins = if deadline.is_some() {
            COMPLETION_CLOCK_POLLS
        } else {
            COMPLETION_SPIN_POLLS
        };
        let mut sleeps = 0;
        // ELSP consumes descriptor 1 first, then descriptor 0, high DWORD first.
        for value in [0, 0, (descriptor >> 32) as u32, descriptor as u32] {
            regs.write(base + 0x230, value);
        }
        // Delivery may race ELSP. Wait only on a dedicated, already
        // armed receiver. Always verify retirement even after an IRQ error.
        after_post();
        let mut completed = false;
        loop {
            let tail = regs.read(base + 0x3a0) & 7;
            if tail >= 6 {
                break;
            }
            let mut steps = 0;
            while self.csb_head != tail && steps < 6 {
                self.csb_head = (self.csb_head + 1) % 6;
                let offset = base + 0x370 + self.csb_head as Word * 8;
                let status = regs.read(offset);
                let id = regs.read(offset + 4);
                // PRM Vol 6, Context Status: when IDLE_TO_ACTIVE is set the
                // ID and every other status field are undefined. Such an
                // entry is not evidence that our context finished saving.
                completed |= id == self.context_id
                    && status & (IDLE_TO_ACTIVE | CONTEXT_COMPLETE) == CONTEXT_COMPLETE;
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
                    return Ok(());
                }
            }
            if spins != 0
                && deadline
                    .is_none_or(|deadline| self.completion_time().is_some_and(|now| now < deadline))
            {
                spins -= 1;
                core::hint::spin_loop();
                continue;
            }
            spins = 0;
            if sleeps == COMPLETION_SLEEP_POLLS
                || nanami_client::timer::timer_service_sleep_milliseconds(self.timer, 1).is_err()
            {
                break;
            }
            sleeps += 1;
        }

        nanami_runtime::println!(
            "[intel-graphics] {:?} timeout; keeping DMA, mappings and context pinned",
            self.kind
        );
        Err(RequestError::Transport)
    }
    fn completion_time(&mut self) -> Option<Word> {
        let clock = self.completion_clock.as_mut()?;
        let sample = clock
            .sample(self.timer)
            .ok()
            .filter(|(_, hz)| *hz == 1_000_000_000 && clock.uses_local_counter());
        if sample.is_none() {
            // A lost local source must not turn each poll into a timer RPC.
            self.completion_clock = None;
        }
        sample.map(|(now, _)| now)
    }
}
