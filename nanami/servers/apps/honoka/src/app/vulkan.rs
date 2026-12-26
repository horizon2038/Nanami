//! Optional Vulkan path for packed, translucent window content. The renderer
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
    pub enabled: Cell<bool>,
    pending: Cell<Option<Tile>>,
}

// The canvas lives for the display session. Never retain a source window
// mapping while accepting other IPC, including resize and detach.
#[derive(Clone, Copy)]
struct Tile {
    destination: Plane,
    row: Word,
    height: Word,
    alpha: u8,
    deadline: Word,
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
            enabled: Cell::new(false),
            pending: Cell::new(None),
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
        self.address.get() != 0
    }
    pub fn pending(&self) -> bool {
        self.pending.get().is_some()
    }

    fn disable(&self, error: RequestError) {
        self.pending.set(None);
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

    /// The caller checks both spans through their last rows. Only the
    /// destination must stay mapped until poll returns Ready or Redraw.
    pub unsafe fn submit(
        &self,
        dst: Plane,
        src: Plane,
        width: usize,
        height: usize,
        alpha: u8,
    ) -> bool {
        let base = self.address.get();
        if !self.enabled.get()
            || base == 0
            || self.pending()
            || width == 0
            || height == 0
            || height > wire::PIXELS / width
        {
            return false;
        }
        let row = width * 4;
        let output = (base + wire::HEADER_BYTES) as *mut u8;
        let input = output.add(wire::PIXELS * 4);
        for y in 0..height {
            let from = |plane: Plane| (plane.address + y * plane.pitch) as *const u8;
            core::ptr::copy_nonoverlapping(from(src), input.add(y * row), row);
            core::ptr::copy_nonoverlapping(from(dst), output.add(y * row), row);
        }
        match self.send(&*(base as *const wire::Header), width * height, alpha) {
            Ok(deadline) => {
                self.pending.set(Some(Tile {
                    destination: dst,
                    row,
                    height,
                    alpha,
                    deadline,
                }));
                true
            }
            Err(error) => {
                self.disable(error);
                false
            }
        }
    }

    fn send(&self, header: &wire::Header, count: usize, alpha: u8) -> Result<Word, RequestError> {
        let next = self
            .sequence
            .get()
            .checked_add(1)
            .ok_or(RequestError::Protocol)?;
        let (now, hz) = timer::timer_service_monotonic_ticks(self.timer)?;
        let deadline = now
            .checked_add(hz.div_ceil(4))
            .ok_or(RequestError::Protocol)?;
        timer::timer_service_set_alarm_ticks(self.timer, wire::COMPLETE_SLOT, Some(deadline))?;
        header.count.store(count as u64, Ordering::Relaxed);
        header.opacity.store(alpha as u64, Ordering::Relaxed);
        header.request.store(next, Ordering::Release);
        ipc::notification_notify(ipc::process_slot_descriptor(SEND))?;
        self.sequence.set(next);
        Ok(deadline)
    }

    pub fn counters(&self) -> Option<(Word, Word)> {
        self.ready().then(|| {
            (
                self.sequence.get() as Word - self.pending() as Word,
                self.pixels.get(),
            )
        })
    }

    pub fn poll(&self) -> Completion {
        let Some(tile) = self.pending.get() else {
            return Completion::Ready;
        };
        let base = self.address.get();
        let header = unsafe { &*(base as *const wire::Header) };
        if header.complete.load(Ordering::Acquire) != self.sequence.get() {
            if timer::timer_service_monotonic_ticks(self.timer)
                .is_ok_and(|(now, _)| now < tile.deadline)
            {
                return Completion::Pending;
            }
            self.disable(RequestError::Transport);
            return Completion::Redraw;
        }
        if header.failed.load(Ordering::Relaxed) != 0 {
            self.disable(RequestError::Protocol);
            return Completion::Redraw;
        }
        let _ = timer::timer_service_set_alarm_ticks(self.timer, wire::COMPLETE_SLOT, None);
        let output = (base + wire::HEADER_BYTES) as *const u8;
        for i in 0..tile.height {
            let target = (tile.destination.address + i * tile.destination.pitch) as *mut u8;
            unsafe { core::ptr::copy_nonoverlapping(output.add(i * tile.row), target, tile.row) };
        }
        self.pixels
            .set(self.pixels.get().saturating_add(tile.row / 4 * tile.height));
        self.pending.set(None);
        if matches!(self.sequence.get(), 1 | 64) {
            rt::println!(
                "[honoka] Vulkan tiles={} pixels={} alpha={}",
                self.sequence.get(),
                tile.row / 4 * tile.height,
                tile.alpha
            );
        }
        Completion::Ready
    }
}
