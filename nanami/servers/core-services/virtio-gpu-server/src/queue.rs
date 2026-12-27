//! One synchronous control pair, independent render fences and cursorq.
//! Scanout uses device fences. Venus controls wait only for consumption.
//! DMA is explicitly released only after reset acknowledgement or detach.
use crate::{interrupt::Receiver, wire};
use core::{
    ptr,
    sync::atomic::{fence, Ordering},
};
use nanami_runtime::{RequestError, Word};

#[path = "cursor.rs"]
mod cursor;
#[path = "timeline.rs"]
mod timeline;

pub const PAGE: Word = 4096;
const DMA_BYTES: Word = 3 * PAGE;
const RENDER_BYTES: Word = 32 + nanami_gpu::venus::render::MAX_COMMAND;
const INFO_RING_IDX: u32 = 1 << 1;
// Reserve the second half of page zero for the cursor queue.
const MAX_DESCRIPTORS: u16 = 64;
const AVAIL: Word = 1024;
const USED: Word = 1216;
const _: () = assert!(MAX_DESCRIPTORS as Word * 16 <= AVAIL
    && AVAIL + 6 + MAX_DESCRIPTORS as Word * 2 <= USED
    && USED + 6 + MAX_DESCRIPTORS as Word * 8 <= PAGE / 2
    && MAX_DESCRIPTORS / 2 - 1 <= u32::BITS as u16);
const ACKNOWLEDGE: u32 = 1;
const DRIVER: u32 = 2;
const DRIVER_OK: u32 = 4;
const FEATURES_OK: u32 = 8;
const NEEDS_RESET: u32 = 64;
const FAILED: u32 = 128;
const DEVICE_FEATURE_SELECT: Word = 0;
const DEVICE_FEATURE: Word = 4;
const DRIVER_FEATURE_SELECT: Word = 8;
const DRIVER_FEATURE: Word = 12;
const CONFIG_VECTOR: Word = 16;
const NUM_QUEUES: Word = 18;
const STATUS: Word = 20;
const QUEUE_SELECT: Word = 22;
const QUEUE_SIZE: Word = 24;
const QUEUE_VECTOR: Word = 26;
const QUEUE_ENABLE: Word = 28;
const QUEUE_NOTIFY_OFFSET: Word = 30;
const QUEUE_DESCRIPTORS: Word = 32;
const QUEUE_AVAILABLE: Word = 40;
const QUEUE_USED: Word = 48;
const DESCRIPTOR_NEXT: u16 = 1;
const DESCRIPTOR_WRITE: u16 = 2;
const AVAILABLE_NO_INTERRUPT: u16 = 1;

// VIRGL, RESOURCE_BLOB and CONTEXT_INIT are required together for Venus.
const VENUS_FEATURES: u32 = 1 | (1 << 3) | (1 << 4);

pub trait Transport {
    fn has_host_memory(&self) -> bool {
        false
    }
    fn enable_interrupt(&mut self, _receiver: &mut Option<Receiver>) -> Result<bool, RequestError> {
        Ok(false)
    }
    fn disable_interrupt(&mut self) -> Result<(), RequestError> {
        Ok(())
    }
    fn read(&self, offset: Word, width: Word) -> u32;
    fn write(&mut self, offset: Word, width: Word, value: u32);
    fn notify(&mut self, offset: Word, queue: u16) -> Result<(), RequestError>;
    fn notify_offset(&self, queue_offset: u32) -> Result<Word, RequestError>;
}

#[derive(Default)]
struct Profile {
    transfers: u32,
    flushes: u32,
    transfer_waits: u32,
    flush_waits: u32,
    sleeps: u32,
    interrupts: u32,
}

