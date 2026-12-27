//! Boot-only ownership transfer, before publishing any GPU client interface.
//! Retire firmware command contexts before changing shared GT policy (PAT),
//! independently of whether scanout found vacant GGTT entries. A filled GGTT
//! additionally requires a bounded, non-display allocation arena.
//! Register definitions/sequencing: Intel Gen9 PRM; i915 intel_reset.c.
use crate::gen9::{Mode, Registers, PAGE_BYTES};
use core::ops::Range;
use nanami_runtime::Word;
use nanami_uapi::device::DisplayStage;
use nanami_uapi::intel_graphics::{inventory, Platform, VideoEngines};

/// Only the phase is public. Preserve the precise reason on serial.
type Refusal = (DisplayStage, &'static str);

// RCS, BCS, VCS0, VECS, and on GT3/GT4, VCS1.
const ENGINES: [Word; 5] = [0x2000, 0x22000, 0x12000, 0x1a000, 0x1c000];
const FORCEWAKE: [(Word, Word); 3] = [(0xa188, 0x130044), (0xa278, 0xd84), (0xa270, 0xd88)];
const RESET: Word = 0x941c;
const ARENA_PAGES: Word = 128 * 1024 * 1024 / PAGE_BYTES;
const TOP_RESERVED_PAGES: Word = 32 * 1024 * 1024 / PAGE_BYTES;

/// Keep the whole CPU aperture (including firmware's primary scanout) and
/// every enabled hardware cursor. Never assume identical PTEs are scratch.
pub fn arena(
    regs: &impl Registers,
    entries: Word,
    aperture_bytes: Word,
) -> Result<Range<Word>, &'static str> {
    let low = aperture_bytes / PAGE_BYTES;
    let high = entries
        .min((1usize << 32) / PAGE_BYTES)
        .checked_sub(TOP_RESERVED_PAGES)
        .ok_or("GGTT too small")?;
    let cursors = cursors(regs);
    let mut end = high;
    loop {
        let start = end
            .checked_sub(ARENA_PAGES)
            .ok_or("GGTT arena unavailable")?;
        if start < low {
            return Err("GGTT arena overlaps CPU aperture");
        }
        if let Some(cursor) = cursors
            .iter()
            .find(|range| start < range.end && range.start < end)
        {
            end = cursor.start;
            continue;
        }
        return Ok(start..end);
    }
}

pub fn cursors(regs: &impl Registers) -> [Range<Word>; 3] {
    core::array::from_fn(|pipe| {
        let step = pipe * 0x1000;
        if regs.read(0x70080 + step) & 0x3f == 0 {
            return 0..0;
        }
        // Gen9's largest supported ARGB cursor is 256x256 (64 pages).
        let start = (regs.read(0x70084 + step) as Word & !0xfff) / PAGE_BYTES;
        start..start + 64
    })
}

fn wait(
    regs: &impl Registers,
    sleep: &mut impl FnMut() -> Result<(), &'static str>,
    register: Word,
    mask: u32,
    expected: u32,
) -> Result<(), &'static str> {
    poll(regs, sleep, register, mask, expected, 50)?
        .then_some(())
        .ok_or("GT handshake timeout")
}

fn poll(
    regs: &impl Registers,
    sleep: &mut impl FnMut() -> Result<(), &'static str>,
    register: Word,
    mask: u32,
    expected: u32,
    milliseconds: usize,
) -> Result<bool, &'static str> {
    for elapsed in 0..=milliseconds {
        let value = regs.read(register);
        if value == u32::MAX {
            return Err("GT register inaccessible");
        }
        if value & mask == expected {
            return Ok(true);
        }
        if elapsed < milliseconds {
            sleep()?;
        }
    }
    Ok(false)
}

fn domain_reset(
    regs: &mut impl Registers,
    sleep: &mut impl FnMut() -> Result<(), &'static str>,
    domain: u32,
) -> Result<(), &'static str> {
    // Repeat the acknowledged request to serialize reset completion; settle
    // afterwards. No PCI FLR, PLL/link reset, or display register programming.
    for _ in 0..2 {
        regs.write(RESET, domain);
        wait(regs, sleep, RESET, domain, 0)?;
    }
    sleep()
}

