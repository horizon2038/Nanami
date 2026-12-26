use crate::gen9::{self, Mode, Rect, Registers, PAGE_BYTES};
use alloc::vec::Vec;
use core::{
    ops::Range,
    ptr,
    sync::atomic::{fence, Ordering},
};
use nanami_client::pci::{self, Device};
use nanami_runtime::{RequestError, Word};
use nanami_uapi::gpu::{Layout, Rect as DamageRect, MAX_PRESENT_BATCH};

const MMIO_BYTES: Word = 2 * 1024 * 1024;
const GGTT_OFFSET: Word = 8 * 1024 * 1024;
const ADDRESS_LIMIT: Word = 1usize << 39;
pub(crate) const SLOT_FLIP_NOTIFICATION: Word = 26;

pub struct Hardware {
    mmio: Word,
    table: Word,
    entries: Word,
    owned: Range<Word>,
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
}

struct FirmwareArena {
    range: Range<Word>,
    saved: Vec<u64>,
}
impl FirmwareArena {
    fn restore(&self, hardware: &mut Hardware) {
        for (index, pte) in self.saved.iter().enumerate() {
            hardware.write_pte(self.range.start + index, *pte);
        }
        hardware.write(gen9::GGTT_FLUSH_CONTROL, 1);
        let _ = hardware.read(gen9::GGTT_FLUSH_CONTROL);
    }
}

/// DMA remains owned for the lifetime of scanout, even on a flip timeout.
pub struct Scanout {
    identity: crate::topology::Identity,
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
    dirty: [[Option<DamageRect>; MAX_PRESENT_BATCH]; 2],
    started: bool,
    failed: bool,
    timer: Word,
    profile: crate::profile::Profile,
    blitter: Option<crate::blt::Engine>,
    // GT ownership and GGTT allocation are different facts. Vacant PTEs do
    // not grant permission to modify the GT-wide private PAT.
    gt_retired: bool,
    firmware_arena: Option<FirmwareArena>,
}

