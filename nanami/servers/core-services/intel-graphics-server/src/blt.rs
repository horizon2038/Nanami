//! Gen9 BCS, one trusted logical context and one synchronous submission at a
//! time. No raw batches, legacy ring submission, global GPU reset or IRQs.
#[path = "blt/commands.rs"]
pub mod commands;
use crate::execlist::{wait, Queue, Streamer};
use crate::gen9::Registers;
use nanami_runtime::{RequestError, Word};
use nanami_uapi::gpu::{Layout, Rect};
const PAGE: Word = 4096;
const MAX_COMMAND_DWORDS: usize = 64;
const BASE: Word = 0x22000;
const FORCEWAKE: Word = 0xa188;
const FORCEWAKE_ACK: Word = 0x130044;
const RENDER_FORCEWAKE: Word = 0xa278;
const RENDER_ACK: Word = 0xd84;
// Multi-threaded forcewake has separate kernel/user request/ACK bits. Do not
// mistake firmware's bit 0 for ownership of our user's bit 1, or clear it.
const WAKE_CLIENT: u32 = 1 << 1;
const MI_MODE: Word = BASE + 0x9c;
const IDLE: u32 = 1 << 9;

pub struct Engine {
    pub failed: bool,
    retirement: Result<(), RequestError>,
    queue: Queue,
    retired_gt: bool,
}
fn reset_bcs(regs: &mut impl Registers, timer: Word) -> Result<(), RequestError> {
    let control = regs.read(BASE + 0x3c);
    if control == u32::MAX {
        return Err(RequestError::Protocol);
    }
    // A disabled ring has no valid context to drain. An enabled firmware
    // ring must be idle; never force a reset through an executing batch.
    if control & 1 != 0
        && (regs.read(MI_MODE) & IDLE == 0
            || regs.read(BASE + 0x30) & 0x1ffff8 != regs.read(BASE + 0x34) & 0x1ffff8)
    {
        nanami_runtime::println!(
            "[intel-graphics] BCS firmware ring still executing control={:#x} mode={:#x}",
            control,
            regs.read(MI_MODE)
        );
        return Err(RequestError::Unsupported);
    }
    Streamer::Blitter.reset(regs, timer)
}
impl Engine {
    pub fn new(
        regs: &mut impl Registers,
        entries: Word,
        timer: Word,
    ) -> Result<Self, RequestError> {
        Self::initialize(regs, entries, timer, false)
    }

    /// Only after the full GT retirement handshake, before any new context
    /// submission. Does not itself reset render/media/display or acquire them.
    pub fn after_gt_retirement(
        regs: &mut impl Registers,
        entries: Word,
        timer: Word,
    ) -> Result<Self, RequestError> {
        Self::initialize(regs, entries, timer, true)
    }

    /// The prepared RCS owns forcewake and has installed the shared PAT.
    /// All engines have already acknowledged GT reset. Set up the optional
    /// blitter without taking a second wake client or touching global policy.
    /// A failed allocation or pixel check costs only 2D acceleration. If a
    /// submitted job cannot be retired, require a BCS-only reset before RCS.
    pub fn alongside_render(
        regs: &mut impl Registers,
        entries: Word,
        timer: Word,
    ) -> Result<Option<Self>, RequestError> {
        if regs.read(BASE + 0x3c) & 1 != 0
            || regs.read(BASE + 0xd0) & 7 != 0
            || regs.read(0x941c) != 0
        {
            return Err(RequestError::Protocol);
        }
        let mut engine = match Self::prepare(regs, entries, timer, false) {
            Ok(engine) => engine,
            Err(error) => {
                nanami_runtime::println!("[intel-graphics] BCS unavailable: {}; leaving RCS enabled", error);
                return Ok(None);
            }
        };
        if engine.verify(regs).is_err() {
            // A pixel mismatch after confirmed completion needs no
            // reset. A timeout already attempted retirement in submit.
            engine.retirement?;
            return Ok(None);
        }
        Ok(Some(engine))
    }

