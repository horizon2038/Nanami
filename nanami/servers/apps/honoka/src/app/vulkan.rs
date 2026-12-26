//! Optional Vulkan path for ordered, clipped window layers. The renderer
//! never receives a capability to a client window or the display canvas.
use core::{cell::Cell, sync::atomic::Ordering};
use nanami_client::{exec, gfx::honoka::composition as wire, timer};
use nanami_runtime::{self as rt, ipc, RequestError, Word};

const SEND: Word = 30;
const PROGRAM: &[u8] = b"/bin/alter";
const PREFIX: &[u8] = b"alter\0-g\0--honoka-compositor\0/alter/linux/bin/venus-server\0";
const SUFFIX: &[u8] = b"\0--native\0";

pub struct Worker {
    pid: Word,
    timer: Word,
    address: Cell<Word>,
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
        icd: &str,
    ) -> Result<Self, RequestError> {
        let offset = PROGRAM.len().next_multiple_of(8);
        if !icd.starts_with('/') || icd.as_bytes().contains(&0) {
            return Err(RequestError::InvalidArgument);
        }
        let launch = 24 + PREFIX.len() + icd.len() + SUFFIX.len();
        if base == 0 || size < offset + launch {
            return Err(RequestError::InvalidArgument);
        }
        let bytes = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, offset + launch) };
        bytes[..PROGRAM.len()].copy_from_slice(PROGRAM);
        let mut cursor = offset + 24;
        for arg in [PREFIX, icd.as_bytes(), SUFFIX] {
            bytes[cursor..cursor + arg.len()].copy_from_slice(arg);
            cursor += arg.len();
        }
        let argc = bytes[offset + 24..].iter().filter(|&&b| b == 0).count() as u64;
        for (field, value) in bytes[offset..].chunks_exact_mut(8).zip([16, argc, 0]) {
            field.copy_from_slice(&value.to_le_bytes());
        }
        let pid = exec::exec_spawn_path_arguments(exec, 0, PROGRAM.len(), offset, launch)?;
        Ok(Self {
            pid,
            timer,
            address: Cell::new(0),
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
        })
    }

    pub fn attach(&mut self, owner: Word, version: Word) -> Result<(Word, Word), RequestError> {
        if owner == 0 || self.pid != owner || version != wire::VERSION {
            return Err(RequestError::InvalidArgument);
        }
        rt::request_notification_port_copy(owner, wire::REQUEST_SLOT, SEND, wire::EVENT)?;
        let (base, remote) = rt::request_shared_memory(owner, wire::BYTES)?;
        unsafe { core::ptr::write_bytes(base as *mut u8, 0, wire::HEADER_BYTES) };
        self.address.set(base);
        self.pid = 0;
        Ok((remote, wire::BYTES))
    }

    pub fn ready(&self) -> bool {
        self.address.get() != 0 && self.draining.get().is_none()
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
        let _ = rt::request_mapping_release(base, wire::BYTES);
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
        let output = (base + wire::HEADER_BYTES) as *mut u8;
        let copy = |plane: Plane, offset: usize| {
            let dst = output.add(offset);
            if plane.pitch == row {
                core::ptr::copy_nonoverlapping(plane.address as *const u8, dst, size);
            } else {
                for y in 0..height {
                    let src = (plane.address + y * plane.pitch) as *const u8;
                    core::ptr::copy_nonoverlapping(src, dst.add(y * row), row);
                }
            }
        };
        copy(dst, 0);
        let mut opacity = 0u64;
        for (i, layer) in layers.iter().enumerate() {
            opacity |= (layer.opacity as u64) << (8 * i);
            copy(layer.source, (i + 1) * size);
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

    pub fn counters(&self) -> Option<(Word, Word)> {
        (self.address.get() != 0).then(|| (self.tiles.get(), self.pixels.get()))
    }

    // The expired tile has already been redrawn on the CPU. Only the
    // matching completion gives us ownership of both shared spans again.
    // Never read its pixels or keep a pointer to the old destination.
    pub fn drain(&self) {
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
        let output = (base + wire::HEADER_BYTES) as *const u8;
        for i in 0..tile.height {
            let target = (tile.destination.address + i * tile.destination.pitch) as *mut u8;
            unsafe { core::ptr::copy_nonoverlapping(output.add(i * tile.row), target, tile.row) };
        }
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
