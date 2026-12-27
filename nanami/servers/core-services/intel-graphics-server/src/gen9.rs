//! Gen9 native scanout in an inherited, linear XRGB8888 display mode.
//! No link/PLL changes and no writes to live firmware GGTT mappings.
use nanami_runtime::{RequestError, Word};

pub const PAGE_BYTES: Word = 4096;
const PIPE_STEP: Word = 0x1000;
const PLANE_CONTROL: Word = 0x70180;
const PLANE_STRIDE: Word = 0x70188;
const PLANE_POSITION: Word = 0x7018c;
const PLANE_SIZE: Word = 0x70190;
const PLANE_SURFACE: Word = 0x7019c;
const PLANE_OFFSET: Word = 0x701a4;
const PLANE_LIVE: Word = 0x701ac;
const PIPE_SOURCE: Word = 0x6001c;
const PIPE_FRAME: Word = 0x70040;
const PIPE_TIMESTAMP: Word = 0x70048;
const TIMESTAMP_CTR: Word = 0x44070;
const PLANE_ENABLE: u32 = 1 << 31;
const FORMAT_MASK: u32 = 15 << 24;
const FORMAT_XRGB8888: u32 = 4 << 24;
const UNSUPPORTED_LAYOUT: u32 =
    (3 << 21) | (1 << 20) | (1 << 15) | (7 << 10) | (1 << 9) | (1 << 8) | (3 << 4) | 3;
const FBC_CONTROL: Word = 0x43208;
const PSR_CONTROL: Word = 0x64800;
const DC_STATE_ENABLE: Word = 0x45504;
const ENABLE: u32 = 1 << 31;
const MAX_FRAME_BYTES: Word = 64 * 1024 * 1024;
pub const GGTT_FLUSH_CONTROL: Word = 0x101008;

pub trait Registers {
    fn read(&self, offset: Word) -> u32;
    fn write(&mut self, offset: Word, value: u32);
    fn pte(&self, index: Word) -> u64;
    fn write_pte(&mut self, index: Word, value: u64);
    fn allocatable(&self, _index: Word) -> bool {
        true
    }
    fn search_window(&self) -> (core::ops::Range<Word>, Word) {
        (1..Word::MAX, 1)
    }
    fn record_span(&mut self, _range: core::ops::Range<Word>, _bound: bool) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub pipe: Word,
    pub width: Word,
    pub height: Word,
    pub stride: Word,
    pub bytes: Word,
    pub original_surface: u32,
    pub refresh_millihz: u32,
}

pub fn discover(registers: &impl Registers, aperture_bytes: Word) -> Result<Mode, RequestError> {
    discover_mode(registers, aperture_bytes).map_err(|_| RequestError::Unsupported)
}

pub fn discover_mode(
    registers: &impl Registers,
    aperture_bytes: Word,
) -> Result<Mode, &'static str> {
    // Active compression/self-refresh has additional ownership and power
    // sequencing requirements. Leave such firmware configurations untouched.
    if registers.read(FBC_CONTROL) & ENABLE != 0
        || registers.read(PSR_CONTROL) & ENABLE != 0
        || registers.read(DC_STATE_ENABLE) & 0x1f != 0
    {
        return Err("firmware compression/self-refresh/display power state");
    }
    let mut result = None;
    for pipe in 0..3 {
        let step = pipe * PIPE_STEP;
        for plane in 1..3 {
            if registers.read(PLANE_CONTROL + step + plane * 0x100) & PLANE_ENABLE != 0 {
                return Err("additional active plane");
            }
        }
        let control = registers.read(PLANE_CONTROL + step);
        if control & PLANE_ENABLE == 0 {
            continue;
        }
        if result.is_some() {
            return Err("multiple active pipes");
        }
        if control & FORMAT_MASK != FORMAT_XRGB8888 || control & UNSUPPORTED_LAYOUT != 0 {
            return Err("primary plane pixel format/layout");
        }
        if registers.read(PLANE_POSITION + step) != 0 || registers.read(PLANE_OFFSET + step) != 0 {
            return Err("plane position/offset");
        }
        let size = registers.read(PLANE_SIZE + step);
        let width = ((size & 0xffff) + 1) as Word;
        let height = ((size >> 16) + 1) as Word;
        let source = registers.read(PIPE_SOURCE + step);
        if width != ((source >> 16) + 1) as Word || height != ((source & 0xffff) + 1) as Word {
            return Err("scaled plane"); // Do not silently adopt scaling.
        }
        let stride = (registers.read(PLANE_STRIDE + step) as Word & 0xfff) * 64;
        let bytes = stride.checked_mul(height).ok_or("stride overflow")?;
        let original_surface = registers.read(PLANE_SURFACE + step);
        if width > 8192
            || height > 4096
            || stride < width * 4
            || bytes == 0
            || bytes > MAX_FRAME_BYTES
            || original_surface & 0xfff != 0
            || (original_surface as Word)
                .checked_add(bytes)
                .is_none_or(|end| end > aperture_bytes)
        {
            return Err("plane geometry/aperture bounds");
        }
        result = Some(Mode {
            pipe,
            width,
            height,
            stride,
            bytes,
            original_surface,
            refresh_millihz: 0,
        });
    }
    result.ok_or("no active primary plane")
}