impl Profile {
    fn record(
        &mut self,
        command: &[u8],
        sleeps: u32,
        delayed: bool,
        interrupted: bool,
        msix: bool,
    ) {
        if option_env!("NANAMI_FB_PROFILE") != Some("1") {
            return;
        }
        match wire::read32(command, 0) {
            wire::TRANSFER => {
                self.transfers += 1;
                self.transfer_waits += delayed as u32;
            }
            wire::FLUSH => {
                self.flushes += 1;
                self.flush_waits += delayed as u32;
            }
            _ => return,
        }
        self.sleeps += sleeps;
        self.interrupts += interrupted as u32;
        if self.transfers + self.flushes == 64 {
            nanami_runtime::println!(
                "[virtio-gpu.perf] transfer-waits={}/{} flush-waits={}/{} sleeps={} irqs={} msix={}",
                self.transfer_waits,
                self.transfers,
                self.flush_waits,
                self.flushes,
                self.sleeps,
                self.interrupts,
                msix
            );
            *self = Self::default();
        }
    }
}

// Only a complete, checked used entry proves descriptor consumption.
// Transport errors (including Unsupported) cannot carry this evidence.
enum Completion {
    Accepted,
    Rejected(u32),
}

pub struct Queue<T> {
    cursor: Option<cursor::CursorQueue>,
    timelines: timeline::Timelines,
    profile: Profile,
    irq: Option<Receiver>,
    interrupt_enabled: bool,
    pub transport: T,
    pub venus: bool,
    /// The platform implements the CONTEXT_INIT timeline contract.
    /// Older hosts advertise the capset but use a global fence instead.
    pub context_fences: bool,
    claimed: bool,
    pub failed: bool,
    physical: Word,
    local: Word,
    size: u16,
    available: u16,
    used: u16,
    sequence: u64,
    notify: Word,
    timer: Word,
}
unsafe fn store16(address: Word, value: u16) {
    ptr::write_volatile(address as *mut u16, value.to_le());
}
unsafe fn store32(address: Word, value: u32) {
    ptr::write_volatile(address as *mut u32, value.to_le());
}
unsafe fn store64(address: Word, value: u64) {
    ptr::write_volatile(address as *mut u64, value.to_le());
}
unsafe fn load16(address: Word) -> u16 {
    u16::from_le(ptr::read_volatile(address as *const u16))
}
unsafe fn load32(address: Word) -> u32 {
    u32::from_le(ptr::read_volatile(address as *const u32))
}
impl<T: Transport> Queue<T> {
    fn dma_bytes(&self) -> usize {
        if self.venus {
            DMA_BYTES + RENDER_BYTES.next_multiple_of(PAGE)
        } else {
            DMA_BYTES
        }
    }
    pub fn new(transport: T, timer: Word) -> Self {
        Self {
            cursor: None,
            timelines: timeline::Timelines::default(),
            transport,
            venus: false,
            context_fences: false,
            profile: Profile::default(),
            irq: None,
            interrupt_enabled: false,
            claimed: false,
            failed: false,
            physical: 0,
            local: 0,
            size: 0,
            available: 0,
            used: 0,
            sequence: 0,
            notify: 0,
            timer,
        }
    }
    fn pause(&self) -> Result<(), RequestError> {
        nanami_client::timer::timer_service_sleep_milliseconds(self.timer, 1)
    }
    pub fn ensure_healthy(&self) -> Result<(), RequestError> {
        if self.failed || self.size == 0 {
            return Err(RequestError::Transport);
        }
        Ok(())
    }
    /// Acknowledged reset is the only way to retire an uncertain virtqueue.
    pub fn reset(&mut self) -> Result<(), RequestError> {
        self.failed = true;
        self.cursor = None;
        self.size = 0;
        // Discovery may decline a firmware-owned device before takeover.
        // Do not destroy its existing scanout merely to report inapplicability.
        if !self.claimed {
            return Ok(());
        }
        if self.interrupt_enabled {
            self.transport.disable_interrupt()?;
            self.interrupt_enabled = false;
        }
        self.transport.write(STATUS, 1, 0);
        for _ in 0..100 {
            if self.transport.read(STATUS, 1) == 0 {
                self.timelines.reset()?;
                if self.local != 0 {
                    nanami_runtime::request_mapping_release(self.local, self.dma_bytes())?;
                    self.local = 0;
                }
                return Ok(());
            }
            self.pause()?;
        }
        Err(RequestError::Transport)
    }
    pub fn initialize(&mut self) -> Result<(), RequestError> {
        if self.transport.read(STATUS, 1) & DRIVER_OK != 0 {
            let selector = self.transport.read(DEVICE_FEATURE_SELECT, 4);
            self.transport.write(DEVICE_FEATURE_SELECT, 4, 1);
            let high = self.transport.read(DEVICE_FEATURE, 4);
            self.transport.write(DEVICE_FEATURE_SELECT, 4, selector);
            if high & 1 == 0 || high & 2 != 0 {
                return Err(RequestError::Unsupported);
            }
        }
        self.claimed = true;
        self.reset()?;
        self.transport.write(STATUS, 1, ACKNOWLEDGE | DRIVER);
        self.transport.write(DEVICE_FEATURE_SELECT, 4, 1);
        let high = self.transport.read(DEVICE_FEATURE, 4);
        // VERSION_1 is required. ACCESS_PLATFORM needs an IOMMU/DMA mapper,
        // which this pc99 driver does not implement.
        if high & 1 == 0 || high & 2 != 0 {
            return Err(RequestError::Unsupported);
        }
        self.transport.write(DEVICE_FEATURE_SELECT, 4, 0);
        let low = self.transport.read(DEVICE_FEATURE, 4);
        self.venus = self.transport.has_host_memory() && low & VENUS_FEATURES == VENUS_FEATURES;
        self.transport.write(DRIVER_FEATURE_SELECT, 4, 0);
        self.transport.write(DRIVER_FEATURE, 4, if self.venus { VENUS_FEATURES } else { 0 });
        self.transport.write(DRIVER_FEATURE_SELECT, 4, 1);
        self.transport.write(DRIVER_FEATURE, 4, 1); // VIRTIO_F_VERSION_1.
        self.transport
            .write(STATUS, 1, ACKNOWLEDGE | DRIVER | FEATURES_OK);
        if self.transport.read(STATUS, 1) != ACKNOWLEDGE | DRIVER | FEATURES_OK {
            return Err(RequestError::Unsupported);
        }
        if self.transport.read(NUM_QUEUES, 2) < 2 {
            return Err(RequestError::Unsupported);
        }
        self.transport.write(CONFIG_VECTOR, 2, 0xffff);
        self.transport.write(QUEUE_SELECT, 2, 0);
        let maximum = self.transport.read(QUEUE_SIZE, 2) as u16;
        if maximum < 2 || !maximum.is_power_of_two() || self.transport.read(QUEUE_ENABLE, 2) != 0 {
            return Err(RequestError::Unsupported);
        }
        let size = maximum.min(MAX_DESCRIPTORS);
        self.notify = self
            .transport
            .notify_offset(self.transport.read(QUEUE_NOTIFY_OFFSET, 2))?;
        let dma_bytes = self.dma_bytes();
        let (physical, local) = nanami_runtime::request_dma(dma_bytes)?;
        self.physical = physical;
        self.local = local;
        if physical & (PAGE - 1) != 0
            || local == 0
            || local & (PAGE - 1) != 0
            || physical.checked_add(dma_bytes).is_none() || local.checked_add(dma_bytes).is_none()
        {
            return Err(RequestError::Protocol);
        }
        unsafe {
            ptr::write_bytes(local as *mut u8, 0, dma_bytes);
            store16(local + AVAIL, AVAILABLE_NO_INTERRUPT);
        }
        self.transport.write(QUEUE_SIZE, 2, size as u32);
        self.interrupt_enabled = self.transport.enable_interrupt(&mut self.irq)?;
        if self.interrupt_enabled {
            self.transport.write(QUEUE_VECTOR, 2, 0);
            if self.transport.read(QUEUE_VECTOR, 2) != 0 {
                self.transport.disable_interrupt()?;
                self.interrupt_enabled = false;
            } else {
                nanami_runtime::println!("[virtio-gpu] controlq MSI-X enabled");
            }
        }
        if !self.interrupt_enabled {
            self.transport.write(QUEUE_VECTOR, 2, 0xffff);
        }
        for (offset, address) in [
            (QUEUE_DESCRIPTORS, physical),
            (QUEUE_AVAILABLE, physical + AVAIL),
            (QUEUE_USED, physical + USED),
        ] {
            self.transport.write(offset, 4, address as u32);
            self.transport
                .write(offset + 4, 4, (address as u64 >> 32) as u32);
        }
        fence(Ordering::SeqCst);
        self.transport.write(QUEUE_ENABLE, 2, 1);
        if self.transport.read(QUEUE_ENABLE, 2) != 1 {
            return Err(RequestError::Protocol);
        }
        self.cursor = cursor::CursorQueue::configure(&mut self.transport, physical, local);
        self.transport.write(QUEUE_SELECT, 2, 0);
        self.transport
            .write(STATUS, 1, ACKNOWLEDGE | DRIVER | FEATURES_OK | DRIVER_OK);
        if self.transport.read(STATUS, 1) != ACKNOWLEDGE | DRIVER | FEATURES_OK | DRIVER_OK {
            return Err(RequestError::Protocol);
        }
        self.available = 0;
        self.used = 0;
        self.failed = false;
        self.size = size;
        Ok(())
    }
    pub fn execute(
        &mut self,
        command: &wire::Command,
        response: u32,
        length: usize,
    ) -> Result<&[u8], RequestError> {
        self.execute_packet(command.bytes(), response, length, true)
    }

