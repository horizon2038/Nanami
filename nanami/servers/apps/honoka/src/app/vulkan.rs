//! Optional Vulkan path for ordered, clipped window layers. The renderer
//! never receives a capability to a client window or the display canvas.
use core::{cell::Cell, sync::atomic::Ordering};
use nanami_client::{exec, gfx::honoka::composition as wire, gpu, timer};
use nanami_runtime::{self as rt, ipc, RequestError, Word};

const SEND: Word = 30;
const GPU: Word = 31;
const DRIVER_ARGS: &[u8] = b"alter\0--gpu-compositor\0";
const PROGRAM: &[u8] = b"/bin/alter";
const PREFIX: &[u8] = b"alter\0-g\0--honoka-compositor\0/alter/linux/bin/venus-server\0";
const SUFFIX: &[u8] = b"\0--native\0";

pub struct Worker {
    pid: Word,
    exec: Word,
    timer: Word,
    address: Cell<Word>,
    staging: [Word; wire::PAGES],
    renderer: Option<gpu::renderer::DeviceInfo>,
    gpu: Option<Word>,
    import: Cell<Word>,
    sequence: Cell<u64>,
    pixels: Cell<Word>,
    tiles: Cell<Word>,
    peak_layers: Cell<Word>,
    draining: Cell<Option<Word>>,
    clock: core::cell::RefCell<timer::MonotonicReader>,
    totals: Cell<[u64; 3]>,
    samples: Cell<Word>,
    pending: Cell<Option<Tile>>,
    armed: Cell<Option<Word>>,
}

// The canvas lives for the display session. Never retain a source window
// mapping while accepting other IPC, including resize and detach.
#[derive(Clone, Copy)]
struct Tile {
    destination: Plane,
    row: Word,
    height: Word,
    alpha: u8,
    layers: usize,
    deadline: Word,
    start: u64,
    sent: u64,
}

#[derive(PartialEq, Eq, Debug)]
pub enum Completion {
    Pending,
    Ready,
    Redraw,
}

#[derive(Clone, Copy)]
pub struct Plane {
    pub address: Word,
    pub pitch: Word,
}

#[derive(Clone, Copy)]
pub struct Layer {
    pub source: Plane,
    pub opacity: u8,
}

impl Plane {
    /// Validate the entire clipped access, including the final row and
    /// the left margin within each stride, before exposing a source.
    pub fn clipped(
        base: Word,
        bytes: Word,
        pitch: Word,
        x: Word,
        y: Word,
        width: Word,
        height: Word,
    ) -> Option<Self> {
        let left = x.checked_mul(4)?;
        let right = left.checked_add(width.checked_mul(4)?)?;
        let last = y.checked_add(height.checked_sub(1)?)?;
        let end = last.checked_mul(pitch)?.checked_add(right)?;
        if base == 0 || width == 0 || right > pitch || end > bytes {
            return None;
        }
        base.checked_add(end)?;
        Some(Self {
            address: base + y * pitch + left,
            pitch,
        })
    }
}