pub(super) fn engines(device: u16, render: bool) -> Option<&'static [Word]> {
    let (_, video) = inventory(device)?;
    // Ordinary builds preserve the original Coffee Lake S/H takeover
    // policy. The explicit RCS build admits the full Gen9 table.
    if !render && device >> 4 != 0x3e9 {
        return None;
    }
    Some(match video {
        VideoEngines::Single => &ENGINES[..4],
        VideoEngines::Dual => &ENGINES,
    })
}

pub fn render_requested() -> bool {
    nanami_uapi::intel_graphics::render_probe(option_env!("NANAMI_INTEL_RCS_PROBE")).is_some()
}

pub fn known_inventory(device: u16) -> bool {
    engines(device, render_requested()).is_some()
}

pub fn retire_firmware(
    regs: &mut impl Registers,
    device: u16,
    mode: Mode,
    sleep: impl FnMut() -> Result<(), &'static str>,
) -> Result<(), Refusal> {
    retire(regs, device, mode, render_requested(), sleep)
}

pub(super) fn retire(
    regs: &mut impl Registers,
    device: u16,
    mode: Mode,
    render: bool,
    sleep: impl FnMut() -> Result<(), &'static str>,
) -> Result<(), Refusal> {
    retire_gt(regs, device, 1 << mode.pipe, render, false, sleep)
}

/// A renderer beside a firmware framebuffer does not control its plane.
/// Require evidence of each running frame counter after retirement. Keep
/// forcewake until the render queue has finished using the device.
pub fn retire_for_render(
    regs: &mut impl Registers,
    device: u16,
    pipes: u8,
    sleep: impl FnMut() -> Result<(), &'static str>,
) -> Result<(), Refusal> {
    retire_gt(regs, device, pipes, true, true, sleep)
}

fn domains(platform: Platform) -> &'static [(Word, Word)] {
    match platform {
        Platform::Broadwell => &FORCEWAKE[..1],
        Platform::Gen9(_) => &FORCEWAKE,
    }
}

pub fn release(regs: &mut impl Registers, platform: Platform) {
    for &(request, _) in domains(platform).iter().rev() {
        regs.write(request, 1 << 16);
    }
}

/// Gen9 WaRsForcewakeAddDelayForAck (i915 intel_uncore.c). A collision
/// with an autonomous wake can lose either edge of the primary ACK.
/// A separate masked request can retrigger delivery. Only a transition
/// of our original bit establishes readiness.
fn wait_wake(
    regs: &mut impl Registers,
    platform: Platform,
    (request, ack): (Word, Word),
    expected: u32,
    sleep: &mut impl FnMut() -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    const AUX: u32 = 1 << 15;
    if poll(regs, sleep, ack, 1, expected, 50)? {
        return Ok(());
    }
    if let Platform::Gen9(_) = platform {
        for _ in 0..10 {
            // Never seize an existing auxiliary request, or proceed if
            // another agent changed the primary request while we slept.
            if regs.read(request) & (AUX | 1) != expected {
                return Err("GT forcewake request unavailable");
            }
            wait(regs, sleep, ack, AUX, 0)?;
            regs.write(request, (AUX << 16) | AUX);
            // One timer tick covers the specified 10..100 us settling
            // delay without spinning. Always release our auxiliary bit,
            // including on a timer error or inaccessible MMIO.
            let observed = sleep().and_then(|()| poll(regs, sleep, ack, AUX, AUX, 0));
            regs.write(request, AUX << 16);
            let responsive = observed?;
            wait(regs, sleep, ack, AUX, 0)?;
            if poll(regs, sleep, ack, 1, expected, 0)? {
                return Ok(());
            }
            // Retry a collision only on a responsive domain. Do not
            // repeatedly extend a timeout on an unresponsive GT.
            if !responsive {
                break;
            }
        }
    }
    Err("GT forcewake timeout")
}

/// A display may already have retired every GT context to obtain a GGTT
/// arena. Reacquire forcewake in that case without another device reset.
pub fn acquire(
    regs: &mut impl Registers,
    platform: Platform,
    mut sleep: impl FnMut() -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let domains = domains(platform);
    let mut acquired = 0;
    let result = (|| {
        for &domain @ (request, _) in domains {
            if regs.read(request) & 1 != 0 {
                return Err("GT forcewake already owned");
            }
            wait_wake(regs, platform, domain, 0, &mut sleep)?;
            regs.write(request, (1 << 16) | 1);
            acquired += 1;
        }
        for &domain in domains {
            wait_wake(regs, platform, domain, 1, &mut sleep)?;
        }
        // Broadwell WaRsForcewakeWaitTC0. Acknowledged forcewake alone
        // does not ensure subsequent GT register reads return valid data.
        if platform == Platform::Broadwell && !poll(regs, &mut sleep, 0x13805c, 7, 0, 5)? {
            return Err("GT thread did not enter C0");
        }
        Ok(())
    })();
    if result.is_err() {
        for (request, _) in domains[..acquired].iter().rev() {
            regs.write(*request, 1 << 16);
        }
    }
    result
}

