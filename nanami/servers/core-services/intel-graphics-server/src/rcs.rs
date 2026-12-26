//! Boot-only Gen9 render command streamer test. The driver generates a
//! private MI batch. No client-supplied commands or memory are accepted.
use crate::{
    blt,
    exec::{self, Binding, Completion, ExecBuffer, Outcome, Point, Retirement},
    execlist::{Queue, Streamer},
    gen9::{Registers, PAGE_BYTES},
    softpin::{ADDRESS_48, PINNED, WRITE},
    topology::Topology,
};
use nanami_runtime::{RequestError, Word};

const MI_BATCH_BUFFER_START_PPGTT: u32 = (0x31 << 23) | (1 << 8) | 1;
const MI_STORE_DATA_IMM: u32 = (0x20 << 23) | 2;
const MI_BATCH_BUFFER_END: u32 = 0x0a << 23;
const MI_USER_INTERRUPT: u32 = 0x02 << 23;
const PIPE_CONTROL: u32 = 0x7a00_0004;
const CS_STALL: u32 = 1 << 20;
const DC_FLUSH: u32 = 1 << 5;
const POST_SYNC_IMMEDIATE: u32 = 1 << 14;
const GLOBAL_GTT: u32 = 1 << 24;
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
    fn enable(&mut self) -> Result<(), RequestError>;
    fn wait(&mut self, timer: Word) -> Result<(), RequestError>;
    fn disable(&mut self) -> Result<(), RequestError>;
}

pub enum Probe<'a> {
    Poll,
    Interrupt(&'a mut dyn Message),
}

struct Sources {
    previous_mask: u32,
}

impl Sources {
    fn arm(regs: &mut impl Registers, message: &mut dyn Message) -> Result<Self, RequestError> {
        // Never claim an active master or clear another engine's events.
        if regs.read(MASTER_IRQ) != 0
            || regs.read(GT_IER) != 0
            || regs.read(GT_IIR) != 0
            || regs.read(RCS_IMR) & USER_INTERRUPT == 0
        {
            return Err(RequestError::Unsupported);
        }
        let sources = Self {
            previous_mask: regs.read(GT_IMR),
        };
        message.enable()?;
        regs.write(RCS_IMR, !USER_INTERRUPT);
        regs.write(GT_IMR, !USER_INTERRUPT);
        regs.write(GT_IER, USER_INTERRUPT);
        regs.write(MASTER_IRQ, MASTER_ENABLE);
        if regs.read(MASTER_IRQ) != MASTER_ENABLE
            || regs.read(GT_IER) != USER_INTERRUPT
            || regs.read(RCS_IMR) & USER_INTERRUPT != 0
            || regs.read(GT_IMR) & USER_INTERRUPT != 0
        {
            let _ = sources.disarm(regs, message);
            return Err(RequestError::Protocol);
        }
        Ok(sources)
    }

    fn disarm(
        self,
        regs: &mut impl Registers,
        message: &mut dyn Message,
    ) -> Result<(), RequestError> {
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
        message.disable()?;
        if master & MASTER_ENABLE != 0
            || pending != USER_INTERRUPT
            || remaining & USER_INTERRUPT != 0
            || restored != self.previous_mask
        {
            return Err(RequestError::Protocol);
        }
        Ok(())
    }
}

struct RenderEngine<'a, 'b, R> {
    regs: &'a mut R,
    queue: Queue,
    timer: Word,
    mode: Probe<'b>,
}

impl<R: Registers> exec::Engine for RenderEngine<'_, '_, R> {
    fn tables(&mut self) -> &mut crate::ppgtt::PageTables {
        &mut self.queue.tables
    }

    fn post(&mut self, batch: Word) -> Retirement {
        let regs = &mut *self.regs;
        let queue = &mut self.queue;
        let timer = self.timer;
        // Only the ring writes the GGTT completion fence. A MI store in
        // the batch alone cannot retire the context.
        let words = [
            blt::commands::MI_ARB_ENABLE,
            MI_BATCH_BUFFER_START_PPGTT,
            batch as u32,
            (batch >> 32) as u32,
            PIPE_CONTROL,
            CS_STALL | DC_FLUSH | POST_SYNC_IMMEDIATE | GLOBAL_GTT,
            queue.fence() as u32,
            0,
            queue.next_id(),
            0,
            MI_USER_INTERRUPT,
            0,
        ];
        let (retirement, delivery) = match &mut self.mode {
            Probe::Poll => (queue.submit(regs, &words[..10], || {}), Ok(())),
            Probe::Interrupt(message) => {
                let message = &mut **message;
                let sources = match Sources::arm(regs, message) {
                    Ok(sources) => sources,
                    Err(error) => {
                        // The descriptor never reached ELSP.
                        return Retirement::Rejected(error);
                    }
                };
                let mut delivery = Err(RequestError::Transport);
                let retired = queue.submit(regs, &words, || delivery = message.wait(timer));
                let source = sources.disarm(regs, message);
                (retired, delivery.and(source))
            }
        };
        if let Err(error) = retirement {
            let reset = Streamer::Render.reset(regs, timer);
            nanami_runtime::println!("[intel-graphics] RCS timeout reset={:?}", reset);
            return Retirement::Uncertain(error);
        }
        // A lost MSI fails the probe even when the fence and context
        // save permit unbinding. Never reset an already retired streamer.
        match delivery {
            Ok(()) => Retirement::Retired,
            Err(error) => Retirement::Rejected(error),
        }
    }
}

