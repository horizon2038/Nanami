use crate::gen9::{self, Mode, Rect, Registers, PAGE_BYTES};
use alloc::vec::Vec;
use core::{
    ops::Range,
    ptr,
    sync::atomic::{fence, Ordering},
};
use nanami_client::pci::{self, Device};
use nanami_runtime::{RequestError, Word};
use nanami_uapi::device::DisplayStage;
use nanami_uapi::gfx::display::transaction::MAX_SCANOUT_WAIT_MS;
use nanami_uapi::gpu::{renderer::StartupFailure, Layout, Rect as DamageRect, MAX_PRESENT_BATCH};

const MMIO_BYTES: Word = 2 * 1024 * 1024;
const GGTT_OFFSET: Word = 8 * 1024 * 1024;
const ADDRESS_LIMIT: Word = 1usize << 39;
pub(crate) const SLOT_FLIP_NOTIFICATION: Word = 26;

pub struct Hardware {
    mmio: Word,
    table: Word,
    entries: Word,
    owned: Range<Word>,
    next_page: Word,
    protected: [Range<Word>; 4],
}

impl Registers for Hardware {
    fn read(&self, offset: Word) -> u32 {
        assert!(offset <= MMIO_BYTES - 4 && offset & 3 == 0);
        unsafe { ptr::read_volatile((self.mmio + offset) as *const u32) }
    }
    fn write(&mut self, offset: Word, value: u32) {
        assert!(offset <= MMIO_BYTES - 4 && offset & 3 == 0);
        unsafe {
            ptr::write_volatile((self.mmio + offset) as *mut u32, value);
        }
    }
    fn pte(&self, index: Word) -> u64 {
        assert!(index < self.entries);
        unsafe { ptr::read_volatile((self.table + index * 8) as *const u64) }
    }
    fn write_pte(&mut self, index: Word, value: u64) {
        assert!(index < self.entries);
        unsafe {
            ptr::write_volatile((self.table + index * 8) as *mut u64, value);
        }
    }
    fn allocatable(&self, index: Word) -> bool {
        self.owned.contains(&index) && !self.protected.iter().any(|range| range.contains(&index))
    }
    fn search_window(&self) -> (Range<Word>, Word) {
        (self.owned.clone(), self.next_page)
    }
    fn record_span(&mut self, range: Range<Word>, bound: bool) {
        self.next_page = if bound { range.end } else { self.next_page.min(range.start) };
    }
}

struct FirmwareArena {
    range: Range<Word>,
    saved: Vec<u64>,
}
impl FirmwareArena {
    /// Only after full GT retirement, never while another engine is active.
    fn take(&self, hardware: &mut Hardware) -> Result<(), RequestError> {
        hardware.owned = self.range.clone();
        for index in self.range.clone() {
            hardware.write_pte(index, 0);
            if hardware.pte(index) != 0 {
                self.restore(hardware);
                return Err(RequestError::Protocol);
            }
        }
        hardware.write(gen9::GGTT_FLUSH_CONTROL, 1);
        let _ = hardware.read(gen9::GGTT_FLUSH_CONTROL);
        Ok(())
    }

    fn restore(&self, hardware: &mut Hardware) {
        for (index, pte) in self.saved.iter().enumerate() {
            hardware.write_pte(self.range.start + index, *pte);
        }
        hardware.write(gen9::GGTT_FLUSH_CONTROL, 1);
        let _ = hardware.read(gen9::GGTT_FLUSH_CONTROL);
    }
}

struct QueuedFlip {
    before: Option<Word>,
    delay_ms: Word,
}

/// DMA remains owned for the lifetime of scanout, even on a flip timeout.
pub struct Scanout {
    pub(super) identity: crate::topology::Identity,
    pub mode: Mode,
    pub output: Option<crate::connector::Connector>,
    hardware: Hardware,
    memory: Word,
    frame_bytes: Word,
    ggtt_start: Word,
    bound_pages: Word,
    front: usize,
    // While scanning a client image, both internal buffers are stale.
    // A failed latch pins the prospective reader as well as the old one.
    direct: Option<nanami_gpu::Buffer>,
    pending_direct: Option<Word>,
    queued_flip: Option<QueuedFlip>,
    pub(crate) render_service: bool,
    cursor: Option<cursor::Plane>,
    pipeline: Option<modeset::Pipeline>,
    dirty: [[Option<DamageRect>; MAX_PRESENT_BATCH]; 2],
    started: bool,
    failed: bool,
    timer: Word,
    profile: crate::profile::Profile,
    blitter: Option<crate::blt::Engine>,
    // GT ownership and GGTT allocation are different facts. Vacant PTEs do
    // not grant permission to modify the GT-wide private PAT.
    gt_retired: bool,
    engines_initialized: bool,
    firmware_arena: Option<FirmwareArena>,
}