fn retire_gt(
    regs: &mut impl Registers,
    device: u16,
    pipes: u8,
    render: bool,
    keep_awake: bool,
    mut sleep: impl FnMut() -> Result<(), &'static str>,
) -> Result<(), Refusal> {
    let mut stage = DisplayStage::Inventory;
    let engines = engines(device, render).ok_or((stage, "GT takeover requires a known engine inventory"))?;
    let (platform, video) = inventory(device).ok_or((stage, "unknown GT"))?;
    acquire(regs, platform, &mut sleep).map_err(|reason| (DisplayStage::Forcewake, reason))?;
    let result = (|| {
        if render {
            let mask = crate::topology::slice_mask(regs)
                .map_err(|_| "missing GT slice inventory")?;
            if video == VideoEngines::Single && mask != 1 {
                return Err("slice fuses disagree with single video engine inventory");
            }
            if platform == Platform::Broadwell && video == VideoEngines::Dual
                && mask.count_ones() < 2 {
                return Err("missing Broadwell GT3 slice");
            }
        }
        // Never force-reset an executing firmware batch (KBL/CFL hang risk).
        stage = DisplayStage::EngineIdle;
        for &base in engines {
            let control = regs.read(base + 0x3c);
            let state = regs.read(base + 0x9c);
            if control == u32::MAX || state == u32::MAX {
                return Err("GT engine inaccessible");
            }
            if control & 1 != 0
                && (state & (1 << 9) == 0
                    || regs.read(base + 0x30) & 0x1ffff8 != regs.read(base + 0x34) & 0x1ffff8)
            {
                return Err("firmware GT engine still executing");
            }
        }
        // Stop autonomous submissions, then get each command streamer's
        // READY_TO_RESET acknowledgement. Never bypass a failed handshake.
        stage = DisplayStage::Reset;
        if matches!(platform, Platform::Gen9(_)) {
            domain_reset(regs, &mut sleep, 1 << 5)?; // GuC, not display
        }
        let reset = (|| {
            for &base in engines {
                if regs.read(base + 0xd0) & (1 << 2) != 0 {
                    return Err("GT engine catastrophic error");
                }
                regs.write(base + 0xd0, (1 << 16) | 1);
                wait(regs, &mut sleep, base + 0xd0, 2, 2)?;
            }
            domain_reset(regs, &mut sleep, 1)?; // full GT, excludes display
            Ok(())
        })();
        for &base in engines {
            regs.write(base + 0xd0, 1 << 16);
        }
        reset?;
        for &base in engines {
            if regs.read(base + 0x3c) & 1 != 0 {
                return Err("GT ring survived reset");
            }
        }
        if render && matches!(platform, Platform::Gen9(_)) {
            stage = DisplayStage::ClockPolicy;
            // UCGCTL4 spans both media and render forcewake domains.
            // Apply WaDisableGafsUnitClkGating before releasing either.
            crate::gen9::update(regs, 0x940c, 0, 1 << 14)
                .map_err(|_| "GT clock gating did not latch")?;
        }
        if pipes == 0 { return Ok(()); }
        stage = DisplayStage::DisplayResume;
        let before = frames(regs);
        let mut pending = pipes;
        for _ in 0..40 {
            sleep()?;
            for (index, frame) in frames(regs).iter().enumerate() {
                if *frame != before[index] && *frame != u32::MAX {
                    pending &= !(1 << index);
                }
            }
            if pending == 0 {
                return Ok(());
            }
        }
        Err("display stopped after GT reset")
    })();
    if !keep_awake || result.is_err() {
        release(regs, platform);
    }
    result.map_err(|reason| (stage, reason))
}

pub fn frames(regs: &impl Registers) -> [u32; 3] {
    core::array::from_fn(|pipe| regs.read(0x70040 + pipe * 0x1000))
}
