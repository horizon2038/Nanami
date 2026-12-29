//! Split controlq in pairs. Pair 0 is reserved for synchronous control
//! and display commands. The rest hold independent VkQueue fences. A
//! producer must be able to submit a signal while its fence is pending.
extern crate alloc;
use self::alloc::vec::Vec;
use super::*;
use nanami_gpu::venus::{render as api, RENDER_CONTEXTS};

// GPU resource waits use slots 64..80. These aliases belong to this
// service and are only copied from authenticated render supervisors.
const EVENT_SLOTS: Word = 80;

#[derive(Default)]
pub(super) struct Timelines {
    flights: Vec<Flight>,
    events: bool,
    listeners: [u32; RENDER_CONTEXTS],
    waiting: u32, // descriptor pairs still owned by the device
    ready: u32,   // coalesced listener bits awaiting notification
    pub(super) armed: bool,
}

#[derive(Default)]
struct Flight {
    physical: Word,
    local: Word,
    capacity: Word,
    context: u32,
    sequence: u64,
    ring: u32,
    done: Option<bool>,
}

impl Flight {
    // Allocate on first use and retain only the high-water size. Normal
    // WaitRingSeqno packets and their response fit in a single page.
    fn reserve(&mut self, length: Word) -> Result<(), RequestError> {
        let bytes = (length + wire::HEADER_BYTES).next_multiple_of(PAGE);
        if self.capacity < bytes {
            self.release()?;
            let (physical, local) = nanami_runtime::request_dma(bytes)?;
            if local == 0 || (local | physical) % PAGE != 0
                || local.checked_add(bytes).is_none() || physical.checked_add(bytes).is_none()
            {
                return Err(RequestError::Protocol);
            }
            self.physical = physical;
            self.local = local;
            self.capacity = bytes;
        }
        Ok(())
    }

    fn release(&mut self) -> Result<(), RequestError> {
        if self.capacity != 0 {
            nanami_runtime::request_mapping_release(self.local, self.capacity)?;
            *self = Self::default();
        }
        Ok(())
    }

    fn complete(&mut self, bytes: Word) -> Result<(), RequestError> {
        if self.context == 0 || self.done.is_some() || bytes != wire::HEADER_BYTES {
            return Err(RequestError::Protocol);
        }
        let address = self.local + self.capacity - wire::HEADER_BYTES;
        let header = unsafe { core::slice::from_raw_parts(address as *const u8, bytes) };
        // VirtIO GPU §5.7 requires FENCE and fence_id. INFO_RING_IDX
        // describes the request. Reject a contradictory tag if present.
        let flags = wire::read32(header, 4);
        let ring = wire::read32(header, 20);
        if wire::read64(header, 8) != self.sequence || wire::read32(header, 16) != self.context
            || !((flags == wire::FENCE && ring == 0)
                || (flags == wire::FENCE | INFO_RING_IDX && ring == self.ring))
        {
            return Err(RequestError::Protocol);
        }
        self.done = Some(match wire::read32(header, 0) {
            wire::OK => true,
            0x1200..=0x1205 => false,
            _ => return Err(RequestError::Protocol),
        });
        Ok(())
    }
}

impl Timelines {
    pub(super) fn reset(&mut self) -> Result<(), RequestError> {
        for flight in &mut self.flights {
            flight.release()?;
        }
        *self = Self::default();
        Ok(())
    }

    fn listener(&self, context: u32) -> Option<usize> {
        self.listeners.iter().position(|&id| id == context)
    }
}

impl<T: Transport> Queue<T> {
    pub fn enable_fence_events(&mut self) -> Result<(), RequestError> {
        if !self.context_fences || !self.interrupt_enabled {
            return Err(RequestError::Unsupported);
        }
        let irq = self.irq.as_ref().ok_or(RequestError::Protocol)?;
        // Keep the process port bound. Supervisors send ring work to that
        // same port and an MSI alone can never stand in for a ring wake.
        let port = nanami_runtime::ipc::process_slot_descriptor(nanami_runtime::PROCESS_SLOT_NOTIFICATION);
        if irq.notification() != port { return Err(RequestError::Unsupported); }
        self.timelines.events = true;
        Ok(())
    }

    pub fn fence_events(&self) -> bool {
        self.timelines.events
    }