impl Worker {
    pub fn start(
        exec: Word,
        base: Word,
        size: Word,
        timer: Word,
        renderer: &str,
    ) -> Result<Option<Self>, RequestError> {
        let offset = PROGRAM.len().next_multiple_of(8);
        let direct = renderer == gpu::GPU_SERVICE;
        let args = if direct {
            [DRIVER_ARGS, &[], &[]]
        } else if renderer.starts_with('/') && !renderer.as_bytes().contains(&0) {
            [PREFIX, renderer.as_bytes(), SUFFIX]
        } else {
            return Err(RequestError::InvalidArgument);
        };
        let launch = 24 + args.iter().map(|s| s.len()).sum::<usize>();
        if base == 0 || size < offset + launch {
            return Err(RequestError::InvalidArgument);
        }
        // A display-only service can be present even without a renderer.
        // Check before spawning a child or writing the launch buffer.
        let gpu = if direct {
            match rt::connect_service_by_name(gpu::GPU_SERVICE, GPU) {
                Ok(()) => {}
                Err(RequestError::Status(rt::OS_RESPONSE_INVALID_ARGUMENT)) => return Ok(None),
                Err(error) => return Err(error),
            }
            let port = ipc::process_slot_descriptor(GPU);
            let status = gpu::renderer_status(port)?;
            if !status.state.accepts_clients() {
                if status.state != gpu::renderer::State::Disabled {
                    rt::println!("[honoka] GPU renderer unavailable: {:?}", status.state);
                }
                return Ok(None);
            }
            Some(port)
        } else {
            None
        };
        let bytes = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, offset + launch) };
        bytes[..PROGRAM.len()].copy_from_slice(PROGRAM);
        let mut cursor = offset + 24;
        for arg in args {
            bytes[cursor..cursor + arg.len()].copy_from_slice(arg);
            cursor += arg.len();
        }
        let argc = bytes[offset + 24..].iter().filter(|&&b| b == 0).count() as u64;
        for (field, value) in bytes[offset..].chunks_exact_mut(8).zip([16, argc, 0]) {
            field.copy_from_slice(&value.to_le_bytes());
        }
        let pid = exec::exec_spawn_path_arguments(exec, 0, PROGRAM.len(), offset, launch)?;
        Ok(Some(Self {
            pid,
            exec,
            timer,
            address: Cell::new(0),
            staging: [0; wire::PAGES],
            renderer: None,
            gpu,
            import: Cell::new(0),
            sequence: Cell::new(0),
            pixels: Cell::new(0),
            tiles: Cell::new(0),
            peak_layers: Cell::new(1),
            draining: Cell::new(None),
            clock: core::cell::RefCell::new(timer::MonotonicReader::new()),
            totals: Cell::new([0; 3]),
            samples: Cell::new(0),
            pending: Cell::new(None),
            armed: Cell::new(None),
        }))
    }

    pub fn attach(&mut self, owner: Word, version: Word) -> Result<(Word, Word), RequestError> {
        if self.address.get() != 0 || owner == 0 || self.pid != owner || version != wire::VERSION {
            return Err(RequestError::InvalidArgument);
        }
        rt::request_notification_port_copy(owner, wire::REQUEST_SLOT, SEND, wire::EVENT)?;
        self.check_registration_later()?;
        let (base, remote) = rt::request_shared_memory(owner, wire::PAGE)?;
        unsafe { core::ptr::write_bytes(base as *mut u8, 0, wire::PAGE) };
        self.address.set(base);
        Ok((remote, wire::PAGE))
    }

    fn check_registration_later(&self) -> Result<(), RequestError> {
        let (now, hz) = self.clock.borrow_mut().sample(self.timer)?;
        let end = now
            .checked_add(hz.saturating_mul(5))
            .ok_or(RequestError::Protocol)?;
        self.arm(now, end)
    }

    // Only our own native child can register. A service-backed worker
    // names the session. Obtain its pages directly from the GPU driver,
    // ignoring any addresses in the worker mailbox.
    pub fn register(
        &mut self,
        owner: Word,
        version: Word,
        count: Word,
        handle: Word,
    ) -> Result<(Word, Word), RequestError> {
        let base = self.address.get();
        if base == 0
            || owner == 0
            || self.pid != owner
            || version != wire::VERSION
            || count > wire::PAGES
            || (handle != 0) != self.gpu.is_some()
        {
            return Err(RequestError::InvalidArgument);
        }
        self.pid = 0;
        if let Some(port) = self.gpu {
            if count != wire::PAGES {
                self.disable(RequestError::Protocol);
                return Err(RequestError::Protocol);
            }
            // The capability in GPU is installed by the service registry.
            // The worker has transferred ownership of the staging span.
            if let Err(error) =
                unsafe { gpu::staging::import(port, handle, owner, &mut self.staging) }
            {
                self.disable(error);
                return Err(error);
            }
            self.import.set(handle);
        } else if self.snapshot(count) != wire::PAGES {
            self.disable(RequestError::Protocol);
            return Err(RequestError::Protocol);
        }
        self.renderer = unsafe { &*(base as *const wire::Mailbox) }.renderer();
        // Report the renderer only after authenticating the worker and
        // accepting its pages. Logging in the child during startup raced
        // Honoka's first frame and interleaved both records on SMP.
        self.report_renderer();
        Ok((count, 0))
    }

    // Keep every distinct valid grant even on malformed or partial
    // registration, so that rejection can release the whole prefix once.
    fn snapshot(&mut self, count: Word) -> usize {
        let base = self.address.get();
        let mailbox = unsafe { &*(base as *const wire::Mailbox) };
        let mut valid = 0;
        for source in &mailbox.aliases[..count] {
            let page = source.load(Ordering::Acquire) as Word;
            if page == 0
                || page == base
                || page % wire::PAGE != 0
                || page.checked_add(wire::PAGE).is_none()
                || self.staging[..valid].contains(&page)
            {
                continue;
            }
            self.staging[valid] = page;
            valid += 1;
        }
        valid
    }

    pub fn ready(&self) -> bool {
        self.pid == 0 && self.address.get() != 0 && self.draining.get().is_none()
    }

    // Pages need not be adjacent in Honoka. Merge consecutive aliases
    // when possible without copying padding or crossing a plane boundary.
    unsafe fn transfer(&self, plane: Plane, offset: Word, row: Word, height: Word, upload: bool) {
        let (row, height) = if plane.pitch == row {
            (row * height, 1)
        } else {
            (row, height)
        };
        let mut cursor = wire::PIXEL_OFFSET + offset;
        for y in 0..height {
            let mut local = plane.address + y * plane.pitch;
            let mut remaining = row;
            while remaining != 0 {
                let index = cursor / wire::PAGE;
                let start = cursor % wire::PAGE;
                let shared = self.staging[index] + start;
                let mut bytes = wire::PAGE - start;
                let mut next = index + 1;
                while bytes < remaining
                    && next < wire::PAGES
                    && self.staging[next] == shared + bytes
                {
                    bytes += wire::PAGE;
                    next += 1;
                }
                let len = remaining.min(bytes);
                let (src, dst) = if upload {
                    (local, shared)
                } else {
                    (shared, local)
                };
                core::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, len);
                cursor += len;
                local += len;
                remaining -= len;
            }
        }
    }

    pub fn pending(&self) -> bool {
        self.pending.get().is_some()
    }

    fn disable(&self, error: RequestError) {
        self.pending.set(None);
        self.draining.set(None);
        let base = self.address.replace(0);
        let header = unsafe { &*(base as *const wire::Header) };
        header.stop.store(1, Ordering::Release);
        let _ = ipc::notification_notify(ipc::process_slot_descriptor(SEND));
        let _ = timer::timer_service_set_alarm_ticks(self.timer, wire::COMPLETE_SLOT, None);
        if let Some(port) = self.gpu {
            let handle = self.import.replace(0);
            if handle != 0 {
                let _ = gpu::staging::release(port, handle);
            }
        } else {
            for &page in self.staging.iter().take_while(|&&p| p != 0) {
                let _ = rt::request_mapping_release(page, wire::PAGE);
            }
        }
        let _ = rt::request_mapping_release(base, wire::PAGE);
        rt::println!(
            "[honoka] Vulkan disabled after {} tiles error={}",
            self.sequence.get(),
            error
        );
    }

    /// All clipped planes are valid for this call. Only the destination
    /// must remain mapped until poll returns Ready or Redraw.
    pub unsafe fn submit_layers(
        &self,
        dst: Plane,
        layers: &[Layer],
        width: usize,
        height: usize,
    ) -> bool {
        let base = self.address.get();
        if !self.ready()
            || self.pending()
            || width == 0
            || height == 0
            || height > wire::capacity(layers.len()) / width
        {
            return false;
        }
        let start = self.stamp();
        let row = width * 4;
        let size = row * height;
        self.transfer(dst, 0, row, height, true);
        let mut opacity = 0u64;
        for (i, layer) in layers.iter().enumerate() {
            opacity |= (layer.opacity as u64) << (8 * i);
            self.transfer(layer.source, (i + 1) * size, row, height, true);
        }
        let header = &*(base as *const wire::Header);
        header
            .count
            .store((width * height) as u64, Ordering::Relaxed);
        header.layers.store(layers.len() as u64, Ordering::Relaxed);
        header.opacity.store(opacity, Ordering::Relaxed);
        match self.send(header) {
            Ok(deadline) => {
                self.pending.set(Some(Tile {
                    destination: dst,
                    row,
                    height,
                    alpha: layers[0].opacity,
                    layers: layers.len(),
                    deadline,
                    start,
                    sent: self.stamp(),
                }));
                true
            }
            Err(error) => {
                self.disable(error);
                false
            }
        }
    }

    fn send(&self, header: &wire::Header) -> Result<Word, RequestError> {
        let next = self
            .sequence
            .get()
            .checked_add(1)
            .ok_or(RequestError::Protocol)?;
        let (now, hz) = self.clock.borrow_mut().sample(self.timer)?;
        let deadline = now
            .checked_add(hz.div_ceil(4))
            .ok_or(RequestError::Protocol)?;
        self.arm(now, deadline)?;
        header.request.store(next, Ordering::Release);
        ipc::notification_notify(ipc::process_slot_descriptor(SEND))?;
        self.sequence.set(next);
        Ok(deadline)
    }

    // An earlier outstanding alarm bounds this submission too. A late
    // notification only prompts a recheck of the current tile's deadline.
    fn arm(&self, now: Word, deadline: Word) -> Result<(), RequestError> {
        if !self
            .armed
            .get()
            .is_some_and(|when| now < when && when <= deadline)
        {
            timer::timer_service_set_alarm_ticks(self.timer, wire::COMPLETE_SLOT, Some(deadline))?;
            self.armed.set(Some(deadline));
        }
        Ok(())
    }

    fn report_renderer(&self) {
        if let Some(info) = self.renderer {
            rt::println!("[honoka.venus] Vulkan {}", info);
        }
        rt::println!("[honoka] Vulkan staging pages={} bytes={}", wire::PAGES, wire::BYTES);
    }

    pub fn counters(&self) -> Option<(Word, Word)> {
        if self.pid != 0 || self.address.get() == 0 {
            return None;
        }
        if self.renderer.is_some() {
            self.report_renderer();
        }
        Some((self.tiles.get(), self.pixels.get()))
    }

    // The expired tile has already been redrawn on the CPU. Only the
    // matching completion gives us ownership of both shared spans again.
    // Never read its pixels or keep a pointer to the old destination.
    pub fn drain(&mut self) {
        if self.pid != 0 && self.address.get() != 0 {
            if self.armed.get().is_some_and(|end| {
                self.clock
                    .borrow_mut()
                    .sample(self.timer)
                    .is_ok_and(|(now, _)| now < end)
            }) {
                return;
            }
            // Never race a still-running publisher when taking back the
            // page vector. A dead one can no longer append a later alias.
            if matches!(
                exec::exec_process_status(self.exec, self.pid),
                Ok((true, _))
            ) {
                let _ = exec::exec_process_reap(self.exec, self.pid);
                self.pid = 0;
                if self.gpu.is_none() {
                    self.snapshot(wire::PAGES);
                }
                self.disable(RequestError::Transport);
            } else {
                let _ = self.check_registration_later();
            }
            return;
        }
        let Some(end) = self.draining.get() else {
            return;
        };
        let header = unsafe { &*(self.address.get() as *const wire::Header) };
        if header.complete.load(Ordering::Acquire) == self.sequence.get() {
            if header.failed.load(Ordering::Relaxed) != 0 {
                self.disable(RequestError::Protocol);
            } else {
                self.draining.set(None);
                rt::println!(
                    "[honoka] Vulkan discarded late tile {}",
                    self.sequence.get()
                );
            }
        } else if !self
            .clock
            .borrow_mut()
            .sample(self.timer)
            .is_ok_and(|(now, _)| now < end)
        {
            self.disable(RequestError::Transport);
        }
    }

    fn stamp(&self) -> u64 {
        if option_env!("NANAMI_HONOKA_VULKAN_PROFILE") == Some("1") {
            if let Ok((now, hz)) = self.clock.borrow_mut().sample(self.timer) {
                if hz != 0 {
                    return (now as u128 * 1_000_000_000 / hz as u128) as u64;
                }
            }
        }
        0
    }

    fn record(&self, tile: Tile, received: u64) {
        let stamps = [tile.start, tile.sent, received, self.stamp()];
        if stamps[0] == 0 || !stamps.is_sorted() {
            return;
        }
        let mut totals = self.totals.get();
        for (total, pair) in totals.iter_mut().zip(stamps.windows(2)) {
            *total += pair[1] - pair[0];
        }
        self.samples.set(self.samples.get() + 1);
        if self.samples.get() == 64 {
            self.samples.set(0);
            rt::println!(
                "[honoka] seq={} mean-ns prepare={} response={} finish={}",
                self.sequence.get(),
                totals[0] / 64,
                totals[1] / 64,
                totals[2] / 64
            );
            totals.fill(0);
        }
        self.totals.set(totals);
    }

    pub fn poll(&self) -> Completion {
        let Some(tile) = self.pending.get() else {
            return Completion::Ready;
        };
        let base = self.address.get();
        let header = unsafe { &*(base as *const wire::Header) };
        if header.complete.load(Ordering::Acquire) != self.sequence.get() {
            if let Ok((now, hz)) = self.clock.borrow_mut().sample(self.timer) {
                if now < tile.deadline {
                    if self.arm(now, tile.deadline).is_ok() {
                        return Completion::Pending;
                    }
                } else {
                    // A slow peer can still finish within its execution
                    // watchdog. Continue serving frames on the CPU meanwhile.
                    let end = tile.deadline.saturating_add(hz.saturating_mul(5));
                    if now < end && self.arm(now, end).is_ok() {
                        self.pending.set(None);
                        self.draining.set(Some(end));
                        rt::println!("[honoka] Vulkan tile {} expired", self.sequence.get());
                        return Completion::Redraw;
                    }
                }
            }
            self.disable(RequestError::Transport);
            return Completion::Redraw;
        }
        let received = self.stamp();
        if header.failed.load(Ordering::Relaxed) != 0 {
            self.disable(RequestError::Protocol);
            return Completion::Redraw;
        }
        unsafe { self.transfer(tile.destination, 0, tile.row, tile.height, false) };
        self.pixels
            .set(self.pixels.get().saturating_add(tile.row / 4 * tile.height));
        self.pending.set(None);
        self.tiles.set(self.tiles.get().saturating_add(1));
        self.record(tile, received);
        if tile.layers > self.peak_layers.get() {
            self.peak_layers.set(tile.layers);
            rt::println!(
                "[honoka] Vulkan fused layers={} pixels={}",
                tile.layers,
                tile.row / 4 * tile.height
            );
        }
        if matches!(self.sequence.get(), 1 | 64) {
            rt::println!(
                "[honoka] Vulkan tiles={} pixels={} alpha={} layers={}",
                self.sequence.get(),
                tile.row / 4 * tile.height,
                tile.alpha,
                tile.layers
            );
        }
        Completion::Ready
    }
}