pub fn frame(registers: &impl Registers, mode: Mode) -> u32 {
    registers.read(PIPE_FRAME + mode.pipe * PIPE_STEP)
}

/// Gen9 latches the display's microsecond counter at every start of
/// vertical blank. Sample both within the same frame. A repeated race
/// invalidates the optional timing, never the stopped-pipe check.
pub struct Vblank {
    pub count: u32,
    timestamp: Option<(u32, u32)>,
}

impl Vblank {
    pub fn read(regs: &impl Registers, mode: Mode) -> Self {
        let mut count = frame(regs, mode);
        // A sample taken just after a latch can straddle the edge. Use
        // the ending count for a single retry, never spin for a frame.
        for _ in 0..2 {
            let stamp = regs.read(PIPE_TIMESTAMP + mode.pipe * PIPE_STEP);
            let now = regs.read(TIMESTAMP_CTR);
            let after = frame(regs, mode);
            if count == after {
                return Self { count, timestamp: Some((stamp, now.wrapping_sub(stamp))) };
            }
            count = after;
        }
        Self { count, timestamp: None }
    }

    pub fn refresh_since(&self, start: &Self) -> Option<u32> {
        let (first, first_age) = start.timestamp?;
        let (last, last_age) = self.timestamp?;
        let frames = u64::from(self.count.wrapping_sub(start.count));
        let micros = u64::from(last.wrapping_sub(first));
        // Neither timestamp may be more than one whole period old.
        // Allow one microsecond of quantization at each sample.
        if frames == 0 || micros < frames
            || u64::from(first_age.max(last_age)) * frames > micros + frames
        {
            return None;
        }
        u32::try_from((frames * 1_000_000_000 + micros / 2) / micros).ok()
    }

    /// Microseconds left in this frame. A scheduling hint only, even
    /// when both counters are stable.
    pub fn until_next_us(regs: &impl Registers, mode: Mode) -> Option<Word> {
        let rate = mode.refresh_millihz;
        let period = (1_000_000_000 + rate / 2).checked_div(rate)?;
        let (_, age) = Self::read(regs, mode).timestamp?;
        Some(period.checked_sub(age)? as Word)
    }
}

pub fn flip(registers: &mut impl Registers, mode: Mode, surface: Word) -> Result<(), RequestError> {
    if surface & (PAGE_BYTES - 1) != 0 || surface > u32::MAX as Word {
        return Err(RequestError::InvalidArgument);
    }
    // Only the base changes: format, stride, clocks, links and watermarks stay
    // unchanged. PLANE_SURF arms the hardware's vblank-buffered update.
    registers.write(PLANE_SURFACE + mode.pipe * PIPE_STEP, surface as u32);
    let _ = registers.read(PLANE_SURFACE + mode.pipe * PIPE_STEP);
    Ok(())
}

pub fn latched(registers: &impl Registers, mode: Mode, surface: Word) -> bool {
    registers.read(PLANE_LIVE + mode.pipe * PIPE_STEP) & !0xfff == surface as u32
}

/// Plan both boot allocations before changing any PTEs. A first-fit
/// scanout can split the only hole large enough for the saved contexts.
/// At each free page either this run fits both allocations, or the
/// largest *completed* run must fit the other one. No bitmap is needed.
pub fn boot_spans(
    registers: &impl Registers, entries: Word, scanout: Word, render: Word,
) -> Option<(Word, Word)> {
    let (owned, _) = registers.search_window();
    let start = owned.start.max(1);
    let end = owned.end.min(entries);
    let total = scanout.checked_add(render)?;
    if scanout == 0 || render == 0 || total > end.saturating_sub(start) {
        return None;
    }
    let mut largest = 0..0;
    let mut run = start;
    for index in start..end {
        if !registers.allocatable(index) || registers.pte(index) & 1 != 0 {
            if index - run > largest.len() {
                largest = run..index;
            }
            run = index + 1;
            continue;
        }
        let pages = index + 1 - run;
        if pages >= total {
            return Some((run, run + scanout));
        }
        if pages >= render && largest.len() >= scanout {
            return Some((largest.start, run));
        }
        if pages >= scanout && largest.len() >= render {
            return Some((run, largest.start));
        }
    }
    None
}