    pub fn watch(&mut self, context: u32, owner: Word) -> Result<Word, RequestError> {
        if !self.fence_events() {
            self.ensure_healthy()?;
            return Err(RequestError::Unsupported);
        }
        self.listen(context, owner)
    }

    // A synchronous control command can wake a supervisor directly,
    // even on devices without interrupts for independent timelines.
    pub fn listen(&mut self, context: u32, owner: Word) -> Result<Word, RequestError> {
        self.ensure_healthy()?;
        if context == 0 || owner == 0 {
            return Err(RequestError::Unsupported);
        }
        if let Some(index) = self.timelines.listener(context) {
            return Ok(api::FIRST_EVENT << index);
        }
        let index = self.timelines.listener(0).ok_or(RequestError::Unsupported)?;
        let badge = api::FIRST_EVENT << index;
        nanami_runtime::request_notification_port_copy(
            owner, nanami_runtime::PROCESS_SLOT_NOTIFICATION, EVENT_SLOTS + index, badge,
        )?;
        self.timelines.listeners[index] = context;
        Ok(badge)
    }

    pub fn notify_release(&self, context: u32) {
        if context == 0 { return; }
        if let Some(index) = self.timelines.listener(context) {
            Self::notify_listener(index);
        }
    }

    fn notify_listener(index: usize) {
        let port = nanami_runtime::ipc::process_slot_descriptor(EVENT_SLOTS + index);
        let _ = nanami_runtime::ipc::notification_notify(port);
    }

    // Called only after every pending descriptor of this context was
    // consumed and CTX_DESTROY was acknowledged.
    pub fn unwatch(&mut self, context: u32) {
        if let Some(index) = self.timelines.listener(context) {
            self.timelines.listeners[index] = 0;
            self.timelines.ready &= !(1 << index);
        }
    }

    /// A ring kick can itself issue a synchronous command. Acknowledge
    /// any coalesced MSI before dispatching it so the next interrupt can
    /// arrive during that wait, even without a context timeline.
    pub fn receive_notification(&mut self, badges: Word) -> Result<bool, RequestError> {
        if self.interrupt_enabled && !self.failed {
            self.irq.as_ref().ok_or(RequestError::Protocol)
                .and_then(|irq| irq.acknowledge(badges))
                .inspect_err(|_| self.failed = true)?;
        }
        Ok(badges & api::RING_EVENT != 0)
    }

    /// Run between requests, never while pair zero is in flight. The
    /// used index recheck covers completions racing the interrupt arm,
    /// and those already consumed alongside a display response.
    pub fn service_events(&mut self) -> Result<(), RequestError> {
        if !self.timelines.events {
            return Ok(());
        }
        let result = if self.failed { Ok(()) } else { self.collect_events() };
        if self.failed {
            // A transport error can prevent every subsequent interrupt.
            // Wake each affected listener once to observe the error via
            // POLL. Only an acknowledged device reset releases the DMA.
            self.timelines.events = false;
            for flight in &self.timelines.flights {
                if flight.context != 0 {
                    if let Some(index) = self.timelines.listener(flight.context) {
                        self.timelines.ready |= 1 << index;
                    }
                }
            }
        }
        while self.timelines.ready != 0 {
            let index = self.timelines.ready.trailing_zeros() as Word;
            self.timelines.ready &= self.timelines.ready - 1;
            // A dead peer cannot affect queue health. Live peers also
            // have a watchdog and must validate completion using POLL.
            Self::notify_listener(index);
        }
        result
    }

    fn collect_events(&mut self) -> Result<(), RequestError> {
        if self.timelines.waiting != 0 {
            if !self.timelines.armed {
                unsafe { store16(self.local + AVAIL, 0) };
                fence(Ordering::SeqCst);
                self.timelines.armed = true;
            }
            if unsafe { load16(self.local + USED + 2) } != self.used {
                match self.collect() {
                    Ok(None) => {}
                    result => {
                        self.failed = true;
                        return Err(result.err().unwrap_or(RequestError::Protocol));
                    }
                }
            }
        }
        if self.timelines.waiting == 0 && self.timelines.armed {
            unsafe { store16(self.local + AVAIL, AVAILABLE_NO_INTERRUPT) };
            self.timelines.armed = false;
        }
        Ok(())
    }

    pub fn supports_timelines(&self) -> bool {
        self.venus && self.size >= 4
    }