#[path = "hardware/firmware.rs"]
pub(super) mod firmware;
#[path = "hardware/cursor.rs"]
mod cursor;
#[path = "hardware/modeset.rs"]
mod modeset;
#[path = "hardware/controller.rs"]
mod controller;
pub use controller::Controller;

pub enum Acceleration<'irq, 'diagnostic> {
    Blitter,
    Probe(crate::rcs::Probe<'irq>),
    Resident(&'diagnostic mut StartupFailure),
}

pub struct RenderQueue {
    pub regs: Hardware,
    pub queue: crate::execlist::Queue,
    pub identity: crate::topology::Identity,
    pub topology: crate::topology::Topology,
}

/// No display, GGTT or engine write is allowed while constructing this
/// plan. A failed plan leaves the controller usable for render-only boot.
pub struct ScanoutPlan {
    mode: Mode,
    frame_bytes: Word,
    physical: Word,
    memory: Word,
    region: ScanoutRegion,
}

enum ScanoutRegion {
    Vacant { start: Word, render_hint: Option<Word> },
    Firmware(FirmwareArena),
}

impl Scanout {
    #[cfg(test)]
    pub fn new(port: Word, device: Device, timer: Word) -> Result<Self, RequestError> {
        let mut stage = DisplayStage::Discovery;
        let mut mapped = Controller::map(port, device, timer, &mut stage)?;
        let mode = mapped.display_mode()?;
        let plan = Self::prepare(&mut mapped, mode, false)?;
        Self::attach(mapped, plan, &mut stage)
    }

    pub fn prepare(mapped: &mut Controller, mode: Mode, render: bool) -> Result<ScanoutPlan, RequestError> {
        let hardware = &mut mapped.hardware;
        let layout = &mapped.layout;
        let frame_bytes = mode
            .bytes
            .checked_add(PAGE_BYTES - 1)
            .ok_or(RequestError::Protocol)?
            & !(PAGE_BYTES - 1);
        let pages = (frame_bytes / PAGE_BYTES) * 2;
        let original_start = mode.original_surface as Word / PAGE_BYTES;
        hardware.protected[0] = original_start..original_start + frame_bytes / PAGE_BYTES;
        let cursors = crate::handoff::cursors(hardware);
        for (slot, cursor) in hardware.protected[1..].iter_mut().zip(cursors) {
            *slot = cursor;
        }
        // First try invalid PTEs (including nonzero, non-present entries).
        // A full table requires explicit command-engine ownership transfer,
        // not guessing which valid firmware PTEs are scratch mappings.
        let scanout_entries = hardware.entries.min((1usize << 32) / PAGE_BYTES);
        let render_pages = if render {
            crate::execlist::render::Bank::required(mapped.identity.platform) / PAGE_BYTES
        } else {
            0
        };
        let vacant = if render {
            gen9::boot_spans(hardware, scanout_entries, pages, render_pages)
                .map(|(start, next)| (start, Some(next)))
        } else {
            gen9::free_span(hardware, scanout_entries, pages).ok().map(|start| (start, None))
        };
        let region = if let Some((start, render_hint)) = vacant {
            ScanoutRegion::Vacant { start, render_hint }
        } else {
            let range = crate::handoff::arena(hardware, scanout_entries, layout.aperture_bytes)
                .map_err(|reason| {
                    nanami_runtime::println!(
                        "[intel-graphics] GGTT takeover unavailable: {}",
                        reason
                    );
                    RequestError::Unsupported
                })?;
            if range.len() < pages + render_pages {
                return Err(RequestError::Unsupported);
            }
            ScanoutRegion::Firmware(FirmwareArena {
                saved: range.clone().map(|index| hardware.pte(index)).collect(),
                range,
            })
        };
        let bytes = frame_bytes.checked_mul(2).ok_or(RequestError::Protocol)?;
        let (physical, memory) = nanami_runtime::request_dma(bytes)?;
        if physical
            .checked_add(bytes)
            .is_none_or(|end| end > ADDRESS_LIMIT)
        {
            let _ = nanami_runtime::request_mapping_release(memory, bytes);
            return Err(RequestError::Unsupported);
        }
        let (_, original) = nanami_runtime::request_mmio(
            layout.aperture + mode.original_surface as Word,
            frame_bytes,
        ).map_err(|error| {
            let _ = nanami_runtime::request_mapping_release(memory, bytes);
            error
        })?;
        unsafe {
            ptr::copy_nonoverlapping(original as *const u8, memory as *mut u8, mode.bytes);
            ptr::copy_nonoverlapping(
                original as *const u8,
                (memory + frame_bytes) as *mut u8,
                mode.bytes,
            );
        }
        crate::cache::flush(memory, frame_bytes * 2);
        Ok(ScanoutPlan { mode, frame_bytes, physical, memory, region })
    }

    pub fn attach(mapped: Controller, plan: ScanoutPlan, stage: &mut DisplayStage) -> Result<Self, RequestError> {
        *stage = DisplayStage::Scanout;
        let Controller { identity, mut hardware, timer, .. } = mapped;
        let ScanoutPlan { mode, frame_bytes, physical, memory, region } = plan;
        let pages = (frame_bytes / PAGE_BYTES) * 2;
        let mut firmware_arena = None;
        let (start, render_hint) = match region {
            ScanoutRegion::Vacant { start, render_hint } => (start, render_hint),
            ScanoutRegion::Firmware(arena) => {
                crate::handoff::retire_firmware(&mut hardware, identity.device, mode, || {
                    nanami_client::timer::timer_service_sleep_milliseconds(timer, 1)
                        .map_err(|_| "timer unavailable during GT takeover")
                })
                .map_err(|(failed, reason)| {
                    *stage = failed;
                    nanami_runtime::println!(
                        "[intel-graphics] GT ownership transfer refused: {}",
                        reason
                    );
                    RequestError::Unsupported
                })?;
                arena.take(&mut hardware)?;
                nanami_runtime::println!(
                    "[intel-graphics] firmware GT retired; owned GGTT arena={:#x}..{:#x}",
                    arena.range.start * PAGE_BYTES,
                    arena.range.end * PAGE_BYTES
                );
                let start = arena.range.start;
                firmware_arena = Some(arena);
                (start, None)
            }
        };
        let gt_retired = firmware_arena.is_some();
        // Restore the exact firmware PTEs on any pre-publication failure. The
        // live aperture/cursor PTEs and display registers were never changed.
        if let Err(error) = gen9::bind(&mut hardware, start, physical, pages) {
            if let Some(arena) = firmware_arena.take() {
                arena.restore(&mut hardware);
            }
            return Err(error);
        }
        // RCS rechecks the whole span before binding. No client allocation
        // can run until the boot-time engine setup has returned.
        if let Some(next) = render_hint {
            hardware.next_page = next;
        }
        nanami_runtime::println!(
            "[intel-graphics] native scanout pipe={} {}x{} stride={} GGTT={:#x} buffers=2",
            mode.pipe,
            mode.width,
            mode.height,
            mode.stride,
            start * PAGE_BYTES
        );
        Ok(Self {
            identity,
            mode,
            output: None,
            cursor: cursor::Plane::discover(&hardware, mode),
            pipeline: None,
            hardware,
            memory,
            frame_bytes,
            ggtt_start: start,
            bound_pages: pages,
            front: 0,
            direct: None,
            pending_direct: None,
            queued_flip: None,
            render_service: false,
            dirty: [[None; MAX_PRESENT_BATCH]; 2],
            started: false,
            failed: false,
            timer,
            profile: crate::profile::Profile::default(),
            blitter: None,
            gt_retired,
            engines_initialized: false,
            firmware_arena,
        })
    }

    pub fn inspect_output(&mut self, pci: Word, device: Device) {
        match crate::connector::inspect(&mut self.hardware, self.mode, pci, device, self.timer) {
            Ok(output) => {
                self.discover_modes(&output);
                self.output = Some(output);
            }
            Err(error) => {
                nanami_runtime::println!("[intel-graphics] output discovery unavailable: {}", error)
            }
        }
    }

    pub fn vblank_counter(&self) -> Result<u32, RequestError> {
        self.ensure_healthy()?;
        Ok(gen9::frame(&self.hardware, self.mode))
    }

    pub fn capabilities(&self) -> Word {
        use nanami_client::gfx::*;
        let mut flags = DISPLAY_CAP_NATIVE_SCANOUT
            | DISPLAY_CAP_VBLANK_FLIP
            | DISPLAY_CAP_GPU_INTERFACE
            | DISPLAY_CAP_TRANSACTIONS
            | DISPLAY_CAP_GPU_PRESENT_BATCH;
        if let Some(output) = &self.output {
            flags |= DISPLAY_CAP_CONNECTOR_INFO;
            if output.edid.len != 0 {
                flags |= DISPLAY_CAP_EDID | DISPLAY_CAP_MONITOR_MODES;
            }
        }
        flags
    }

    pub fn detach_before_flip(&mut self) {
        assert!(!self.started);
        gen9::unbind(&mut self.hardware, self.ggtt_start, self.bound_pages);
        if let Some(arena) = self.firmware_arena.take() {
            arena.restore(&mut self.hardware);
        }
    }

    pub fn ensure_healthy(&self) -> Result<(), RequestError> {
        if self.failed || self.blitter.as_ref().is_some_and(|engine| engine.failed) {
            return Err(RequestError::Transport);
        }
        Ok(())
    }

    pub fn profile_request(&mut self, operation: Word) -> Result<(Word, Word), RequestError> {
        match operation {
            nanami_client::gfx::DISPLAY_PROFILE_FLIP_SAMPLE =>
                self.profile.sample(self.vblank_counter()?),
            nanami_client::gfx::DISPLAY_SCANOUT_SAMPLE =>
                self.profile.scanout_sample(self.vblank_counter()?),
            _ => self.profile.request(self.timer, operation),
        }
    }

    pub fn copy_current(&self, destination: Word) -> Result<(), RequestError> {
        self.ensure_healthy()?;
        if self.direct.is_some() || self.pending_direct.is_some() {
            return Err(RequestError::Unsupported);
        }
        unsafe {
            ptr::copy_nonoverlapping(
                (self.memory + self.front * self.frame_bytes) as *const u8,
                destination as *mut u8,
                self.mode.bytes,
            );
        }
        Ok(())
    }

    pub fn present(&mut self, source: Word, rect: Rect) -> Result<Word, RequestError> {
        if self.direct.is_some() || self.pending_direct.is_some() {
            return Err(RequestError::Unsupported);
        }
        self.present_rects(
            source,
            &[DamageRect {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
            }],
        )
    }

    fn present_rects(&mut self, source: Word, rects: &[DamageRect]) -> Result<Word, RequestError> {
        self.ensure_healthy()?;
        let layout = Layout::new(self.mode.width, self.mode.height, self.mode.stride)
            .ok_or(RequestError::Protocol)?;
        if rects.is_empty()
            || rects.len() > MAX_PRESENT_BATCH
            || rects.iter().any(|rect| !rect.inside(layout))
        {
            return Err(RequestError::InvalidArgument);
        }
        let back = if self.started { 1 - self.front } else { 0 };
        let destination = self.memory + back * self.frame_bytes;
        let surface = self.ggtt_start * PAGE_BYTES + back * self.frame_bytes;
        // The back buffer lacks only the preceding frame's changes. Keep
        // those rectangles separate from this frame instead of copying gaps.
        let mut damage = [DamageRect::default(); 2 * MAX_PRESENT_BATCH];
        let mut count = 0;
        let covers = |outer: DamageRect, inner: DamageRect| {
            outer.x <= inner.x
                && outer.y <= inner.y
                && outer.x + outer.width >= inner.x + inner.width
                && outer.y + outer.height >= inner.y + inner.height
        };
        for rect in self.dirty[back].iter().flatten().chain(rects.iter()) {
            if damage[..count].iter().any(|old| covers(*old, *rect)) {
                continue;
            }
            let mut index = 0;
            while index < count {
                if covers(*rect, damage[index]) {
                    count -= 1;
                    damage[index] = damage[count];
                } else {
                    index += 1;
                }
            }
            damage[count] = *rect;
            count += 1;
        }
        let damage = &damage[..count];
        let before = self.profile.now(self.timer);
        // Native WB RAM copies avoid an engine/context round trip on every
        // frame. Display backing never enters the GPU's cached PPGTT domain.
        fence(Ordering::Acquire);
        for rect in damage {
            for row in rect.y..rect.y + rect.height {
                let offset = row * self.mode.stride + rect.x * 4;
                unsafe {
                    ptr::copy_nonoverlapping(
                        (source + offset) as *const u8,
                        (destination + offset) as *mut u8,
                        rect.width * 4,
                    );
                }
            }
            crate::cache::flush_rect(destination, self.mode.stride, *rect);
        }
        self.profile.record(
            self.timer,
            nanami_client::gfx::DISPLAY_PROFILE_TRANSFER,
            before,
        );
        let before = self.profile.now(self.timer);
        let result = self.flip(back, surface, rects);
        self.profile.record(
            self.timer,
            nanami_client::gfx::DISPLAY_PROFILE_LATCH,
            before,
        );
        result
    }

    fn flip(
        &mut self,
        back: Word,
        surface: Word,
        rects: &[DamageRect],
    ) -> Result<Word, RequestError> {
        let frame = self.latch(surface)?;
        self.front = back;
        self.dirty[back] = [None; MAX_PRESENT_BATCH];
        self.dirty[1 - back] = core::array::from_fn(|index| rects.get(index).copied());
        Ok(frame)
    }

    fn arm_flip(&mut self, surface: Word) -> Result<Word, RequestError> {
        gen9::flip(&mut self.hardware, self.mode, surface)?;
        self.started = true;
        // Sample once before checking SURFLIVE. An edge between sampling
        // and the ownership check must not cost an extra frame.
        Ok(gen9::Vblank::until_next_us(&self.hardware, self.mode)
            .filter(|&us| us < MAX_SCANOUT_WAIT_MS * 1000)
            .unwrap_or(0))
    }

    fn latch(&mut self, surface: Word) -> Result<Word, RequestError> {
        let delay = self.arm_flip(surface)? / 1000;
        self.wait_latch(surface, delay.max(1), MAX_SCANOUT_WAIT_MS)
    }

    fn latched_frame(&mut self, surface: Word) -> Option<Word> {
        if !gen9::latched(&self.hardware, self.mode, surface) {
            return None;
        }
        fence(Ordering::Release);
        let frame = gen9::frame(&self.hardware, self.mode);
        self.profile.observe_latch(frame);
        Some(frame as Word)
    }

    fn wait_latch(
        &mut self, surface: Word, mut delay: Word, mut remaining: Word,
    ) -> Result<Word, RequestError> {
        // If we miss the predicted edge, stick to short waits within
        // the same budget. Only a matching live plane releases the front.
        loop {
            if let Some(frame) = self.latched_frame(surface) {
                return Ok(frame);
            }
            if remaining == 0 {
                break;
            }
            let before = self.profile.now(self.timer);
            // Only sequential flip waits use this notification. A successful
            // wait consumes its expiry, so no clock RPC is needed to identify it.
            // On failure the scanout is closed below; never reuse an uncertain alarm.
            let slept = nanami_client::timer::timer_service_sleep_on_notification_milliseconds(
                self.timer,
                delay,
                SLOT_FLIP_NOTIFICATION,
            );
            self.profile.record(
                self.timer,
                nanami_client::gfx::DISPLAY_PROFILE_SLEEP,
                before,
            );
            if slept.is_err() {
                break;
            }
            remaining -= delay;
            delay = 1;
        }
        Err(self.latch_timeout())
    }

    fn latch_timeout(&mut self) -> RequestError {
        self.failed = true;
        nanami_runtime::println!(
            "[intel-graphics] flip timeout; retaining scanout DMA and GGTT mappings"
        );
        RequestError::Transport
    }

    pub fn initialize_acceleration(
        &mut self,
        pci: Word,
        device: Device,
        mut target: Acceleration,
    ) -> Option<RenderQueue> {
        // All command engines share a GT reset and PAT. Complete ownership
        // transfer once, before submitting on either engine or flipping.
        assert!(!self.started && !self.engines_initialized);
        self.engines_initialized = true;
        let resident = matches!(target, Acceleration::Resident(_));
        let enabled = (|| {
            if let Acceleration::Resident(step) = &mut target {
                **step = StartupFailure::Ownership;
            }
            let timer = self.timer;
            let sleep = || {
                nanami_client::timer::timer_service_sleep_milliseconds(timer, 1)
                    .map_err(|_| "timer unavailable during GT takeover")
            };
            let result = if resident && self.gt_retired {
                crate::handoff::acquire(&mut self.hardware, self.identity.platform, sleep)
                    .map_err(|reason| (DisplayStage::Forcewake, reason))
            } else if resident {
                crate::handoff::retire_for_render(
                    &mut self.hardware, device.device_id, 1 << self.mode.pipe, sleep,
                )
            } else if !self.gt_retired && crate::handoff::known_inventory(device.device_id) {
                crate::handoff::retire_firmware(&mut self.hardware, device.device_id, self.mode, sleep)
            } else {
                return crate::pci_layout::ensure_bus_master(pci, device.address, self.gt_retired);
            };
            result.map_err(|(stage, reason)| {
                if let Acceleration::Resident(step) = &mut target {
                    **step = StartupFailure::Device(stage);
                }
                nanami_runtime::println!("[intel-graphics] GT ownership transfer refused: {}", reason);
                RequestError::Unsupported
            })?;
            self.gt_retired = true;
            if let Acceleration::Resident(step) = &mut target {
                **step = StartupFailure::BusMaster;
            }
            crate::pci_layout::ensure_bus_master(pci, device.address, true).inspect_err(|_| {
                if resident {
                    crate::handoff::release(&mut self.hardware, self.identity.platform);
                }
            })
        })();
        if let Err(error) = enabled {
            nanami_runtime::println!("[intel-graphics] command engines unavailable: {}", error);
            return None;
        }

        let can_blit = nanami_uapi::gpu::Layout::new(
            self.mode.width, self.mode.height, self.mode.stride,
        ).is_some();
        let entries = self.hardware.entries;
        if let Acceleration::Resident(step) = &mut target {
            match self.claim_awake_render(step) {
                Ok(queue) => {
                    if can_blit {
                        match crate::blt::Engine::alongside_render(&mut self.hardware, entries, self.timer) {
                            Ok(engine) => self.blitter = engine,
                            Err(error) => {
                                **step = StartupFailure::Blitter;
                                nanami_runtime::println!("[intel-graphics] BCS retirement uncertain: {}; retaining both queues", error);
                                return None;
                            }
                        }
                    }
                    return Some(queue);
                }
                Err(error) => {
                    // No descriptor has been posted. The standalone BCS
                    // path takes its own wake references.
                    crate::handoff::release(&mut self.hardware, self.identity.platform);
                    nanami_runtime::println!("[intel-graphics] RCS unavailable before submission: {}", error);
                }
            }
        }
        if !can_blit { return None; }
        let engine = if self.gt_retired {
            crate::blt::Engine::after_gt_retirement(&mut self.hardware, entries, self.timer)
        } else {
            crate::blt::Engine::new(&mut self.hardware, entries, self.timer)
        };
        match engine {
            Ok(engine) => {
                if let Acceleration::Probe(mode) = target {
                    let result = self.topology().and_then(|topology| {
                        crate::rcs::probe(&mut self.hardware, entries, self.timer, &topology, &engine, mode)
                    });
                    if let Err(error) = result {
                        nanami_runtime::println!("[intel-graphics] RCS probe unavailable: {}", error);
                    }
                } else {
                    let _ = self.topology();
                }
                self.blitter = Some(engine);
            }
            Err(error) => nanami_runtime::println!("[intel-graphics] BCS unavailable: {}", error),
        }
        None
    }

    fn topology(&self) -> Result<crate::topology::Topology, RequestError> {
        let result = crate::topology::Topology::read(
            &self.hardware, self.identity.platform, self.identity.revision,
        );
        match &result {
            Ok(topology) => nanami_runtime::println!(
                "[intel-graphics] Gen9 slice-mask={:#x} subslice-mask={:#x} EUs={} masks={:x?}",
                topology.slices(), topology.subslices(), topology.eu_count(), topology.eu_masks()
            ),
            Err(error) => nanami_runtime::println!(
                "[intel-graphics] Gen9 topology unavailable: {}", error
            ),
        }
        result
    }

    /// RCS holds its own forcewake and takes priority over the optional
    /// blitter. After setup the render view cannot edit any GGTT entries.
    fn claim_awake_render(&mut self, step: &mut StartupFailure) -> Result<RenderQueue, RequestError> {
        *step = StartupFailure::Topology;
        let topology = self.topology()?;
        let entries = self.hardware.entries;
        *step = StartupFailure::CachePolicy;
        let pat = crate::ppgtt::pat(&mut self.hardware, true)?;
        *step = StartupFailure::Engine;
        let queue = crate::rcs::prepare_awake(&mut self.hardware, entries, self.timer, &topology, pat, step)?;
        let view = Hardware {
            mmio: self.hardware.mmio,
            table: 0,
            entries: 0,
            owned: 0..0,
            next_page: 0,
            protected: core::array::from_fn(|_| 0..0),
        };
        Ok(RenderQueue { regs: view, queue, identity: self.identity, topology })
    }
    pub fn accelerated(&self) -> Word {
        if self.blitter.as_ref().is_some_and(|engine| !engine.failed) {
            nanami_uapi::gpu::CAP_FILL | nanami_uapi::gpu::CAP_COPY
        } else {
            0
        }
    }
    pub fn allocate_surface(
        &mut self,
        owner: Word,
        layout: nanami_uapi::gpu::Layout,
    ) -> Result<nanami_gpu::Allocation, RequestError> {
        if self.blitter.is_none() {
            let (local, peer) = nanami_runtime::request_shared_memory(owner, layout.bytes)?;
            return Ok(nanami_gpu::Allocation {
                local,
                peer,
                gpu: 0,
            });
        }
        self.allocate_scanout(owner, layout)
    }

    pub fn allocate_scanout(
        &mut self,
        owner: Word,
        layout: Layout,
    ) -> Result<nanami_gpu::Allocation, RequestError> {
        if !self.direct_available() {
            return Err(RequestError::Transport);
        }
        let start = gen9::free_span(
            &self.hardware,
            self.hardware.entries.min((1usize << 32) / PAGE_BYTES),
            layout.bytes / PAGE_BYTES,
        )?;
        let (physical, local) = nanami_runtime::request_dma(layout.bytes)?;
        unsafe {
            ptr::write_bytes(local as *mut u8, 0, layout.bytes);
        }
        crate::cache::flush(local, layout.bytes);
        let gpu = start * PAGE_BYTES;
        if let Err(error) = gen9::bind(
            &mut self.hardware,
            start,
            physical,
            layout.bytes / PAGE_BYTES,
        ) {
            let _ = nanami_runtime::request_mapping_release(local, layout.bytes);
            return Err(error);
        }
        // Display reads via GGTT. A render mapping is only necessary
        // when this device also owns a blitter context.
        if let Some(engine) = self.blitter.as_mut() {
            if let Err(error) = engine.map(gpu, physical, layout.bytes) {
                // map() publishes no leaf entries on failure. In particular, do
                // not unmap a previous owner's PPGTT entries on a collision.
                gen9::unbind(&mut self.hardware, start, layout.bytes / PAGE_BYTES);
                let _ = nanami_runtime::request_mapping_release(local, layout.bytes);
                return Err(error);
            }
        }
        let result = nanami_runtime::request_mapping_share(owner, local, layout.bytes);
        match result {
            Ok(peer) => Ok(nanami_gpu::Allocation { local, peer, gpu }),
            Err(error) => {
                if let Some(engine) = self.blitter.as_mut() {
                    engine.unmap(gpu, layout.bytes)?;
                }
                gen9::unbind(&mut self.hardware, start, layout.bytes / PAGE_BYTES);
                let _ = nanami_runtime::request_mapping_release(local, layout.bytes);
                Err(error)
            }
        }
    }
    pub fn direct_available(&self) -> bool {
        !self.failed && self.blitter.as_ref().is_none_or(|engine| !engine.failed)
    }

    pub fn queued_available(&self) -> bool {
        self.render_service && self.mode.refresh_millihz != 0 && self.direct_available()
    }

    fn pinned(&self, buffer: nanami_gpu::Buffer) -> bool {
        self.cursor.as_ref().is_some_and(|plane| plane.pins(buffer))
            || self.pending_direct == Some(buffer.allocation.gpu)
            || self
                .direct
                .is_some_and(|front| front.allocation.gpu == buffer.allocation.gpu)
    }

    pub fn check_scanout(&self, buffer: nanami_gpu::Buffer) -> Result<(), RequestError> {
        self.ensure_healthy()?;
        if !self.direct_available() || buffer.allocation.gpu == 0 {
            return Err(RequestError::Unsupported);
        }
        let gpu = buffer.allocation.gpu;
        if self.pending_direct.is_some() || self.pinned(buffer)
            || buffer.layout.width != self.mode.width
            || buffer.layout.height != self.mode.height
            || buffer.layout.stride != self.mode.stride
            || buffer.layout.bytes < self.mode.bytes
            || gpu & (PAGE_BYTES - 1) != 0
            || gpu
                .checked_add(buffer.layout.bytes)
                .is_none_or(|end| end > (1usize << 32) || end / PAGE_BYTES > self.hardware.entries)
        {
            return Err(RequestError::InvalidArgument);
        }
        Ok(())
    }

    fn prepare_direct(
        &mut self,
        buffer: nanami_gpu::Buffer,
        writes: &[DamageRect],
    ) -> Result<(), RequestError> {
        self.check_scanout(buffer)?;
        let before = self.profile.now(self.timer);
        // Damage here describes writes into this particular WB mapping,
        // including repairs, not just differences from the current front.
        if writes.len() > MAX_PRESENT_BATCH || writes.iter().any(|r| !r.inside(buffer.layout)) {
            return Err(RequestError::InvalidArgument);
        }
        fence(Ordering::Acquire);
        let address = buffer.allocation.local;
        if writes.is_empty()
            || writes
                .iter()
                .any(|r| r.width == self.mode.width && r.height == self.mode.height)
        {
            crate::cache::flush(address, self.mode.bytes);
        } else {
            // All writes into this mapping are complete. One barrier orders
            // the whole batch before we hand the plane to the display.
            for rect in writes {
                crate::cache::flush_rect_lines(address, self.mode.stride, *rect);
            }
            crate::cache::finish_flush();
        }
        self.profile.record(
            self.timer,
            nanami_client::gfx::DISPLAY_PROFILE_TRANSFER,
            before,
        );
        self.pending_direct = Some(buffer.allocation.gpu);
        Ok(())
    }

    pub fn scanout(
        &mut self, buffer: nanami_gpu::Buffer, writes: &[DamageRect],
    ) -> Result<(), RequestError> {
        self.prepare_direct(buffer, writes)?;
        let before = self.profile.now(self.timer);
        self.latch(buffer.allocation.gpu)?;
        self.record_direct(buffer, before);
        Ok(())
    }

    pub fn queue_scanout_us(
        &mut self, buffer: nanami_gpu::Buffer, writes: &[DamageRect],
    ) -> Result<Word, RequestError> {
        if !self.queued_available() {
            return Err(RequestError::Unsupported);
        }
        self.prepare_direct(buffer, writes)?;
        let before = self.profile.now(self.timer);
        let surface = buffer.allocation.gpu;
        let estimate = self.arm_flip(surface)?;
        let delay_us = if gen9::latched(&self.hardware, self.mode, surface) { 0 } else { estimate };
        // Charge a partial millisecond in full against the bounded retry
        // budget, including when a legacy caller rounds the delay up.
        self.queued_flip = Some(QueuedFlip { before, delay_ms: delay_us.div_ceil(1000) });
        Ok(delay_us)
    }

    fn take_queued(&mut self, buffer: nanami_gpu::Buffer) -> Result<QueuedFlip, RequestError> {
        self.ensure_healthy()?;
        if self.pending_direct != Some(buffer.allocation.gpu) {
            return Err(RequestError::InvalidArgument);
        }
        self.queued_flip.take().ok_or(RequestError::InvalidArgument)
    }

    pub fn poll_scanout(&mut self, buffer: nanami_gpu::Buffer) -> Result<Option<Word>, RequestError> {
        let mut queued = self.take_queued(buffer)?;
        if self.latched_frame(buffer.allocation.gpu).is_some() {
            self.record_direct(buffer, queued.before);
            return Ok(None);
        }
        // The render and display endpoints share this loop. Let the
        // compositor park between checks so Venus can service the next
        // submission. Charge the same budget even if the client polls
        // immediately, switches to WAIT_SCANOUT or tears down the image.
        if queued.delay_ms >= MAX_SCANOUT_WAIT_MS {
            return Err(self.latch_timeout());
        }
        queued.delay_ms += 1;
        self.queued_flip = Some(queued);
        Ok(Some(1000))
    }

    pub fn wait_scanout(&mut self, buffer: nanami_gpu::Buffer) -> Result<(), RequestError> {
        let queued = self.take_queued(buffer)?;
        self.wait_latch(buffer.allocation.gpu, 1, MAX_SCANOUT_WAIT_MS - queued.delay_ms)?;
        self.record_direct(buffer, queued.before);
        Ok(())
    }

    fn record_direct(&mut self, buffer: nanami_gpu::Buffer, before: Option<Word>) {
        self.direct = Some(buffer);
        self.pending_direct = None;
        self.profile.record(
            self.timer,
            nanami_client::gfx::DISPLAY_PROFILE_LATCH,
            before,
        );
    }

    pub fn detach_scanout(&mut self, buffer: nanami_gpu::Buffer) -> Result<(), RequestError> {
        if self.pending_direct.is_some() || !self.direct.is_some_and(|front| front.id == buffer.id) {
            return Err(RequestError::InvalidArgument);
        }
        // Copy only on explicit teardown. After the internal surface is
        // latched the next incremental flip must repair the entire back.
        let full = DamageRect {
            x: 0,
            y: 0,
            width: self.mode.width,
            height: self.mode.height,
        };
        self.present_rects(buffer.allocation.local, &[full])?;
        self.direct = None;
        Ok(())
    }

    pub fn release_surface(&mut self, buffer: nanami_gpu::Buffer) -> Result<(), RequestError> {
        if self.pinned(buffer) {
            return Err(RequestError::Transport);
        }
        if buffer.allocation.gpu != 0 {
            if let Some(engine) = self.blitter.as_mut() {
                engine.unmap(buffer.allocation.gpu, buffer.layout.bytes)?;
            }
            gen9::unbind(
                &mut self.hardware,
                buffer.allocation.gpu / PAGE_BYTES,
                buffer.layout.bytes / PAGE_BYTES,
            );
        }
        nanami_runtime::request_mapping_release(buffer.allocation.local, buffer.layout.bytes)
    }
    pub fn fill_surface(
        &mut self,
        buffer: nanami_gpu::Buffer,
        rect: nanami_uapi::gpu::Rect,
        color: u32,
    ) -> Result<(), RequestError> {
        if self.pinned(buffer) {
            return Err(RequestError::Transport);
        }
        if let Some(engine) = &mut self.blitter {
            engine.fill(
                &mut self.hardware,
                buffer.allocation.gpu,
                buffer.layout,
                buffer.allocation.local,
                rect,
                color,
            )
        } else {
            nanami_gpu::cpu_fill(buffer, rect, color);
            Ok(())
        }
    }
    pub fn copy_surface(
        &mut self,
        source: nanami_gpu::Buffer,
        target: nanami_gpu::Buffer,
        rect: nanami_uapi::gpu::Rect,
        x: Word,
        y: Word,
    ) -> Result<(), RequestError> {
        if self.pinned(target) {
            return Err(RequestError::Transport);
        }
        if let Some(engine) = &mut self.blitter {
            engine.copy(
                &mut self.hardware,
                source.allocation.gpu,
                source.layout,
                source.allocation.local,
                target.allocation.gpu,
                target.layout,
                target.allocation.local,
                rect,
                x,
                y,
            )
        } else {
            nanami_gpu::cpu_copy(source, target, rect, x, y);
            Ok(())
        }
    }
    pub fn present_surface(
        &mut self,
        buffer: nanami_gpu::Buffer,
        rects: &[DamageRect],
    ) -> Result<(), RequestError> {
        if buffer.layout.width != self.mode.width
            || buffer.layout.height != self.mode.height
            || buffer.layout.stride != self.mode.stride
        {
            return Err(RequestError::InvalidArgument);
        }
        if self.direct.is_some() || self.pending_direct.is_some() {
            return Err(RequestError::Unsupported);
        }
        self.present_rects(buffer.allocation.local, rects)
            .map(|_| ())
    }
}
