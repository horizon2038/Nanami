//! VirtIO GPU cursorq. Each outstanding position owns a distinct descriptor
//! pair. Reuse the otherwise empty tail of the control queue's first page.
use super::*;

const INDEX: u16 = 1;
const BASE: Word = PAGE / 2;
const AVAIL: Word = 128;
const USED: Word = 256;
const PAYLOAD: Word = 512;
const PAIR: Word = 128;
const MAX: u16 = 8;
const _: () = assert!(BASE + PAYLOAD + (MAX / 2) as Word * PAIR <= PAGE);

pub(super) struct CursorQueue {
    size: u16,
    notify: Word,
    available: u16,
    used: u16,
    pending: u16,
}

impl CursorQueue {
    pub(super) fn configure(
        transport: &mut impl Transport,
        physical: Word,
        local: Word,
    ) -> Option<Self> {
        transport.write(QUEUE_SELECT, 2, INDEX.into());
        let max = transport.read(QUEUE_SIZE, 2) as u16;
        if max < 2 || !max.is_power_of_two() || transport.read(QUEUE_ENABLE, 2) != 0 {
            return None;
        }
        let size = max.min(MAX);
        let notify = transport
            .notify_offset(transport.read(QUEUE_NOTIFY_OFFSET, 2))
            .ok()?;
        // No unsolicited wakeups on the control queue's MSI-X vector.
        unsafe { store16(local + BASE + AVAIL, AVAILABLE_NO_INTERRUPT) };
        transport.write(QUEUE_SIZE, 2, size.into());
        transport.write(QUEUE_VECTOR, 2, 0xffff);
        for (reg, offset) in [
            (QUEUE_DESCRIPTORS, 0),
            (QUEUE_AVAILABLE, AVAIL),
            (QUEUE_USED, USED),
        ] {
            let address = physical + BASE + offset;
            transport.write(reg, 4, address as u32);
            transport.write(reg + 4, 4, (address >> 32) as u32);
        }
        fence(Ordering::SeqCst);
        transport.write(QUEUE_ENABLE, 2, 1);
        if transport.read(QUEUE_ENABLE, 2) != 1 {
            return None;
        }
        Some(Self {
            size,
            notify,
            available: 0,
            used: 0,
            pending: 0,
        })
    }

    fn collect(&mut self, local: Word) -> Result<(), RequestError> {
        let end = unsafe { load16(local + USED + 2) };
        if u32::from(end.wrapping_sub(self.used)) > self.pending.count_ones() {
            return Err(RequestError::Protocol);
        }
        fence(Ordering::Acquire);
        while self.used != end {
            let element = local + USED + 4 + (self.used % self.size) as Word * 8;
            let head = unsafe { load32(element) };
            let len = unsafe { load32(element + 4) } as Word;
            if head >= u32::from(self.size)
                || head & 1 != 0
                || self.pending & (1 << (head / 2)) == 0
            {
                return Err(RequestError::Protocol);
            }
            // QEMU returns zero bytes on cursorq. Also accept the
            // VIRTIO_GPU_RESP_OK_NODATA header described by the spec.
            let reply = local + PAYLOAD + (head / 2) as Word * PAIR + 64;
            if len != 0 && (len != wire::HEADER_BYTES || unsafe { load32(reply) } != wire::OK) {
                return Err(RequestError::Protocol);
            }
            self.pending &= !(1 << (head / 2));
            self.used = self.used.wrapping_add(1);
        }
        Ok(())
    }

    fn wait<T: Transport>(&mut self, queue: &Queue<T>, drain: bool) -> Result<(), RequestError> {
        for attempt in 0..=250 {
            self.collect(queue.local + BASE)?;
            if self.pending == 0 || (!drain && self.pending.count_ones() < u32::from(self.size / 2))
            {
                return Ok(());
            }
            if attempt == 250 || queue.transport.read(STATUS, 1) & (NEEDS_RESET | FAILED) != 0 {
                return Err(RequestError::Transport);
            }
            queue.pause()?;
        }
        Err(RequestError::Transport)
    }

    fn submit<T: Transport>(
        &mut self,
        queue: &mut Queue<T>,
        command: &[u8],
    ) -> Result<(), RequestError> {
        let upload = wire::read32(command, 0) == wire::UPDATE_CURSOR;
        self.wait(queue, upload)?;
        let index = self.pending.trailing_ones() as Word;
        let local = queue.local + BASE;
        let descriptor = local + index * 32;
        let payload = PAYLOAD + index * PAIR;
        let dma = (queue.physical + BASE + payload) as u64;
        // SAFETY: collect validated every returned descriptor before
        // releasing it. The whole pair is private until the avail store.
        unsafe {
            ptr::copy_nonoverlapping(
                command.as_ptr(),
                (local + payload) as *mut u8,
                command.len(),
            );
            ptr::write_bytes((local + payload + 64) as *mut u8, 0, wire::HEADER_BYTES);
            store64(descriptor, dma);
            store32(descriptor + 8, command.len() as u32);
            store16(descriptor + 12, DESCRIPTOR_NEXT);
            store16(descriptor + 14, (index * 2 + 1) as u16);
            store64(descriptor + 16, dma + 64);
            store32(descriptor + 24, wire::HEADER_BYTES as u32);
            store16(descriptor + 28, DESCRIPTOR_WRITE);
            store16(
                local + AVAIL + 4 + (self.available % self.size) as Word * 2,
                (index * 2) as u16,
            );
            self.pending |= 1 << index;
            self.available = self.available.wrapping_add(1);
            fence(Ordering::Release);
            store16(local + AVAIL + 2, self.available);
        }
        fence(Ordering::SeqCst);
        queue.transport.notify(self.notify, INDEX)?;
        // A hide must retire before detaching backing. Moves need no
        // round trip, and don't occupy controlq or its interrupt.
        if upload {
            self.wait(queue, true)?;
        }
        Ok(())
    }
}

impl<T: Transport> Queue<T> {
    pub fn cursor_available(&self) -> bool {
        self.cursor.is_some() && !self.failed
    }

    pub fn cursor(
        &mut self,
        scanout: u32,
        resource: u32,
        x: u32,
        y: u32,
        image_hotspot: Option<[u32; 2]>,
    ) -> Result<(), RequestError> {
        self.ensure_healthy()?;
        let command = wire::Command::cursor(scanout, resource, x, y, image_hotspot);
        // On error quarantine only cursorq. Its DMA remains pinned until
        // device reset, and the primary plane can continue to present.
        let mut cursor = self.cursor.take().ok_or(RequestError::Unsupported)?;
        cursor.submit(self, command.bytes())?;
        self.cursor = Some(cursor);
        Ok(())
    }
}