    fn initialize(
        regs: &mut impl Registers,
        entries: Word,
        timer: Word,
        retired_gt: bool,
    ) -> Result<Self, RequestError> {
        let domains = [(FORCEWAKE, FORCEWAKE_ACK), (RENDER_FORCEWAKE, RENDER_ACK)];
        let mut acquired = 0;
        let result = (|| {
            for (request, ack) in domains {
                if regs.read(request) & WAKE_CLIENT != 0 {
                    nanami_runtime::println!(
                        "[intel-graphics] BCS forcewake client already active register={:#x}",
                        request
                    );
                    return Err(RequestError::Unsupported);
                }
                wait(regs, timer, ack, WAKE_CLIENT, 0)?;
                regs.write(request, (WAKE_CLIENT << 16) | WAKE_CLIENT);
                acquired += 1;
                wait(regs, timer, ack, WAKE_CLIENT, WAKE_CLIENT)?;
            }
            reset_bcs(regs, timer)?;
            Self::prepare(regs, entries, timer, retired_gt)
        })();
        if result.is_err() {
            // Prepare can only fail before submission. Self-test failures are
            // handled below, retaining the engine's DMA once ELSP was written.
            for (request, _) in domains[..acquired].iter().rev() {
                regs.write(*request, WAKE_CLIENT << 16);
            }
        }
        let mut engine = result?;
        engine.verify(regs)?;
        Ok(engine)
    }

    fn verify(&mut self, regs: &mut impl Registers) -> Result<(), RequestError> {
        if let Err(error) = self.self_test(regs) {
            nanami_runtime::println!(
                "[intel-graphics] BCS self-test failed: {}; retaining private engine DMA",
                error
            );
            return Err(error);
        }
        nanami_runtime::println!("[intel-graphics] Gen9 BCS accelerated fill/copy/present ready");
        Ok(())
    }
    fn prepare(
        regs: &mut impl Registers,
        entries: Word,
        timer: Word,
        retired_gt: bool,
    ) -> Result<Self, RequestError> {
        // reset_bcs acknowledged and retired the inherited context. MI_MODE's
        // idle indication need not be asserted on a reset/disabled streamer.
        let policy = crate::ppgtt::pat(regs, retired_gt)?;
        Ok(Self {
            failed: false,
            retirement: Ok(()),
            retired_gt,
            queue: Queue::new(
                regs, entries, timer, policy, None,
                &mut nanami_uapi::gpu::renderer::StartupFailure::Blitter,
            )?,
        })
    }
    pub fn render_policy(&self, regs: &mut impl Registers) -> Result<u64, RequestError> {
        if !self.retired_gt || self.failed {
            return Err(RequestError::Unsupported);
        }
        for register in [FORCEWAKE, FORCEWAKE_ACK, RENDER_FORCEWAKE, RENDER_ACK] {
            let value = regs.read(register);
            if value == u32::MAX || value & WAKE_CLIENT == 0 {
                return Err(RequestError::Protocol);
            }
        }
        // Never modify the PAT after submitting the first BCS context.
        crate::ppgtt::pat(regs, false)
    }