    pub fn execute_packet(
        &mut self, command: &[u8], response: u32, length: usize, fenced: bool,
    ) -> Result<&[u8], RequestError> {
        self.execute_control(command, response, length, fenced)
    }

    /// Only the CPU control timeline can complete synchronously. A
    /// nonzero timeline may depend on another supervisor request.
    pub fn execute_render(&mut self, command: &[u8], ring: Option<u32>) -> Result<(), RequestError> {
        if !self.venus || command.len() < 32 || wire::read32(command, 16) == 0
            || ring.is_some_and(|r| r as Word >= nanami_gpu::venus::render::MAX_RINGS) {
            return Err(RequestError::InvalidArgument);
        }
        if ring.is_some_and(|r| r != 0) {
            return Err(RequestError::Unsupported);
        }
        self.execute_control(command, wire::OK, wire::HEADER_BYTES, ring.is_some()).map(|_| ())
    }

    fn execute_control(&mut self, command: &[u8], response: u32, length: usize, fenced: bool)
        -> Result<&[u8], RequestError> {
        self.ensure_healthy()?;
        let max = if self.venus { RENDER_BYTES } else { PAGE };
        if !(wire::HEADER_BYTES..=max).contains(&command.len())
            || !(wire::HEADER_BYTES..=PAGE).contains(&length) {
            return Err(RequestError::InvalidArgument);
        }
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or(RequestError::Unsupported)?;
        match self.submit(command, response, length, fenced) {
            Ok(Completion::Accepted) => Ok(unsafe {
                core::slice::from_raw_parts((self.local + 2 * PAGE) as *const u8, length)
            }),
            Ok(Completion::Rejected(kind)) => {
                nanami_runtime::println!(
                    "[virtio-gpu] rejected op={:#x} reply={:#x}",
                    wire::read32(command, 0), kind
                );
                Err(RequestError::Unsupported)
            }
            Err(error) => {
                self.failed = true;
                nanami_runtime::println!(
                    "[virtio-gpu] controlq failed: {}; retaining DMA and resources",
                    error
                );
                Err(error)
            }
        }
    }
    fn offer(
        &mut self, id: u16, request: Word, bytes: Word, reply: Word, capacity: Word,
    ) -> Result<(), RequestError> {
        let descriptor = self.local + id as Word * 16;
        unsafe {
            store64(descriptor, request as u64);
            store32(descriptor + 8, bytes as u32);
            store16(descriptor + 12, DESCRIPTOR_NEXT);
            store16(descriptor + 14, id + 1);
            store64(descriptor + 16, reply as u64);
            store32(descriptor + 24, capacity as u32);
            store16(descriptor + 28, DESCRIPTOR_WRITE);
            store16(descriptor + 30, 0);
            store16(self.local + AVAIL + 4 + (self.available % self.size) as Word * 2, id);
            fence(Ordering::Release);
            self.available = self.available.wrapping_add(1);
            store16(self.local + AVAIL + 2, self.available);
        }
        fence(Ordering::SeqCst);
        self.transport.notify(self.notify, 0)
    }