/// Reserve invalid PTEs only within the driver's allocation domain. Bit zero
/// is Present; unused address/cache bits do not make an invalid PTE live.
pub fn free_span(
    registers: &impl Registers,
    entries: Word,
    pages: Word,
) -> Result<Word, RequestError> {
    let (owned, hint) = registers.search_window();
    let start = owned.start.max(1);
    let end = owned.end.min(entries);
    if pages == 0 || pages > end.saturating_sub(start) {
        return Err(RequestError::Unsupported);
    }
    // Start just past the previous allocation. On wrap include a span
    // that might straddle the hint. The hint never implies PTE ownership.
    let cursor = hint.clamp(start, end);
    let wrap_end = cursor.saturating_add(pages - 1).min(end);
    for range in [cursor..end, start..wrap_end] {
        if range.len() < pages { continue; }
        let mut count = 0;
        for index in range {
            if registers.allocatable(index) && registers.pte(index) & 1 == 0 {
                count += 1;
            } else {
                count = 0;
            }
            if count == pages {
                return Ok(index + 1 - pages);
            }
        }
    }
    Err(RequestError::Unsupported)
}

pub fn bind(
    registers: &mut impl Registers,
    start: Word,
    physical: Word,
    pages: Word,
) -> Result<(), RequestError> {
    if pages == 0 || start == 0 || start.checked_add(pages).is_none()
        || physical & (PAGE_BYTES - 1) != 0
        || pages
            .checked_mul(PAGE_BYTES)
            .and_then(|bytes| physical.checked_add(bytes))
            .is_none_or(|end| end > (1usize << 39))
    {
        return Err(RequestError::Unsupported);
    }
    for index in 0..pages {
        if !registers.allocatable(start + index) || registers.pte(start + index) & 1 != 0 {
            return Err(RequestError::Protocol);
        }
    }
    for index in 0..pages {
        let pte = (physical + index * PAGE_BYTES) as u64 | 1;
        registers.write_pte(start + index, pte);
        if registers.pte(start + index) != pte {
            unbind(registers, start, index + 1);
            return Err(RequestError::Protocol);
        }
    }
    registers.write(GGTT_FLUSH_CONTROL, 1);
    let _ = registers.read(GGTT_FLUSH_CONTROL);
    registers.record_span(start..start + pages, true);
    Ok(())
}

pub fn unbind(registers: &mut impl Registers, start: Word, pages: Word) {
    for index in 0..pages {
        registers.write_pte(start + index, 0);
    }
    registers.write(GGTT_FLUSH_CONTROL, 1);
    let _ = registers.read(GGTT_FLUSH_CONTROL);
    registers.record_span(start..start + pages, false);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: Word,
    pub y: Word,
    pub width: Word,
    pub height: Word,
}

impl Rect {
    pub fn checked(mode: Mode, position: Word, size: Word) -> Result<Self, RequestError> {
        let (x, y) = (position & 0xffff_ffff, position >> 32);
        let (width, height) = (size & 0xffff_ffff, size >> 32);
        if x >= mode.width || y >= mode.height || width == 0 || height == 0 {
            return Err(RequestError::InvalidArgument);
        }
        Ok(Self {
            x,
            y,
            width: width.min(mode.width - x),
            height: height.min(mode.height - y),
        })
    }
}

/// Read-modify-write a plain GT register under its forcewake domains.
/// Never use this helper for write-one-to-clear or masked registers.
pub(crate) fn update(
    regs: &mut impl Registers,
    offset: Word,
    clear: u32,
    set: u32,
) -> Result<u32, RequestError> {
    let previous = regs.read(offset);
    if previous == u32::MAX {
        return Err(RequestError::Protocol);
    }
    let next = previous & !clear | set;
    regs.write(offset, next);
    let readback = regs.read(offset);
    if readback == u32::MAX || (readback ^ next) & (clear | set) != 0 {
        nanami_runtime::println!(
            "[intel-graphics] GT init reg={:#x} expected={:#x} actual={:#x}",
            offset,
            next,
            readback
        );
        return Err(RequestError::Protocol);
    }
    Ok(previous)
}