    fn submit(&mut self, regs: &mut impl Registers, command: &[u32]) -> Result<(), RequestError> {
        if self.failed {
            return Err(RequestError::Transport);
        }
        if command.len() > MAX_COMMAND_DWORDS {
            return Err(RequestError::InvalidArgument);
        }
        let mut words = [0; 80];
        words[0] = commands::MI_ARB_ENABLE;
        let fence = self.queue.fence();
        words[1..5].copy_from_slice(&commands::flush(fence + 64, 0, true));
        words[5..5 + command.len()].copy_from_slice(command);
        let end = 5 + command.len();
        words[end..end + 4].copy_from_slice(&commands::flush(fence, self.queue.next_id(), false));
        let count = (end + 4 + 1) & !1;
        let mut posted = false;
        let result = self.queue.submit(regs, &words[..count], |_| {
            posted = true;
            crate::execlist::PollStart::Submission
        });
        if result.is_err() && posted {
            // A late write must not reach a scanout or client after
            // the timeout. Never retry this operation or reuse its DMA,
            // even if the engine-specific reset acknowledged.
            self.failed = true;
            self.retirement = self.queue.stop_and_reset(regs);
            nanami_runtime::println!(
                "[intel-graphics] BCS timeout reset={:?}, DMA retained", self.retirement
            );
        }
        result.map(|_| ())
    }
    fn self_test(&mut self, regs: &mut impl Registers) -> Result<(), RequestError> {
        // Nonzero origins and padded rows expose pitch/coordinate mistakes;
        // untouched pixels and the rest of each scratch page are canaries.
        let layout = Layout::new(16, 16, 128).unwrap();
        let rect = Rect {
            x: 2,
            y: 3,
            width: 7,
            height: 9,
        };
        self.fill(
            regs,
            self.queue.gpu + 4 * PAGE,
            layout,
            self.queue.memory + 4 * PAGE,
            rect,
            0x12345678,
        )?;
        // Exercise a CPU write after the GPU has cached this source, then a
        // second GPU read. The normal COPY ownership flush must expose it.
        let first =
            (self.queue.memory + 4 * PAGE + rect.y * layout.stride + rect.x * 4) as *mut u32;
        if unsafe { core::ptr::read_volatile(first) } != 0x12345678 {
            self.failed = true;
            return Err(RequestError::Protocol);
        }
        unsafe {
            core::ptr::write_volatile(first, 0x89abcdef);
        }
        self.copy(
            regs,
            self.queue.gpu + 4 * PAGE,
            layout,
            self.queue.memory + 4 * PAGE,
            self.queue.gpu + 5 * PAGE,
            layout,
            self.queue.memory + 5 * PAGE,
            rect,
            4,
            5,
        )?;
        crate::cache::flush(self.queue.memory + 4 * PAGE, 2 * PAGE);
        for (page, x, y) in [(4, 2, 3), (5, 4, 5)] {
            let pixels = unsafe {
                core::slice::from_raw_parts(
                    (self.queue.memory + page * PAGE) as *const u32,
                    PAGE / 4,
                )
            };
            for (index, &pixel) in pixels.iter().enumerate() {
                let column = index % (layout.stride / 4);
                let row = index / (layout.stride / 4);
                let expected = if (x..x + rect.width).contains(&column)
                    && (y..y + rect.height).contains(&row)
                {
                    if column == x && row == y {
                        0x89abcdef
                    } else {
                        0x12345678
                    }
                } else {
                    0
                };
                if pixel != expected {
                    self.failed = true;
                    return Err(RequestError::Protocol);
                }
            }
        }
        Ok(())
    }
    pub fn map(&mut self, gpu: Word, physical: Word, bytes: Word) -> Result<(), RequestError> {
        if self.failed {
            return Err(RequestError::Transport);
        }
        // BLT packets encode 32-bit surface addresses. The render VM
        // accepts wider offsets, but those would be truncated here.
        if gpu.checked_add(bytes).is_none_or(|end| end > (1usize << 32)) {
            return Err(RequestError::InvalidArgument);
        }
        self.queue.tables.map(gpu, physical, bytes)
    }
    pub fn unmap(&mut self, gpu: Word, bytes: Word) -> Result<(), RequestError> {
        if self.failed {
            return Err(RequestError::Transport);
        }
        self.queue.tables.unmap(gpu, bytes);
        Ok(())
    }
    pub fn fill(
        &mut self,
        regs: &mut impl Registers,
        gpu: Word,
        layout: Layout,
        local: Word,
        rect: Rect,
        color: u32,
    ) -> Result<(), RequestError> {
        if self.failed {
            return Err(RequestError::Transport);
        }
        let command = commands::fill(gpu, layout, rect, color)?;
        crate::cache::flush_rect(local, layout.stride, rect);
        self.submit(regs, &command)?;
        crate::cache::flush_rect(local, layout.stride, rect);
        Ok(())
    }
    pub fn copy(
        &mut self,
        regs: &mut impl Registers,
        source: Word,
        source_layout: Layout,
        source_local: Word,
        target: Word,
        target_layout: Layout,
        target_local: Word,
        rect: Rect,
        x: Word,
        y: Word,
    ) -> Result<(), RequestError> {
        if self.failed {
            return Err(RequestError::Transport);
        }
        let command = commands::copy(source, source_layout, target, target_layout, rect, x, y)?;
        let destination = Rect {
            x,
            y,
            width: rect.width,
            height: rect.height,
        };
        crate::cache::flush_rect(source_local, source_layout.stride, rect);
        crate::cache::flush_rect(target_local, target_layout.stride, destination);
        self.submit(regs, &command)?;
        crate::cache::flush_rect(target_local, target_layout.stride, destination);
        Ok(())
    }
}