    fn submit(
        &mut self,
        command: &[u8],
        response: u32,
        length: usize,
        fenced: bool,
    ) -> Result<Completion, RequestError> {
        let offset = if command.len() <= PAGE { PAGE } else { DMA_BYTES };
        let request = self.local + offset;
        let (flags, sequence, context) = if fenced {
            (wire::FENCE, self.sequence, wire::read32(command, 16))
        } else {
            (0, 0, 0)
        };
        let reply = self.local + 2 * PAGE;
        unsafe {
            ptr::write_bytes(reply as *mut u8, 0, length);
            ptr::copy_nonoverlapping(
                command.as_ptr(),
                request as *mut u8,
                command.len(),
            );
            store32(request + 4, flags);
            store64(request + 8, sequence);
            store32(request + 20, 0);
        }
        self.offer(0, self.physical + offset, command.len(), self.physical + 2 * PAGE, length)?;
        let mut interrupted = false;
        let mut delayed = false;
        for attempt in 0..=250 {
            if let Some(bytes) = self.collect()? {
                if bytes < wire::HEADER_BYTES || bytes > length {
                    return Err(RequestError::Protocol);
                }
                let header = unsafe { core::slice::from_raw_parts(reply as *const u8, length) };
                if wire::read32(header, 4) != flags
                    || wire::read64(header, 8) != sequence
                    || wire::read32(header, 16) != context
                    || wire::read32(header, 20) != 0
                {
                    return Err(RequestError::Protocol);
                }
                let kind = wire::read32(header, 0);
                if !fenced && bytes == wire::HEADER_BYTES && (0x1200..=0x1205).contains(&kind) {
                    // A device-declared rejection consumes the descriptor.
                    // It must not take an independent scanout offline.
                    return Ok(Completion::Rejected(kind));
                }
                if kind != response || bytes != length {
                    return Err(RequestError::Protocol);
                }
                self.profile.record(
                    command,
                    if self.interrupt_enabled { 0 } else { attempt },
                    delayed,
                    interrupted,
                    self.interrupt_enabled,
                );
                return Ok(Completion::Accepted);
            }
            delayed = true;
            if self.interrupt_enabled {
                let irq = self.irq.as_mut().ok_or(RequestError::Protocol)?;
                let used_index = self.local + USED + 2;
                let expected = self.used;
                // Suppress interrupts for inline completion. Recheck after
                // arming to cover a completion between the check and store.
                unsafe {
                    store16(self.local + AVAIL, 0);
                }
                fence(Ordering::SeqCst);
                let result = if unsafe { load16(used_index) } == expected {
                    irq.wait(self.timer, || unsafe { load16(used_index) } != expected)
                } else {
                    Ok(false)
                };
                if !self.timelines.armed {
                    unsafe { store16(self.local + AVAIL, AVAILABLE_NO_INTERRUPT) };
                }
                interrupted = result?;
            } else if attempt < 250 {
                self.pause()?;
            }
        }
        Err(RequestError::Transport)
    }
    pub fn command(&mut self, command: wire::Command) -> Result<(), RequestError> {
        self.execute(&command, wire::OK, wire::HEADER_BYTES)
            .map(|_| ())
    }
}