impl Scanout {
    pub fn new(port: Word, device: Device, timer: Word) -> Result<Self, RequestError> {
        let identity = crate::topology::Identity::read(
            device.vendor_id,
            device.device_id,
            device.class,
            |offset| pci::read(port, device.address, offset, 4),
        )?;
        if !matches!(identity.platform, crate::topology::Platform::Gen9(_)) {
            return Err(RequestError::Unsupported);
        }
        nanami_runtime::println!(
            "[intel-graphics] PCI device={:04x} revision={:02x} platform={:?}",
            identity.device,
            identity.revision,
            identity.platform
        );
        // probe_bar() disables decode/bus mastering and writes all ones. That
        // requires a quiesced device, not a firmware pipe still scanning out.
        let layout =
            crate::pci_layout::read(|offset, width| pci::read(port, device.address, offset, width))
                .map_err(|error| {
                    nanami_runtime::println!(
                        "[intel-graphics] inherited PCI layout unavailable: {}",
                        error
                    );
                    error
                })?;
        let ggc = pci::read(port, device.address, 0x50, 2)?;
        let size_code = (ggc >> 6) & 3;
        if size_code == 0 {
            nanami_runtime::println!("[intel-graphics] GGTT disabled GGC={:#x}", ggc);
            return Err(RequestError::Unsupported);
        }
        let table_bytes = (1usize << size_code) * 1024 * 1024;
        let (_, mmio) = nanami_runtime::request_mmio(layout.registers, MMIO_BYTES)?;
        let (_, table) = nanami_runtime::request_mmio(layout.registers + GGTT_OFFSET, table_bytes)?;
        let mut hardware = Hardware {
            mmio,
            table,
            entries: table_bytes / 8,
            // GuC/firmware reserve the top of the GGTT even when PTEs happen
            // to be non-present. Never allocate there on the vacant path.
            owned: 1..(table_bytes / 8).min((1usize << 32) / PAGE_BYTES)
                - 32 * 1024 * 1024 / PAGE_BYTES,
            protected: core::array::from_fn(|_| 0..0),
        };
        let mode = gen9::discover_mode(&hardware, layout.aperture_bytes).map_err(|reason| {
            nanami_runtime::println!("[intel-graphics] inherited mode rejected: {} GGC={:#x} FBC={:#x} PSR={:#x} DC={:#x}",
                reason, ggc, hardware.read(0x43208), hardware.read(0x64800), hardware.read(0x45504));
            for pipe in 0..3 {
                let step = pipe * 0x1000;
                nanami_runtime::println!("[intel-graphics] pipe={} plane-ctl={:#x} stride={:#x} size={:#x} source={:#x}",
                    pipe, hardware.read(0x70180 + step), hardware.read(0x70188 + step),
                    hardware.read(0x70190 + step), hardware.read(0x6001c + step));
            }
            RequestError::Unsupported
        })?;
        // An enabled-looking but stopped pipe cannot complete a flip.
        let frame = gen9::frame(&hardware, mode);
        nanami_client::timer::timer_service_sleep_milliseconds(timer, 40)?;
        if gen9::frame(&hardware, mode) == frame {
            nanami_runtime::println!(
                "[intel-graphics] pipe={} frame counter stopped value={:#x}",
                mode.pipe,
                frame
            );
            return Err(RequestError::Unsupported);
        }
        let frame_bytes = mode
            .bytes
            .checked_add(PAGE_BYTES - 1)
            .ok_or(RequestError::Protocol)?
            & !(PAGE_BYTES - 1);
        let pages = (frame_bytes / PAGE_BYTES) * 2;
        let original_start = mode.original_surface as Word / PAGE_BYTES;
        hardware.protected[0] = original_start..original_start + frame_bytes / PAGE_BYTES;
        let cursors = crate::handoff::cursors(&hardware);
        for (slot, cursor) in hardware.protected[1..].iter_mut().zip(cursors) {
            *slot = cursor;
        }
        // First try invalid PTEs (including nonzero, non-present entries).
        // A full table requires explicit command-engine ownership transfer,
        // not guessing which valid firmware PTEs are scratch mappings.
        let scanout_entries = hardware.entries.min((1usize << 32) / PAGE_BYTES);
        let vacant = gen9::free_span(&hardware, scanout_entries, pages).ok();
        let mut firmware_arena = if vacant.is_none() {
            let range = crate::handoff::arena(&hardware, scanout_entries, layout.aperture_bytes)
                .map_err(|reason| {
                    nanami_runtime::println!(
                        "[intel-graphics] GGTT takeover unavailable: {}",
                        reason
                    );
                    RequestError::Unsupported
                })?;
            if range.len() < pages {
                return Err(RequestError::Unsupported);
            }
            Some(FirmwareArena {
                saved: range.clone().map(|index| hardware.pte(index)).collect(),
                range,
            })
        } else {
            None
        };
        let (physical, memory) = nanami_runtime::request_dma(frame_bytes * 2)?;
        if physical
            .checked_add(frame_bytes * 2)
            .is_none_or(|end| end > ADDRESS_LIMIT)
        {
            return Err(RequestError::Unsupported);
        }
        let (_, original) = nanami_runtime::request_mmio(
            layout.aperture + mode.original_surface as Word,
            frame_bytes,
        )?;
        unsafe {
            ptr::copy_nonoverlapping(original as *const u8, memory as *mut u8, mode.bytes);
            ptr::copy_nonoverlapping(
                original as *const u8,
                (memory + frame_bytes) as *mut u8,
                mode.bytes,
            );
        }
        crate::cache::flush(memory, frame_bytes * 2);
        let mut gt_retired = false;
        let start = if let Some(arena) = &firmware_arena {
            crate::handoff::retire_firmware(&mut hardware, device.device_id, mode, || {
                nanami_client::timer::timer_service_sleep_milliseconds(timer, 1)
                    .map_err(|_| "timer unavailable during GT takeover")
            })
            .map_err(|reason| {
                nanami_runtime::println!(
                    "[intel-graphics] GT ownership transfer refused: {}",
                    reason
                );
                RequestError::Unsupported
            })?;
            gt_retired = true;
            hardware.owned = arena.range.clone();
            for index in arena.range.clone() {
                hardware.write_pte(index, 0);
                if hardware.pte(index) != 0 {
                    arena.restore(&mut hardware);
                    return Err(RequestError::Protocol);
                }
            }
            hardware.write(gen9::GGTT_FLUSH_CONTROL, 1);
            let _ = hardware.read(gen9::GGTT_FLUSH_CONTROL);
            nanami_runtime::println!(
                "[intel-graphics] firmware GT retired; owned GGTT arena={:#x}..{:#x}",
                arena.range.start * PAGE_BYTES,
                arena.range.end * PAGE_BYTES
            );
            arena.range.start
        } else {
            vacant.unwrap()
        };
        // Restore the exact firmware PTEs on any pre-publication failure. The
        // live aperture/cursor PTEs and display registers were never changed.
        if let Err(error) = gen9::bind(&mut hardware, start, physical, pages) {
            if let Some(arena) = firmware_arena.take() {
                arena.restore(&mut hardware);
            }
            return Err(error);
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
            hardware,
            memory,
            frame_bytes,
            ggtt_start: start,
            bound_pages: pages,
            front: 0,
            direct: None,
            pending_direct: None,
            dirty: [[None; MAX_PRESENT_BATCH]; 2],
            started: false,
            failed: false,
            timer,
            profile: crate::profile::Profile::default(),
            blitter: None,
            gt_retired,
            firmware_arena,
        })
    }

    pub fn inspect_output(&mut self, pci: Word, device: Device) {
        match crate::connector::inspect(&mut self.hardware, self.mode, pci, device, self.timer) {
            Ok(output) => self.output = Some(output),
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
        self.profile.request(self.timer, operation)
    }

    pub fn copy_current(&self, destination: Word) -> Result<(), RequestError> {
        self.ensure_healthy()?;
        if self.direct.is_some() {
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
        if self.direct.is_some() {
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

    fn latch(&mut self, surface: Word) -> Result<Word, RequestError> {
        gen9::flip(&mut self.hardware, self.mode, surface)?;
        self.started = true;
        // Waiting on the timer yields the CPU; no unbounded MMIO spin loop.
        // SURFLIVE, not the double-buffered SURF readback, proves ownership.
        for _ in 0..200 {
            if gen9::latched(&self.hardware, self.mode, surface) {
                fence(Ordering::Release);
                return Ok(gen9::frame(&self.hardware, self.mode) as Word);
            }
            let before = self.profile.now(self.timer);
            // Only sequential flip waits use this notification. A successful
            // wait consumes its expiry, so no clock RPC is needed to identify it.
            // On failure the scanout is closed below; never reuse an uncertain alarm.
            let slept = nanami_client::timer::timer_service_sleep_on_notification_milliseconds(
                self.timer,
                1,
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
        }
        self.failed = true;
        nanami_runtime::println!(
            "[intel-graphics] flip timeout; retaining scanout DMA and GGTT mappings"
        );
        Err(RequestError::Transport)
    }

    pub fn initialize_acceleration(
        &mut self,
        pci: Word,
        device: Device,
        probe: Option<crate::rcs::Probe>,
    ) {
        // Retirement may reset every command context, so this is boot-only,
        // before any client or scanout flip. Never repeat it on a live engine.
        assert!(!self.started && self.blitter.is_none());
        let Some(_) =
            nanami_uapi::gpu::Layout::new(self.mode.width, self.mode.height, self.mode.stride)
        else {
            return;
        };
        let result: Result<crate::blt::Engine, RequestError> = (|| {
            let command = pci::read(pci, device.address, 4, 2)?;
            pci::write(pci, device.address, 4, 2, command | 6)?;
            if !self.gt_retired && crate::handoff::known_inventory(device.device_id) {
                crate::handoff::retire_firmware(
                    &mut self.hardware,
                    device.device_id,
                    self.mode,
                    || {
                        nanami_client::timer::timer_service_sleep_milliseconds(self.timer, 1)
                            .map_err(|_| "timer unavailable during GT takeover")
                    },
                )
                .map_err(|reason| {
                    nanami_runtime::println!(
                        "[intel-graphics] GT ownership transfer refused: {}",
                        reason
                    );
                    RequestError::Unsupported
                })?;
                self.gt_retired = true;
                nanami_runtime::println!(
                    "[intel-graphics] firmware GT retired; vacant GGTT bindings preserved"
                );
            }
            let entries = self.hardware.entries;
            let engine = if self.gt_retired {
                // The complete GT handshake, not allocation strategy, permits
                // initializing an LLC slot in the reset/default private PAT.
                crate::blt::Engine::after_gt_retirement(&mut self.hardware, entries, self.timer)?
            } else {
                crate::blt::Engine::new(&mut self.hardware, entries, self.timer)?
            };
            // A live BCS owns both GT and render forcewake. Query fuses
            // only in that interval. A missing topology cannot disable BCS.
            match crate::topology::Topology::read(&self.hardware, self.identity.platform) {
                Ok(topology) => {
                    nanami_runtime::println!(
                        "[intel-graphics] Gen9 slice-mask={:#x} subslice-mask={:#x} EUs={} masks={:x?}",
                        topology.slices(), topology.subslices(), topology.eu_count(), topology.eu_masks()
                    );
                    if let Some(mode) = probe {
                        let msi = matches!(mode, crate::rcs::Probe::Interrupt(_));
                        match crate::rcs::probe(&mut self.hardware, entries, self.timer, &topology, &engine, mode) {
                            Ok(()) => nanami_runtime::println!("[intel-graphics] Gen9 RCS PPGTT batch write and completion verified msi={}", msi),
                            Err(error) => nanami_runtime::println!("[intel-graphics] Gen9 RCS probe unavailable: {}", error),
                        }
                    }
                }
                Err(error) => nanami_runtime::println!(
                    "[intel-graphics] Gen9 topology unavailable: {}",
                    error
                ),
            }
            Ok(engine)
        })();
        match result {
            Ok(engine) => self.blitter = Some(engine),
            Err(error) => nanami_runtime::println!(
                "[intel-graphics] acceleration unavailable: {}; retaining CPU rendering",
                error
            ),
        }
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

    fn pinned(&self, buffer: nanami_gpu::Buffer) -> bool {
        self.pending_direct == Some(buffer.allocation.gpu)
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
        if self.pinned(buffer)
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

    pub fn scanout(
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
            for rect in writes {
                crate::cache::flush_rect(address, self.mode.stride, *rect);
            }
        }
        self.profile.record(
            self.timer,
            nanami_client::gfx::DISPLAY_PROFILE_TRANSFER,
            before,
        );
        let before = self.profile.now(self.timer);
        self.pending_direct = Some(buffer.allocation.gpu);
        self.latch(buffer.allocation.gpu)?;
        self.direct = Some(buffer);
        self.pending_direct = None;
        self.profile.record(
            self.timer,
            nanami_client::gfx::DISPLAY_PROFILE_LATCH,
            before,
        );
        Ok(())
    }

    pub fn detach_scanout(&mut self, buffer: nanami_gpu::Buffer) -> Result<(), RequestError> {
        if !self.direct.is_some_and(|front| front.id == buffer.id) {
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
        if self.direct.is_some() {
            return Err(RequestError::Unsupported);
        }
        self.present_rects(buffer.allocation.local, rects)
            .map(|_| ())
    }
}
