//! A fixed-format PCM stream over a circular HDA buffer descriptor list.
//! DMA sees only server-owned memory. A second, silent half of the ring
//! keeps the next wrap outside the client's writable window.
use crate::controller::{Controller, Registers};
use core::ptr;
use nanami_client::{audio, RequestError};

use nanami_audio::PlaybackDevice;
pub const CAPACITY: usize = 8192;
pub const PCM: audio::Format = audio::Format {
    rate: 48_000,
    channels: 2,
    sample: audio::Sample::S16Le,
};
pub const ENTRIES: usize = 16;
const DESCRIPTORS: usize = 4096;
pub const FRAMES: usize = CAPACITY * 2;
pub const DATA_BYTES: usize = FRAMES * PCM.frame_bytes();
pub const DMA_BYTES: usize = DESCRIPTORS + DATA_BYTES;
const CHUNK: usize = DATA_BYTES / ENTRIES;
const _: () = assert!(CHUNK == 4096 && PCM.frame_bytes() == 4);
// WALLCLK is 24 MHz. If servicing missed a complete lap LPIB alone
// cannot distinguish old samples from new progress.
const LAP_TICKS: u32 = (24_000_000 / PCM.rate as usize * FRAMES) as u32;

pub struct Stream<R> {
    controller: Controller<R>,
    local: usize,
    physical: usize,
    state: usize,
    written: usize,
    played: usize,
    last_position: usize,
    last_clock: u32,
    codec_id: u32,
    drain_silence: usize,
}

impl<R: Registers> Stream<R> {
    /// # Safety
    /// `local` must be an exclusive coherent DMA mapping of `DMA_BYTES`
    /// backed at `physical`, pinned until the controller stops.
    pub unsafe fn new(
        controller: Controller<R>,
        local: usize,
        physical: usize,
        codec_id: u32,
    ) -> Result<Self, RequestError> {
        controller.validate_dma(physical, DMA_BYTES)?;
        if local == 0 || (local | physical) & 4095 != 0 || local.checked_add(DMA_BYTES).is_none() {
            return Err(RequestError::Protocol);
        }
        ptr::write_bytes(local as *mut u8, 0, DMA_BYTES);
        for i in 0..ENTRIES {
            let descriptor = (local + i * 16) as *mut u32;
            let address = (physical + DESCRIPTORS + i * CHUNK) as u64;
            ptr::write_volatile(descriptor, address as u32);
            ptr::write_volatile(descriptor.add(1), (address >> 32) as u32);
            ptr::write_volatile(descriptor.add(2), CHUNK as u32);
            // No interrupt on completion. Only an active stream arms
            // a timer notification to sample position and retire data.
        }
        Ok(Self {
            controller,
            local,
            physical,
            state: audio::STOPPED,
            written: 0,
            played: 0,
            last_position: 0,
            last_clock: 0,
            codec_id,
            drain_silence: 0,
        })
    }

    fn frame(&self, index: usize) -> *mut u32 {
        (self.local + DESCRIPTORS + (index % FRAMES) * PCM.frame_bytes()) as *mut u32
    }
}

impl<R: Registers> PlaybackDevice for Stream<R> {
    fn profiles(&self) -> &[audio::Profile] {
        &[audio::Profile {
            format: PCM,
            capacity: CAPACITY,
        }]
    }
    fn poll_interval_ms(&self) -> Option<usize> {
        if !matches!(self.state, audio::PLAYING | audio::DRAINING) {
            return None;
        }
        // Every request samples LPIB before dispatch. The timer only needs
        // to retire consumed slots while the client is quiet and catch the
        // end of playback. Even a full queue leaves another 170 ms silent
        // before DMA can revisit the first sample.
        let pending = self.written - self.played + self.drain_silence;
        Some((pending * 1000 / PCM.rate as usize).clamp(4, 32))
    }
    fn status(&self) -> (usize, usize) {
        (self.played, self.state)
    }

    fn stop(&mut self) -> Result<(), RequestError> {
        self.controller.stop()?;
        self.state = audio::STOPPED;
        Ok(())
    }

    fn prepare(&mut self, format: audio::Format) -> Result<(), RequestError> {
        if format != PCM {
            return Err(RequestError::Unsupported);
        }
        self.stop()?;
        self.controller
            .prepare(self.physical, ENTRIES, DATA_BYTES)?;
        unsafe {
            ptr::write_bytes((self.local + DESCRIPTORS) as *mut u8, 0, DATA_BYTES);
        }
        self.written = 0;
        self.played = 0;
        self.last_position = 0;
        self.drain_silence = 0;
        self.state = audio::READY;
        Ok(())
    }

    fn start(&mut self) -> Result<(), RequestError> {
        if self.state != audio::READY || self.written == 0 {
            return Err(RequestError::InvalidArgument);
        }
        self.last_clock = self.controller.wall_clock();
        self.controller.start()?;
        self.state = audio::PLAYING;
        Ok(())
    }

    fn drain(&mut self) -> Result<(), RequestError> {
        if self.state == audio::READY {
            if self.written == 0 {
                return self.stop();
            }
            self.start()?;
        }
        if self.state == audio::PLAYING {
            // QEMU's timer-driven codec discards its internal 8192-byte
            // output FIFO on stop. Let DMA run into the silent half of the
            // ring for one FIFO after LPIB passes the last client frame.
            if self.codec_id >> 16 == 0x1af4 {
                self.drain_silence = 8192 / PCM.frame_bytes();
            }
            self.state = audio::DRAINING;
        }
        Ok(())
    }

    /// # Safety
    /// The entire source window must remain mapped and word aligned during
    /// the copy. Neither the client nor the codec can modify its length.
    unsafe fn write(&mut self, source: usize, count: usize) -> Result<usize, RequestError> {
        if self.state == audio::XRUN {
            return Err(RequestError::Status(audio::UNDERRUN));
        }
        if !matches!(self.state, audio::PLAYING | audio::READY)
            || source == 0
            || source & 3 != 0
            || count > CAPACITY
        {
            return Err(RequestError::InvalidArgument);
        }
        let count = count.min(CAPACITY - (self.written - self.played));
        let next = self
            .written
            .checked_add(count)
            .ok_or(RequestError::InvalidArgument)?;
        for i in 0..count {
            let data = ptr::read_volatile((source as *const u32).add(i));
            ptr::write_volatile(self.frame(self.written + i), data);
        }
        self.written = next;
        Ok(count)
    }

    fn advance(&mut self, _: usize) -> Result<(), RequestError> {
        if self.poll_interval_ms().is_none() {
            return Ok(());
        }
        let bytes = self.controller.position()?;
        if bytes > DATA_BYTES {
            return Err(RequestError::Protocol);
        }
        let current = bytes / PCM.frame_bytes() % FRAMES;
        let clock = self.controller.wall_clock();
        let elapsed = clock.wrapping_sub(self.last_clock);
        let frames = (current + FRAMES - self.last_position) % FRAMES;
        let remaining = self.written - self.played;
        if elapsed >= LAP_TICKS || frames >= remaining + self.drain_silence {
            let drained = self.state == audio::DRAINING;
            self.stop()?;
            self.played = self.written;
            if !drained {
                self.state = audio::XRUN;
            }
            return Ok(());
        }
        if frames != 0 {
            let consumed = frames.min(remaining);
            self.drain_silence -= frames - consumed;
            for index in self.played..self.played + consumed {
                unsafe {
                    ptr::write_volatile(self.frame(index), 0);
                }
            }
            self.played += consumed;
            self.last_position = current;
            self.last_clock = clock;
        }
        Ok(())
    }
}