/// Require the same GT1/GT2 inventory and full retirement as the boot
/// handoff. The live blitter owns the GT/render forcewake references.
pub fn probe(
    regs: &mut impl Registers,
    entries: Word,
    timer: Word,
    topology: &Topology,
    owner: &blt::Engine,
    mode: Probe,
) -> Result<(), RequestError> {
    let policy = owner.render_policy(regs)?;
    let base = Streamer::Render.base();
    if topology.slices() != 1
        || regs.read(base + 0x3c) & 1 != 0
        || regs.read(base + 0xd0) & 7 != 0
        || regs.read(0x941c) != 0
    {
        return Err(RequestError::Unsupported);
    }
    let queue = Queue::new(regs, Streamer::Render, entries, timer, policy)?;
    let mut context = exec::Context::new(
        1,
        2 * PAGE_BYTES,
        RenderEngine {
            regs,
            queue,
            timer,
            mode,
        },
    );
    context.allocate(1, PAGE_BYTES)?;
    context.allocate(2, PAGE_BYTES)?;
    let batch = context.map(1)?;
    let local = batch.local();
    let result_page = context.map(2)?;
    context.add_sync(1, Completion::Binary(false))?;
    // Exercise the upper canonical half of the VM with a guard page
    // at its top. None of the render data has a global GGTT alias.
    let dest = 0usize.wrapping_sub(2 * PAGE_BYTES);
    let objects = [
        Binding {
            handle: 2,
            alignment: PAGE_BYTES,
            offset: dest,
            flags: PINNED | ADDRESS_48 | WRITE,
        },
        Binding {
            handle: 1,
            alignment: PAGE_BYTES,
            offset: dest - PAGE_BYTES,
            flags: PINNED | ADDRESS_48,
        },
    ];
    // STORE_DATA_IMM uses a 48-bit field, unlike the full canonical
    // address in BATCH_BUFFER_START.
    let dest_high = ((dest >> 32) & 0xffff) as u32;
    // PPGTT maps just the batch and a zero-filled output page. Write
    // both boundaries so a partial or misdirected store cannot pass.
    let commands = [
        MI_STORE_DATA_IMM,
        dest as u32,
        dest_high,
        FIRST,
        MI_STORE_DATA_IMM,
        (dest + PAGE_BYTES - 4) as u32,
        dest_high,
        LAST,
        MI_BATCH_BUFFER_END,
        0,
    ];
    // SAFETY: the CPU exclusively owns both scratch pages before ELSP.
    unsafe {
        core::ptr::copy_nonoverlapping(commands.as_ptr(), local as *mut u32, commands.len());
    }
    crate::cache::flush(local, core::mem::size_of_val(&commands));
    drop(batch);
    let result = context.submit(&ExecBuffer {
        context: 1,
        flags: exec::NO_RELOC | exec::HANDLE_LUT | exec::FENCE_ARRAY,
        batch_start: 0,
        batch_length: core::mem::size_of_val(&commands) as u32,
        objects: &objects,
        points: &[Point {
            handle: 1,
            flags: exec::SIGNAL,
            value: 0,
        }],
    })?;
    if result != Outcome::Complete || context.completion(1) != Some(Completion::Binary(true)) {
        return Err(RequestError::Protocol);
    }
    context.destroy_sync(1)?;
    context.close(1)?;
    context.close(2)?;
    // The readback mapping survives close of its original handle.
    let output = result_page.local();
    crate::cache::flush(output, PAGE_BYTES);
    // SAFETY: both completion records and engine idle have been observed.
    for index in 0..PAGE_BYTES / 4 {
        let expected = if index == 0 {
            FIRST
        } else if index == PAGE_BYTES / 4 - 1 {
            LAST
        } else {
            0
        };
        if unsafe { core::ptr::read_volatile((output as *const u32).add(index)) } != expected {
            return Err(RequestError::Protocol);
        }
    }
    Ok(())
}