    pub fn defer(&mut self, command: &[u8], ring: u32) -> Result<u32, RequestError> {
        self.ensure_healthy()?;
        if !self.context_fences || !self.supports_timelines() {
            return Err(RequestError::Unsupported);
        }
        if !(32..=RENDER_BYTES).contains(&command.len()) || wire::read32(command, 16) == 0
            || ring == 0 || ring as Word >= nanami_gpu::venus::render::MAX_RINGS
        {
            return Err(RequestError::InvalidArgument);
        }
        let capacity = (self.size / 2 - 1) as usize;
        let flights = &mut self.timelines.flights;
        if flights.is_empty() {
            flights.resize_with(capacity, Flight::default);
        }
        let (index, flight) = flights.iter_mut().enumerate()
            .find(|(_, f)| f.context == 0).ok_or(RequestError::Unsupported)?;
        self.sequence = self.sequence.checked_add(1).ok_or(RequestError::Unsupported)?;
        flight.reserve(command.len())?;
        flight.sequence = self.sequence;
        flight.context = wire::read32(command, 16);
        flight.ring = ring;
        flight.done = None;
        let request = flight.local;
        let offset = flight.capacity - wire::HEADER_BYTES;
        unsafe {
            ptr::write_bytes((request + offset) as *mut u8, 0, wire::HEADER_BYTES);
            ptr::copy_nonoverlapping(command.as_ptr(), request as *mut u8, command.len());
            store32(request + 4, wire::FENCE | INFO_RING_IDX);
            store64(request + 8, self.sequence);
            store32(request + 20, ring);
        }
        let dma = flight.physical;
        // No reuse on an ambiguous notification failure.
        self.offer(2 + 2 * index as u16, dma, command.len(), dma + offset, wire::HEADER_BYTES)
            .inspect_err(|_| self.failed = true)?;
        if self.timelines.events && self.timelines.listener(wire::read32(command, 16)).is_some() {
            self.timelines.waiting |= 1 << index;
        }
        Ok(1 << index)
    }

    pub fn poll(&mut self, context: u32) -> Result<(u32, u32), RequestError> {
        self.ensure_healthy()?;
        if context == 0 {
            return Err(RequestError::InvalidArgument);
        }
        match self.collect() {
            Ok(None) => {}
            other => {
                self.failed = true;
                return Err(other.err().unwrap_or(RequestError::Protocol));
            }
        }
        let (mut ok, mut error) = (0, 0);
        for (index, flight) in self.timelines.flights.iter_mut().enumerate() {
            if flight.context != context {
                continue;
            }
            if let Some(success) = flight.done.take() {
                if success { ok |= 1 << index; } else { error |= 1 << index; }
                flight.context = 0;
            }
        }
        if let Some(index) = self.timelines.listener(context) {
            self.timelines.ready &= !(1 << index);
        }
        Ok((ok, error))
    }

    // Consume used entries in device order. Other contexts may finish
    // ahead of a pending fence or in the middle of waiting for scanout.
    // A synchronous response is consumed only by the synchronous caller.
    pub(super) fn collect(&mut self) -> Result<Option<Word>, RequestError> {
        if self.transport.read(STATUS, 1) & (NEEDS_RESET | FAILED) != 0 {
            return Err(RequestError::Transport);
        }
        let end = unsafe { load16(self.local + USED + 2) };
        if end == self.used {
            return Ok(None);
        }
        if end.wrapping_sub(self.used) > self.size / 2 {
            return Err(RequestError::Protocol);
        }
        fence(Ordering::Acquire);
        while self.used != end {
            let element = self.local + USED + 4 + (self.used % self.size) as Word * 8;
            let id = unsafe { load32(element) };
            let bytes = unsafe { load32(element + 4) } as Word;
            self.used = self.used.wrapping_add(1);
            if id == 0 {
                return Ok(Some(bytes));
            }
            if id % 2 != 0 || id >= self.size as u32 {
                return Err(RequestError::Protocol);
            }
            let index = id as usize / 2 - 1;
            let flight = self.timelines.flights.get_mut(index).ok_or(RequestError::Protocol)?;
            flight.complete(bytes)?;
            if self.timelines.waiting & (1 << index) != 0 {
                let context = flight.context;
                self.timelines.waiting &= !(1 << index);
                let listener = self.timelines.listener(context).ok_or(RequestError::Protocol)?;
                self.timelines.ready |= 1 << listener;
            }
        }
        Ok(None)
    }
}
